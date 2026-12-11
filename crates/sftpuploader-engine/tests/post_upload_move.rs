//! Post-upload Move (`source.after_upload.on_success` / `on_failure`): once
//! a file's final outcome is known it leaves the Source, to one target after
//! success (uploaded or already delivered unchanged) and another after
//! failure. A moved file is Moved Away in the Upload State: it stays in the
//! Manifest (`missingAtSource`) and is not Missing. Move failures are
//! warnings unless `upload.move_failures_are_errors` is set.

use std::sync::Arc;

use serde_json::Value;
use sftpuploader_core::config::Config;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::source::MoveTarget;
use sftpuploader_engine::state::{FileKey, StateStore};
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunRequest};
use time::macros::datetime;

const MOVES: &str = r#"
after_upload.on_success = { action = "move", path = "/done" }
after_upload.on_failure = { action = "move", path = "/failed" }
"#;

fn config(upload: &str, source: &str) -> Config {
    Config::from_toml_str(&format!(
        r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[upload]
{upload}

[[archive.rules]]
name = "logs"
pattern = '^logs/'

[[source]]
name = "alpha"
{source}
"#
    ))
    .unwrap()
}

struct World {
    remote: FakeRemote,
    source: FakeSource,
    store: StateStore,
    clock: FakeClock,
    _dir: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            remote: FakeRemote::new(),
            source: FakeSource::new()
                .file("a.txt", b"alpha")
                .file("b.txt", b"bravo")
                .file("logs/one.log", b"1"),
            store: StateStore::open_in(dir.path()).unwrap(),
            clock: FakeClock::at(datetime!(2026-12-11 10:00:00 UTC)),
            _dir: dir,
        }
    }

    async fn run(&self, config: Config) -> (ExitCode, Vec<RunEvent>) {
        let engine = Engine::new(EngineDeps {
            remote: Arc::new(self.remote.clone()),
            sources: Arc::new(FakeSources::new().with("alpha", self.source.clone())),
            clock: Arc::new(self.clock.clone()),
            secrets: Arc::new(FakeSecrets::new()),
        })
        .with_state(self.store.clone());
        let mut handle = engine.start(RunRequest::upload(config));
        let mut events = handle.events();
        let result = handle.join().await;
        let mut all = Vec::new();
        while let Some(event) = events.recv().await {
            all.push(event);
        }
        (result.exit_code, all)
    }
}

fn to(path: &str) -> MoveTarget {
    MoveTarget::Directory(path.into())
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

fn manifest_member(remote: &FakeRemote, path: &str) -> Value {
    let bytes = remote.object("/upload/alpha/manifest.json").unwrap();
    let manifest: Value = serde_json::from_slice(&bytes).unwrap();
    manifest["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["path"] == path)
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test(start_paused = true)]
async fn delivered_files_move_to_the_success_target_and_failed_ones_to_the_failure_target() {
    let world = World::new();
    world
        .remote
        .fail_uploads_to("/upload/alpha/b.txt", "permission denied");

    let (exit, _) = world.run(config("", MOVES)).await;

    assert_eq!(exit, ExitCode::SomeFailed);
    assert_eq!(
        world.source.moved(),
        vec![
            ("a.txt".to_owned(), to("/done")),
            ("b.txt".to_owned(), to("/failed")),
        ],
        "Archive members are not moved"
    );
}

#[tokio::test(start_paused = true)]
async fn nothing_moves_without_an_after_upload_action() {
    let world = World::new();
    world.run(config("", "")).await;
    assert!(world.source.moved().is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unchanged_file_already_delivered_moves_on_success() {
    let world = World::new();
    world.run(config("", "")).await;

    world.run(config("", MOVES)).await;

    assert_eq!(
        world.source.moved(),
        vec![
            ("a.txt".to_owned(), to("/done")),
            ("b.txt".to_owned(), to("/done")),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_moved_away_file_stays_in_the_manifest_and_is_not_missing() {
    let world = World::new();
    world.run(config("", MOVES)).await;
    let before = manifest_member(&world.remote, "a.txt");
    assert_eq!(before["missingAtSource"], Value::Null);

    world
        .clock
        .advance(std::time::Duration::from_secs(400 * 24 * 3600));
    let (exit, events) = world.run(config("", MOVES)).await;

    assert_eq!(exit, ExitCode::Ok);
    let after = manifest_member(&world.remote, "a.txt");
    assert_eq!(after["sha256"], before["sha256"]);
    assert_eq!(after["missingAtSource"], Value::Bool(true));
    let key = FileKey {
        destination: "sftp.example.invalid:22".to_owned(),
        remote_path: "/upload/alpha".to_owned(),
        source: "alpha".to_owned(),
        relative_path: "a.txt".to_owned(),
    };
    assert!(world.store.file_state(&key).unwrap().is_some());
    assert!(
        !events.iter().any(|e| matches!(
            e,
            RunEvent::FileOutcome { path, .. } if path == "a.txt"
        )),
        "a Moved Away file is not part of the Run"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_move_is_a_warning_and_the_file_stays() {
    let world = World::new();
    world.source.fail_moves("a.txt", "target exists");

    let (exit, events) = world.run(config("", MOVES)).await;

    assert_eq!(exit, ExitCode::Ok);
    assert!(
        warnings(&events)
            .iter()
            .any(|w| w.contains("a.txt") && w.contains("target exists")),
        "{:?}",
        warnings(&events)
    );
    assert_eq!(
        world.source.moved(),
        vec![("b.txt".to_owned(), to("/done"))]
    );
    let outcome = events.iter().find_map(|e| match e {
        RunEvent::FileOutcome { path, outcome, .. } if path == "a.txt" && outcome.is_final() => {
            Some(*outcome)
        }
        _ => None,
    });
    assert_eq!(outcome, Some(FileOutcome::Succeeded));
}

#[tokio::test(start_paused = true)]
async fn move_failures_can_be_errors() {
    let world = World::new();
    world.source.fail_moves("a.txt", "target exists");

    let (exit, _) = world
        .run(config("move_failures_are_errors = true", MOVES))
        .await;

    assert_eq!(exit, ExitCode::SomeFailed);
}
