//! The GUI's run hub: the engine in-process behind the IPC commands. A Run's
//! events and progress reach the window over a sink (two Tauri Channels in
//! the app); a reloaded window re-attaches and gets the events so far again.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sftpuploader_app::hub::{AppErrorCode, RunHub, RunSink, StartRun, StartRunMode};
use sftpuploader_core::config::ConfigInputs;
use sftpuploader_engine::data_dir::RunLock;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::{
    EngineDeps, ExitCode, FileOutcome, Phase, ProgressSnapshot, RunEvent, RunResult,
};
use time::macros::datetime;
use tokio::sync::Notify;

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<RunEvent>>,
    progress: Mutex<Vec<ProgressSnapshot>>,
    finished: Notify,
}

impl RunSink for Recorder {
    fn event(&self, event: &RunEvent) -> bool {
        self.events.lock().unwrap().push(event.clone());
        if matches!(event, RunEvent::Finished { .. }) {
            self.finished.notify_one();
        }
        true
    }

    fn progress(&self, snapshot: &ProgressSnapshot) -> bool {
        self.progress.lock().unwrap().push(snapshot.clone());
        true
    }
}

impl Recorder {
    async fn result(&self) -> RunResult {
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

    fn finished_result(&self) -> Option<RunResult> {
        self.events.lock().unwrap().iter().find_map(|e| match e {
            RunEvent::Finished { result } => Some(result.clone()),
            _ => None,
        })
    }

    fn events(&self) -> Vec<RunEvent> {
        self.events.lock().unwrap().clone()
    }
}

struct World {
    _dir: tempfile::TempDir,
    data: PathBuf,
    config: PathBuf,
    remote: FakeRemote,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let config = dir.path().join("config.toml");
        write_config(&config, &data, dir.path());
        Self {
            _dir: dir,
            data,
            config,
            remote: FakeRemote::new(),
        }
    }

    fn hub(&self) -> RunHub {
        let sources = FakeSources::new()
            .with(
                "alpha",
                FakeSource::new()
                    .file("a1.txt", b"alpha one")
                    .file("a2.txt", b"alpha two"),
            )
            .with("beta", FakeSource::new().file("b1.txt", b"beta one"));
        let deps = EngineDeps {
            remote: Arc::new(self.remote.clone()),
            sources: Arc::new(sources),
            clock: Arc::new(FakeClock::at(datetime!(2026-12-01 10:00 UTC))),
            secrets: Arc::new(FakeSecrets::new()),
        };
        RunHub::new(deps, inputs(&self.config))
    }
}

fn inputs(config: &Path) -> ConfigInputs {
    ConfigInputs {
        machine_config: Some(config.to_path_buf()),
        machine_config_required: true,
        user_overrides: None,
        env: Vec::new(),
        flags: Vec::new(),
    }
}

