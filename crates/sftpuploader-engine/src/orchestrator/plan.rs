//! Planning: which Sources a Run covers, their packaging, and what each
//! listed file needs (skip unchanged, hold back Too Recent). Also the Dry
//! Run, which stops after planning.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use sftpuploader_core::archive::{NameContext, Plan as ArchivePlan, PlanFile};
use sftpuploader_core::config::SourceConfig;
use sftpuploader_core::manifest::{ManifestNode, Problem, compare_paths};
use sftpuploader_core::mask::Masker;
use sftpuploader_core::packaging::Packager;
use sftpuploader_core::plan_summary::{PlanSummary, SourcePlan, file_report};
use sftpuploader_core::profile::CompressPatterns;
use sftpuploader_core::run::{ExitCode, FileOutcome};

use super::{Held, Plan, Retry, Run, SourcePackaging, Step};
use crate::hashing::HashingReader;
use crate::run::{HistoryError, Phase, RunEvent, RunId, SourceSelection, failed_files_of};
use crate::source::{Source, SourceFile};
use crate::state::{FileState, StateError, StoredKind};

impl Run {
    /// Loads each Source's Packaging Profile (merging it into the Source)
    /// and compiles its rules. Problems surface before anything connects.
    pub(super) fn prepare_packaging(&mut self, selected: &mut [SourceConfig]) -> Step {
        for config in selected.iter_mut() {
            let source_name = config.name.clone();
            let fail = |run: &Self, message: String| {
                run.warn(Some(&source_name), message);
                ExitCode::ConfigError
            };
            let mut profile = None;
            let mut compress = CompressPatterns::default();
            let mut masks = Vec::new();
            let mut large_file_warn_mib = None;
            if let Some(name) = config.profile.clone() {
                let loaded = match &self.ctx.profiles {
                    Some(store) => store.load(&name).map_err(|e| fail(self, e.to_string()))?,
                    None => {
                        return Err(fail(
                            self,
                            format!("packaging profile {name:?}: no profile folder is known"),
                        ));
                    }
                };
                compress = CompressPatterns::compile(&loaded.profile.compress_patterns)
                    .map_err(|e| fail(self, e.to_string()))?;
                profile = Some(loaded.info());
                masks = loaded.profile.mask_patterns.clone();
                large_file_warn_mib = loaded.profile.large_file_warn_mib;
                *config = loaded.profile.apply_to(config);
            }
            let packager =
                Packager::compile(&self.config, config).map_err(|e| fail(self, e.to_string()))?;
            self.sources.insert(
                config.name.clone(),
                SourcePackaging {
                    packager,
                    profile,
                    compress,
                    masks,
                    large_file_warn_mib,
                },
            );
        }
        Ok(())
    }

    /// The Dry Run: scans and plans every selected Source, offline. Emits
    /// one per-file Report per Source and the Plan Summary at the end.
    pub(super) async fn dry_run(&mut self, selection: &SourceSelection) -> Step {
        let mut selected = self.selected_sources(selection)?;
        self.prepare_packaging(&mut selected)?;
        let mut maskers = Vec::new();
        for config in &selected {
            let masks = &self.sources[&config.name].masks;
            let masker = Masker::for_source(config, masks).map_err(|e| {
                self.warn(Some(&config.name), e.to_string());
                ExitCode::ConfigError
            })?;
            maskers.push(masker);
        }
        let mut summary = PlanSummary::new(self.ctx.started_at);
        for (config, masker) in selected.into_iter().zip(maskers) {
            self.check_cancelled()?;
            let name = config.name.clone();
            let source = self
                .deps
                .sources
                .open(&config, self.deps.secrets.as_ref())
                .map_err(|e| {
                    self.warn(Some(&name), e.message);
                    ExitCode::ConfigError
                })?;
            self.phase(Phase::Scanning, Some(&name));
            let mut files = tokio::select! {
                _ = self.ctx.cancel.cancelled() => return Err(ExitCode::Cancelled),
                listed = source.list() => listed.map_err(|e| {
                    self.warn(Some(&name), format!("cannot scan the Source: {e}"));
                    ExitCode::ConfigError
                })?,
            };
            files.sort_by(|a, b| compare_paths(&a.relative_path, &b.relative_path));
            self.emit(RunEvent::Scanned {
                source: name.clone(),
                files: files.len() as u64,
                bytes: files.iter().map(|f| f.size).sum(),
            });
            self.phase(Phase::Planning, Some(&name));
            let plan = self.archive_plan(&name, &files);
            let plan_files = plan_files(&files);
            let packaging = &self.sources[&name];
            summary.add_source(&SourcePlan {
                source: &name,
                policy: config.packaging_policy,
                profile: packaging.profile.as_ref(),
                files: &plan_files,
                plan: &plan,
                masker: &masker,
                large_file_warn_mib: packaging
                    .large_file_warn_mib
                    .unwrap_or(self.config.plan.large_file_warn_mib),
            });
            self.emit(RunEvent::SourcePlanned {
                source: name,
                files: file_report(&plan_files, &plan),
            });
        }
        self.emit(RunEvent::PlanSummary { summary });
        Ok(())
    }

