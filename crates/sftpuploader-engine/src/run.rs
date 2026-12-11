//! The engine API every surface uses (docs/spec/ui.md):
//! `Engine::start(RunRequest) -> RunHandle`, then `events()` (lossless,
//! ordered, coarse), `progress()` (lossy, latest wins, about 4 Hz),
//! `cancel()` and `join() -> RunResult` (with the exit code).

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sftpuploader_core::config::Config;
use sftpuploader_core::plan_summary::{PlanSummary, PlannedFile};
use sftpuploader_core::profile::ProfileStore;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use time::OffsetDateTime;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::clock::Clock;
use crate::host_key::HostKeyPrompts;
use crate::orchestrator;
use crate::remote::Remote;
use crate::secrets::SecretProvider;
use crate::source::SourceFactory;
use crate::state::{RunFileRecord, RunRecord, StateError, StateStore};

pub type RunId = Uuid;

/// The adapters behind the four seams. Surfaces build this once.
#[derive(Clone)]
pub struct EngineDeps {
    pub remote: Arc<dyn Remote>,
    pub sources: Arc<dyn SourceFactory>,
    pub clock: Arc<dyn Clock>,
    pub secrets: Arc<dyn SecretProvider>,
}

/// Starts Runs. Cheap to clone.
#[derive(Clone)]
pub struct Engine {
    deps: EngineDeps,
    state: Option<StateStore>,
    profiles: Option<ProfileStore>,
    host_keys: Option<HostKeyPrompts>,
}

impl Engine {
    /// An engine without Upload State: every Run uploads every file and
    /// nothing is recorded.
    pub fn new(deps: EngineDeps) -> Self {
        Self {
            deps,
            state: None,
            profiles: None,
            host_keys: None,
        }
    }

    /// With no `sftp.host_key_fingerprint` configured, a Run parks its
    /// host-key question in `prompts` for the interactive surface to answer.
    /// Without prompts such a Run ends with exit code 3. See
    /// [`crate::host_key`].
    pub fn with_host_key_prompts(mut self, prompts: HostKeyPrompts) -> Self {
        self.host_keys = Some(prompts);
        self
    }

    /// Finds the Packaging Profiles Sources name in `profiles`. Without
    /// one, a Source that names a profile is a configuration error.
    pub fn with_profiles(mut self, profiles: ProfileStore) -> Self {
        self.profiles = Some(profiles);
        self
    }

    /// Keeps the Upload State and Run History in `state`: unchanged files
    /// are skipped, every Run is recorded and old history is pruned.
    pub fn with_state(mut self, state: StateStore) -> Self {
        self.state = Some(state);
        self
    }

    /// Starts a Run on the current Tokio runtime and returns at once.
    ///
    /// # Panics
    /// Outside a Tokio runtime.
    pub fn start(&self, request: RunRequest) -> RunHandle {
        let run_id = Uuid::new_v4();
        let started_at = self.deps.clock.now();
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (progress_tx, progress_rx) = watch::channel(ProgressSnapshot::starting(run_id));
        let cancel = CancellationToken::new();
        let task = tokio::spawn(orchestrator::run(
            self.deps.clone(),
            request,
            orchestrator::RunContext {
                run_id,
                started_at,
                events: events_tx,
                cancel: cancel.clone(),
                state: self.state.clone(),
                profiles: self.profiles.clone(),
                host_keys: self.host_keys.clone(),
            },
            progress_tx,
        ));
        RunHandle {
            run_id,
            started_at,
            clock: self.deps.clock.clone(),
            events: Some(events_rx),
            progress: progress_rx,
            cancel,
            task,
        }
    }
}

impl Engine {
    /// The files that failed in the past Run `run_id`: what a Retry of it
    /// uploads ("Retry N failed"). Reads committed data; call it outside
    /// async code or through `spawn_blocking`.
    pub fn failed_files(&self, run_id: RunId) -> Result<Vec<RunFileRecord>, HistoryError> {
        let state = self.state.as_ref().ok_or(HistoryError::NoState)?;
        failed_files_of(state, run_id).map(|(_, files)| files)
    }

