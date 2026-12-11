//! A Run keeps a heartbeat, recovers crashed Runs when it starts, and stops
//! with exit 130 when another process asks it to cancel.

use std::sync::Arc;
use std::time::Duration;

use sftpuploader_core::config::Config;
use sftpuploader_engine::data_dir::staging_area;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::state::{InFlight, RunRecord, RunStatus, StateStore};
use sftpuploader_engine::{
    Engine, EngineDeps, ExitCode, RunEvent, RunHandle, RunRequest, RunResult, Totals,
};
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

const T0: OffsetDateTime = datetime!(2026-12-11 10:00:00 UTC);

const CONFIG: &str = r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[state]
heartbeat_seconds = 1
cancel_poll_seconds = 1

[[source]]
name = "alpha"
"#;

struct World {
    remote: FakeRemote,
    source: FakeSource,
    clock: FakeClock,
    store: StateStore,
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            remote: FakeRemote::new(),
            source: FakeSource::new().file("hello.txt", b"hello world"),
            clock: FakeClock::at(T0),
            store: StateStore::open_in(dir.path()).unwrap(),
            dir,
        }
    }

    fn start(&self) -> RunHandle {
        Engine::new(EngineDeps {
            remote: Arc::new(self.remote.clone()),
            sources: Arc::new(FakeSources::new().with("alpha", self.source.clone())),
            clock: Arc::new(self.clock.clone()),
            secrets: Arc::new(FakeSecrets::new()),
        })
        .with_state(self.store.clone())
        .start(RunRequest::upload(Config::from_toml_str(CONFIG).unwrap()))
    }

    async fn run(&self) -> (RunResult, Vec<RunEvent>) {
        let mut handle = self.start();
        let mut events = handle.events();
        let mut all = Vec::new();
        while let Some(event) = events.recv().await {
            all.push(event);
        }
        (handle.join().await, all)
    }

    /// A Run that crashed at `T0` while uploading `big.bin`.
    async fn crashed_run(&self) -> Uuid {
        let id = Uuid::from_u128(7);
        self.store.record_run_started(&RunRecord {
            run_id: id,
            mode: "upload".to_owned(),
            retry_of: None,
            started_by: "operator".to_owned(),
            machine: "host".to_owned(),
            started_at: T0,
            finished_at: None,
            status: RunStatus::Running,
            exit_code: None,
            totals: Totals::default(),
        });
        self.store.record_in_flight(
            id,
            &InFlight {
                destination: "sftp.example.invalid:22".to_owned(),
                source: "alpha".to_owned(),
                relative_path: "big.bin".to_owned(),
                partial_path: Some("/upload/alpha/big.bin.part".to_owned()),
            },
        );
        self.store.flush().await.unwrap();
        self.remote.put("/upload/alpha/big.bin.part", b"half");
        std::fs::create_dir_all(staging_area(self.dir.path(), id).join("x")).unwrap();
        id
    }

    fn status(&self, id: Uuid) -> RunStatus {
        self.store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.run_id == id)
            .unwrap()
            .status
    }
}

fn warnings(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Warning { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_new_run_recovers_a_crashed_run_its_staging_area_and_partial_file() {
    let world = World::new();
    let crashed = world.crashed_run().await;
    world.clock.set(T0 + Duration::from_secs(5 * 60));

    let (result, events) = world.run().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(world.status(crashed), RunStatus::Abandoned);
    assert!(
        !staging_area(world.dir.path(), crashed).exists(),
        "Staging Area removed"
    );
    assert_eq!(world.remote.object("/upload/alpha/big.bin.part"), None);
    assert!(world.remote.object("/upload/alpha/hello.txt").is_some());
    let warnings = warnings(&events);
    assert!(
        warnings.iter().any(|w| w.contains(&crashed.to_string())),
        "{warnings:?}"
    );
}

#[tokio::test]
async fn a_crashed_runs_partial_file_on_another_destination_is_left_alone() {
    let world = World::new();
    let crashed = world.crashed_run().await;
    world.clock.set(T0 + Duration::from_secs(5 * 60));
    let other = CONFIG.replace("sftp.example.invalid", "other.example.invalid");

    let mut handle = Engine::new(EngineDeps {
        remote: Arc::new(world.remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", world.source.clone())),
        clock: Arc::new(world.clock.clone()),
        secrets: Arc::new(FakeSecrets::new()),
    })
    .with_state(world.store.clone())
    .start(RunRequest::upload(Config::from_toml_str(&other).unwrap()));
    let _ = handle.events();
    handle.join().await;

    assert_eq!(world.status(crashed), RunStatus::Abandoned);
    assert!(world.remote.object("/upload/alpha/big.bin.part").is_some());
}

#[tokio::test]
async fn a_running_run_with_a_fresh_heartbeat_is_not_recovered() {
    let world = World::new();
    let alive = world.crashed_run().await;
    world
        .store
        .record_heartbeat(alive, T0 + Duration::from_secs(4 * 60));
    world.clock.set(T0 + Duration::from_secs(5 * 60));

    let (_, events) = world.run().await;

    assert_eq!(world.status(alive), RunStatus::Running);
    assert!(world.remote.object("/upload/alpha/big.bin.part").is_some());
    assert!(warnings(&events).is_empty());
}

/// Real time: the heartbeat and cancel poll run every second.
fn slow_world() -> World {
    let world = World::new();
    world.source.set_file("big.bin", &[7u8; 64], T0);
    world.remote.ack_slowly(8, Duration::from_millis(400));
    world
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_run_keeps_its_heartbeat_fresh() {
    let world = slow_world();
    let mut handle = world.start();
    let run_id = handle.run_id();
    let _events = handle.events();

    let later = T0 + Duration::from_secs(10 * 60);
    world.clock.set(later);
    tokio::time::sleep(Duration::from_millis(1600)).await;
    world.store.flush().await.unwrap();

    let recovery = world
        .store
        .recover_abandoned(later, Duration::from_secs(60), Uuid::from_u128(1))
        .await
        .unwrap();
    assert!(recovery.abandoned.is_empty(), "{recovery:?}");
    assert_eq!(world.status(run_id), RunStatus::Running);
    handle.cancel();
    handle.join().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_request_from_another_process_stops_the_run_with_exit_130() {
    let world = slow_world();
    let mut handle = world.start();
    let run_id = handle.run_id();
    let _events = handle.events();
    tokio::time::sleep(Duration::from_millis(300)).await;
    world.store.flush().await.unwrap();

    let other = StateStore::open_in(world.dir.path()).unwrap();
    assert!(other.request_cancel(run_id, T0).await.unwrap());
    let result = tokio::time::timeout(Duration::from_secs(5), handle.join())
        .await
        .expect("cancelled within the poll interval");

    assert_eq!(result.exit_code, ExitCode::Cancelled);
    let run = world
        .store
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.run_id == run_id)
        .unwrap();
    assert_eq!(run.status, RunStatus::Finished);
    assert_eq!(run.exit_code, Some(130));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_runs_partial_file_is_cleaned_up_by_the_next_run() {
    let world = slow_world();
    let mut handle = world.start();
    let _events = handle.events();
    tokio::time::sleep(Duration::from_millis(500)).await;
    handle.cancel();
    assert_eq!(handle.join().await.exit_code, ExitCode::Cancelled);
    world.remote.put("/upload/alpha/big.bin.part", b"half");

    // Gone from the Source: only the recovery can remove its partial file.
    world.source.remove_file("big.bin");
    world.remote.ack_slowly(1024, Duration::ZERO);
    let (result, _) = world.run().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(world.remote.object("/upload/alpha/big.bin.part"), None);
}
