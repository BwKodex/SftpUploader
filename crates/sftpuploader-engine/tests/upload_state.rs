//! The Upload State store on its own: one WAL SQLite database, versioned
//! migrations, a single batching writer and Run History.

use std::time::{Duration, Instant};

use sftpuploader_engine::state::{
    FileKey, FileState, RunFileRecord, RunRecord, RunStatus, StateError, StateStore, StoredKind,
    archive_member_digest,
};
use sftpuploader_engine::{FileOutcome, Totals};
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

#[test]
fn a_new_database_is_created_in_wal_mode_at_the_current_schema_version() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    assert_eq!(store.path(), dir.path().join("state.db"));
    drop(store);

    let db = rusqlite::Connection::open(dir.path().join("state.db")).unwrap();
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let version: u32 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    assert_eq!(version, StateStore::SCHEMA_VERSION);
    assert_eq!(StateStore::SCHEMA_VERSION, 1);
}

#[test]
fn reopening_an_existing_database_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    drop(StateStore::open_in(dir.path()).unwrap());
    let store = StateStore::open_in(dir.path()).unwrap();
    assert!(store.list_runs().unwrap().is_empty());
}

#[test]
fn a_database_from_a_newer_tool_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA user_version = 99").unwrap();
    drop(db);

    match StateStore::open(&path) {
        Err(StateError::TooNew { found, supported }) => {
            assert_eq!((found, supported), (99, StateStore::SCHEMA_VERSION));
        }
        other => panic!("expected TooNew, got {:?}", other.map(|_| ())),
    }
}

// ----- the batching writer -----

fn key(path: &str) -> FileKey {
    FileKey {
        destination: "sftp.example.invalid:22".to_owned(),
        remote_path: "/upload/alpha".to_owned(),
        source: "alpha".to_owned(),
        relative_path: path.to_owned(),
    }
}

fn delivered(size: u64) -> FileState {
    FileState {
        kind: StoredKind::File,
        size,
        modified: Some(datetime!(2026-01-01 00:00:00.123456789 UTC)),
        sha256: "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9".to_owned(),
        member_digest: None,
        direct_upload: false,
        run_id: Uuid::nil(),
        uploaded_at: datetime!(2026-12-11 10:00:00 UTC),
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_full_batch_of_200_rows_commits_without_a_flush() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    for i in 0..200 {
        store.record_file(&key(&format!("f{i}")), &delivered(i));
    }
    wait_until("the batch committed", || store.stats().commits == 1);
    assert_eq!(store.stats().rows, 200);
    assert_eq!(
        store.file_state(&key("f199")).unwrap(),
        Some(delivered(199))
    );
}

#[test]
fn a_partial_batch_commits_after_250_ms() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let started = Instant::now();
    store.record_file(&key("a"), &delivered(1));
    assert_eq!(
        store.file_state(&key("a")).unwrap(),
        None,
        "not yet committed"
    );
    wait_until("the row is visible", || {
        store.file_state(&key("a")).unwrap().is_some()
    });
    assert!(started.elapsed() >= Duration::from_millis(250));
    assert_eq!(store.stats().commits, 1);
}

#[test]
fn a_flush_commits_at_once_and_batches_keep_commits_rare() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    for i in 0..1000 {
        store.record_file(&key(&format!("f{i}")), &delivered(i));
    }
    store.flush_blocking().unwrap();
    let stats = store.stats();
    assert_eq!(stats.rows, 1000);
    assert!(
        stats.commits <= 100,
        "fewer than 1 commit per 10 files: {stats:?}"
    );
    let stored = store
        .source_files("sftp.example.invalid:22", "/upload/alpha", "alpha")
        .unwrap();
    assert_eq!(stored.len(), 1000);
}

#[test]
fn dropping_the_store_commits_what_is_queued() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    store.record_file(&key("a"), &delivered(1));
    drop(store);
    let store = StateStore::open_in(dir.path()).unwrap();
    assert_eq!(store.file_state(&key("a")).unwrap(), Some(delivered(1)));
}

