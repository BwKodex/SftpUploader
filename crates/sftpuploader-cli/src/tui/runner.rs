//! Starts and follows Runs for the terminal UI. One Run at a time; each Run
//! holds the run lock of the Data Directory while it runs, like a Headless
//! Run. Every page reaches it through [`super::Context`].

use std::sync::Arc;

use sftpuploader_core::config::edit::SettingsEditor;
use sftpuploader_core::config::{Config, ConfigInputs, Severity, load};
use sftpuploader_engine::data_dir::RunLock;
use sftpuploader_engine::host_key::{HostKeyDecision, HostKeyPrompts, HostKeyQuestion};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{
    Engine, EngineDeps, ProgressSnapshot, ProgressWatch, RunEvent, RunEvents, RunHandle, RunId,
    RunMode, RunRequest, RunResult, SourceSelection,
};

use super::log::Log;

/// Saves an accepted host key through the settings editor, into the User
/// Overrides (a per-user choice).
fn save_host_key(inputs: &ConfigInputs, fingerprint: &str) -> Result<(), String> {
    let mut editor = SettingsEditor::open(inputs).map_err(|e| e.to_string())?;
    editor
        .set_for_user(
            "sftp.host_key_fingerprint",
            toml::Value::String(fingerprint.to_owned()),
        )
        .map_err(|e| e.to_string())?;
    editor.save().map(|_| ()).map_err(|e| e.to_string())
}

/// A Run that has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedRun {
    pub mode: RunMode,
    pub result: RunResult,
}

struct ActiveRun {
    mode: RunMode,
    handle: RunHandle,
    events: RunEvents,
    progress: ProgressWatch,
    /// Released when the Run ends.
    _lock: RunLock,
}

/// Owns the engine, the merged configuration and the active Run.
pub struct Runner {
    runtime: tokio::runtime::Handle,
    deps: EngineDeps,
    inputs: ConfigInputs,
    config: Option<Config>,
    active: Option<ActiveRun>,
    last: Option<FinishedRun>,
    /// Where a Run parks its first-connection host-key question.
    host_keys: HostKeyPrompts,
    /// Bumped on every configuration reload (Settings reopens on it).
    generation: u64,
}

impl Runner {
    /// Loads the configuration from `inputs`; its problems go to `log`.
    pub fn new(
        runtime: tokio::runtime::Handle,
        deps: EngineDeps,
        inputs: ConfigInputs,
        log: &mut Log,
    ) -> Runner {
        let mut runner = Runner {
            runtime,
            deps,
            inputs,
            config: None,
            active: None,
            last: None,
            host_keys: HostKeyPrompts::new(),
            generation: 0,
        };
        runner.reload_config(log);
        runner
    }

    /// The merged configuration, `None` while it has errors.
    pub fn config(&self) -> Option<&Config> {
        self.config.as_ref()
    }

    /// The inputs the configuration is loaded from (for the Settings page).
    pub fn config_inputs(&self) -> &ConfigInputs {
        &self.inputs
    }

    /// Loads the configuration again (after Settings saved it). Problems
    /// go to `log`; with errors, Runs cannot start until they are fixed.
    pub fn reload_config(&mut self, log: &mut Log) {
        let loaded = load(&self.inputs);
        for problem in loaded.problems() {
            match problem.severity {
                Severity::Error => log.error(format!("config {problem}")),
                _ => log.warn(format!("config {problem}")),
            }
        }
        self.config = loaded.into_config().ok();
        self.generation += 1;
    }

    /// Changes each time the configuration is loaded again.
    pub fn config_generation(&self) -> u64 {
        self.generation
    }

