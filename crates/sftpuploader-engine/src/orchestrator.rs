//! The Run itself: connect, scan, upload as-is, write the Manifest.
//!
//! Deliberately simple for now: one session, files one at a time, no
//! Archives. Later tickets add those behind the same `RunHandle` contract.
//! Uploaded files are verified before the rename when
//! `upload.verify_after_upload` asks for it (see [`crate::verify`]).
//!
//! With an Upload State ([`StateStore`]) a Run records itself in the Run
//! History, prunes old history, skips files already delivered unchanged and
//! records what it delivers. Without one every file is uploaded.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use sftpuploader_core::config::{Config, SourceConfig, UploadStrategy, join_remote};
use sftpuploader_core::manifest::{
    ManifestHeader, ManifestNode, Problem, RunKind, compare_paths, write_manifest,
};
use sftpuploader_core::run::{ExitCode, FileOutcome};
use time::OffsetDateTime;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::hashing::HashingReader;
use crate::meter::Meter;
use crate::remote::{AckedBytes, RemoteError, RemoteSession};
use crate::run::{
    EngineDeps, Phase, ProgressSnapshot, RunEvent, RunId, RunMode, RunRequest, RunResult,
    SourceSelection, Totals,
};
use crate::source::{Source, SourceFile};
use crate::state::{
    FileKey, FileState, RunFileRecord, RunRecord, RunStatus, StateError, StateStore, StoredKind,
};
use crate::verify::{AccessPolicy, Unverifiable, Verdict, Verifier};

pub(crate) struct RunContext {
    pub run_id: RunId,
    pub started_at: OffsetDateTime,
    pub events: mpsc::UnboundedSender<RunEvent>,
    pub progress: watch::Sender<ProgressSnapshot>,
    pub cancel: CancellationToken,
    pub state: Option<StateStore>,
}

/// Why a Run stopped early.
enum Stop {
    Exit(ExitCode),
}

struct Run {
    deps: EngineDeps,
    config: Config,
    mode: RunMode,
    run_id: RunId,
    started_at: OffsetDateTime,
    events: mpsc::UnboundedSender<RunEvent>,
    meter: Meter,
    cancel: CancellationToken,
    totals: Totals,
    tool_file_failed: bool,
    state: Option<StateStore>,
    /// Write-only Access: whether this Run still reads the server.
    access: AccessPolicy,
}

/// What the plan decided for one listed file.
enum Plan {
    /// Already delivered unchanged; its Manifest node comes from the state.
    Skip(ManifestNode),
    Upload,
}

pub(crate) async fn run(deps: EngineDeps, request: RunRequest, ctx: RunContext) -> RunResult {
    let meter = Meter::start(ctx.progress);
    let access = AccessPolicy::new(request.config.sftp.remote_access);
    let mut run = Run {
        deps,
        config: request.config,
        mode: request.mode.clone(),
        run_id: ctx.run_id,
        started_at: ctx.started_at,
        events: ctx.events,
        meter,
        cancel: ctx.cancel,
        totals: Totals::default(),
        tool_file_failed: false,
        state: ctx.state,
        access,
    };
    run.emit(RunEvent::Started {
        run_id: run.run_id,
        mode: request.mode,
        at: run.started_at,
    });
    run.begin_history().await;

    let exit_code = match run.execute(&request.sources).await {
        Ok(()) if run.totals.failed > 0 || run.tool_file_failed => ExitCode::SomeFailed,
        Ok(()) => ExitCode::Ok,
        Err(Stop::Exit(code)) => code,
    };

    run.meter.finish();
    let result = RunResult {
        run_id: run.run_id,
        exit_code,
        totals: run.totals,
        started_at: run.started_at,
        finished_at: run.deps.clock.now(),
    };
    run.end_history(&result).await;
    run.emit(RunEvent::Phase {
        source: None,
        phase: Phase::Finished,
    });
    run.emit(RunEvent::Finished {
        result: result.clone(),
    });
    result
}

impl Run {
    fn emit(&self, event: RunEvent) {
        // The receiver may be gone (nobody listening); the Run goes on.
        let _ = self.events.send(event);
    }

