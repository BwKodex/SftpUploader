//! Incremental Runs: with an Upload State, a second Run skips what is already
//! delivered, and every Run lands in the Run History.

use std::sync::Arc;

use serde_json::Value;
use sftpuploader_core::config::Config;
use sftpuploader_engine::fakes::{
    FAKE_MODIFIED, FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources,
};
use sftpuploader_engine::state::{FileKey, RunStatus, StateStore};
use sftpuploader_engine::{
    Engine, EngineDeps, ExitCode, FileOutcome, RunEvent, RunRequest, RunResult, Totals,
};
use time::Duration;
use time::macros::datetime;

const CONFIG: &str = r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[[source]]
name = "alpha"
"#;

struct World {
    remote: FakeRemote,
    source: FakeSource,
    clock: FakeClock,
    store: StateStore,
    _dir: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            remote: FakeRemote::new(),
            source: FakeSource::new()
                .file("hello.txt", b"hello world")
                .file("sub/b.bin", b"\x00\x01"),
            clock: FakeClock::at(datetime!(2026-12-11 10:00:00 UTC)),
            store: StateStore::open_in(dir.path()).unwrap(),
            _dir: dir,
        }
    }

    fn engine(&self) -> Engine {
        Engine::new(EngineDeps {
            remote: Arc::new(self.remote.clone()),
            sources: Arc::new(FakeSources::new().with("alpha", self.source.clone())),
            clock: Arc::new(self.clock.clone()),
            secrets: Arc::new(FakeSecrets::new()),
        })
        .with_state(self.store.clone())
    }

    async fn run(&self) -> (RunResult, Vec<RunEvent>) {
        self.run_config(CONFIG).await
    }

    async fn run_config(&self, config: &str) -> (RunResult, Vec<RunEvent>) {
        let request = RunRequest::upload(Config::from_toml_str(config).unwrap());
        let mut handle = self.engine().start(request);
        let mut events = handle.events();
        let mut all = Vec::new();
        while let Some(event) = events.recv().await {
            all.push(event);
        }
        (handle.join().await, all)
    }
}

/// Final outcome per path, in event order.
fn outcomes(events: &[RunEvent]) -> Vec<(String, FileOutcome)> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::FileOutcome { path, outcome, .. } if outcome.is_final() => {
                Some((path.clone(), *outcome))
            }
            _ => None,
        })
        .collect()
}

