//! The Run itself: connect, scan, upload as-is, write the Manifest.
//!
//! Deliberately simple for now: one session, files one at a time, the
//! packaging rules with groups and run units. Later tickets add the rest
//! behind the same `RunHandle` contract. Uploaded files are verified before
//! the rename when `upload.verify_after_upload` asks for it (see
//! [`crate::verify`]).
//!
//! With an Upload State ([`StateStore`]) a Run records itself in the Run
//! History, prunes old history, skips files already delivered unchanged and
//! records what it delivers. Without one every file is uploaded.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use sftpuploader_core::archive::{NameContext, Plan as ArchivePlan, PlanFile, PlannedArchive};
use sftpuploader_core::config::{Config, KeyExchange, SourceConfig, UploadStrategy, join_remote};
use sftpuploader_core::manifest::{
    EncoderInfo, ManifestHeader, ManifestNode, NodeKind, Packaging, Problem, ProfileInfo, RunKind,
    compare_paths, write_manifest,
};
use sftpuploader_core::mask::Masker;
use sftpuploader_core::packaging::Packager;
use sftpuploader_core::plan_summary::{PlanSummary, SourcePlan, file_report};
use sftpuploader_core::profile::{CompressPatterns, MaskPattern, ProfileStore};
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_core::zip::DEFLATE_ENCODER;
use time::OffsetDateTime;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;
use tokio_util::io::SyncIoBridge;
use tokio_util::sync::CancellationToken;

use crate::archives::{self, BuiltArchive, Staging};
use crate::data_dir::{STAGING_DIR, account_name};
use crate::hashing::HashingReader;
use crate::host_key::{HostKeyDecider, HostKeyDecision, HostKeyQuestion};
use crate::meter::Meter;
use crate::remote::RemoteErrorKind;
use crate::remote::{AckedBytes, RemoteError, RemoteSession, is_post_quantum_kex};
use crate::run::{
    EngineDeps, HistoryError, Phase, ProgressSnapshot, RunEvent, RunId, RunMode, RunRequest,
    RunResult, SourceSelection, Totals, failed_files_of,
};
use crate::source::{Source, SourceFile};
use crate::state::{
    FileKey, FileState, InFlight, RunFileRecord, RunRecord, RunStatus, StateError, StateStore,
    StoredKind, archive_member_digest,
};
use crate::verify::{AccessPolicy, Unverifiable, Verdict, Verifier};

pub(crate) struct RunContext {
    pub run_id: RunId,
    pub started_at: OffsetDateTime,
    pub events: mpsc::UnboundedSender<RunEvent>,
    pub progress: watch::Sender<ProgressSnapshot>,
    pub cancel: CancellationToken,
    pub state: Option<StateStore>,
    pub profiles: Option<ProfileStore>,
    pub host_keys: Option<Arc<dyn HostKeyDecider>>,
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
    /// In-flight files of ended Runs, to clean up once connected.
    leftovers: Vec<(RunId, InFlight)>,
    /// The heartbeat and cancel-request poll, while the Run lasts.
    watch: Option<tokio::task::JoinHandle<()>>,
    /// The compiled packaging rules of each selected Source, by name.
    packagers: HashMap<String, Packager>,
    profiles: Option<ProfileStore>,
    /// The profile and compress patterns of each selected Source, by name.
    packaging: HashMap<String, SourcePackaging>,
    /// What a Retry repeats; `None` for other modes.
    retry: Option<Retry>,
    /// Asks about an unpinned host key (interactive surfaces).
    host_keys: Option<Arc<dyn HostKeyDecider>>,
}

/// What a Source's Packaging Profile adds beyond its rules.
#[derive(Default)]
struct SourcePackaging {
    profile: Option<ProfileInfo>,
    compress: CompressPatterns,
    /// The profile's `mask_patterns` (Plan Summary Shapes).
    masks: Vec<MaskPattern>,
    /// The profile's `large_file_warn_mib`, overriding the config's.
    large_file_warn_mib: Option<u64>,
}

/// The past Run a Retry repeats.
struct Retry {
    of: RunId,
    /// Its start: names Archives (`{date}`) as that Run did.
    started_at: OffsetDateTime,
    /// Its failed paths (files and Archives), by Source.
    failed: HashMap<String, HashSet<String>>,
}

/// Why a file in a Retry's Manifest is not on the server in its newest
/// version: it changed, but did not fail in the Run being retried.
const NOT_RETRIED: &str = "changed, but not part of this retry";

/// What the plan decided for one listed file.
enum Plan {
    /// Already delivered unchanged; its Manifest node comes from the state.
    Skip(ManifestNode),
    Upload,
}