    pub(super) fn selected_sources(&self, selection: &SourceSelection) -> Step<Vec<SourceConfig>> {
        match selection {
            SourceSelection::All => Ok(self
                .config
                .source
                .iter()
                .filter(|s| s.enabled)
                .cloned()
                .collect()),
            SourceSelection::Only(names) => names
                .iter()
                .map(|name| {
                    self.config
                        .source
                        .iter()
                        .find(|s| &s.name == name)
                        .cloned()
                        .ok_or_else(|| {
                            self.warn(Some(name), format!("no Source named '{name}'"));
                            ExitCode::ConfigError
                        })
                })
                .collect(),
        }
    }

    /// Reads the failed files of the Run a Retry repeats. No Upload State, an
    /// unknown Run or one without failures is a configuration error.
    pub(super) async fn load_retry(&self, retry_of: RunId) -> Step<Retry> {
        let loaded = match self.ctx.state.clone() {
            None => Err(HistoryError::NoState),
            Some(state) => tokio::task::spawn_blocking(move || failed_files_of(&state, retry_of))
                .await
                .unwrap_or_else(|e| Err(StateError::Database(e.to_string()).into())),
        };
        let (run, files) = loaded.map_err(|e| {
            self.warn(None, e.to_string());
            ExitCode::ConfigError
        })?;
        let mut failed: HashMap<String, HashSet<String>> = HashMap::new();
        for file in files {
            failed
                .entry(file.source)
                .or_default()
                .insert(file.relative_path);
        }
        Ok(Retry {
            of: retry_of,
            started_at: run.started_at,
            failed,
        })
    }

    /// A Retry covers the Sources with failed files: all of them, or those
    /// of `selection` when it names Sources.
    pub(super) fn retried_sources(
        &self,
        selection: &SourceSelection,
        selected: Vec<SourceConfig>,
    ) -> Step<Vec<SourceConfig>> {
        let Some(retry) = &self.retry else {
            return Ok(selected);
        };
        let retried: Vec<SourceConfig> = match selection {
            SourceSelection::All => {
                let mut gone: Vec<&String> = retry
                    .failed
                    .keys()
                    .filter(|name| !self.config.source.iter().any(|s| &s.name == *name))
                    .collect();
                gone.sort();
                for name in gone {
                    self.warn(
                        Some(name),
                        format!(
                            "the Source '{name}' of Run {} is no longer configured; its \
                             failed files are not retried",
                            retry.of
                        ),
                    );
                }
                self.config
                    .source
                    .iter()
                    .filter(|s| retry.failed.contains_key(&s.name))
                    .cloned()
                    .collect()
            }
            SourceSelection::Only(_) => selected
                .into_iter()
                .filter(|s| retry.failed.contains_key(&s.name))
                .collect(),
        };
        if retried.is_empty() {
            self.warn(
                None,
                format!(
                    "Run {} has no failed files in the selected Sources",
                    retry.of
                ),
            );
            return Err(ExitCode::ConfigError);
        }
        Ok(retried)
    }