    /// Asks the Running Run `run_id` to cancel, wherever it runs: this
    /// process or another one sharing the Data Directory. It stops with exit
    /// 130 within `state.cancel_poll_seconds`. Returns false when no such Run
    /// is running.
    pub async fn request_cancel(&self, run_id: RunId) -> Result<bool, HistoryError> {
        let state = self.state.as_ref().ok_or(HistoryError::NoState)?;
        Ok(state.request_cancel(run_id, self.deps.clock.now()).await?)
    }
}

/// Why the Run History cannot answer (retry, cancel request).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HistoryError {
    /// The engine has no Upload State.
    NoState,
    /// No Run with this id in the Run History.
    UnknownRun(RunId),
    /// The Run has no failed files to retry.
    NoFailedFiles(RunId),
    State(StateError),
}

impl std::fmt::Display for HistoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HistoryError::NoState => f.write_str(
                "retrying or cancelling a Run needs the Upload State (a Data Directory)",
            ),
            HistoryError::UnknownRun(id) => write!(
                f,
                "no Run {id} in the Run History (see `sftpuploader --list-runs`)"
            ),
            HistoryError::NoFailedFiles(id) => write!(f, "Run {id} has no failed files to retry"),
            HistoryError::State(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for HistoryError {}

impl From<StateError> for HistoryError {
    fn from(e: StateError) -> Self {
        HistoryError::State(e)
    }
}

/// The past Run `run_id` and its failed files (at least one).
pub(crate) fn failed_files_of(
    state: &StateStore,
    run_id: RunId,
) -> Result<(RunRecord, Vec<RunFileRecord>), HistoryError> {
    let run = state.run(run_id)?.ok_or(HistoryError::UnknownRun(run_id))?;
    let failed: Vec<RunFileRecord> = state
        .run_files(run_id)?
        .into_iter()
        .filter(|f| f.outcome == FileOutcome::Failed)
        .collect();
    if failed.is_empty() {
        return Err(HistoryError::NoFailedFiles(run_id));
    }
    Ok((run, failed))
}

/// What to run.
#[derive(Debug, Clone)]
pub struct RunRequest {
    /// The merged configuration for this Run.
    pub config: Config,
    pub mode: RunMode,
    pub sources: SourceSelection,
}

impl RunRequest {
    /// An upload Run over every enabled Source.
    pub fn upload(config: Config) -> Self {
        Self {
            config,
            mode: RunMode::Upload,
            sources: SourceSelection::All,
        }
    }
}

/// Dry Run, Scan and Retry are modes of a Run. `Scan` is not implemented
/// yet: it ends with [`ExitCode::ConfigError`] and a warning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum RunMode {
    Upload,
    /// Scan and plan only: never connects, needs no Secrets, uploads,
    /// builds and records nothing (no Run History, no Upload State). Each
    /// Source gives a [`RunEvent::SourcePlanned`] (the local per-file
    /// Report), then one [`RunEvent::PlanSummary`] precedes `Finished`.
    /// Plan warnings do not change the exit code (`--strict` is the
    /// surface's choice: [`PlanSummary::has_warnings`]).
    DryRun,
    Scan,
    /// Upload only the files that failed in the Run `retry_of`, over its
    /// Sources (narrowed by [`SourceSelection::Only`]). Needs the Upload
    /// State; an unknown Run, or one without failed files, ends with
    /// [`ExitCode::ConfigError`] before anything connects. Files not retried
    /// keep their place in each Manifest as the Upload State knows them.
    #[serde(rename_all = "camelCase")]
    Retry {
        retry_of: RunId,
    },
}

/// Which Sources a Run covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum SourceSelection {
    /// Every enabled Source.
    All,
    /// These Sources, by name (enabled or not).
    Only(Vec<String>),
}

