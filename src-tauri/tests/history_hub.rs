//! The run hub behind History, retry, the host-key prompt and the Plan
//! Summary export, and Dry Runs that need no Data Directory.

mod support;

use std::sync::Arc;
use std::time::Duration;

use sftpuploader_app::history::RunState;
use sftpuploader_app::hub::{AppErrorCode, StartRun, StartRunMode};
use sftpuploader_engine::data_dir::RunLock;
use sftpuploader_engine::fakes::{FakeSource, FakeSources};
use sftpuploader_engine::state::{RunRecord, RunStatus, StateStore};
use sftpuploader_engine::{ExitCode, FileOutcome, RunEvent, Totals};
use support::{Recorder, World, upload, uploaded_paths};
use time::macros::datetime;

const SHA256: &str = "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU";
const MD5: &str = "MD5:d4:1d:8c:d9:8f:00:b2:04:e9:80:09:98:ec:f8:42:7e";

fn dry_run() -> StartRun {
    StartRun {
        mode: StartRunMode::DryRun,
        sources: None,
    }
}

async fn wait_for(recorder: &Recorder, what: impl Fn(&RunEvent) -> bool) {
    for _ in 0..2000 {
        if recorder.events().iter().any(&what) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("never happened: {:#?}", recorder.events());
}

fn prompted(e: &RunEvent) -> bool {
    matches!(e, RunEvent::HostKeyPrompt { .. })
}

#[tokio::test]
async fn file_progress_lists_what_a_running_run_is_uploading_now() {
    let world = World::new();
    world.remote.ack_slowly(4096, Duration::from_millis(50));
    let big = vec![7u8; 64 * 1024];
    let hub = world.hub_with(FakeSources::new().with(
        "alpha",
        FakeSource::new().file("a1.txt", &big).file("a2.txt", &big),
    ));
    let window = Arc::new(Recorder::default());
    let run_id = hub.start(upload(Some(&["alpha"])), window.clone()).unwrap();

    let mut uploading = Vec::new();
    for _ in 0..500 {
        uploading = hub.list_file_progress(run_id).unwrap();
        if !uploading.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!uploading.is_empty(), "a file shows as uploading");
    for row in &uploading {
        assert_eq!(row.source, "alpha");
        assert!(["a1.txt", "a2.txt"].contains(&row.path.as_str()), "{row:?}");
        assert_eq!(row.outcome, FileOutcome::Uploading);
    }

    assert_eq!(window.result().await.exit_code, ExitCode::Ok);
    assert!(hub.list_file_progress(run_id).unwrap().is_empty());
}

#[tokio::test]
async fn a_dry_run_needs_no_data_directory_and_no_run_lock() {
    let world = World::new();
    let _held = RunLock::acquire(&world.data).unwrap();
    let hub = world.hub();

    let window = Arc::new(Recorder::default());
    hub.start(dry_run(), window.clone()).unwrap();
    assert_eq!(window.result().await.exit_code, ExitCode::Ok);

    std::fs::remove_dir_all(&world.data).ok();
    let window = Arc::new(Recorder::default());
    hub.start(dry_run(), window.clone()).unwrap();
    assert_eq!(window.result().await.exit_code, ExitCode::Ok);
    assert!(!world.data.exists(), "a Dry Run creates nothing");
}

#[tokio::test]
async fn accepting_an_unknown_host_key_saves_it_and_the_next_run_does_not_ask() {
    let world = World::new();
    world.remote.present_host_key(SHA256, MD5);
    let hub = world.hub();

    let window = Arc::new(Recorder::default());
    let run_id = hub.start(upload(None), window.clone()).unwrap();
    wait_for(&window, prompted).await;
    hub.confirm_host_key(run_id, true).unwrap();
    assert_eq!(window.result().await.exit_code, ExitCode::Ok);

    let saved = std::fs::read_to_string(&world.overrides).unwrap();
    let saved: toml::Table = saved.parse().unwrap();
    assert_eq!(
        saved["sftp"]["host_key_fingerprint"].as_str(),
        Some(SHA256),
        "{saved:?}"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let window = Arc::new(Recorder::default());
    hub.start(upload(None), window.clone()).unwrap();
    assert_eq!(window.result().await.exit_code, ExitCode::Ok);
    assert!(!window.events().iter().any(prompted));
}

#[tokio::test]
async fn rejecting_an_unknown_host_key_ends_with_exit_3_and_saves_nothing() {
    let world = World::new();
    world.remote.present_host_key(SHA256, MD5);
    let hub = world.hub();

    let window = Arc::new(Recorder::default());
    let run_id = hub.start(upload(None), window.clone()).unwrap();
    wait_for(&window, prompted).await;
    hub.confirm_host_key(run_id, false).unwrap();

    assert_eq!(window.result().await.exit_code, ExitCode::ConnectFailed);
    assert!(!world.overrides.exists());
}

#[tokio::test]
async fn answering_when_nothing_is_asked_is_not_found() {
    let world = World::new();
    let hub = world.hub();
    let error = hub
        .confirm_host_key(uuid::Uuid::new_v4(), true)
        .unwrap_err();
    assert_eq!(error.code, AppErrorCode::NotFound);
}

#[tokio::test]
async fn retry_uploads_only_the_files_that_failed() {
    let world = World::new();
    world
        .remote
        .fail_uploads_to("/upload/alpha/a2.txt", "permission denied");
    let hub = world.hub();
    let window = Arc::new(Recorder::default());
    let first = hub.start(upload(None), window.clone()).unwrap();
    assert_eq!(window.result().await.exit_code, ExitCode::SomeFailed);
    tokio::time::sleep(Duration::from_millis(50)).await;

    world.remote.stop_failing_uploads_to("/upload/alpha/a2.txt");
    let window = Arc::new(Recorder::default());
    hub.retry_failed(first, window.clone()).unwrap();

    assert_eq!(window.result().await.exit_code, ExitCode::Ok);
    assert_eq!(uploaded_paths(&window.events()), ["a2.txt"]);
}

#[tokio::test]
async fn history_lists_every_run_newest_first_including_other_accounts() {
    let world = World::new();
    let other = uuid::Uuid::new_v4();
    {
        let state = StateStore::open_in(&world.data).unwrap();
        state.record_run_started(&RunRecord {
            run_id: other,
            mode: "upload".into(),
            retry_of: None,
            started_by: "scheduler-account".into(),
            machine: "host-b".into(),
            started_at: datetime!(2026-11-30 03:00 UTC),
            finished_at: None,
            status: RunStatus::Running,
            exit_code: None,
            totals: Totals::default(),
        });
        state.flush().await.unwrap();
    }
    world
        .remote
        .fail_uploads_to("/upload/beta/b1.txt", "permission denied");
    let hub = world.hub();
    let window = Arc::new(Recorder::default());
    let mine = hub.start(upload(None), window.clone()).unwrap();
    window.result().await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let runs = hub.list_runs().unwrap();

    let ids: Vec<_> = runs.iter().map(|r| r.run_id).collect();
    assert_eq!(ids, [mine, other]);
    assert_eq!(runs[0].mode, "upload");
    assert_eq!(runs[0].state, RunState::Finished);
    assert_eq!(runs[0].exit_code, Some(ExitCode::SomeFailed));
    assert_eq!((runs[0].totals.succeeded, runs[0].totals.failed), (2, 1));
    assert_eq!(runs[1].started_by, "scheduler-account");
    assert_eq!(runs[1].machine, "host-b");
    // Its heartbeat is stale: this Run's recovery marked it Abandoned.
    assert_eq!(runs[1].state, RunState::Abandoned);
    assert_eq!(runs[1].started_at, "2026-11-30T03:00:00Z");
    assert_eq!(runs[1].exit_code, None);

    let files = hub.list_run_files(mine).unwrap();
    let rows: Vec<(&str, &str, FileOutcome, Option<&str>)> = files
        .iter()
        .map(|f| {
            (
                f.source.as_str(),
                f.path.as_str(),
                f.outcome,
                f.reason.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("alpha", "a1.txt", FileOutcome::Succeeded, None),
            ("alpha", "a2.txt", FileOutcome::Succeeded, None),
            (
                "beta",
                "b1.txt",
                FileOutcome::Failed,
                Some("upload failed: permission denied")
            ),
        ]
    );
}

#[tokio::test]
async fn history_without_a_data_directory_says_so() {
    let world = World::new();
    std::fs::remove_dir(&world.data).unwrap();
    let hub = world.hub();
    assert_eq!(
        hub.list_runs().unwrap_err().code,
        AppErrorCode::DataDirMissing
    );
}

#[tokio::test]
async fn a_run_of_another_process_can_be_asked_to_cancel() {
    let world = World::new();
    let other = uuid::Uuid::new_v4();
    let state = StateStore::open_in(&world.data).unwrap();
    state.record_run_started(&RunRecord {
        run_id: other,
        mode: "upload".into(),
        retry_of: None,
        started_by: "scheduler-account".into(),
        machine: "host-b".into(),
        started_at: datetime!(2026-12-01 09:59 UTC),
        finished_at: None,
        status: RunStatus::Running,
        exit_code: None,
        totals: Totals::default(),
    });
    state.flush().await.unwrap();
    let hub = world.hub();

    assert!(hub.request_cancel(other).await.unwrap());
    assert!(state.cancel_requested(other).unwrap());
    assert!(!hub.request_cancel(uuid::Uuid::new_v4()).await.unwrap());
}

#[tokio::test]
async fn the_plan_summary_of_the_latest_dry_run_is_exported_as_json() {
    let world = World::new();
    let hub = world.hub();
    let target = world.dir.path().join("plan.json");
    assert_eq!(
        hub.export_plan_summary(&target).unwrap_err().code,
        AppErrorCode::NotFound
    );

    let window = Arc::new(Recorder::default());
    hub.start(dry_run(), window.clone()).unwrap();
    window.result().await;
    hub.export_plan_summary(&target).unwrap();

    let written = std::fs::read_to_string(&target).unwrap();
    assert_eq!(written, hub.latest_plan_summary().unwrap().to_json());
    let json: serde_json::Value = serde_json::from_str(&written).unwrap();
    assert_eq!(json["sources"][0]["source"], "alpha");
}