    /// Decides per listed file whether it is already delivered unchanged.
    /// Same size and modified time: skip. Same size, other modified time:
    /// hash it and skip if the content is the same (the new modified time is
    /// recorded). With `upload.rehash_all` every same-size file is hashed.
    /// Anything else uploads. Files not `wanted` (by a Retry) are hashed
    /// without events.
    pub(super) async fn plan(
        &self,
        name: &str,
        remote_dir: &str,
        source: &dyn Source,
        files: &[SourceFile],
        wanted: &(dyn Fn(&str) -> bool + Sync),
    ) -> Step<(Vec<Plan>, HashMap<String, FileState>)> {
        let Some(state) = &self.ctx.state else {
            return Ok((files.iter().map(|_| Plan::Upload).collect(), HashMap::new()));
        };
        self.phase(Phase::Planning, Some(name));
        let key = self.file_key(name, remote_dir, "");
        let loaded = {
            let state = state.clone();
            tokio::task::spawn_blocking(move || {
                state.source_files(&key.destination, &key.remote_path, &key.source)
            })
            .await
            .unwrap_or_else(|e| Err(StateError::Database(e.to_string())))
        };
        let known: HashMap<String, FileState> = loaded.unwrap_or_else(|e| {
            self.warn(Some(name), format!("{e}; uploading every file"));
            HashMap::new()
        });

        let rehash_all = self.config.upload.rehash_all;
        let mut plans = Vec::with_capacity(files.len());
        for file in files {
            self.check_cancelled()?;
            let plan = match known.get(&file.relative_path) {
                Some(stored) if stored.kind == StoredKind::File && stored.size == file.size => {
                    if stored.modified == Some(file.modified) && !rehash_all {
                        Plan::Skip(stored_node(file, stored))
                    } else if self
                        .same_content(name, source, file, stored, !wanted(&file.relative_path))
                        .await
                    {
                        state.record_file(
                            &self.file_key(name, remote_dir, &file.relative_path),
                            &FileState {
                                modified: Some(file.modified),
                                ..stored.clone()
                            },
                        );
                        Plan::Skip(stored_node(file, stored))
                    } else {
                        Plan::Upload
                    }
                }
                _ => Plan::Upload,
            };
            plans.push(plan);
        }
        Ok((plans, known))
    }

    /// Hashes a Source file and compares it with what was delivered.
    async fn same_content(
        &self,
        name: &str,
        source: &dyn Source,
        file: &SourceFile,
        stored: &FileState,
        quiet: bool,
    ) -> bool {
        if !quiet {
            self.file_event(name, &file.relative_path, FileOutcome::Hashing, None);
        }
        let Ok(reader) = source.open_read(&file.relative_path).await else {
            return false;
        };
        let mut hashing = HashingReader::new(reader);
        if tokio::io::copy(&mut hashing, &mut tokio::io::sink())
            .await
            .is_err()
        {
            return false;
        }
        let (size, sha256) = hashing.finish();
        size == stored.size && sha256.eq_ignore_ascii_case(&stored.sha256)
    }