pub(crate) async fn run(deps: EngineDeps, request: RunRequest, ctx: RunContext) -> RunResult {
    let meter = Meter::start(ctx.progress);
    let access = AccessPolicy::new(request.config.sftp.remote_access);
    // A Dry Run records nothing: no Run History, no Upload State.
    let state = match request.mode {
        RunMode::DryRun => None,
        _ => ctx.state,
    };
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
        state,
        access,
        leftovers: Vec::new(),
        watch: None,
        packagers: HashMap::new(),
        profiles: ctx.profiles,
        packaging: HashMap::new(),
        retry: None,
        host_keys: ctx.host_keys,
    };
    run.emit(RunEvent::Started {
        run_id: run.run_id,
        mode: request.mode,
        at: run.started_at,
    });
    run.begin_history().await;
    run.start_watch();

    let exit_code = match run.execute(&request.sources).await {
        Ok(()) if run.totals.failed > 0 || run.tool_file_failed => ExitCode::SomeFailed,
        Ok(()) => ExitCode::Ok,
        Err(Stop::Exit(code)) => code,
    };

    if let Some(watch) = run.watch.take() {
        watch.abort();
    }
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

    /// Records the session's key exchange and, under `key_exchange =
    /// "prefer"`, warns when it is classical.
    fn report_key_exchange(&self, session: &dyn RemoteSession) {
        let Some(algorithm) = session.key_exchange() else {
            return;
        };
        let post_quantum = is_post_quantum_kex(&algorithm);
        if !post_quantum && self.config.sftp.key_exchange == KeyExchange::Prefer {
            self.warn(
                None,
                format!(
                    "the session uses the classical key exchange {algorithm}: the server \
                     offers no hybrid post-quantum key exchange, so recorded traffic could \
                     be decrypted later"
                ),
            );
        }
        self.emit(RunEvent::KexNegotiated {
            algorithm,
            post_quantum,
        });
    }

    fn phase(&self, phase: Phase, source: Option<&str>) {
        self.meter.phase(phase, source);
        self.emit(RunEvent::Phase {
            source: source.map(str::to_owned),
            phase,
        });
    }

    /// Prunes Run History past its retention, recovers Abandoned Runs, then
    /// records this Run. Surfaces hold the run lock while a Run lasts, so no
    /// other Run of this Data Directory is alive.
    async fn begin_history(&mut self) {
        let Some(state) = self.state.clone() else {
            return;
        };
        let cutoff = self.started_at - state.history_retention();
        if let Err(e) = state.prune_history(cutoff).await {
            self.warn(None, format!("cannot prune the Run History: {e}"));
        }
        self.recover(&state).await;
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

    /// Marks Runs with a stale heartbeat Abandoned and removes their Staging
    /// Areas; their leftover partial files are removed once connected.
    async fn recover(&mut self, state: &StateStore) {
        let stale_after = Duration::from_secs(self.config.state.stale_after_seconds.max(1));
        let recovery = match state
            .recover_abandoned(self.started_at, stale_after, self.run_id)
            .await
        {
            Ok(recovery) => recovery,
            Err(e) => {
                self.warn(None, format!("cannot recover abandoned Runs: {e}"));
                return;
            }
        };
        for run_id in &recovery.abandoned {
            self.warn(
                None,
                format!(
                    "Run {run_id} stopped without finishing; marked Abandoned, its \
                     unfinished files will be uploaded again"
                ),
            );
            if let Some(base) = self.staging_base() {
                let staging = base.join(run_id.to_string());
                match std::fs::remove_dir_all(&staging) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => self.warn(
                        None,
                        format!("cannot remove the Staging Area {}: {e}", staging.display()),
                    ),
                }
            }
        }
        self.leftovers = recovery.leftovers;
    }

    /// Keeps the heartbeat fresh and polls for a cancel request from another
    /// process (`state.heartbeat_seconds`, `state.cancel_poll_seconds`).
    fn start_watch(&mut self) {
        let Some(state) = self.state.clone() else {
            return;
        };
        let beat_every = Duration::from_secs(self.config.state.heartbeat_seconds.max(1));
        let poll_every = Duration::from_secs(self.config.state.cancel_poll_seconds.max(1));
        let (run_id, clock, cancel, events) = (
            self.run_id,
            self.deps.clock.clone(),
            self.cancel.clone(),
            self.events.clone(),
        );
        self.watch = Some(tokio::spawn(async move {
            let now = tokio::time::Instant::now();
            let mut beat = tokio::time::interval_at(now + beat_every, beat_every);
            let mut poll = tokio::time::interval_at(now + poll_every, poll_every);
            beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
            poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = beat.tick() => state.record_heartbeat(run_id, clock.now()),
                    _ = poll.tick() => {
                        let reader = state.clone();
                        let asked = tokio::task::spawn_blocking(move || {
                            reader.cancel_requested(run_id)
                        })
                        .await;
                        if let Ok(Ok(true)) = asked {
                            let _ = events.send(RunEvent::Warning {
                                source: None,
                                message: "cancel requested by another process".to_owned(),
                            });
                            cancel.cancel();
                            return;
                        }
                    }
                }
            }
        }));
    }

    /// Removes the partial files ended Runs left on this Destination. Best
    /// effort: a write-only account may be unable to delete them.
    async fn clean_leftovers(&mut self, session: &mut dyn RemoteSession) {
        let destination = self.destination();
        for (run_id, file) in std::mem::take(&mut self.leftovers) {
            let Some(partial) = file
                .partial_path
                .filter(|_| file.destination == destination)
            else {
                continue;
            };
            match session.delete(&partial).await {
                Ok(()) => {}
                Err(e) if e.kind == RemoteErrorKind::NotFound => {}
                Err(e) => self.warn(
                    Some(&file.source),
                    format!("cannot remove the partial file {partial} left by Run {run_id}: {e}"),
                ),
            }
        }
    }

    /// Where Staging Areas go: `archive.staging_path`, else the Data
    /// Directory's `staging` folder; `None` (a temporary folder) without an
    /// Upload State.
    fn staging_base(&self) -> Option<PathBuf> {
        self.config.archive.staging_path.clone().or_else(|| {
            let state = self.state.as_ref()?;
            Some(state.path().parent()?.join(STAGING_DIR))
        })
    }

    fn destination(&self) -> String {
        format!(
            "{}:{}",
            self.config.sftp.host.as_deref().unwrap_or_default(),
            self.config.sftp.port
        )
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
            RunMode::DryRun => return self.dry_run(selection).await,
            RunMode::Retry { retry_of } => {
                self.retry = Some(self.load_retry(retry_of).await?);
                RunKind::Retry
            }
            ref other => {
                self.warn(None, format!("run mode {other:?} is not supported yet"));
                return Err(Stop::Exit(ExitCode::ConfigError));
            }
        };

        // Configuration problems surface before anything connects.
        let selected = self.selected_sources(selection)?;
        let mut selected = self.retried_sources(selection, selected)?;
        self.prepare_packaging(&mut selected)?;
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
        let mut session = self.connect().await?;
        self.report_key_exchange(session.as_ref());
        self.clean_leftovers(session.as_mut()).await;

        for (config, source) in sources {
            self.check_cancelled()?;
            self.upload_source(&config, source.as_ref(), session.as_mut(), kind)
                .await?;
        }
        Ok(())
    }

    /// Opens the session. An unpinned host key goes to the decider, if
    /// any: accepted, the Run connects again with it pinned.
    async fn connect(&mut self) -> Result<Box<dyn RemoteSession>, Stop> {
        let error = match self.try_connect().await? {
            Ok(session) => return Ok(session),
            Err(e) => e,
        };
        let (Some(decider), Some(key)) = (self.host_keys.clone(), error.host_key.clone()) else {
            return Err(self.connect_failed(&error));
        };
        if error.kind != RemoteErrorKind::UnknownHostKey {
            return Err(self.connect_failed(&error));
        }
        let question = HostKeyQuestion {
            run_id: self.run_id,
            host: self.config.sftp.host.clone().unwrap_or_default(),
            port: self.config.sftp.port,
            sha256: key.sha256,
            md5: key.md5,
        };
        self.emit(RunEvent::HostKeyPrompt {
            host: question.host.clone(),
            port: question.port,
            sha256: question.sha256.clone(),
            md5: question.md5.clone(),
        });
        let decision = tokio::select! {
            _ = self.cancel.cancelled() => return Err(Stop::Exit(ExitCode::Cancelled)),
            decision = decider.decide(&question) => decision,
        };
        let accepted = decision == HostKeyDecision::Accept;
        self.emit(RunEvent::HostKeyDecided { accepted });
        if !accepted {
            self.warn(
                None,
                format!(
                    "cannot connect: the host key {} of {} was rejected",
                    question.sha256, question.host
                ),
            );
            return Err(Stop::Exit(ExitCode::ConnectFailed));
        }
        self.config.sftp.host_key_fingerprint = Some(question.sha256);
        match self.try_connect().await? {
            Ok(session) => Ok(session),
            Err(e) => Err(self.connect_failed(&e)),
        }
    }

    /// One connection attempt; `Err` only when the Run was cancelled.
    async fn try_connect(&self) -> Result<Result<Box<dyn RemoteSession>, RemoteError>, Stop> {
        let connect = self
            .deps
            .remote
            .connect(&self.config.sftp, self.deps.secrets.as_ref());
        tokio::select! {
            _ = self.cancel.cancelled() => Err(Stop::Exit(ExitCode::Cancelled)),
            connected = connect => Ok(connected),
        }
    }

    fn connect_failed(&self, error: &RemoteError) -> Stop {
        self.warn(None, format!("cannot connect: {error}"));
        Stop::Exit(ExitCode::ConnectFailed)
    }

    /// Loads each Source's Packaging Profile (merging it into the Source)
    /// and compiles its rules. Problems surface before anything connects.
    fn prepare_packaging(&mut self, selected: &mut [SourceConfig]) -> Result<(), Stop> {
        for config in selected.iter_mut() {
            let source_name = config.name.clone();
            let fail = |run: &Self, message: String| {
                run.warn(Some(&source_name), message);
                Stop::Exit(ExitCode::ConfigError)
            };
            let mut packaging = SourcePackaging::default();
            if let Some(name) = config.profile.clone() {
                let loaded = match &self.profiles {
                    Some(store) => store.load(&name).map_err(|e| fail(self, e.to_string()))?,
                    None => {
                        return Err(fail(
                            self,
                            format!("packaging profile {name:?}: no profile folder is known"),
                        ));
                    }
                };
                packaging.compress = CompressPatterns::compile(&loaded.profile.compress_patterns)
                    .map_err(|e| fail(self, e.to_string()))?;
                packaging.profile = Some(loaded.info());
                packaging.masks = loaded.profile.mask_patterns.clone();
                packaging.large_file_warn_mib = loaded.profile.large_file_warn_mib;
                *config = loaded.profile.apply_to(config);
            }
            let packager =
                Packager::compile(&self.config, config).map_err(|e| fail(self, e.to_string()))?;
            self.packagers.insert(config.name.clone(), packager);
            self.packaging.insert(config.name.clone(), packaging);
        }
        Ok(())
    }

    /// The Dry Run: scans and plans every selected Source, offline. Emits
    /// one per-file Report per Source and the Plan Summary at the end.
    async fn dry_run(&mut self, selection: &SourceSelection) -> Result<(), Stop> {
        let mut selected = self.selected_sources(selection)?;
        self.prepare_packaging(&mut selected)?;
        let mut maskers = Vec::new();
        for config in &selected {
            let masks = &self.packaging[&config.name].masks;
            let masker = Masker::for_source(config, masks).map_err(|e| {
                self.warn(Some(&config.name), e.to_string());
                Stop::Exit(ExitCode::ConfigError)
            })?;
            maskers.push(masker);
        }
        let mut summary = PlanSummary::new(self.started_at);
        for (config, masker) in selected.into_iter().zip(maskers) {
            self.check_cancelled()?;
            let name = config.name.clone();
            let source = self
                .deps
                .sources
                .open(&config, self.deps.secrets.as_ref())
                .map_err(|e| {
                    self.warn(Some(&name), e.message);
                    Stop::Exit(ExitCode::ConfigError)
                })?;
            self.phase(Phase::Scanning, Some(&name));
            let mut files = tokio::select! {
                _ = self.cancel.cancelled() => return Err(Stop::Exit(ExitCode::Cancelled)),
                listed = source.list() => listed.map_err(|e| {
                    self.warn(Some(&name), format!("cannot scan the Source: {e}"));
                    Stop::Exit(ExitCode::ConfigError)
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
            let plan_files: Vec<PlanFile> = files
                .iter()
                .map(|f| PlanFile {
                    path: f.relative_path.clone(),
                    size: f.size,
                })
                .collect();
            summary.add_source(&SourcePlan {
                source: &name,
                policy: config.packaging_policy,
                profile: self.packaging[&name].profile.as_ref(),
                files: &plan_files,
                plan: &plan,
                masker: &masker,
                large_file_warn_mib: self.packaging[&name]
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

    /// Reads the failed files of the Run a Retry repeats. No Upload State, an
    /// unknown Run or one without failures is a configuration error.
    async fn load_retry(&self, retry_of: RunId) -> Result<Retry, Stop> {
        let loaded = match self.state.clone() {
            None => Err(HistoryError::NoState),
            Some(state) => tokio::task::spawn_blocking(move || failed_files_of(&state, retry_of))
                .await
                .unwrap_or_else(|e| Err(StateError::Database(e.to_string()).into())),
        };
        let (run, files) = loaded.map_err(|e| {
            self.warn(None, e.to_string());
            Stop::Exit(ExitCode::ConfigError)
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
    fn retried_sources(
        &self,
        selection: &SourceSelection,
        selected: Vec<SourceConfig>,
    ) -> Result<Vec<SourceConfig>, Stop> {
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
            return Err(Stop::Exit(ExitCode::ConfigError));
        }
        Ok(retried)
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
        let packaging = self.archive_plan(name, &files);
        // In a Retry, the failed paths of this Source; every other item is
        // left as it is, silently (no events, not counted).
        let retried: Option<HashSet<String>> = self
            .retry
            .as_ref()
            .map(|r| r.failed.get(name).cloned().unwrap_or_default());
        let wanted = |path: &str| retried.as_ref().is_none_or(|set| set.contains(path));
        if retried.is_none() {
            for &index in &packaging.ignored {
                self.emit(RunEvent::FileOutcome {
                    source: name.to_owned(),
                    path: files[index].relative_path.clone(),
                    outcome: FileOutcome::Ignored,
                    reason: Some("ignore rule".to_owned()),
                    bytes_sent: None,
                    upload_time: None,
                });
            }
        }
        let held = self.too_recent(config, &files, &packaging);
        let loose: Vec<SourceFile> = packaging
            .as_is
            .iter()
            .filter(|&&i| !held.files.contains(&i))
            .map(|&i| files[i].clone())
            .collect();
        let (plans, known) = self
            .plan(name, &remote_dir, source, &loose, &wanted)
            .await?;
        let mut nodes = Vec::new();
        let deferred = self.defer(name, &files, &packaging, &held, &known, &mut nodes, &wanted);
        let plans = self
            .verify_unchanged(session, name, &remote_dir, &loose, plans, &wanted)
            .await?;
        let mut items: Vec<Item> = loose
            .iter()
            .zip(plans)
            .map(|(file, plan)| Item::File(file, plan))
            .chain(
                packaging
                    .archives
                    .iter()
                    .enumerate()
                    .filter(|(n, _)| !held.archives.contains(n))
                    .map(|(_, archive)| Item::Archive(archive)),
            )
            .collect();
        items.sort_by(|a, b| compare_paths(a.path(), b.path()));
        if let (Some(set), Some(retry)) = (&retried, &self.retry) {
            let present: HashSet<&str> = files
                .iter()
                .map(|f| f.relative_path.as_str())
                .chain(packaging.archives.iter().map(|a| a.path.as_str()))
                .collect();
            let mut gone: Vec<&String> = set
                .iter()
                .filter(|p| !present.contains(p.as_str()))
                .collect();
            gone.sort_by(|a, b| compare_paths(a, b));
            for path in gone {
                self.warn(
                    Some(name),
                    format!(
                        "{path} failed in Run {} and is no longer in the Source; not retried",
                        retry.of
                    ),
                );
            }
        }
        // Archive sizes are known only once built; members' sizes stand in.
        let (count, bytes) = items.iter().fold((0, 0), |(n, b), item| match item {
            _ if !wanted(item.path()) => (n, b),
            Item::File(_, Plan::Skip(_)) => (n, b),
            Item::File(file, Plan::Upload) => (n + 1, b + file.size),
            Item::Archive(archive) => (
                n + 1,
                b + archive
                    .members
                    .iter()
                    .map(|m| files[m.index].size)
                    .sum::<u64>(),
            ),
        });
        self.meter.add_planned(count, bytes);

        self.phase(Phase::Uploading, Some(name));
        let mut known_dirs = HashSet::new();
        let mut failures = Vec::new();
        let mut staging: Option<Staging> = None;
        for item in items {
            self.check_cancelled()?;
            let path = item.path().to_owned();
            let quiet = !wanted(&path);
            let (built, size) = match &item {
                Item::File(_, Plan::Skip(node)) if quiet => {
                    nodes.push(node.clone());
                    continue;
                }
                Item::File(_, Plan::Skip(node)) => {
                    self.skip(name, &path, node.clone(), &mut nodes);
                    continue;
                }
                Item::File(_, Plan::Upload) if quiet => {
                    failures.extend(item_problems(&item, &files, NOT_RETRIED.to_owned()));
                    continue;
                }
                Item::File(file, Plan::Upload) => (None, file.size),
                Item::Archive(archive) => {
                    let built = match self
                        .build_archive(name, source, &files, archive, &mut staging, quiet)
                        .await?
                    {
                        Ok(built) => built,
                        Err(_) if quiet => {
                            failures.extend(item_problems(&item, &files, NOT_RETRIED.to_owned()));
                            continue;
                        }
                        Err(reason) => {
                            self.fail_item(name, &path, reason, &item, &files, &mut failures);
                            continue;
                        }
                    };
                    let digest = member_digest(&built);
                    if let Some(stored) = known.get(&archive.path)
                        && stored.kind == StoredKind::Archive
                        && stored.member_digest.as_deref() == Some(digest.as_str())
                        && stored.sha256.eq_ignore_ascii_case(&built.sha256)
                    {
                        let mut node = archive_node(archive, built);
                        node.direct_upload = stored.direct_upload;
                        if quiet {
                            nodes.push(node);
                        } else {
                            self.skip(name, &path, node, &mut nodes);
                        }
                        continue;
                    }
                    if quiet {
                        failures.extend(item_problems(&item, &files, NOT_RETRIED.to_owned()));
                        continue;
                    }
                    let size = built.size;
                    (Some(built), size)
                }
            };
            self.emit(RunEvent::FileOutcome {
                source: name.to_owned(),
                path: path.clone(),
                outcome: FileOutcome::Uploading,
                reason: None,
                bytes_sent: None,
                upload_time: None,
            });
            if let Some(state) = &self.state {
                let target = join_remote(&remote_dir, &path);
                state.record_in_flight(
                    self.run_id,
                    &InFlight {
                        destination: self.destination(),
                        source: name.to_owned(),
                        relative_path: path.clone(),
                        partial_path: (self.config.sftp.upload_strategy
                            == UploadStrategy::PartThenRename)
                            .then(|| format!("{target}.part")),
                    },
                );
            }
            let acked = Arc::new(AckedBytes::new());
            let transfer = self.meter.begin(name, &path, size, acked.clone());
            let started = tokio::time::Instant::now();
            let strategy = self.config.sftp.upload_strategy;
            let upload = async {
                match (&item, built) {
                    (Item::Archive(archive), Some(built)) => {
                        upload_archive(
                            session,
                            archive,
                            built,
                            &remote_dir,
                            strategy,
                            &mut known_dirs,
                            &acked,
                        )
                        .await
                    }
                    (Item::File(file, _), _) => {
                        upload_file(
                            session,
                            source,
                            file,
                            &remote_dir,
                            strategy,
                            &mut known_dirs,
                            &acked,
                        )
                        .await
                    }
                    (Item::Archive(_), None) => unreachable!("an Archive is built first"),
                }
            };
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
                        outcome = self.publish(session, name, &path, uploaded) => outcome,
                    }
                }
                Err(reason) => Err(reason),
            };
            match outcome {
                Ok((node, digest)) => {
                    self.meter.end(transfer, node.size);
                    self.totals.succeeded += 1;
                    self.emit(RunEvent::FileOutcome {
                        source: name.to_owned(),
                        path: path.clone(),
                        outcome: FileOutcome::Succeeded,
                        reason: None,
                        bytes_sent: Some(node.size),
                        upload_time: Some(upload_time),
                    });
                    if let Some(state) = &self.state {
                        state.clear_in_flight(self.run_id, name, &path);
                        let (kind, modified) = match &item {
                            Item::File(file, _) => (StoredKind::File, Some(file.modified)),
                            Item::Archive(_) => (StoredKind::Archive, None),
                        };
                        state.record_file(
                            &self.file_key(name, &remote_dir, &path),
                            &FileState {
                                kind,
                                size: node.size,
                                modified,
                                sha256: node.sha256.clone(),
                                member_digest: digest,
                                direct_upload: node.direct_upload,
                                run_id: self.run_id,
                                uploaded_at: self.deps.clock.now(),
                            },
                        );
                        state.record_run_file(
                            self.run_id,
                            &RunFileRecord {
                                source: name.to_owned(),
                                relative_path: path.clone(),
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
                    self.meter.end(transfer, 0);
                    self.fail_item(name, &path, reason, &item, &files, &mut failures);
                }
            }
        }
        drop(staging);
        failures.sort_by(|a: &Problem, b: &Problem| compare_paths(&a.path, &b.path));
        nodes.sort_by(|a, b| compare_paths(&a.path, &b.path));

        self.check_cancelled()?;
        // The Manifest never claims more than the Upload State holds.
        self.flush_state().await;
        self.phase(Phase::Manifest, Some(name));
        let content = ManifestContent {
            failures,
            deferred,
            nodes,
        };
        self.upload_manifest(config, &remote_dir, kind, content, session, &mut known_dirs)
            .await;
        Ok(())
    }

    fn file_key(&self, source: &str, remote_dir: &str, relative_path: &str) -> FileKey {
        FileKey {
            destination: self.destination(),
            remote_path: remote_dir.to_owned(),
            source: source.to_owned(),
            relative_path: relative_path.to_owned(),
        }
    }

    /// Decides per listed file whether it is already delivered unchanged.
    /// Same size and modified time: skip. Same size, other modified time:
    /// hash it and skip if the content is the same (the new modified time is
    /// recorded). Anything else uploads. Files not `wanted` (by a Retry) are
    /// hashed without events.
    async fn plan(
        &self,
        name: &str,
        remote_dir: &str,
        source: &dyn Source,
        files: &[SourceFile],
        wanted: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<(Vec<Plan>, HashMap<String, FileState>), Stop> {
        let Some(state) = &self.state else {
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

        let mut plans = Vec::with_capacity(files.len());
        for file in files {
            self.check_cancelled()?;
            let plan = match known.get(&file.relative_path) {
                Some(stored) if stored.kind == StoredKind::File && stored.size == file.size => {
                    if stored.modified == Some(file.modified) {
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

    /// Decides what Too Recent holds back: an as-is file modified less than
    /// `scan.min_file_age_seconds` before the Run started, or at or after
    /// `scan.modified_before`; an Archive with such a member, as a whole; and
    /// a run-level Archive while any file of its Run Unit is Too Recent.
    fn too_recent(&self, config: &SourceConfig, files: &[SourceFile], plan: &ArchivePlan) -> Held {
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
        let settled_after = self.started_at - Duration::from_secs(min_age);
        let recent = |i: usize| {
            let modified = files[i].modified;
            (min_age > 0 && modified > settled_after) || cutoff.is_some_and(|c| modified >= c)
        };
        let packed = plan
            .archives
            .iter()
            .flat_map(|a| a.members.iter().map(|m| m.index));
        let packager = &self.packagers[&config.name];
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
    fn defer(
        &mut self,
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
            self.totals.skipped += 1;
            self.emit(RunEvent::FileOutcome {
                source: source.to_owned(),
                path: path.to_owned(),
                outcome: FileOutcome::Skipped,
                reason: Some(REASON.to_owned()),
                bytes_sent: None,
                upload_time: None,
            });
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

    /// Plans the Source's files with the legacy `archive.rules`.
    fn archive_plan(&self, source: &str, files: &[SourceFile]) -> ArchivePlan {
        let plan_files: Vec<PlanFile> = files
            .iter()
            .map(|f| PlanFile {
                path: f.relative_path.clone(),
                size: f.size,
            })
            .collect();
        // A Retry names Archives as the Run it repeats did.
        let started_at = self
            .retry
            .as_ref()
            .map_or(self.started_at, |r| r.started_at);
        let names = NameContext {
            source: source.to_owned(),
            date: started_at.to_offset(time::UtcOffset::UTC).date(),
        };
        self.packagers[source].plan(&plan_files, &names)
    }

    /// Records a file or Archive already delivered unchanged.
    fn skip(
        &mut self,
        source: &str,
        path: &str,
        node: ManifestNode,
        nodes: &mut Vec<ManifestNode>,
    ) {
        self.totals.skipped += 1;
        self.emit(RunEvent::FileOutcome {
            source: source.to_owned(),
            path: path.to_owned(),
            outcome: FileOutcome::Skipped,
            reason: Some("unchanged".to_owned()),
            bytes_sent: None,
            upload_time: None,
        });
        nodes.push(node);
    }

    /// Builds one Archive in the Staging Folder. The inner result is the
    /// Archive's own outcome; the outer one stops the Run (cancel). `quiet`
    /// (an Archive a Retry does not repeat) emits no events.
    async fn build_archive(
        &self,
        source_name: &str,
        source: &dyn Source,
        files: &[SourceFile],
        archive: &PlannedArchive,
        staging: &mut Option<Staging>,
        quiet: bool,
    ) -> Result<Result<BuiltArchive, String>, Stop> {
        if let Some(reason) = &archive.collision {
            return Ok(Err(reason.clone()));
        }
        if !quiet {
            self.emit(RunEvent::FileOutcome {
                source: source_name.to_owned(),
                path: archive.path.clone(),
                outcome: FileOutcome::Hashing,
                reason: None,
                bytes_sent: None,
                upload_time: None,
            });
        }
        if staging.is_none() {
            match Staging::create(self.staging_base().as_deref(), self.run_id) {
                Ok(created) => *staging = Some(created),
                Err(e) => return Ok(Err(format!("cannot create the Staging Folder: {e}"))),
            }
        }
        let staging = staging.as_mut().expect("created above");
        let built = tokio::select! {
            _ = self.cancel.cancelled() => return Err(Stop::Exit(ExitCode::Cancelled)),
            built = archives::build(
                staging,
                source,
                files,
                archive,
                &self.packaging[source_name].compress,
            ) => built,
        };
        if let Ok(built) = &built
            && !quiet
        {
            self.emit(RunEvent::ArchiveBuilt {
                source: source_name.to_owned(),
                path: archive.path.clone(),
                members: built.members.len() as u64,
                bytes: built.size,
            });
        }
        Ok(built)
    }

    /// Records a failed file or Archive; an Archive's members are each
    /// listed in the Manifest's failures.
    fn fail_item(
        &mut self,
        source: &str,
        path: &str,
        reason: String,
        item: &Item,
        files: &[SourceFile],
        failures: &mut Vec<Problem>,
    ) {
        if let Some(state) = &self.state {
            state.record_run_file(
                self.run_id,
                &RunFileRecord {
                    source: source.to_owned(),
                    relative_path: path.to_owned(),
                    outcome: FileOutcome::Failed,
                    reason: Some(reason.clone()),
                    bytes_sent: None,
                    upload_time: None,
                },
            );
        }
        self.totals.failed += 1;
        self.emit(RunEvent::FileOutcome {
            source: source.to_owned(),
            path: path.to_owned(),
            outcome: FileOutcome::Failed,
            reason: Some(reason.clone()),
            bytes_sent: None,
            upload_time: None,
        });
        failures.extend(item_problems(item, files, reason));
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
            self.emit(RunEvent::FileOutcome {
                source: name.to_owned(),
                path: file.relative_path.clone(),
                outcome: FileOutcome::Hashing,
                reason: None,
                bytes_sent: None,
                upload_time: None,
            });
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
        wanted: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<Vec<Plan>, Stop> {
        let level = self.config.upload.verify_remote;
        for (file, plan) in files.iter().zip(plans.iter_mut()) {
            let Plan::Skip(node) = plan else { continue };
            // A Retry repeats only its failed files; leave the rest alone.
            if !wanted(&file.relative_path) {
                continue;
            }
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

    /// Verifies a written file or Archive (`upload.verify_after_upload`),
    /// then renames it to its final name. Returns its Manifest node (and an
    /// Archive's member digest), or why it failed.
    async fn publish(
        &mut self,
        session: &mut dyn RemoteSession,
        name: &str,
        path: &str,
        uploaded: Uploaded,
    ) -> Result<(ManifestNode, Option<String>), String> {
        let Uploaded {
            node,
            digest,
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
                path: path.to_owned(),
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
        Ok((node, digest))
    }

    /// Streams the Manifest to the Destination while it is written: the
    /// writer runs on a blocking thread into a bounded pipe, so a large
    /// Source's Manifest never sits in memory whole.
    async fn upload_manifest(
        &mut self,
        config: &SourceConfig,
        remote_dir: &str,
        kind: RunKind,
        content: ManifestContent,
        session: &mut dyn RemoteSession,
        known_dirs: &mut HashSet<String>,
    ) {
        let source = config.name.as_str();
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
            complete: content.failures.is_empty() && content.deferred.is_empty(),
            run_id: self.run_id,
            started_at: self.started_at,
            completed_at: self.deps.clock.now(),
            mode: kind,
            tool_version: sftpuploader_core::TOOL_VERSION.to_owned(),
            machine_name: gethostname::gethostname().to_string_lossy().into_owned(),
            supersedes: Vec::new(),
            packaging: Some(Packaging {
                policy: config.packaging_policy,
                profile: self.packaging.get(source).and_then(|p| p.profile.clone()),
                encoder: content
                    .nodes
                    .iter()
                    .any(|n| match &n.kind {
                        NodeKind::Archive { members, .. } => members.iter().any(|m| m.deflated),
                        NodeKind::File => false,
                    })
                    .then(|| EncoderInfo {
                        name: DEFLATE_ENCODER.name.to_owned(),
                        version: DEFLATE_ENCODER.version.to_owned(),
                        level: i64::from(DEFLATE_ENCODER.level),
                    }),
            }),
        };
        let target = join_remote(remote_dir, &json_name);
        let acked = AckedBytes::new();
        let strategy = self.config.sftp.upload_strategy;
        let result = async {
            ensure_dir(session, known_dirs, remote_dir).await?;
            let (mut reader, writer) = tokio::io::duplex(MANIFEST_PIPE_BYTES);
            let handle = tokio::runtime::Handle::current();
            let writing = tokio::task::spawn_blocking(move || {
                let out = SyncIoBridge::new_with_handle(writer, handle);
                write_manifest(out, &header, &content.failures, &content.deferred, || {
                    content.nodes.iter()
                })
            });
            let uploaded = put(session, &target, &mut reader, strategy, &acked).await;
            // An upload that stopped early closes the pipe, which ends the writer.
            drop(reader);
            let written = writing
                .await
                .map_err(|e| RemoteError::failed(format!("writing the Manifest: {e}")))
                .and_then(|r| {
                    r.map_err(|e| RemoteError::failed(format!("writing the Manifest: {e}")))
                });
            uploaded?;
            written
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

/// Pipe buffer between the Manifest writer and its upload.
const MANIFEST_PIPE_BYTES: usize = 64 * 1024;

/// What a Source's Manifest lists, owned by the writer thread.
struct ManifestContent {
    failures: Vec<Problem>,
    deferred: Vec<Problem>,
    /// Sorted by `compare_paths`.
    nodes: Vec<ManifestNode>,
}

/// What Too Recent holds back in this Run.
#[derive(Default)]
struct Held {
    /// Indices of as-is files.
    files: HashSet<usize>,
    /// Indices into the plan's Archives.
    archives: HashSet<usize>,
}

/// One object to upload: a file as-is (with its plan) or an Archive.
enum Item<'a> {
    File(&'a SourceFile, Plan),
    Archive(&'a PlannedArchive),
}

impl Item<'_> {
    fn path(&self) -> &str {
        match self {
            Item::File(file, _) => &file.relative_path,
            Item::Archive(archive) => &archive.path,
        }
    }
}

/// The Manifest failures of an item not delivered: the file itself, or
/// each member of an Archive.
fn item_problems(item: &Item, files: &[SourceFile], reason: String) -> Vec<Problem> {
    match item {
        Item::File(..) => vec![Problem {
            path: item.path().to_owned(),
            reason,
        }],
        Item::Archive(archive) => archive
            .members
            .iter()
            .map(|m| Problem {
                path: files[m.index].relative_path.clone(),
                reason: format!("Archive {}: {reason}", archive.path),
            })
            .collect(),
    }
}

/// The Upload State digest of a built Archive's member list.
fn member_digest(built: &BuiltArchive) -> String {
    archive_member_digest(
        built
            .members
            .iter()
            .map(|m| (m.path.as_str(), m.size, m.sha256.as_str())),
    )
}

/// The Manifest node of a built Archive.
fn archive_node(archive: &PlannedArchive, built: BuiltArchive) -> ManifestNode {
    let mut node = ManifestNode::archive(
        archive.path.clone(),
        built.size,
        built.sha256,
        built.members,
    );
    if let Some(rule) = &archive.rule {
        node = node.with_rule(rule.clone());
    }
    if let Some(run_unit) = &archive.run_unit {
        node = node.with_run_unit(run_unit.clone());
    }
    if let Some(group) = &archive.group {
        node = node.with_group(group.clone());
    }
    match &archive.entry_base {
        Some(base) => node.with_entry_base(base.clone()),
        None => node,
    }
}

/// Uploads a built Archive from the Staging Folder (the staged file is
/// deleted afterwards either way). Returns its Manifest node and member
/// digest.
async fn upload_archive(
    session: &mut dyn RemoteSession,
    archive: &PlannedArchive,
    built: BuiltArchive,
    remote_dir: &str,
    strategy: UploadStrategy,
    known_dirs: &mut HashSet<String>,
    acked: &AckedBytes,
) -> Result<Uploaded, String> {
    let target = join_remote(remote_dir, &archive.path);
    let parent = parent_of(&target);
    ensure_dir(session, known_dirs, parent)
        .await
        .map_err(|e| format!("cannot create {parent}: {e}"))?;
    let mut staged = tokio::fs::File::open(built.file.path())
        .await
        .map_err(|e| format!("cannot read the staged Archive: {e}"))?;
    let written = written_name(&target, strategy);
    let uploaded = session.upload(&written, &mut staged, acked).await;
    // Close the handle now, so the staged file can be deleted (Windows).
    drop(staged.into_std().await);
    uploaded.map_err(|e| format!("upload failed: {e}"))?;
    let digest = member_digest(&built);
    let mut node = archive_node(archive, built);
    node.direct_upload = strategy == UploadStrategy::Direct;
    Ok(Uploaded {
        node,
        digest: Some(digest),
        written,
        target,
    })
}

/// Where an object is written before it is published: `<target>.part`
/// with `part_then_rename`, the target itself with `direct`.
fn written_name(target: &str, strategy: UploadStrategy) -> String {
    match strategy {
        UploadStrategy::Direct => target.to_owned(),
        UploadStrategy::PartThenRename => format!("{target}.part"),
    }
}

/// The parent directory of an absolute remote path.
fn parent_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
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

/// A file or Archive written to the server but not yet published under its
/// final name (with `part_then_rename`).
struct Uploaded {
    node: ManifestNode,
    /// An Archive's member digest.
    digest: Option<String>,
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
    let parent = parent_of(&target);
    ensure_dir(session, known_dirs, parent)
        .await
        .map_err(|e| format!("cannot create {parent}: {e}"))?;
    let reader = source
        .open_read(&file.relative_path)
        .await
        .map_err(|e| format!("cannot read: {e}"))?;
    let mut hashing = HashingReader::new(reader);
    let written = written_name(&target, strategy);
    session
        .upload(&written, &mut hashing, acked)
        .await
        .map_err(|e| format!("upload failed: {e}"))?;
    let (size, sha256) = hashing.finish();
    let mut node = ManifestNode::file(file.relative_path.clone(), size, sha256);
    node.direct_upload = strategy == UploadStrategy::Direct;
    Ok(Uploaded {
        node,
        digest: None,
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
