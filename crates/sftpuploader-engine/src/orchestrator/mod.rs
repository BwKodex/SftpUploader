//! The Run itself: connect, scan, plan, transfer, publish, write the
//! Manifest.
//!
//! - [`plan`]: which Sources, their packaging, and what each listed file
//!   needs (skip unchanged, hold back Too Recent, the Dry Run).
//! - [`transfer`]: building Archives and uploading files over a pool of
//!   sessions (`upload.max_parallel_uploads`), with per-file retries.
//! - [`publish`]: Verification, the rename to the final name, and the Tool
//!   files (Manifest, Flat Manifest, In-progress Marker).
//! - [`moves`]: the Post-upload Move and Moved Away files.
//!
//! With an Upload State ([`StateStore`]) a Run records itself in the Run
//! History, prunes old history, skips files already delivered unchanged and
//! records what it delivers. Without one every file is uploaded.

mod moves;
mod plan;
mod publish;
mod transfer;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use sftpuploader_core::archive::PlannedArchive;
use sftpuploader_core::config::{Config, KeyExchange, SourceConfig};
use sftpuploader_core::manifest::{ManifestNode, Problem, ProfileInfo, RunKind, compare_paths};
use sftpuploader_core::packaging::Packager;
use sftpuploader_core::profile::{CompressPatterns, MaskPattern, ProfileStore};
use sftpuploader_core::run::{ExitCode, FileOutcome};
use time::OffsetDateTime;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use crate::data_dir::{STAGING_DIR, account_name};
use crate::host_key::{HostKeyDecision, HostKeyPrompts, HostKeyQuestion};
use crate::meter::Meter;
use crate::remote::{RemoteError, RemoteErrorKind, RemoteSession, is_post_quantum_kex};
use crate::run::{
    EngineDeps, Phase, ProgressSnapshot, RunEvent, RunId, RunMode, RunRequest, RunResult,
    SourceSelection, Totals,
};
use crate::source::{Source, SourceFile};
use crate::state::{FileKey, FileState, InFlight, RunFileRecord, RunRecord, RunStatus, StateStore};
use crate::verify::AccessPolicy;

use self::publish::ManifestContent;
use self::transfer::Workers;

/// What a Run gets from [`crate::Engine::start`] besides the request.
pub(crate) struct RunContext {
    pub run_id: RunId,
    pub started_at: OffsetDateTime,
    pub events: mpsc::UnboundedSender<RunEvent>,
    pub cancel: CancellationToken,
    pub state: Option<StateStore>,
    pub profiles: Option<ProfileStore>,
    pub host_keys: Option<HostKeyPrompts>,
}

/// A Run stops early with this exit code (`Err`); `Ok` runs on.
type Step<T = ()> = Result<T, ExitCode>;

struct Run {
    deps: EngineDeps,
    config: Config,
    mode: RunMode,
    ctx: RunContext,
    meter: Meter,
    totals: Mutex<Totals>,
    /// A Tool file failed, or a Post-upload Move failed while
    /// `upload.move_failures_are_errors` is set: exit 1 even without
    /// failed files.
    other_failure: AtomicBool,
    /// Write-only Access: whether this Run still reads the server.
    access: Mutex<AccessPolicy>,
    /// In-flight files of ended Runs, to clean up once connected.
    leftovers: Vec<(RunId, InFlight)>,
    /// The heartbeat and cancel-request poll, while the Run lasts.
    watch: Option<tokio::task::JoinHandle<()>>,
    /// Each selected Source's compiled packaging, by name.
    sources: HashMap<String, SourcePackaging>,
    /// What a Retry repeats; `None` for other modes.
    retry: Option<Retry>,
}