    /// Decides what Too Recent holds back: an as-is file modified less than
    /// `scan.min_file_age_seconds` before the Run started, or at or after
    /// `scan.modified_before`; an Archive with such a member, as a whole; and
    /// a run-level Archive while any file of its Run Unit is Too Recent.
    pub(super) fn too_recent(
        &self,
        config: &SourceConfig,
        files: &[SourceFile],
        plan: &ArchivePlan,
    ) -> Held {
        let min_age = config
            .scan
            .min_file_age_seconds
            .unwrap_or(self.config.scan.min_file_age_seconds);
        let cutoff = config
            .scan
            .modified_before
            .or(self.config.scan.modified_before);
        if min_age == 0 && cutoff.is_none() {
            return Held::default();
        }
        let settled_after = self.ctx.started_at - Duration::from_secs(min_age);
        let recent = |i: usize| {
            let modified = files[i].modified;
            (min_age > 0 && modified > settled_after) || cutoff.is_some_and(|c| modified >= c)
        };
        let packed = plan
            .archives
            .iter()
            .flat_map(|a| a.members.iter().map(|m| m.index));
        let packager = &self.sources[&config.name].packager;
        let unsettled: HashSet<Option<String>> = plan
            .as_is
            .iter()
            .copied()
            .chain(packed)
            .filter(|&i| recent(i))
            .map(|i| packager.run_unit_of(&files[i].relative_path))
            .collect();
        Held {
            files: plan.as_is.iter().copied().filter(|&i| recent(i)).collect(),
            archives: plan
                .archives
                .iter()
                .enumerate()
                .filter(|(_, a)| {
                    a.members.iter().any(|m| recent(m.index))
                        || (a.run_level && unsettled.contains(&a.run_unit))
                })
                .map(|(n, _)| n)
                .collect(),
        }
    }

    /// Reports what Too Recent holds back (Skipped, reason Too Recent) and
    /// returns the Manifest's `deferred` list. A held-back file delivered
    /// earlier stays in the Manifest with what was delivered. Paths not
    /// `wanted` (by a Retry) are deferred without events or counts.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn defer(
        &self,
        source: &str,
        files: &[SourceFile],
        plan: &ArchivePlan,
        held: &Held,
        known: &HashMap<String, FileState>,
        nodes: &mut Vec<ManifestNode>,
        wanted: &dyn Fn(&str) -> bool,
    ) -> Vec<Problem> {
        const REASON: &str = "Too Recent";
        let mut paths: Vec<&str> = held
            .files
            .iter()
            .map(|&i| files[i].relative_path.as_str())
            .chain(
                held.archives
                    .iter()
                    .map(|&n| plan.archives[n].path.as_str()),
            )
            .filter(|path| wanted(path))
            .collect();
        paths.sort_by(|a, b| compare_paths(a, b));
        for path in paths {
            self.count(|t| t.skipped += 1);
            self.file_event(source, path, FileOutcome::Skipped, Some(REASON.to_owned()));
        }

        let mut deferred = Vec::new();
        for &i in &held.files {
            let file = &files[i];
            if let Some(stored) = known.get(&file.relative_path)
                && stored.kind == StoredKind::File
            {
                nodes.push(stored_node(file, stored));
            }
            deferred.push(Problem {
                path: file.relative_path.clone(),
                reason: REASON.to_owned(),
            });
        }
        for &n in &held.archives {
            let archive = &plan.archives[n];
            deferred.extend(archive.members.iter().map(|m| Problem {
                path: files[m.index].relative_path.clone(),
                reason: format!("Archive {}: {REASON}", archive.path),
            }));
        }
        deferred.sort_by(|a, b| compare_paths(&a.path, &b.path));
        deferred
    }

    /// Plans the Source's files with its packaging rules.
    pub(super) fn archive_plan(&self, source: &str, files: &[SourceFile]) -> ArchivePlan {
        // A Retry names Archives as the Run it repeats did.
        let started_at = self
            .retry
            .as_ref()
            .map_or(self.ctx.started_at, |r| r.started_at);
        let names = NameContext {
            source: source.to_owned(),
            date: started_at.to_offset(time::UtcOffset::UTC).date(),
        };
        self.sources[source]
            .packager
            .plan(&plan_files(files), &names)
    }
}

fn plan_files(files: &[SourceFile]) -> Vec<PlanFile> {
    files
        .iter()
        .map(|f| PlanFile {
            path: f.relative_path.clone(),
            size: f.size,
        })
        .collect()
}

/// The Manifest node of a file skipped as already delivered.
pub(super) fn stored_node(file: &SourceFile, stored: &FileState) -> ManifestNode {
    let mut node = ManifestNode::file(
        file.relative_path.clone(),
        stored.size,
        stored.sha256.clone(),
    );
    node.direct_upload = stored.direct_upload;
    node
}
