//! The run hub: the engine in-process behind the GUI's run commands.
//!
//! One Run at a time. The hub takes the run lock itself (the engine does
//! not; a Dry Run takes none), keeps every event of the current (or last)
//! Run and the latest progress snapshot, and forwards both to one window
//! through a [`RunSink`]. A reloaded window calls [`RunHub::attach`] with a
//! new sink: it gets the events so far again, then the live ones, and the
//! old sink gets nothing more. It also answers History (the shared Run
//! History), parks host-key questions for the window and exports the Plan
//! Summary. Tauri-free, so it is tested with the engine fakes.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use sftpuploader_core::config::{Config, ConfigInputs, Severity, load};
use sftpuploader_core::plan_summary::PlanSummary;
use sftpuploader_core::profile::ProfileStore;
use sftpuploader_engine::data_dir::{LockError, RunLock};
use sftpuploader_engine::host_key::{HostKeyDecision, HostKeyPrompts};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{
    Engine, EngineDeps, FileOutcome, ProgressSnapshot, RunEvent, RunId, RunMode, RunRequest,
    SourceSelection,
};
use tokio_util::sync::CancellationToken;

use crate::history::{RunFileRow, RunSummary};

type Deliver<T> = Arc<dyn Fn(&T) -> bool + Send + Sync>;

/// Where a Run's events and progress go: the window's two Channels (in
/// tests, a recorder). Each delivery returns false once the window is gone.
#[derive(Clone)]
pub struct RunSink {
    event: Deliver<RunEvent>,
    progress: Deliver<ProgressSnapshot>,
}

impl RunSink {
    /// `event` gets every event (lossless, in order), `progress` the latest
    /// snapshots.
    pub fn new(
        event: impl Fn(&RunEvent) -> bool + Send + Sync + 'static,
        progress: impl Fn(&ProgressSnapshot) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            event: Arc::new(event),
            progress: Arc::new(progress),
        }
    }

    fn event(&self, event: &RunEvent) -> bool {
        (self.event)(event)
    }

    fn progress(&self, snapshot: &ProgressSnapshot) -> bool {
        (self.progress)(snapshot)
    }
}

/// What the Upload screen asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct StartRun {
    pub mode: StartRunMode,
    /// The checked Sources; `None` means every enabled Source.
    pub sources: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum StartRunMode {
    Upload,
    DryRun,
}

/// The Run a window attached to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AttachedRun {
    pub run_id: RunId,
    /// True when the Run has ended (its events are still replayed).
    pub finished: bool,
}

/// What Settings' Test connection found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTest {
    pub ok: bool,
    /// One line: where and how it connected, or why it could not.
    pub message: String,
    /// The server's SHA-256 host key when none is pinned: what to pin
    /// after checking it out of band.
    pub presented_host_key: Option<String>,
}

/// The error every command returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppError {
    pub code: AppErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum AppErrorCode {
    /// The configuration has errors (exit code 2 for a Headless Run).
    ConfigError,
    /// No Data Directory: an administrator has to create it.
    DataDirMissing,
    /// Another Run holds the run lock (exit code 4).
    LockHeld,
    /// This window already has a Run going.
    RunActive,
    NotFound,
    Io,
}