    fn warn(&self, source: Option<&str>, message: String) {
        self.emit(RunEvent::Warning {
            source: source.map(str::to_owned),
            message,
        });
    }

    fn phase(&self, phase: Phase, source: Option<&str>) {
        self.meter.phase(phase, source);
        self.emit(RunEvent::Phase {
            source: source.map(str::to_owned),
            phase,
        });
    }

    /// Prunes Run History past its retention, then records this Run.
    async fn begin_history(&self) {
        let Some(state) = &self.state else { return };
        let cutoff = self.started_at - state.history_retention();
        if let Err(e) = state.prune_history(cutoff).await {
            self.warn(None, format!("cannot prune the Run History: {e}"));
        }
        let (mode, retry_of) = match self.mode {
            RunMode::Upload => ("upload", None),
            RunMode::DryRun => ("dryRun", None),
            RunMode::Scan => ("scan", None),
            RunMode::Retry { retry_of } => ("retry", Some(retry_of)),
        };
        state.record_run_started(&RunRecord {
            run_id: self.run_id,
            mode: mode.to_owned(),
            retry_of,
            started_by: account_name(),
            machine: gethostname::gethostname().to_string_lossy().into_owned(),
            started_at: self.started_at,
            finished_at: None,
            status: RunStatus::Running,
            exit_code: None,
            totals: Totals::default(),
        });
    }

    /// Records how the Run ended and commits everything still queued.
    async fn end_history(&self, result: &RunResult) {
        let Some(state) = &self.state else { return };
        state.record_run_finished(
            result.run_id,
            result.finished_at,
            result.exit_code.code(),
            result.totals,
        );
        self.flush_state().await;
    }

    async fn flush_state(&self) {
        if let Some(state) = &self.state
            && let Err(e) = state.flush().await
        {
            self.warn(None, format!("{e}; the next Run may upload files again"));
        }
    }

    fn check_cancelled(&self) -> Result<(), Stop> {
        if self.cancel.is_cancelled() {
            Err(Stop::Exit(ExitCode::Cancelled))
        } else {
            Ok(())
        }
    }

    async fn execute(&mut self, selection: &SourceSelection) -> Result<(), Stop> {
        let kind = match self.mode {
            RunMode::Upload => RunKind::Run,
            ref other => {
                self.warn(None, format!("run mode {other:?} is not supported yet"));
                return Err(Stop::Exit(ExitCode::ConfigError));
            }
        };

        // Configuration problems surface before anything connects.
        let selected = self.selected_sources(selection)?;
        let mut sources = Vec::new();
        for config in selected {
            match self.deps.sources.open(&config, self.deps.secrets.as_ref()) {
                Ok(source) => sources.push((config, source)),
                Err(e) => {
                    self.warn(Some(&config.name), e.message);
                    return Err(Stop::Exit(ExitCode::ConfigError));
                }
            }
        }

        self.phase(Phase::Connecting, None);
        let connect = self
            .deps
            .remote
            .connect(&self.config.sftp, self.deps.secrets.as_ref());
        let mut session = tokio::select! {
            _ = self.cancel.cancelled() => return Err(Stop::Exit(ExitCode::Cancelled)),
            connected = connect => connected.map_err(|e| {
                self.warn(None, format!("cannot connect: {e}"));
                Stop::Exit(ExitCode::ConnectFailed)
            })?,
        };

        for (config, source) in sources {
            self.check_cancelled()?;
            self.upload_source(&config, source.as_ref(), session.as_mut(), kind)
                .await?;
        }
        Ok(())
    }

