//! Cancel through the engine API: a surface asks a Run to cancel, possibly
//! one in another process sharing the Data Directory (the History page's
//! cancel). Real time: the cancel poll runs every second.

use std::sync::Arc;
use std::time::Duration;

use sftpuploader_core::config::Config;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, ExitCode, HistoryError, RunRequest};
use time::macros::datetime;
use uuid::Uuid;

const CONFIG: &str = r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[state]
cancel_poll_seconds = 1

[[source]]
name = "alpha"
"#;

fn engine(remote: &FakeRemote, state: Option<StateStore>) -> Engine {
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(
            FakeSources::new().with("alpha", FakeSource::new().file("big.bin", &[7u8; 64])),
        ),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    });
    match state {
        Some(state) => engine.with_state(state),
        None => engine,
    }
}

const HELPER_DIR: &str = "CANCEL_REQUEST_TEST_DATA_DIR";
const HELPER_RUN: &str = "CANCEL_REQUEST_TEST_RUN_ID";

/// The other process: this test binary run again with [`HELPER_DIR`] and
/// [`HELPER_RUN`] set. It asks the Run to cancel through its own engine and
/// exits 0 when the request was accepted.
#[tokio::test]
#[ignore = "helper process of the cross-process cancel test"]
async fn cancel_request_helper_process() {
    let (Some(dir), Some(run_id)) = (std::env::var_os(HELPER_DIR), std::env::var(HELPER_RUN).ok())
    else {
        return;
    };
    let engine = engine(
        &FakeRemote::new(),
        Some(StateStore::open_in(dir.as_ref()).unwrap()),
    );
    let run_id = Uuid::parse_str(&run_id).unwrap();
    assert_eq!(engine.request_cancel(run_id).await, Ok(true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_requested_by_another_process_stops_the_run_within_the_poll_interval() {
    let dir = tempfile::tempdir().unwrap();
    let remote = FakeRemote::new();
    remote.ack_slowly(8, Duration::from_millis(400));
    let running = engine(&remote, Some(StateStore::open_in(dir.path()).unwrap()));
    let mut handle = running.start(RunRequest::upload(Config::from_toml_str(CONFIG).unwrap()));
    let _events = handle.events();
    // Let the Run's start reach the database (committed in 250 ms batches).
    tokio::time::sleep(Duration::from_millis(400)).await;

    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "cancel_request_helper_process",
            "--ignored",
            "--nocapture",
        ])
        .env(HELPER_DIR, dir.path())
        .env(HELPER_RUN, handle.run_id().to_string());
    let requester = tokio::task::spawn_blocking(move || command.output())
        .await
        .unwrap()
        .unwrap();
    let output = String::from_utf8_lossy(&requester.stdout);
    assert!(
        requester.status.success() && output.contains("1 passed"),
        "the requesting process failed: {output}"
    );
    let result = tokio::time::timeout(Duration::from_secs(3), handle.join())
        .await
        .expect("honoured within the poll interval (1 s)");

    assert_eq!(result.exit_code, ExitCode::Cancelled);
}

#[tokio::test]
async fn a_cancel_request_for_a_run_that_is_not_running_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let remote = FakeRemote::new();
    let engine = engine(&remote, Some(StateStore::open_in(dir.path()).unwrap()));
    let finished = engine
        .start(RunRequest::upload(Config::from_toml_str(CONFIG).unwrap()))
        .join()
        .await;

    assert_eq!(engine.request_cancel(finished.run_id).await, Ok(false));
    assert_eq!(engine.request_cancel(Uuid::from_u128(5)).await, Ok(false));
}

#[tokio::test]
async fn a_cancel_request_needs_the_upload_state() {
    let engine = engine(&FakeRemote::new(), None);

    assert_eq!(
        engine.request_cancel(Uuid::from_u128(5)).await,
        Err(HistoryError::NoState)
    );
}