fn write_config(path: &Path, data: &Path, root: &Path) {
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

fn upload(sources: Option<&[&str]>) -> StartRun {
    StartRun {
        mode: StartRunMode::Upload,
        sources: sources.map(|s| s.iter().map(|n| n.to_string()).collect()),
    }
}

fn uploaded_paths(events: &[RunEvent]) -> Vec<String> {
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

#[tokio::test]
async fn a_run_streams_its_events_and_progress_to_the_window() {
    let world = World::new();
    let hub = world.hub();
    let window = Arc::new(Recorder::default());

    let run_id = hub.start(upload(None), window.clone()).unwrap();
    let result = window.result().await;

    assert_eq!(result.run_id, run_id);
    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(result.totals.succeeded, 3);
    let events = window.events();
    assert!(matches!(events.first(), Some(RunEvent::Started { .. })));
    assert!(matches!(events.last(), Some(RunEvent::Finished { .. })));
    assert_eq!(uploaded_paths(&events), ["a1.txt", "a2.txt", "b1.txt"]);
    assert!(world.remote.object("/upload/alpha/a1.txt").is_some());
    // The progress channel ends on the final, clearing snapshot.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let progress = window.progress.lock().unwrap().clone();
    let last = progress.last().expect("snapshots arrive");
    assert_eq!(last.phase, Phase::Finished);
    assert!(last.active.is_empty());
}

#[tokio::test]
async fn only_the_checked_sources_are_uploaded() {
    let world = World::new();
    let hub = world.hub();
    let window = Arc::new(Recorder::default());

    hub.start(upload(Some(&["beta"])), window.clone()).unwrap();
    let result = window.result().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(uploaded_paths(&window.events()), ["b1.txt"]);
    assert!(world.remote.object("/upload/alpha/a1.txt").is_none());
}

#[tokio::test]
async fn a_reloaded_window_re_attaches_and_gets_every_event_once() {
    let world = World::new();
    world.remote.ack_slowly(512, Duration::from_millis(20));
    let hub = world.hub();
    let first = Arc::new(Recorder::default());
    let run_id = hub.start(upload(None), first.clone()).unwrap();

    // Wait until the Run is under way, then "reload": a new window attaches.
    while first.events().len() < 3 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let reloaded = Arc::new(Recorder::default());
    let attached = hub.attach(reloaded.clone()).expect("a Run is active");
    assert_eq!(attached.run_id, run_id);
    assert!(!attached.finished);
    let result = reloaded.result().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    // The reloaded window saw the whole Run, in order, with no duplicates.
    let all = reloaded.events();
    let mut expected = first.events();
    expected.truncate(all.len().min(expected.len()));
    assert_eq!(all[..expected.len()], expected[..]);
    assert_eq!(uploaded_paths(&all), ["a1.txt", "a2.txt", "b1.txt"]);
    assert_eq!(
        all.iter()
            .filter(|e| matches!(e, RunEvent::Started { .. }))
            .count(),
        1
    );
    // The replaced window gets nothing more once the new one attached.
    assert!(first.finished_result().is_none());
    assert!(
        !reloaded.progress.lock().unwrap().is_empty(),
        "the latest snapshot is sent on attach"
    );
}

#[tokio::test]
async fn attaching_without_a_run_finds_none_and_after_a_run_finds_the_finished_one() {
    let world = World::new();
    let hub = world.hub();
    assert!(hub.attach(Arc::new(Recorder::default())).is_none());

    let window = Arc::new(Recorder::default());
    let run_id = hub.start(upload(None), window.clone()).unwrap();
    window.result().await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let reloaded = Arc::new(Recorder::default());
    let attached = hub.attach(reloaded.clone()).expect("the last Run is kept");
    assert_eq!(attached.run_id, run_id);
    assert!(attached.finished);
    assert_eq!(reloaded.events(), window.events());
}

#[tokio::test]
async fn a_second_run_cannot_start_while_one_is_active() {
    let world = World::new();
    world.remote.ack_slowly(1, Duration::from_millis(50));
    let hub = world.hub();
    let window = Arc::new(Recorder::default());
    let run_id = hub.start(upload(None), window.clone()).unwrap();

    let error = hub
        .start(upload(None), Arc::new(Recorder::default()))
        .unwrap_err();

    assert_eq!(error.code, AppErrorCode::RunActive);
    hub.cancel(run_id).unwrap();
    window.result().await;
}

#[tokio::test]
async fn cancelling_ends_the_run_with_the_cancelled_exit_code() {
    let world = World::new();
    world.remote.ack_slowly(1, Duration::from_millis(50));
    let hub = world.hub();
    let window = Arc::new(Recorder::default());
    let run_id = hub.start(upload(None), window.clone()).unwrap();

    hub.cancel(run_id).unwrap();
    let result = window.result().await;

    assert_eq!(result.exit_code, ExitCode::Cancelled);
}

#[tokio::test]
async fn the_gui_takes_the_run_lock_and_a_held_lock_refuses_the_run() {
    let world = World::new();
    let held = RunLock::acquire(&world.data).unwrap();
    let hub = world.hub();

    let error = hub
        .start(upload(None), Arc::new(Recorder::default()))
        .unwrap_err();

    assert_eq!(error.code, AppErrorCode::LockHeld);
    drop(held);
    // The GUI's own Run holds the lock until it ends.
    world.remote.ack_slowly(1, Duration::from_millis(50));
    let window = Arc::new(Recorder::default());
    let run_id = hub.start(upload(None), window.clone()).unwrap();
    assert!(
        RunLock::acquire(&world.data).is_err(),
        "held by the GUI Run"
    );
    hub.cancel(run_id).unwrap();
    window.result().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(RunLock::acquire(&world.data).is_ok(), "released at the end");
}

#[tokio::test]
async fn a_missing_data_directory_is_reported_before_anything_runs() {
    let world = World::new();
    std::fs::remove_dir(&world.data).unwrap();
    let hub = world.hub();

    let error = hub
        .start(upload(None), Arc::new(Recorder::default()))
        .unwrap_err();

    assert_eq!(error.code, AppErrorCode::DataDirMissing);
    assert!(
        error.message.contains("--init-data-dir"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn a_broken_configuration_is_a_config_error() {
    let world = World::new();
    std::fs::write(&world.config, "schema_version = 1\n[sftp]\nport = \"x\"\n").unwrap();
    let hub = world.hub();

    let error = hub
        .start(upload(None), Arc::new(Recorder::default()))
        .unwrap_err();

    assert_eq!(error.code, AppErrorCode::ConfigError);
}

#[tokio::test]
async fn a_dry_run_leaves_its_plan_summary_for_latest_plan_summary() {
    let w = World::new();
    let hub = w.hub();
    assert!(hub.latest_plan_summary().is_none());
    let recorder = Arc::new(Recorder::default());
    hub.start(
        StartRun {
            mode: StartRunMode::DryRun,
            sources: None,
        },
        recorder.clone(),
    )
    .unwrap();
    assert_eq!(recorder.result().await.exit_code, ExitCode::Ok);
    assert_eq!(w.remote.connections(), 0);
    let summary = hub.latest_plan_summary().expect("the Dry Run's summary");
    let names: Vec<&str> = summary.sources.iter().map(|s| s.source.as_str()).collect();
    assert_eq!(names, ["alpha", "beta"]);
    assert_eq!(summary.sources[0].files, 2);
}