    fn selected_sources(&self, selection: &SourceSelection) -> Result<Vec<SourceConfig>, Stop> {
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
                            Stop::Exit(ExitCode::ConfigError)
                        })
                })
                .collect(),
        }
    }

    async fn upload_source(
        &mut self,
        config: &SourceConfig,
        source: &dyn Source,
        session: &mut dyn RemoteSession,
        kind: RunKind,
    ) -> Result<(), Stop> {
        let name = config.name.as_str();
        self.phase(Phase::Scanning, Some(name));
        let mut files = source.list().await.map_err(|e| {
            self.warn(Some(name), format!("cannot scan the Source: {e}"));
            Stop::Exit(ExitCode::ConfigError)
        })?;
        files.sort_by(|a, b| compare_paths(&a.relative_path, &b.relative_path));
        let bytes: u64 = files.iter().map(|f| f.size).sum();
        self.emit(RunEvent::Scanned {
            source: name.to_owned(),
            files: files.len() as u64,
            bytes,
        });

        let remote_dir = self.config.remote_path_of(config);
        let plans = self.plan(name, &remote_dir, source, &files).await?;
        let plans = self
            .verify_unchanged(session, name, &remote_dir, &files, plans)
            .await?;
        let (count, bytes) = files
            .iter()
            .zip(&plans)
            .filter(|(_, plan)| matches!(plan, Plan::Upload))
            .fold((0, 0), |(n, b), (f, _)| (n + 1, b + f.size));
        self.meter.add_planned(count, bytes);

        self.phase(Phase::Uploading, Some(name));
        let mut known_dirs = HashSet::new();
        let mut nodes = Vec::new();
        let mut failures = Vec::new();
        for (file, plan) in files.iter().zip(plans) {
            self.check_cancelled()?;
            if let Plan::Skip(node) = plan {
                self.totals.skipped += 1;
                self.emit(RunEvent::FileOutcome {
                    source: name.to_owned(),
                    path: file.relative_path.clone(),
                    outcome: FileOutcome::Skipped,
                    reason: Some("unchanged".to_owned()),
                    bytes_sent: None,
                    upload_time: None,
                });
                nodes.push(node);
                continue;
            }
            self.emit(RunEvent::FileOutcome {
                source: name.to_owned(),
                path: file.relative_path.clone(),
                outcome: FileOutcome::Uploading,
                reason: None,
                bytes_sent: None,
                upload_time: None,
            });
            let acked = Arc::new(AckedBytes::new());
            let transfer = self
                .meter
                .begin(name, &file.relative_path, file.size, acked.clone());
            let started = tokio::time::Instant::now();
            let upload = upload_file(
                session,
                source,
                file,
                &remote_dir,
                self.config.sftp.upload_strategy,
                &mut known_dirs,
                &acked,
            );
            let outcome = tokio::select! {
                _ = self.cancel.cancelled() => {
                    self.meter.end(transfer, 0);
                    return Err(Stop::Exit(ExitCode::Cancelled));
                }
                outcome = upload => outcome,
            };
            // The Upload Time excludes Verification and the rename.
            let upload_time = started.elapsed();
            let outcome = match outcome {
                Ok(uploaded) => {
                    let cancel = self.cancel.clone();
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            self.meter.end(transfer, 0);
                            return Err(Stop::Exit(ExitCode::Cancelled));
                        }
                        outcome = self.publish(session, name, file, uploaded) => outcome,
                    }
                }
                Err(reason) => Err(reason),
            };
            match outcome {
                Ok(node) => {
                    self.meter.end(transfer, node.size);
                    self.totals.succeeded += 1;
                    self.emit(RunEvent::FileOutcome {
                        source: name.to_owned(),
                        path: file.relative_path.clone(),
                        outcome: FileOutcome::Succeeded,
                        reason: None,
                        bytes_sent: Some(node.size),
                        upload_time: Some(upload_time),
                    });
                    if let Some(state) = &self.state {
                        state.record_file(
                            &self.file_key(name, &remote_dir, &file.relative_path),
                            &FileState {
                                kind: StoredKind::File,
                                size: node.size,
                                modified: Some(file.modified),
                                sha256: node.sha256.clone(),
                                member_digest: None,
                                direct_upload: node.direct_upload,
                                run_id: self.run_id,
                                uploaded_at: self.deps.clock.now(),
                            },
                        );
                        state.record_run_file(
                            self.run_id,
                            &RunFileRecord {
                                source: name.to_owned(),
                                relative_path: file.relative_path.clone(),
                                outcome: FileOutcome::Succeeded,
                                reason: None,
                                bytes_sent: Some(node.size),
                                upload_time: Some(upload_time),
                            },
                        );
                    }
                    nodes.push(node);
                }
                Err(reason) => {
                    if let Some(state) = &self.state {
                        state.record_run_file(
                            self.run_id,
                            &RunFileRecord {
                                source: name.to_owned(),
                                relative_path: file.relative_path.clone(),
                                outcome: FileOutcome::Failed,
                                reason: Some(reason.clone()),
                                bytes_sent: None,
                                upload_time: None,
                            },
                        );
                    }
                    self.meter.end(transfer, 0);
                    self.totals.failed += 1;
                    self.emit(RunEvent::FileOutcome {
                        source: name.to_owned(),
                        path: file.relative_path.clone(),
                        outcome: FileOutcome::Failed,
                        reason: Some(reason.clone()),
                        bytes_sent: None,
                        upload_time: None,
                    });
                    failures.push(Problem {
                        path: file.relative_path.clone(),
                        reason,
                    });
                }
            }
        }

        self.check_cancelled()?;
        // The Manifest never claims more than the Upload State holds.
        self.flush_state().await;
        self.phase(Phase::Manifest, Some(name));
        self.upload_manifest(
            name,
            &remote_dir,
            kind,
            &failures,
            &nodes,
            session,
            &mut known_dirs,
        )
        .await;
        Ok(())
    }

    fn file_key(&self, source: &str, remote_dir: &str, relative_path: &str) -> FileKey {
        FileKey {
            destination: format!(
                "{}:{}",
                self.config.sftp.host.as_deref().unwrap_or_default(),
                self.config.sftp.port
            ),
            remote_path: remote_dir.to_owned(),
            source: source.to_owned(),
            relative_path: relative_path.to_owned(),
        }
    }

    /// Decides per listed file whether it is already delivered unchanged.
    /// Same size and modified time: skip. Same size, other modified time:
    /// hash it and skip if the content is the same (the new modified time is
    /// recorded). Anything else uploads.
    async fn plan(
        &self,
        name: &str,
        remote_dir: &str,
        source: &dyn Source,
        files: &[SourceFile],
    ) -> Result<Vec<Plan>, Stop> {
        let Some(state) = &self.state else {
            return Ok(files.iter().map(|_| Plan::Upload).collect());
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

        let mut plans = Vec::with_capacity(files.len());
        for file in files {
            self.check_cancelled()?;
            let plan = match known.get(&file.relative_path) {
                Some(stored) if stored.kind == StoredKind::File && stored.size == file.size => {
                    if stored.modified == Some(file.modified) {
                        Plan::Skip(stored_node(file, stored))
                    } else if self.same_content(name, source, file, stored).await {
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
        Ok(plans)
    }

    /// Hashes a Source file and compares it with what was delivered.
    async fn same_content(
        &self,
        name: &str,
        source: &dyn Source,
        file: &SourceFile,
        stored: &FileState,
    ) -> bool {
        self.emit(RunEvent::FileOutcome {
            source: name.to_owned(),
            path: file.relative_path.clone(),
            outcome: FileOutcome::Hashing,
            reason: None,
            bytes_sent: None,
            upload_time: None,
        });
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

    /// Checks the files planned as unchanged against the server
    /// (`upload.verify_remote`). One that no longer matches, or that cannot
    /// be checked on a server that should be readable, is uploaded again.
    async fn verify_unchanged(
        &mut self,
        session: &mut dyn RemoteSession,
        name: &str,
        remote_dir: &str,
        files: &[SourceFile],
        mut plans: Vec<Plan>,
    ) -> Result<Vec<Plan>, Stop> {
        let level = self.config.upload.verify_remote;
        for (file, plan) in files.iter().zip(plans.iter_mut()) {
            let Plan::Skip(node) = plan else { continue };
            let (verify, warning) = self.access.should_verify(level);
            if let Some(warning) = warning {
                self.warn(None, warning);
            }
            if !verify {
                break;
            }
            self.check_cancelled()?;
            self.emit(RunEvent::FileOutcome {
                source: name.to_owned(),
                path: file.relative_path.clone(),
                outcome: FileOutcome::Verifying,
                reason: None,
                bytes_sent: None,
                upload_time: None,
            });
            let verifier = Verifier {
                level,
                command: &self.config.upload.verify_command,
                timeout: Duration::from_secs(self.config.upload.verify_timeout_seconds),
            };
            let target = join_remote(remote_dir, &file.relative_path);
            let upload_again = match verifier
                .verify(session, &target, node.size, &node.sha256)
                .await
            {
                Verdict::Verified => false,
                Verdict::Mismatch(how) => {
                    self.warn(
                        Some(name),
                        format!("{}: uploading again: {how}", file.relative_path),
                    );
                    true
                }
                Verdict::CannotVerify(error) => match self.access.unverifiable(&error) {
                    Unverifiable::Accept(warning) => {
                        if let Some(warning) = warning {
                            self.warn(None, warning);
                        }
                        false
                    }
                    Unverifiable::Fail(reason) => {
                        self.warn(
                            Some(name),
                            format!("{}: uploading again: {reason}", file.relative_path),
                        );
                        true
                    }
                },
            };
            if upload_again {
                *plan = Plan::Upload;
            }
        }
        Ok(plans)
    }

    /// Verifies a written file (`upload.verify_after_upload`), then renames
    /// it to its final name. Returns its Manifest node, or why it failed.
    async fn publish(
        &mut self,
        session: &mut dyn RemoteSession,
        name: &str,
        file: &SourceFile,
        uploaded: Uploaded,
    ) -> Result<ManifestNode, String> {
        let Uploaded {
            node,
            written,
            target,
        } = uploaded;
        let level = self.config.upload.verify_after_upload;
        let (verify, warning) = self.access.should_verify(level);
        if let Some(warning) = warning {
            self.warn(None, warning);
        }
        if verify {
            self.emit(RunEvent::FileOutcome {
                source: name.to_owned(),
                path: file.relative_path.clone(),
                outcome: FileOutcome::Verifying,
                reason: None,
                bytes_sent: None,
                upload_time: None,
            });
            let verifier = Verifier {
                level,
                command: &self.config.upload.verify_command,
                timeout: Duration::from_secs(self.config.upload.verify_timeout_seconds),
            };
            match verifier
                .verify(session, &written, node.size, &node.sha256)
                .await
            {
                Verdict::Verified => {}
                Verdict::Mismatch(how) => {
                    if written != target {
                        // Best effort: a write-only account cannot delete.
                        let _ = session.delete(&written).await;
                    }
                    return Err(format!("verification failed: {how}"));
                }
                Verdict::CannotVerify(error) => match self.access.unverifiable(&error) {
                    Unverifiable::Accept(warning) => {
                        if let Some(warning) = warning {
                            self.warn(None, warning);
                        }
                    }
                    Unverifiable::Fail(reason) => return Err(reason),
                },
            }
        }
        if written != target {
            session
                .rename(&written, &target, true)
                .await
                .map_err(|e| format!("upload failed: {e}"))?;
        }
        Ok(node)
    }

    #[allow(clippy::too_many_arguments)]
    async fn upload_manifest(
        &mut self,
        source: &str,
        remote_dir: &str,
        kind: RunKind,
        failures: &[Problem],
        nodes: &[ManifestNode],
        session: &mut dyn RemoteSession,
        known_dirs: &mut HashSet<String>,
    ) {
        let json_name = self.config.manifest.json_name.clone();
        let tool_file = |outcome, reason| RunEvent::ToolFile {
            source: source.to_owned(),
            name: json_name.clone(),
            outcome,
            reason,
        };
        self.emit(tool_file(FileOutcome::Uploading, None));
        let header = ManifestHeader {
            source: source.to_owned(),
            complete: failures.is_empty(),
            run_id: self.run_id,
            started_at: self.started_at,
            completed_at: self.deps.clock.now(),
            mode: kind,
            tool_version: sftpuploader_core::TOOL_VERSION.to_owned(),
            machine_name: gethostname::gethostname().to_string_lossy().into_owned(),
            supersedes: Vec::new(),
        };
        let mut json = Vec::new();
        write_manifest(&mut json, &header, failures, &[], || nodes.iter())
            .expect("writing to memory cannot fail");

        let target = join_remote(remote_dir, &json_name);
        let acked = AckedBytes::new();
        let result = async {
            ensure_dir(session, known_dirs, remote_dir).await?;
            put(
                session,
                &target,
                &mut json.as_slice(),
                self.config.sftp.upload_strategy,
                &acked,
            )
            .await
        }
        .await;
        match result {
            Ok(()) => self.emit(tool_file(FileOutcome::Succeeded, None)),
            Err(e) => {
                self.tool_file_failed = true;
                self.emit(tool_file(FileOutcome::Failed, Some(e.message)));
            }
        }
    }
}

/// Creates `dir` on the server once per Run.
async fn ensure_dir(
    session: &mut dyn RemoteSession,
    known: &mut HashSet<String>,
    dir: &str,
) -> Result<(), RemoteError> {
    if !known.contains(dir) {
        session.ensure_dir(dir).await?;
        known.insert(dir.to_owned());
    }
    Ok(())
}

/// Writes one object with the configured strategy.
async fn put(
    session: &mut dyn RemoteSession,
    target: &str,
    content: &mut (dyn tokio::io::AsyncRead + Send + Unpin),
    strategy: UploadStrategy,
    acked: &AckedBytes,
) -> Result<(), RemoteError> {
    match strategy {
        UploadStrategy::Direct => session.upload(target, content, acked).await,
        UploadStrategy::PartThenRename => {
            let part = format!("{target}.part");
            session.upload(&part, content, acked).await?;
            session.rename(&part, target, true).await
        }
    }
}

/// A Source file written to the server but not yet published under its
/// final name (with `part_then_rename`).
struct Uploaded {
    node: ManifestNode,
    /// Where the bytes are: `<target>.part`, or the target itself.
    written: String,
    target: String,
}

/// Uploads one Source file as-is (to its `.part` name with
/// `part_then_rename`), hashing it in the same pass. Returns what was
/// written, or the reason it failed.
async fn upload_file(
    session: &mut dyn RemoteSession,
    source: &dyn Source,
    file: &SourceFile,
    remote_dir: &str,
    strategy: UploadStrategy,
    known_dirs: &mut HashSet<String>,
    acked: &AckedBytes,
) -> Result<Uploaded, String> {
    let target = join_remote(remote_dir, &file.relative_path);
    let parent = match target.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(i) => target[..i].to_owned(),
    };
    ensure_dir(session, known_dirs, &parent)
        .await
        .map_err(|e| format!("cannot create {parent}: {e}"))?;
    let reader = source
        .open_read(&file.relative_path)
        .await
        .map_err(|e| format!("cannot read: {e}"))?;
    let mut hashing = HashingReader::new(reader);
    let written = match strategy {
        UploadStrategy::Direct => target.clone(),
        UploadStrategy::PartThenRename => format!("{target}.part"),
    };
    session
        .upload(&written, &mut hashing, acked)
        .await
        .map_err(|e| format!("upload failed: {e}"))?;
    let (size, sha256) = hashing.finish();
    let mut node = ManifestNode::file(file.relative_path.clone(), size, sha256);
    node.direct_upload = strategy == UploadStrategy::Direct;
    Ok(Uploaded {
        node,
        written,
        target,
    })
}

/// The Manifest node of a file skipped as already delivered.
fn stored_node(file: &SourceFile, stored: &FileState) -> ManifestNode {
    let mut node = ManifestNode::file(
        file.relative_path.clone(),
        stored.size,
        stored.sha256.clone(),
    );
    node.direct_upload = stored.direct_upload;
    node
}

/// The account starting the Run, for the Run History.
fn account_name() -> String {
    ["USER", "USERNAME", "LOGNAME"]
        .iter()
        .find_map(|var| std::env::var(var).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "unknown".to_owned())
}