impl AppError {
    pub fn new(code: AppErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AppError {}

/// The Data Directory of `config`; it has to exist (an administrator
/// creates it).
fn data_dir_of(config: &Config) -> Result<PathBuf, AppError> {
    let data_dir = config.data_dir();
    if data_dir.is_dir() {
        Ok(data_dir)
    } else {
        Err(AppError::new(
            AppErrorCode::DataDirMissing,
            format!(
                "no Data Directory at {}; an administrator creates it once with \
                 `sftpuploader --init-data-dir`",
                data_dir.display()
            ),
        ))
    }
}

fn io_error(e: impl fmt::Display) -> AppError {
    AppError::new(AppErrorCode::Io, e.to_string())
}

struct Current {
    run_id: RunId,
    backlog: Vec<RunEvent>,
    latest: ProgressSnapshot,
    sink: Option<RunSink>,
    cancel: CancellationToken,
    finished: bool,
}

/// Starts, streams, cancels and re-attaches GUI Runs. Cheap to clone.
#[derive(Clone)]
pub struct RunHub {
    deps: EngineDeps,
    inputs: Arc<ConfigInputs>,
    current: Arc<Mutex<Option<Current>>>,
    /// Where a Run parks its host-key question until the window answers.
    host_keys: HostKeyPrompts,
    /// The Upload State, opened on first use (keyed by Data Directory).
    state: Arc<Mutex<Option<(PathBuf, StateStore)>>>,
    /// The Plan Summary of the latest Dry Run since the app launched.
    latest_plan: Arc<Mutex<Option<PlanSummary>>>,
}

impl RunHub {
    pub fn new(deps: EngineDeps, inputs: ConfigInputs) -> Self {
        Self {
            deps,
            inputs: Arc::new(inputs),
            current: Arc::new(Mutex::new(None)),
            host_keys: HostKeyPrompts::new(),
            state: Arc::new(Mutex::new(None)),
            latest_plan: Arc::new(Mutex::new(None)),
        }
    }

    /// The configuration inputs every command reads.
    pub fn inputs(&self) -> &ConfigInputs {
        &self.inputs
    }

    fn lock(&self) -> MutexGuard<'_, Option<Current>> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts a Run whose events and progress go to `sink`.
    ///
    /// # Panics
    /// Outside a Tokio runtime.
    pub fn start(&self, request: StartRun, sink: RunSink) -> Result<RunId, AppError> {
        let mode = match request.mode {
            StartRunMode::Upload => RunMode::Upload,
            StartRunMode::DryRun => RunMode::DryRun,
        };
        let sources = match request.sources {
            None => SourceSelection::All,
            Some(names) => SourceSelection::Only(names),
        };
        self.launch(mode, sources, sink)
    }

    /// History's "Retry N failed": an upload Run of the files that failed
    /// in the past Run `run_id`, over its Sources.
    ///
    /// # Panics
    /// Outside a Tokio runtime.
    pub fn retry_failed(&self, run_id: RunId, sink: RunSink) -> Result<RunId, AppError> {
        self.launch(
            RunMode::Retry { retry_of: run_id },
            SourceSelection::All,
            sink,
        )
    }

    fn launch(
        &self,
        mode: RunMode,
        sources: SourceSelection,
        sink: RunSink,
    ) -> Result<RunId, AppError> {
        let mut current = self.lock();
        if current.as_ref().is_some_and(|c| !c.finished) {
            return Err(AppError::new(
                AppErrorCode::RunActive,
                "a Run is already going; wait for it to end or cancel it",
            ));
        }
        let config = self.config()?;

        let mut engine = Engine::new(self.deps.clone())
            .with_profiles(ProfileStore::for_inputs(&self.inputs))
            .with_host_key_prompts(self.host_keys.clone());
        // A Dry Run is offline and records nothing: no Data Directory, no
        // run lock, no Upload State.
        let mut run_lock = None;
        if mode != RunMode::DryRun {
            let data_dir = data_dir_of(&config)?;
            run_lock = Some(RunLock::acquire(&data_dir).map_err(|e| match e {
                LockError::Held { .. } => AppError::new(AppErrorCode::LockHeld, e.to_string()),
                _ => io_error(e),
            })?);
            engine = engine.with_state(self.state_in(&data_dir)?);
        }

        let mut handle = engine.start(RunRequest {
            config,
            mode,
            sources,
        });
        let run_id = handle.run_id();
        let mut events = handle.events();
        let mut progress = handle.progress();
        *current = Some(Current {
            run_id,
            backlog: Vec::new(),
            latest: progress.latest(),
            sink: Some(sink),
            cancel: handle.cancel_token(),
            finished: false,
        });
        drop(current);

        let hub = self.clone();
        tokio::spawn(async move {
            let (mut events_open, mut progress_open) = (true, true);
            let mut saw_finished = false;
            while events_open || progress_open {
                tokio::select! {
                    event = events.recv(), if events_open => match event {
                        Some(event) => {
                            saw_finished |= matches!(event, RunEvent::Finished { .. });
                            hub.push_event(run_id, event);
                        }
                        None => events_open = false,
                    },
                    snapshot = progress.changed(), if progress_open => match snapshot {
                        Some(snapshot) => hub.push_progress(run_id, snapshot),
                        None => progress_open = false,
                    },
                }
            }
            let result = handle.join().await;
            drop(run_lock);
            if !saw_finished {
                // The Run panicked: the window still learns how it ended.
                hub.push_event(run_id, RunEvent::Finished { result });
            }
            if let Some(c) = hub.lock().as_mut().filter(|c| c.run_id == run_id) {
                c.finished = true;
            }
        });
        Ok(run_id)
    }

    fn config(&self) -> Result<Config, AppError> {
        let loaded = load(&self.inputs);
        let errors: Vec<String> = loaded
            .problems()
            .iter()
            .filter(|p| p.severity == Severity::Error)
            .map(ToString::to_string)
            .collect();
        loaded
            .into_config()
            .map_err(|_| AppError::new(AppErrorCode::ConfigError, errors.join("\n")))
    }

    /// The Upload State in `data_dir`, opened once and shared by Runs and
    /// History.
    fn state_in(&self, data_dir: &Path) -> Result<StateStore, AppError> {
        let mut cached = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((dir, state)) = cached.as_ref()
            && dir == data_dir
        {
            return Ok(state.clone());
        }
        let state = StateStore::open_in(data_dir).map_err(io_error)?;
        *cached = Some((data_dir.to_owned(), state.clone()));
        Ok(state)
    }

    /// The Upload State History reads: the configured Data Directory's.
    fn history_state(&self) -> Result<StateStore, AppError> {
        let config = self.config()?;
        self.state_in(&data_dir_of(&config)?)
    }

    /// The Plan Summary of the latest Dry Run since the app launched.
    pub fn latest_plan_summary(&self) -> Option<PlanSummary> {
        self.latest_plan
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Writes the latest Dry Run's Plan Summary (masked JSON) to `path`.
    pub fn export_plan_summary(&self, path: &Path) -> Result<(), AppError> {
        let summary = self.latest_plan_summary().ok_or_else(|| {
            AppError::new(
                AppErrorCode::NotFound,
                "no Plan Summary yet: start a Dry Run first",
            )
        })?;
        std::fs::write(path, summary.to_json())
            .map_err(|e| io_error(format!("{}: {e}", path.display())))
    }

    /// Answers the host-key question of Run `run_id`. Accepting first saves
    /// the key as `sftp.host_key_fingerprint` in the User Overrides file, so
    /// later Runs do not ask again.
    pub fn confirm_host_key(&self, run_id: RunId, accept: bool) -> Result<(), AppError> {
        let question = self
            .host_keys
            .pending()
            .filter(|q| q.run_id == run_id)
            .ok_or_else(|| {
                AppError::new(
                    AppErrorCode::NotFound,
                    format!("Run {run_id} is not waiting for a host-key answer"),
                )
            })?;
        let decision = if accept {
            crate::view::save_host_key(&self.inputs, &question.sha256)?;
            HostKeyDecision::Accept
        } else {
            HostKeyDecision::Reject
        };
        if self.host_keys.answer(run_id, decision) {
            Ok(())
        } else {
            Err(AppError::new(
                AppErrorCode::NotFound,
                format!("Run {run_id} is no longer waiting"),
            ))
        }
    }

    /// Connects once to the saved Destination (its authentication, host-key
    /// pin and key exchange policy) and closes again. A configuration with
    /// errors is an [`AppError`]; a failed connection is a [`ConnectionTest`]
    /// that is not `ok`.
    pub async fn test_connection(&self) -> Result<ConnectionTest, AppError> {
        let config = self.config()?;
        let checked = sftpuploader_engine::connection::check_connection(
            self.deps.remote.as_ref(),
            &config.sftp,
            self.deps.secrets.as_ref(),
        )
        .await;
        Ok(match checked {
            Ok(check) => ConnectionTest {
                ok: true,
                message: check.to_string(),
                presented_host_key: None,
            },
            Err(e) => ConnectionTest {
                ok: false,
                message: e.to_string(),
                presented_host_key: e.presented_host_key.map(|k| k.sha256),
            },
        })
    }

    /// The Run History of the Data Directory, newest first: every account's
    /// and every surface's Runs. Blocking (SQLite).
    pub fn list_runs(&self) -> Result<Vec<RunSummary>, AppError> {
        let state = self.history_state()?;
        let runs = state.list_runs().map_err(io_error)?;
        Ok(runs.into_iter().map(RunSummary::from).collect())
    }

    /// The local per-file Report of the past Run `run_id`. Blocking (SQLite).
    pub fn list_run_files(&self, run_id: RunId) -> Result<Vec<RunFileRow>, AppError> {
        let state = self.history_state()?;
        if state.run(run_id).map_err(io_error)?.is_none() {
            return Err(AppError::new(
                AppErrorCode::NotFound,
                format!("no Run {run_id} in the Run History"),
            ));
        }
        let files = state.run_files(run_id).map_err(io_error)?;
        Ok(files.into_iter().map(RunFileRow::from).collect())
    }

    /// The files the running Run `run_id` (any process's) is uploading now,
    /// as Report lines with outcome Uploading; History polls it about once
    /// a second while a running Run's Report is open. Blocking (SQLite).
    pub fn list_file_progress(&self, run_id: RunId) -> Result<Vec<RunFileRow>, AppError> {
        let state = self.history_state()?;
        let files = state.in_flight(run_id).map_err(io_error)?;
        Ok(files
            .into_iter()
            .map(|f| RunFileRow {
                source: f.source,
                path: f.relative_path,
                outcome: FileOutcome::Uploading,
                reason: None,
                bytes_sent: None,
            })
            .collect())
    }

    /// Asks Run `run_id` to cancel: this window's own Run at once, another
    /// process's through the Upload State (it stops within its cancel
    /// poll). False when no such Run is running.
    pub async fn request_cancel(&self, run_id: RunId) -> Result<bool, AppError> {
        if self.cancel(run_id).is_ok() {
            return Ok(true);
        }
        let state = self.history_state()?;
        Engine::new(self.deps.clone())
            .with_state(state)
            .request_cancel(run_id)
            .await
            .map_err(io_error)
    }

    fn push_event(&self, run_id: RunId, event: RunEvent) {
        // The Run's log lines (file and window levels per the settings).
        sftpuploader_engine::logging::log_run_event(&event);
        if let RunEvent::PlanSummary { summary } = &event {
            *self.latest_plan.lock().unwrap_or_else(|e| e.into_inner()) = Some(summary.clone());
        }
        let mut current = self.lock();
        let Some(c) = current.as_mut().filter(|c| c.run_id == run_id) else {
            return;
        };
        if c.sink.as_ref().is_some_and(|s| !s.event(&event)) {
            c.sink = None;
        }
        c.backlog.push(event);
    }

    fn push_progress(&self, run_id: RunId, snapshot: ProgressSnapshot) {
        let mut current = self.lock();
        let Some(c) = current.as_mut().filter(|c| c.run_id == run_id) else {
            return;
        };
        if c.sink.as_ref().is_some_and(|s| !s.progress(&snapshot)) {
            c.sink = None;
        }
        c.latest = snapshot;
    }

    /// Re-attaches a (reloaded) window to the current or last Run: replays
    /// its events, sends the latest snapshot, then streams to `sink` only.
    /// `None` when no Run has started since the app launched.
    pub fn attach(&self, sink: RunSink) -> Option<AttachedRun> {
        let mut current = self.lock();
        let c = current.as_mut()?;
        for event in &c.backlog {
            sink.event(event);
        }
        sink.progress(&c.latest);
        c.sink = Some(sink);
        Some(AttachedRun {
            run_id: c.run_id,
            finished: c.finished,
        })
    }

    /// Asks the active Run `run_id` to stop (it ends with exit code 130).
    pub fn cancel(&self, run_id: RunId) -> Result<(), AppError> {
        match self.lock().as_ref() {
            Some(c) if c.run_id == run_id && !c.finished => {
                c.cancel.cancel();
                Ok(())
            }
            _ => Err(AppError::new(
                AppErrorCode::NotFound,
                format!("no active Run {run_id}"),
            )),
        }
    }
}
