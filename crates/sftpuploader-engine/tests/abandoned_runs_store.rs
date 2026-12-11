//! The Upload State side of crash recovery: heartbeats, Abandoned Runs,
//! in-flight files and cancel requests from another process.

use std::time::Duration;

use sftpuploader_engine::state::{InFlight, RunFileRecord, RunRecord, RunStatus, StateStore};
use sftpuploader_engine::{FileOutcome, Totals};
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

const T0: OffsetDateTime = datetime!(2026-12-01 10:00 UTC);
const STALE: Duration = Duration::from_secs(60);

fn running(id: u128, started_at: OffsetDateTime) -> RunRecord {
    RunRecord {
        run_id: Uuid::from_u128(id),
        mode: "upload".to_owned(),
        retry_of: None,
        started_by: "operator".to_owned(),
        machine: "host".to_owned(),
        started_at,
        finished_at: None,
        status: RunStatus::Running,
        exit_code: None,
        totals: Totals::default(),
    }
}

fn in_flight(path: &str, partial: Option<&str>) -> InFlight {
    InFlight {
        destination: "sftp.example.invalid:22".to_owned(),
        source: "alpha".to_owned(),
        relative_path: path.to_owned(),
        partial_path: partial.map(str::to_owned),
    }
}

fn status_of(store: &StateStore, id: Uuid) -> RunStatus {
    store
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.run_id == id)
        .expect("run listed")
        .status
}

#[tokio::test]
async fn a_run_with_a_stale_heartbeat_is_marked_abandoned_and_its_in_flight_files_failed() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let crashed = running(1, T0);
    store.record_run_started(&crashed);
    store.record_run_file(
        crashed.run_id,
        &RunFileRecord {
            source: "alpha".to_owned(),
            relative_path: "done.txt".to_owned(),
            outcome: FileOutcome::Succeeded,
            reason: None,
            bytes_sent: Some(3),
            upload_time: Some(Duration::from_millis(5)),
        },
    );
    let leftover = in_flight("big.bin", Some("/upload/big.bin.part"));
    store.record_in_flight(crashed.run_id, &leftover);
    store.flush().await.unwrap();

    let now = T0 + Duration::from_secs(5 * 60);
    let recovery = store
        .recover_abandoned(now, STALE, Uuid::from_u128(99))
        .await
        .unwrap();

    assert_eq!(recovery.abandoned, vec![crashed.run_id]);
    assert_eq!(recovery.leftovers, vec![(crashed.run_id, leftover)]);
    let run = store
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.run_id == crashed.run_id)
        .unwrap();
    assert_eq!(run.status, RunStatus::Abandoned);
    assert_eq!(run.finished_at, Some(T0), "ended at its last heartbeat");
    assert_eq!(run.totals.succeeded, 1);
    assert_eq!(run.totals.failed, 1);
    let files = store.run_files(crashed.run_id).unwrap();
    let big = files.iter().find(|f| f.relative_path == "big.bin").unwrap();
    assert_eq!(big.outcome, FileOutcome::Failed);
    assert_eq!(big.reason.as_deref(), Some("Run abandoned"));

    let again = store
        .recover_abandoned(now, STALE, Uuid::from_u128(99))
        .await
        .unwrap();
    assert!(again.abandoned.is_empty() && again.leftovers.is_empty());
}

#[tokio::test]
async fn a_heartbeat_keeps_a_long_run_from_being_abandoned() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let long = running(1, T0);
    store.record_run_started(&long);
    let now = T0 + Duration::from_secs(30 * 60);
    store.record_heartbeat(long.run_id, now - Duration::from_secs(10));
    store.flush().await.unwrap();

    let recovery = store
        .recover_abandoned(now, STALE, Uuid::from_u128(99))
        .await
        .unwrap();

    assert!(recovery.abandoned.is_empty());
    assert_eq!(status_of(&store, long.run_id), RunStatus::Running);
}

#[tokio::test]
async fn the_current_run_and_finished_runs_are_never_abandoned() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let current = running(1, T0);
    let finished = running(2, T0);
    store.record_run_started(&current);
    store.record_run_started(&finished);
    store.record_run_finished(finished.run_id, T0, 0, Totals::default());
    store.flush().await.unwrap();

    let recovery = store
        .recover_abandoned(T0 + Duration::from_secs(3600), STALE, current.run_id)
        .await
        .unwrap();

    assert!(recovery.abandoned.is_empty());
    assert_eq!(status_of(&store, current.run_id), RunStatus::Running);
    assert_eq!(status_of(&store, finished.run_id), RunStatus::Finished);
}

#[tokio::test]
async fn a_cleared_in_flight_file_is_not_a_leftover_but_a_finished_runs_uncleared_one_is() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let cancelled = running(1, T0);
    store.record_run_started(&cancelled);
    store.record_in_flight(cancelled.run_id, &in_flight("a.txt", Some("/u/a.txt.part")));
    store.clear_in_flight(cancelled.run_id, "alpha", "a.txt");
    let stuck = in_flight("b.txt", Some("/u/b.txt.part"));
    store.record_in_flight(cancelled.run_id, &stuck);
    store.record_run_finished(cancelled.run_id, T0, 130, Totals::default());
    store.flush().await.unwrap();

    let recovery = store
        .recover_abandoned(T0, STALE, Uuid::from_u128(99))
        .await
        .unwrap();

    assert!(recovery.abandoned.is_empty());
    assert_eq!(recovery.leftovers, vec![(cancelled.run_id, stuck)]);
}

#[tokio::test]
async fn another_process_can_ask_a_running_run_to_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let run = running(1, T0);
    store.record_run_started(&run);
    store.flush().await.unwrap();
    assert!(!store.cancel_requested(run.run_id).unwrap());

    let other = StateStore::open_in(dir.path()).unwrap();
    assert!(other.request_cancel(run.run_id, T0).await.unwrap());

    assert!(store.cancel_requested(run.run_id).unwrap());
    assert!(
        !other.request_cancel(Uuid::from_u128(42), T0).await.unwrap(),
        "an unknown or finished Run cannot be cancelled"
    );
}