/// Coarse steps of a Run, reported in events and progress snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Starting,
    Connecting,
    Scanning,
    Planning,
    Uploading,
    Verifying,
    Manifest,
    Finished,
}

/// The lossless event stream: everything History and the Report need, never
/// one event per byte. Ends with exactly one `Finished` (unless the Run
/// panicked; `join` then reports exit code 70).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum RunEvent {
    #[serde(rename_all = "camelCase")]
    Started {
        run_id: RunId,
        mode: RunMode,
        #[serde(with = "time::serde::rfc3339")]
        #[cfg_attr(feature = "specta", specta(type = String))]
        at: OffsetDateTime,
    },
    /// `source` is `None` for Run-wide phases (connecting, finished).
    #[serde(rename_all = "camelCase")]
    Phase {
        source: Option<String>,
        phase: Phase,
    },
    #[serde(rename_all = "camelCase")]
    Scanned {
        source: String,
        files: u64,
        bytes: u64,
    },
    /// A file's outcome changed. Final outcomes carry `reason` (Failed,
    /// Skipped) and, for Succeeded, `bytes_sent` and `upload_time`.
    #[serde(rename_all = "camelCase")]
    FileOutcome {
        source: String,
        path: String,
        outcome: FileOutcome,
        reason: Option<String>,
        bytes_sent: Option<u64>,
        upload_time: Option<Duration>,
    },
    /// An Archive was built in the Staging Folder and is about to upload.
    #[serde(rename_all = "camelCase")]
    ArchiveBuilt {
        source: String,
        /// Source-relative path of the Archive.
        path: String,
        members: u64,
        bytes: u64,
    },
    /// A Tool file (the Manifest, the Flat Manifest) changed outcome.
    #[serde(rename_all = "camelCase")]
    ToolFile {
        source: String,
        name: String,
        outcome: FileOutcome,
        reason: Option<String>,
    },
    /// The session's key exchange, once connected. `post_quantum` is false
    /// for a classical exchange (see `sftp.key_exchange`).
    #[serde(rename_all = "camelCase")]
    KexNegotiated {
        algorithm: String,
        post_quantum: bool,
    },
    /// No host key is pinned and the server presented this one: the Run
    /// waits for the surface's answer (see [`crate::host_key`]).
    #[serde(rename_all = "camelCase")]
    HostKeyPrompt {
        host: String,
        port: u16,
        /// `SHA256:<base64>`: the form that is pinned when accepted.
        sha256: String,
        md5: String,
    },
    /// The answer to the [`RunEvent::HostKeyPrompt`] before it.
    #[serde(rename_all = "camelCase")]
    HostKeyDecided { accepted: bool },
    #[serde(rename_all = "camelCase")]
    Warning {
        source: Option<String>,
        message: String,
    },
    /// Dry Run: one Source's per-file Report, with real paths. Local only:
    /// never export it; the Plan Summary is what may leave the machine.
    #[serde(rename_all = "camelCase")]
    SourcePlanned {
        source: String,
        files: Vec<PlannedFile>,
    },
    /// Dry Run: the masked Plan Summary of every planned Source.
    #[serde(rename_all = "camelCase")]
    PlanSummary { summary: PlanSummary },
    #[serde(rename_all = "camelCase")]
    Finished { result: RunResult },
}

/// File counts of a Run (Source files only, never Tool files).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub succeeded: u64,
    pub skipped: u64,
    pub failed: u64,
}

/// How a Run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub run_id: RunId,
    pub exit_code: ExitCode,
    pub totals: Totals,
    #[serde(with = "time::serde::rfc3339")]
    #[cfg_attr(feature = "specta", specta(type = String))]
    pub started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    #[cfg_attr(feature = "specta", specta(type = String))]
    pub finished_at: OffsetDateTime,
}

/// One file or Archive uploading now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ActiveTransfer {
    pub source: String,
    pub path: String,
    pub bytes_acked: u64,
    pub bytes_total: u64,
    /// Upload Speed in bytes per second; `None` until two samples exist.
    pub speed: Option<f64>,
}