    /// Checks the connection to `config`'s Destination on the runtime
    /// (connect, authenticate, pin check, disconnect). The answer arrives
    /// on the returned channel: Ok(what) or Err(why).
    pub fn check_connection(
        &self,
        config: &Config,
    ) -> std::sync::mpsc::Receiver<Result<String, String>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let sftp = config.sftp.clone();
        let remote = self.deps.remote.clone();
        let secrets = self.deps.secrets.clone();
        let timeout = std::time::Duration::from_secs(sftp.connect_timeout_seconds.max(1) + 5);
        self.runtime.spawn(async move {
            let target = format!(
                "{}:{}",
                sftp.host.as_deref().unwrap_or("(no host)"),
                sftp.port
            );
            let result = match tokio::time::timeout(timeout, remote.connect(&sftp, &*secrets)).await
            {
                Ok(Ok(_session)) => Ok(format!("connected to {target}")),
                Ok(Err(e)) => Err(format!("cannot connect to {target}: {e}")),
                Err(_) => Err(format!("cannot connect to {target}: timed out")),
            };
            let _ = tx.send(result);
        });
        rx
    }

    /// The host-key question the active Run waits on, if any.
    pub fn host_key_question(&self) -> Option<HostKeyQuestion> {
        self.host_keys.pending()
    }

    /// Answers the host-key question. Accepted keys are saved as
    /// `sftp.host_key_fingerprint` in this account's User Overrides (the
    /// Run itself goes on either way); a failed save goes to `log`.
    pub fn answer_host_key(&mut self, accept: bool, log: &mut Log) {
        let Some(question) = self.host_keys.pending() else {
            return;
        };
        if accept {
            match save_host_key(&self.inputs, &question.sha256) {
                Ok(()) => {
                    log.info(format!(
                        "trusted host key {} of {}; saved to your User Overrides",
                        question.sha256, question.host
                    ));
                    self.reload_config(log);
                }
                Err(message) => log.error(format!(
                    "trusted host key {} for this Run only: {message}",
                    question.sha256
                )),
            }
        } else {
            log.warn(format!("host key {} rejected", question.sha256));
        }
        let decision = if accept {
            HostKeyDecision::Accept
        } else {
            HostKeyDecision::Reject
        };
        self.host_keys.answer(question.run_id, decision);
    }

    pub fn is_running(&self) -> bool {
        self.active.is_some()
    }

    /// The mode of the active Run.
    pub fn active_mode(&self) -> Option<&RunMode> {
        self.active.as_ref().map(|run| &run.mode)
    }

    /// The id of the active Run.
    pub fn active_run_id(&self) -> Option<RunId> {
        self.active.as_ref().map(|run| run.handle.run_id())
    }

    /// Asks Run `run_id` to cancel: the active Run of this terminal UI
    /// directly, any other one (another process, another account) through
    /// the Upload State, which that Run polls. Returns true when asked.
    pub fn request_cancel(&self, state: &StateStore, run_id: RunId, log: &mut Log) -> bool {
        if self.active_run_id() == Some(run_id) {
            self.cancel();
            log.info("cancelling the Run");
            return true;
        }
        let engine = Engine::new(self.deps.clone()).with_state(state.clone());
        match self.runtime.block_on(engine.request_cancel(run_id)) {
            Ok(true) => {
                log.info(format!("cancel requested for Run {run_id}"));
                true
            }
            Ok(false) => {
                log.warn(format!("Run {run_id} is not running"));
                false
            }
            Err(e) => {
                log.error(format!("cannot request cancel: {e}"));
                false
            }
        }
    }

    /// The latest progress snapshot of the active Run.
    pub fn progress(&self) -> Option<ProgressSnapshot> {
        self.active.as_ref().map(|run| run.progress.latest())
    }

    /// The last Run this terminal UI started that has ended.
    pub fn last_run(&self) -> Option<&FinishedRun> {
        self.last.as_ref()
    }

    /// Starts a Run. Returns false, with the reason in `log`, when it
    /// cannot: a Run is active, the configuration has errors, there is no
    /// Data Directory or another Run holds the run lock.
    pub fn start(&mut self, mode: RunMode, sources: SourceSelection, log: &mut Log) -> bool {
        if self.active.is_some() {
            log.warn("a Run is already in progress");
            return false;
        }
        let Some(config) = self.config.clone() else {
            log.error("the configuration has errors; fix them in Settings first");
            return false;
        };
        let (lock, state) = match crate::open_data_dir(&config.data_dir()) {
            Ok(opened) => opened,
            Err((_, message)) => {
                log.error(message);
                return false;
            }
        };
        let _runtime = self.runtime.enter();
        let engine = Engine::new(self.deps.clone())
            .with_state(state)
            .with_host_key_decider(Arc::new(self.host_keys.clone()));
        let mut handle = engine.start(RunRequest {
            config,
            mode: mode.clone(),
            sources,
        });
        self.active = Some(ActiveRun {
            mode,
            events: handle.events(),
            progress: handle.progress(),
            handle,
            _lock: lock,
        });
        true
    }

    /// Asks the active Run to stop. False when no Run is active.
    pub fn cancel(&self) -> bool {
        match &self.active {
            Some(run) => {
                run.handle.cancel();
                true
            }
            None => false,
        }
    }

    /// The events that arrived since the last call. Once the Run has ended
    /// (its `Finished` event is among them, or it panicked and sent none) the
    /// run lock is released and [`Runner::last_run`] reports it.
    ///
    /// # Panics
    /// When called from inside an async task (it may wait for a panicked
    /// Run's task to be joined).
    pub fn drain(&mut self) -> Vec<RunEvent> {
        let Some(run) = &mut self.active else {
            return Vec::new();
        };
        // Checked before reading, so every event of an ended Run is read.
        let ended = run.handle.is_finished();
        let mut events = Vec::new();
        let mut finished = None;
        while let Some(event) = run.events.try_recv() {
            if let RunEvent::Finished { result } = &event {
                finished = Some(result.clone());
            }
            events.push(event);
        }
        if finished.is_some() || ended {
            let run = self.active.take().expect("active run");
            let result = match finished {
                Some(result) => result,
                // A panicked Run: `join` reports exit code 70.
                None => self.runtime.block_on(run.handle.join()),
            };
            self.last = Some(FinishedRun {
                mode: run.mode,
                result,
            });
        }
        events
    }
}