fn uploads(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::FileOutcome {
                path,
                outcome: FileOutcome::Uploading,
                ..
            } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

/// The Manifest's `members` (its file nodes).
fn manifest_files(remote: &FakeRemote) -> Value {
    let bytes = remote.object("/upload/alpha/manifest.json").unwrap();
    let manifest: Value = serde_json::from_slice(&bytes).unwrap();
    manifest["members"].clone()
}

#[tokio::test(start_paused = true)]
async fn a_second_run_over_unchanged_files_uploads_nothing() {
    let world = World::new();
    let (first, _) = world.run().await;
    assert_eq!(first.exit_code, ExitCode::Ok);
    assert_eq!(first.totals.succeeded, 2);
    let manifest_before = manifest_files(&world.remote);

    let (second, events) = world.run().await;

    assert_eq!(second.exit_code, ExitCode::Ok);
    assert_eq!(
        second.totals,
        Totals {
            succeeded: 0,
            skipped: 2,
            failed: 0
        }
    );
    assert!(
        uploads(&events).is_empty(),
        "uploaded: {:?}",
        uploads(&events)
    );
    assert_eq!(
        outcomes(&events),
        vec![
            ("hello.txt".to_owned(), FileOutcome::Skipped),
            ("sub/b.bin".to_owned(), FileOutcome::Skipped),
        ]
    );
    assert_eq!(
        manifest_files(&world.remote),
        manifest_before,
        "the Manifest still lists every file with its hash"
    );
    assert_eq!(
        manifest_before,
        serde_json::json!([
            { "path": "hello.txt", "type": "file", "size": 11,
              "sha256": "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9" },
            { "path": "sub/b.bin", "type": "file", "size": 2,
              "sha256": "b413f47d13ee2fe6c845b2ee141af81de858df4ec549a58b7970bb96645bc8d2" }
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_changed_file_uploads_again() {
    let world = World::new();
    world.run().await;
    world.source.set_file(
        "hello.txt",
        b"hello there, world",
        FAKE_MODIFIED + Duration::hours(1),
    );

    let (result, events) = world.run().await;

    assert_eq!(uploads(&events), vec!["hello.txt".to_owned()]);
    assert_eq!(
        result.totals,
        Totals {
            succeeded: 1,
            skipped: 1,
            failed: 0
        }
    );
    assert_eq!(
        world.remote.object("/upload/alpha/hello.txt").unwrap(),
        b"hello there, world"
    );
}

#[tokio::test(start_paused = true)]
async fn a_file_with_a_new_size_but_the_same_modified_time_uploads_again() {
    let world = World::new();
    world.run().await;
    world.source.set_file("hello.txt", b"hello", FAKE_MODIFIED);

    let (_, events) = world.run().await;

    assert_eq!(uploads(&events), vec!["hello.txt".to_owned()]);
}

#[tokio::test(start_paused = true)]
async fn a_touched_file_with_the_same_content_is_hashed_and_skipped() {
    let world = World::new();
    world.run().await;
    world.source.set_file(
        "hello.txt",
        b"hello world",
        FAKE_MODIFIED + Duration::hours(1),
    );

    let (result, events) = world.run().await;

    assert!(uploads(&events).is_empty());
    assert_eq!(result.totals.skipped, 2);
}

#[tokio::test(start_paused = true)]
async fn a_failed_file_is_tried_again_on_the_next_run() {
    let world = World::new();
    world
        .remote
        .fail_uploads_to("/upload/alpha/hello.txt", "permission denied");
    let (first, _) = world.run().await;
    assert_eq!(first.exit_code, ExitCode::SomeFailed);

    let fixed = World {
        remote: FakeRemote::new(),
        ..world
    };
    let (second, events) = fixed.run().await;

    assert_eq!(uploads(&events), vec!["hello.txt".to_owned()]);
    assert_eq!(second.exit_code, ExitCode::Ok);
}

#[tokio::test(start_paused = true)]
async fn losing_the_state_costs_a_re_upload_only() {
    let world = World::new();
    world.run().await;

    let dir = tempfile::tempdir().unwrap();
    let fresh = World {
        store: StateStore::open_in(dir.path()).unwrap(),
        _dir: dir,
        ..world
    };
    let (result, events) = fresh.run().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(uploads(&events).len(), 2);
    assert_eq!(result.totals.succeeded, 2);
}

#[tokio::test(start_paused = true)]
async fn another_destination_counts_as_new() {
    let world = World::new();
    world.run().await;

    let other_port = CONFIG.replace(
        "remote_root = \"/upload\"",
        "remote_root = \"/upload\"\nport = 2222",
    );
    let (_, events) = world.run_config(&other_port).await;
    assert_eq!(uploads(&events).len(), 2);

    let other_path = CONFIG.replace("/upload", "/elsewhere");
    let (_, events) = world.run_config(&other_path).await;
    assert_eq!(uploads(&events).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn every_run_is_recorded_in_the_run_history() {
    let world = World::new();
    world
        .remote
        .fail_uploads_to("/upload/alpha/sub/b.bin", "permission denied");
    let (first, _) = world.run().await;
    world.clock.advance(std::time::Duration::from_secs(3600));
    let (second, _) = world.run().await;

    let runs = world.store.list_runs().unwrap();
    assert_eq!(runs.len(), 2);
    let (newest, oldest) = (&runs[0], &runs[1]);
    assert_eq!(newest.run_id, second.run_id);
    assert_eq!(oldest.run_id, first.run_id);
    assert_eq!(oldest.status, RunStatus::Finished);
    assert_eq!(oldest.mode, "upload");
    assert_eq!(oldest.exit_code, Some(1));
    assert_eq!(oldest.started_at, first.started_at);
    assert_eq!(oldest.finished_at, Some(first.finished_at));
    assert_eq!(
        oldest.totals,
        Totals {
            succeeded: 1,
            skipped: 0,
            failed: 1
        }
    );
    assert_eq!(
        newest.totals,
        Totals {
            succeeded: 0,
            skipped: 1,
            failed: 1
        }
    );

    let files = world.store.run_files(first.run_id).unwrap();
    let summary: Vec<_> = files
        .iter()
        .map(|f| (f.relative_path.as_str(), f.outcome, f.reason.is_some()))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("hello.txt", FileOutcome::Succeeded, false),
            ("sub/b.bin", FileOutcome::Failed, true),
        ]
    );
    assert_eq!(files[0].bytes_sent, Some(11));
}

#[tokio::test(start_paused = true)]
async fn run_history_past_its_retention_is_pruned_when_a_run_starts() {
    let world = World::new();
    let config = format!("{CONFIG}\n[state]\nrun_files_retention_days = 30\n");
    let (old, _) = world.run_config(&config).await;
    world.clock.advance(days(31));
    let (recent, _) = world.run_config(&config).await;

    let ids: Vec<_> = world
        .store
        .list_runs()
        .unwrap()
        .iter()
        .map(|r| r.run_id)
        .collect();
    assert_eq!(ids, vec![recent.run_id]);
    assert_ne!(old.run_id, recent.run_id);
}

const REHASH_ALL: &str = r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[upload]
rehash_all = true

[[source]]
name = "alpha"
"#;

fn hashed(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::FileOutcome {
                path,
                outcome: FileOutcome::Hashing,
                ..
            } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn rehash_all_catches_a_same_size_change_that_kept_its_modified_time() {
    let world = World::new();
    world.run().await;
    // Same size, same modified time, other content.
    world
        .source
        .set_file("hello.txt", b"HELLO WORLD", FAKE_MODIFIED);

    let (plain, events) = world.run().await;
    assert_eq!(plain.totals.skipped, 2, "size and time alone miss it");
    assert!(uploads(&events).is_empty());

    let (rehashed, events) = world.run_config(REHASH_ALL).await;
    assert_eq!(rehashed.exit_code, ExitCode::Ok);
    assert_eq!(uploads(&events), ["hello.txt"]);
    assert_eq!(
        hashed(&events),
        ["hello.txt", "sub/b.bin"],
        "every same-size file is hashed"
    );
    assert_eq!(
        world.remote.object("/upload/alpha/hello.txt").unwrap(),
        b"HELLO WORLD"
    );
    assert_eq!(
        rehashed.totals,
        Totals {
            succeeded: 1,
            skipped: 1,
            failed: 0
        }
    );
}

fn days(n: u64) -> std::time::Duration {
    std::time::Duration::from_secs(n * 24 * 3600)
}

fn key(path: &str) -> FileKey {
    FileKey {
        destination: "sftp.example.invalid:22".to_owned(),
        remote_path: "/upload/alpha".to_owned(),
        source: "alpha".to_owned(),
        relative_path: path.to_owned(),
    }
}

fn known(store: &StateStore, path: &str) -> bool {
    store.file_state(&key(path)).unwrap().is_some()
}

const MISSING_30: &str = r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[state]
missing_retention_days = 30

[[source]]
name = "alpha"
"#;

#[tokio::test(start_paused = true)]
async fn a_file_missing_from_its_source_past_the_retention_is_forgotten() {
    let world = World::new();
    world.run_config(MISSING_30).await;
    world.source.remove_file("sub/b.bin");

    world.clock.advance(days(1));
    world.run_config(MISSING_30).await;
    assert!(known(&world.store, "sub/b.bin"), "forgotten too early");

    world.clock.advance(days(31));
    world.run_config(MISSING_30).await;
    assert!(!known(&world.store, "sub/b.bin"), "kept past the retention");
    assert!(known(&world.store, "hello.txt"));
}

#[tokio::test(start_paused = true)]
async fn a_file_that_comes_back_starts_its_missing_time_again() {
    let world = World::new();
    world.run_config(MISSING_30).await;
    world.source.remove_file("sub/b.bin");
    world.clock.advance(days(1));
    world.run_config(MISSING_30).await;

    // Back for one Run (unchanged, so skipped), then gone again.
    world
        .source
        .set_file("sub/b.bin", b"\x00\x01", FAKE_MODIFIED);
    world.clock.advance(days(20));
    let (back, _) = world.run_config(MISSING_30).await;
    assert_eq!(back.totals.skipped, 2);
    world.source.remove_file("sub/b.bin");
    world.clock.advance(days(20));
    world.run_config(MISSING_30).await;

    world.clock.advance(days(20));
    world.run_config(MISSING_30).await;
    assert!(known(&world.store, "sub/b.bin"), "missing for 20 days only");
}