/// Everything packaging decides for one Source: its compiled rules and
/// what its Packaging Profile adds.
struct SourcePackaging {
    packager: Packager,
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

pub(crate) async fn run(
    deps: EngineDeps,
    request: RunRequest,
    mut ctx: RunContext,
    progress: watch::Sender<ProgressSnapshot>,
) -> RunResult {
    // A Dry Run records nothing: no Run History, no Upload State.
    if request.mode == RunMode::DryRun {
        ctx.state = None;
    }
    let RunRequest {
        config,
        mode,
        sources: selection,
    } = request;
    let mut run = Run {
        meter: Meter::start(progress),
        access: Mutex::new(AccessPolicy::new(config.sftp.remote_access)),
        deps,
        config,
        mode: mode.clone(),
        ctx,
        totals: Mutex::new(Totals::default()),
        other_failure: AtomicBool::new(false),
        leftovers: Vec::new(),
        watch: None,
        sources: HashMap::new(),
        retry: None,
    };
    run.emit(RunEvent::Started {
        run_id: run.ctx.run_id,
        mode,
        at: run.ctx.started_at,
    });
    run.begin_history().await;
    run.start_watch();

    let outcome = run.execute(&selection).await;
    let totals = run.totals();
    let exit_code = match outcome {
        Ok(()) if totals.failed > 0 || run.other_failure.load(Ordering::Relaxed) => {
            ExitCode::SomeFailed
        }
        Ok(()) => ExitCode::Ok,
        Err(code) => code,
    };

    if let Some(watch) = run.watch.take() {
        watch.abort();
    }
    run.meter.finish();
    let result = RunResult {
        run_id: run.ctx.run_id,
        exit_code,
        totals,
        started_at: run.ctx.started_at,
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Run {
    fn emit(&self, event: RunEvent) {
        // The receiver may be gone (nobody listening); the Run goes on.
        let _ = self.ctx.events.send(event);
    }

    fn warn(&self, source: Option<&str>, message: String) {
        self.emit(RunEvent::Warning {
            source: source.map(str::to_owned),
            message,
        });
    }

    fn file_event(&self, source: &str, path: &str, outcome: FileOutcome, reason: Option<String>) {
        self.emit(RunEvent::FileOutcome {
            source: source.to_owned(),
            path: path.to_owned(),
            outcome,
            reason,
            bytes_sent: None,
            upload_time: None,
        });
    }

    fn totals(&self) -> Totals {
        *lock(&self.totals)
    }

    fn count(&self, change: impl FnOnce(&mut Totals)) {
        change(&mut lock(&self.totals));
    }

    fn access(&self) -> MutexGuard<'_, AccessPolicy> {
        lock(&self.access)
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
        let Some(state) = self.ctx.state.clone() else {
            return;
        };
        let cutoff = self.ctx.started_at - days(self.config.state.run_files_retention_days);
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
            run_id: self.ctx.run_id,
            mode: mode.to_owned(),
            retry_of,
            started_by: account_name(),
            machine: gethostname::gethostname().to_string_lossy().into_owned(),
            started_at: self.ctx.started_at,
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
            .recover_abandoned(self.ctx.started_at, stale_after, self.ctx.run_id)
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
        let Some(state) = self.ctx.state.clone() else {
            return;
        };
        let beat_every = Duration::from_secs(self.config.state.heartbeat_seconds.max(1));
        let poll_every = Duration::from_secs(self.config.state.cancel_poll_seconds.max(1));
        let (run_id, clock, cancel, events) = (
            self.ctx.run_id,
            self.deps.clock.clone(),
            self.ctx.cancel.clone(),
            self.ctx.events.clone(),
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
            let state = self.ctx.state.as_ref()?;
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
        let Some(state) = &self.ctx.state else { return };
        state.record_run_finished(
            result.run_id,
            result.finished_at,
            result.exit_code.code(),
            result.totals,
        );
        self.flush_state().await;
    }

    async fn flush_state(&self) {
        if let Some(state) = &self.ctx.state
            && let Err(e) = state.flush().await
        {
            self.warn(None, format!("{e}; the next Run may upload files again"));
        }
    }

    fn check_cancelled(&self) -> Step {
        if self.ctx.cancel.is_cancelled() {
            Err(ExitCode::Cancelled)
        } else {
            Ok(())
        }
    }

    async fn execute(&mut self, selection: &SourceSelection) -> Step {
        let kind = match self.mode {
            RunMode::Upload => RunKind::Run,
            RunMode::DryRun => return self.dry_run(selection).await,
            RunMode::Retry { retry_of } => {
                self.retry = Some(self.load_retry(retry_of).await?);
                RunKind::Retry
            }
            ref other => {
                self.warn(None, format!("run mode {other:?} is not supported yet"));
                return Err(ExitCode::ConfigError);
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
                    return Err(ExitCode::ConfigError);
                }
            }
        }

        self.phase(Phase::Connecting, None);
        let mut session = self.connect().await?;
        self.report_key_exchange(session.as_ref());
        self.clean_leftovers(session.as_mut()).await;
        let mut workers = Workers::new(session, self.config.upload.max_parallel_uploads);

        for (config, source) in sources {
            self.check_cancelled()?;
            self.upload_source(&config, source.as_ref(), &mut workers, kind)
                .await?;
        }
        Ok(())
    }

    /// Opens the session. An unpinned host key is asked through the host-key prompts, if
    /// any: accepted, the Run connects again with it pinned.
    async fn connect(&mut self) -> Step<Box<dyn RemoteSession>> {
        let error = match self.try_connect().await? {
            Ok(session) => return Ok(session),
            Err(e) => e,
        };
        let (Some(prompts), Some(key)) = (self.ctx.host_keys.clone(), error.host_key.clone())
        else {
            return Err(self.connect_failed(&error));
        };
        if error.kind != RemoteErrorKind::UnknownHostKey {
            return Err(self.connect_failed(&error));
        }
        let question = HostKeyQuestion {
            run_id: self.ctx.run_id,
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
            _ = self.ctx.cancel.cancelled() => return Err(ExitCode::Cancelled),
            decision = prompts.decide(&question) => decision,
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
            return Err(ExitCode::ConnectFailed);
        }
        self.config.sftp.host_key_fingerprint = Some(question.sha256);
        match self.try_connect().await? {
            Ok(session) => Ok(session),
            Err(e) => Err(self.connect_failed(&e)),
        }
    }

    /// One connection attempt; `Err` only when the Run was cancelled.
    async fn try_connect(&self) -> Step<Result<Box<dyn RemoteSession>, RemoteError>> {
        let connect = self
            .deps
            .remote
            .connect(&self.config.sftp, self.deps.secrets.as_ref());
        tokio::select! {
            _ = self.ctx.cancel.cancelled() => Err(ExitCode::Cancelled),
            connected = connect => Ok(connected),
        }
    }

    fn connect_failed(&self, error: &RemoteError) -> ExitCode {
        self.warn(None, format!("cannot connect: {error}"));
        ExitCode::ConnectFailed
    }

    async fn upload_source(
        &mut self,
        config: &SourceConfig,
        source: &dyn Source,
        workers: &mut Workers,
        kind: RunKind,
    ) -> Step {
        let name = config.name.as_str();
        let moves = self.moves(config)?;
        self.phase(Phase::Scanning, Some(name));
        let mut files = source.list().await.map_err(|e| {
            self.warn(Some(name), format!("cannot scan the Source: {e}"));
            ExitCode::ConfigError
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
                self.file_event(
                    name,
                    &files[index].relative_path,
                    FileOutcome::Ignored,
                    Some("ignore rule".to_owned()),
                );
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
        let present: Arc<HashSet<String>> = Arc::new(
            files
                .iter()
                .map(|f| f.relative_path.clone())
                .chain(packaging.archives.iter().map(|a| a.path.clone()))
                .collect(),
        );
        self.record_listing(name, &remote_dir, &present);
        let mut nodes = Self::moved_away_nodes(&known, &present);
        let deferred = self.defer(name, &files, &packaging, &held, &known, &mut nodes, &wanted);
        let plans = self
            .verify_unchanged(
                workers.main().session.as_mut(),
                name,
                &remote_dir,
                &loose,
                plans,
                &wanted,
            )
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
        // The plain files this Run decides on (Archive members never move).
        let decided: Vec<String> = loose
            .iter()
            .map(|f| f.relative_path.clone())
            .filter(|p| wanted(p))
            .collect();

        self.phase(Phase::Uploading, Some(name));
        let marker = self
            .mark_in_progress(name, &remote_dir, workers.main())
            .await;
        let delivered = self
            .transfer_items(
                &transfer::SourceJob {
                    name,
                    source,
                    files: &files,
                    remote_dir: &remote_dir,
                    known: &known,
                    wanted: &wanted,
                },
                items,
                workers,
            )
            .await?;
        nodes.extend(delivered.nodes);
        let mut failures = delivered.failures;
        failures.sort_by(|a: &Problem, b: &Problem| compare_paths(&a.path, &b.path));
        nodes.sort_by(|a, b| compare_paths(&a.path, &b.path));

        self.check_cancelled()?;
        let content_failures: Vec<String> = failures.iter().map(|f| f.path.clone()).collect();
        // The Manifest never claims more than the Upload State holds.
        self.flush_state().await;
        self.phase(Phase::Manifest, Some(name));
        let content = ManifestContent {
            failures,
            deferred,
            nodes,
        };
        self.upload_manifests(config, &remote_dir, kind, content, workers.main())
            .await;
        if let Some(marker) = marker {
            self.clear_in_progress(name, &marker, workers.main()).await;
        }
        let failed: HashSet<&str> = content_failures.iter().map(String::as_str).collect();
        let (failed, delivered): (Vec<String>, Vec<String>) = decided
            .into_iter()
            .partition(|p| failed.contains(p.as_str()));
        self.move_files(name, &remote_dir, source, &moves, &delivered, &failed)
            .await;
        Ok(())
    }

    /// Starts (or ends) the Missing time of this Source's stored entries and
    /// forgets those Missing for longer than `state.missing_retention_days`.
    fn record_listing(&self, name: &str, remote_dir: &str, present: &Arc<HashSet<String>>) {
        let Some(state) = &self.ctx.state else {
            return;
        };
        let key = self.file_key(name, remote_dir, "");
        let at = self.ctx.started_at;
        state.record_listing(
            &key.destination,
            &key.remote_path,
            &key.source,
            Arc::clone(present),
            at,
            at - days(self.config.state.missing_retention_days),
        );
    }

    fn file_key(&self, source: &str, remote_dir: &str, relative_path: &str) -> FileKey {
        FileKey {
            destination: self.destination(),
            remote_path: remote_dir.to_owned(),
            source: source.to_owned(),
            relative_path: relative_path.to_owned(),
        }
    }

    /// Records a file or Archive already delivered unchanged.
    fn skip(&self, source: &str, path: &str) {
        self.count(|t| t.skipped += 1);
        self.file_event(
            source,
            path,
            FileOutcome::Skipped,
            Some("unchanged".to_owned()),
        );
    }

    /// Records a failed file or Archive.
    fn fail(&self, source: &str, path: &str, reason: &str) {
        if let Some(state) = &self.ctx.state {
            state.record_run_file(
                self.ctx.run_id,
                &RunFileRecord {
                    source: source.to_owned(),
                    relative_path: path.to_owned(),
                    outcome: FileOutcome::Failed,
                    reason: Some(reason.to_owned()),
                    bytes_sent: None,
                    upload_time: None,
                },
            );
        }
        self.count(|t| t.failed += 1);
        self.file_event(source, path, FileOutcome::Failed, Some(reason.to_owned()));
    }

    /// Records a delivered file or Archive in the Upload State.
    fn record_delivered(
        &self,
        source: &str,
        remote_dir: &str,
        path: &str,
        state: FileState,
        upload_time: Duration,
    ) {
        let Some(store) = &self.ctx.state else { return };
        store.clear_in_flight(self.ctx.run_id, source, path);
        let size = state.size;
        store.record_file(&self.file_key(source, remote_dir, path), &state);
        store.record_run_file(
            self.ctx.run_id,
            &RunFileRecord {
                source: source.to_owned(),
                relative_path: path.to_owned(),
                outcome: FileOutcome::Succeeded,
                reason: None,
                bytes_sent: Some(size),
                upload_time: Some(upload_time),
            },
        );
    }
}

/// `n` days, for the retention settings.
fn days(n: u32) -> Duration {
    Duration::from_secs(u64::from(n) * 24 * 60 * 60)
}
