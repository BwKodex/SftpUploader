//! Shared test world for the run hub tests: a config with two Sources over
//! fake adapters, a Data Directory, a User Overrides file, and a sink that
//! records what the window would get.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sftpuploader_app::hub::{RunHub, RunSink, StartRun, StartRunMode};
use sftpuploader_core::config::ConfigInputs;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::{EngineDeps, FileOutcome, ProgressSnapshot, RunEvent, RunResult};
use time::macros::datetime;
use tokio::sync::Notify;

#[derive(Default)]
pub struct Recorder {
    pub events: Mutex<Vec<RunEvent>>,
    pub progress: Mutex<Vec<ProgressSnapshot>>,
    finished: Notify,
}

impl Recorder {
    /// The window this recorder stands in for.
    pub fn sink(self: &Arc<Self>) -> RunSink {
        let (events, progress) = (self.clone(), self.clone());
        RunSink::new(
            move |event| {
                events.events.lock().unwrap().push(event.clone());
                if matches!(event, RunEvent::Finished { .. }) {
                    events.finished.notify_one();
                }
                true
            },
            move |snapshot| {
                progress.progress.lock().unwrap().push(snapshot.clone());
                true
            },
        )
    }

    pub async fn result(&self) -> RunResult {
        loop {
            let notified = self.finished.notified();
            if let Some(result) = self.finished_result() {
                return result;
            }
            tokio::time::timeout(Duration::from_secs(20), notified)
                .await
                .unwrap_or_else(|_| panic!("the Run finishes: {:#?}", self.events()));
        }
    }

    pub fn finished_result(&self) -> Option<RunResult> {
        self.events.lock().unwrap().iter().find_map(|e| match e {
            RunEvent::Finished { result } => Some(result.clone()),
            _ => None,
        })
    }

    pub fn events(&self) -> Vec<RunEvent> {
        self.events.lock().unwrap().clone()
    }
}

pub struct World {
    pub dir: tempfile::TempDir,
    pub data: PathBuf,
    pub config: PathBuf,
    pub overrides: PathBuf,
    pub remote: FakeRemote,
}

impl World {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let config = dir.path().join("config.toml");
        write_config(&config, &data, dir.path());
        let overrides = dir.path().join("user").join("overrides.toml");
        Self {
            dir,
            data,
            config,
            overrides,
            remote: FakeRemote::new(),
        }
    }

    pub fn hub(&self) -> RunHub {
        let sources = FakeSources::new()
            .with(
                "alpha",
                FakeSource::new()
                    .file("a1.txt", b"alpha one")
                    .file("a2.txt", b"alpha two"),
            )
            .with("beta", FakeSource::new().file("b1.txt", b"beta one"));
        self.hub_with(sources)
    }

    /// A hub over other fake Sources.
    pub fn hub_with(&self, sources: FakeSources) -> RunHub {
        let deps = EngineDeps {
            remote: Arc::new(self.remote.clone()),
            sources: Arc::new(sources),
            clock: Arc::new(FakeClock::at(datetime!(2026-12-01 10:00 UTC))),
            secrets: Arc::new(FakeSecrets::new()),
        };
        RunHub::new(deps, self.inputs())
    }
}

impl World {
    pub fn inputs(&self) -> ConfigInputs {
        inputs(&self.config, &self.overrides)
    }
}

pub fn inputs(config: &Path, overrides: &Path) -> ConfigInputs {
    ConfigInputs {
        machine_config: Some(config.to_path_buf()),
        machine_config_required: true,
        user_overrides: Some(overrides.to_path_buf()),
        env: Vec::new(),
        flags: Vec::new(),
    }
}

pub fn write_config(path: &Path, data: &Path, root: &Path) {
    let toml_path = |p: &Path| toml::Value::String(p.to_string_lossy().into_owned());
    std::fs::write(
        path,
        format!(
            "schema_version = 1\n\
             [sftp]\nhost = \"sftp.example.invalid\"\nusername = \"u\"\nremote_root = \"/upload\"\n\
             [state]\npath = {data}\n\
             [[source]]\nname = \"alpha\"\ndirectory = {a}\n\
             [[source]]\nname = \"beta\"\ndirectory = {b}\n",
            data = toml_path(data),
            a = toml_path(&root.join("a")),
            b = toml_path(&root.join("b")),
        ),
    )
    .unwrap();
}

pub fn upload(sources: Option<&[&str]>) -> StartRun {
    StartRun {
        mode: StartRunMode::Upload,
        sources: sources.map(|s| s.iter().map(|n| n.to_string()).collect()),
    }
}

pub fn uploaded_paths(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::FileOutcome {
                path,
                outcome: FileOutcome::Succeeded,
                ..
            } => Some(path.clone()),
            _ => None,
        })
        .collect()
}