#[test]
fn file_identity_is_destination_remote_path_source_and_relative_path() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    store.record_file(&key("a"), &delivered(1));
    store.flush_blocking().unwrap();
    assert!(store.file_state(&key("a")).unwrap().is_some());
    for other in [
        FileKey {
            destination: "sftp.example.invalid:2222".into(),
            ..key("a")
        },
        FileKey {
            remote_path: "/elsewhere".into(),
            ..key("a")
        },
        FileKey {
            source: "beta".into(),
            ..key("a")
        },
        key("b"),
    ] {
        assert_eq!(store.file_state(&other).unwrap(), None, "{other:?}");
    }
}

// ----- Run History -----

fn run_record(id: u128, started_at: OffsetDateTime) -> RunRecord {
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

fn run_file(path: &str, outcome: FileOutcome) -> RunFileRecord {
    RunFileRecord {
        source: "alpha".into(),
        relative_path: path.into(),
        outcome,
        reason: None,
        bytes_sent: None,
        upload_time: None,
    }
}

#[tokio::test]
async fn run_history_lists_runs_newest_first_with_their_file_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let older = run_record(1, datetime!(2026-12-01 10:00 UTC));
    let newer = run_record(2, datetime!(2026-12-02 10:00 UTC));
    store.record_run_started(&older);
    store.record_run_started(&newer);
    let totals = Totals {
        succeeded: 1,
        skipped: 2,
        failed: 1,
    };
    store.record_run_finished(older.run_id, datetime!(2026-12-01 10:05 UTC), 1, totals);
    let failed = RunFileRecord {
        reason: Some("permission denied".into()),
        ..run_file("b.txt", FileOutcome::Failed)
    };
    let succeeded = RunFileRecord {
        bytes_sent: Some(11),
        upload_time: Some(Duration::from_millis(1500)),
        ..run_file("a.txt", FileOutcome::Succeeded)
    };
    store.record_run_file(older.run_id, &failed);
    store.record_run_file(older.run_id, &succeeded);
    store.flush().await.unwrap();

    let runs = store.list_runs().unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0], newer);
    assert_eq!(
        runs[1],
        RunRecord {
            finished_at: Some(datetime!(2026-12-01 10:05 UTC)),
            status: RunStatus::Finished,
            exit_code: Some(1),
            totals,
            ..older.clone()
        }
    );
    assert_eq!(
        store.run_files(older.run_id).unwrap(),
        vec![succeeded, failed]
    );
}

#[tokio::test]
async fn pruning_removes_old_finished_runs_but_keeps_file_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let old = run_record(1, datetime!(2026-01-01 10:00 UTC));
    let recent = run_record(2, datetime!(2026-12-01 10:00 UTC));
    let unfinished = run_record(3, datetime!(2026-01-02 10:00 UTC));
    for run in [&old, &recent, &unfinished] {
        store.record_run_started(run);
    }
    let done = Totals::default();
    store.record_run_finished(old.run_id, datetime!(2026-01-01 10:01 UTC), 0, done);
    store.record_run_finished(recent.run_id, datetime!(2026-12-01 10:01 UTC), 0, done);
    store.record_run_file(old.run_id, &run_file("a", FileOutcome::Succeeded));
    store.record_file(&key("a"), &delivered(1));

    let pruned = store
        .prune_history(datetime!(2026-06-01 00:00 UTC))
        .await
        .unwrap();

    assert_eq!(pruned, 1);
    let ids: Vec<_> = store
        .list_runs()
        .unwrap()
        .iter()
        .map(|r| r.run_id)
        .collect();
    assert_eq!(ids, vec![recent.run_id, unfinished.run_id]);
    assert!(store.run_files(old.run_id).unwrap().is_empty());
    assert!(store.file_state(&key("a")).unwrap().is_some());
}

#[test]
fn the_archive_member_digest_changes_with_any_member_but_not_with_order() {
    let a = ("a.txt", 1, "aa");
    let b = ("b.txt", 2, "bb");
    let base = archive_member_digest([a, b]);
    assert_eq!(base, archive_member_digest([b, a]));
    assert_ne!(base, archive_member_digest([a]));
    assert_ne!(base, archive_member_digest([a, ("b.txt", 3, "bb")]));
    assert_ne!(base, archive_member_digest([a, ("b.txt", 2, "cc")]));
    assert_ne!(base, archive_member_digest([a, b, ("c.txt", 0, "cc")]));
    assert_eq!(base.len(), 64);
}