/// The lossy progress snapshot, published about 4 times a second (and on
/// phase changes). The last one of a Run has phase `Finished` and no active
/// transfers, which clears any speed display.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ProgressSnapshot {
    pub run_id: RunId,
    pub phase: Phase,
    pub source: Option<String>,
    pub files_done: u64,
    pub files_total: u64,
    /// Acknowledged bytes: finished files plus what active uploads have.
    pub bytes_acked: u64,
    pub bytes_total: u64,
    pub active: Vec<ActiveTransfer>,
    /// Sum of the active transfers' speeds; `None` when none has one.
    pub total_speed: Option<f64>,
}

impl ProgressSnapshot {
    pub(crate) fn starting(run_id: RunId) -> Self {
        Self {
            run_id,
            phase: Phase::Starting,
            source: None,
            files_done: 0,
            files_total: 0,
            bytes_acked: 0,
            bytes_total: 0,
            active: Vec::new(),
            total_speed: None,
        }
    }
}

/// A running Run.
pub struct RunHandle {
    run_id: RunId,
    started_at: OffsetDateTime,
    clock: Arc<dyn Clock>,
    events: Option<mpsc::UnboundedReceiver<RunEvent>>,
    progress: watch::Receiver<ProgressSnapshot>,
    cancel: CancellationToken,
    task: JoinHandle<RunResult>,
}

impl RunHandle {
    pub fn run_id(&self) -> RunId {
        self.run_id
    }

    /// The lossless, ordered event stream. There is one consumer: the first
    /// call takes the stream, later calls get an empty one. Events are
    /// buffered (unbounded) until read, also after the Run has finished.
    pub fn events(&mut self) -> RunEvents {
        match self.events.take() {
            Some(rx) => RunEvents { rx },
            None => {
                let (_, rx) = mpsc::unbounded_channel();
                RunEvents { rx }
            }
        }
    }

    /// A watcher of the latest progress snapshot. Any number may exist; a
    /// slow watcher only misses snapshots, it never slows the Run.
    pub fn progress(&self) -> ProgressWatch {
        ProgressWatch {
            rx: self.progress.clone(),
        }
    }

    /// Asks the Run to stop; it ends with exit code 130 as soon as the
    /// current remote operation is abandoned.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// A token that cancels this Run, for handing to another task.
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// True once the Run's task has ended (also after a panic, when no
    /// `Finished` event comes); [`RunHandle::join`] then returns at once.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Waits for the Run to end. A panic inside the Run becomes exit code 70.
    pub async fn join(self) -> RunResult {
        match self.task.await {
            Ok(result) => result,
            Err(_) => RunResult {
                run_id: self.run_id,
                exit_code: ExitCode::Internal,
                totals: Totals::default(),
                started_at: self.started_at,
                finished_at: self.clock.now(),
            },
        }
    }
}

/// See [`RunHandle::events`].
pub struct RunEvents {
    rx: mpsc::UnboundedReceiver<RunEvent>,
}

impl RunEvents {
    /// The next event; `None` once the Run has ended and all were read.
    pub async fn recv(&mut self) -> Option<RunEvent> {
        self.rx.recv().await
    }

    /// The next event if one is waiting.
    pub fn try_recv(&mut self) -> Option<RunEvent> {
        self.rx.try_recv().ok()
    }
}

/// See [`RunHandle::progress`].
#[derive(Clone)]
pub struct ProgressWatch {
    rx: watch::Receiver<ProgressSnapshot>,
}

impl ProgressWatch {
    /// The latest snapshot.
    pub fn latest(&self) -> ProgressSnapshot {
        self.rx.borrow().clone()
    }

    /// Waits for a snapshot newer than the last one seen; `None` once the
    /// Run has ended and the final snapshot was seen.
    pub async fn changed(&mut self) -> Option<ProgressSnapshot> {
        self.rx.changed().await.ok()?;
        Some(self.rx.borrow_and_update().clone())
    }
}
