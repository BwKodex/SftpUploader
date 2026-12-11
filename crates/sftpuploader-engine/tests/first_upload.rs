//! A first upload Run through the engine API (`Engine::start` / `RunHandle`),
//! observed only through the run API and the fakes.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sftpuploader_core::config::Config;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::{Engine, EngineDeps, Phase, RunEvent, RunRequest};
use time::macros::datetime;

const HELLO_SHA256: &str = "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const CONFIG: &str = r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[[source]]
name = "alpha"
"#;

struct World {
    remote: FakeRemote,
    engine: Engine,
}

fn world(source: FakeSource) -> World {
    world_with(FakeRemote::new(), source)
}

fn world_with(remote: FakeRemote, source: FakeSource) -> World {
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source)),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    });
    World { remote, engine }
}

fn two_files() -> FakeSource {
    FakeSource::new()
        .file("hello.txt", b"hello world")
        .file("sub/empty.bin", b"")
}

fn request() -> RunRequest {
    RunRequest::upload(Config::from_toml_str(CONFIG).unwrap())
}

fn manifest(remote: &FakeRemote) -> Value {
    let bytes = remote
        .object("/upload/alpha/manifest.json")
        .expect("the Manifest was uploaded");
    let manifest: Value = serde_json::from_slice(&bytes).expect("the Manifest is JSON");
    let schema: Value = serde_json::from_str(sftpuploader_core::manifest::SCHEMA_JSON).unwrap();
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&manifest)
        .map(|e| format!("{e} at {}", e.instance_path))
        .collect();
    assert!(
        errors.is_empty(),
        "Manifest violates the schema: {errors:#?}"
    );
    manifest
}

async fn drain(handle: &mut sftpuploader_engine::RunHandle) -> Vec<RunEvent> {
    let mut events = handle.events();
    let mut all = Vec::new();
    while let Some(event) = events.recv().await {
        all.push(event);
    }
    all
}

#[tokio::test]
async fn a_run_uploads_every_file_of_the_source_as_is() {
    let w = world(two_files());
    let result = w.engine.start(request()).join().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(result.totals.succeeded, 2);
    assert_eq!(result.totals.failed, 0);
    assert_eq!(
        w.remote.object("/upload/alpha/hello.txt").as_deref(),
        Some(&b"hello world"[..])
    );
    assert_eq!(
        w.remote.object("/upload/alpha/sub/empty.bin").as_deref(),
        Some(&b""[..])
    );
    assert_eq!(
        w.remote.paths(),
        [
            "/upload/alpha/hello.txt",
            "/upload/alpha/manifest.json",
            "/upload/alpha/sub/empty.bin"
        ],
        "no .part files are left behind"
    );
}

#[tokio::test]
async fn the_manifest_is_valid_and_lists_every_uploaded_file_with_its_hash() {
    let w = world(two_files());
    let result = w.engine.start(request()).join().await;
    let manifest = manifest(&w.remote);

    assert_eq!(manifest["complete"], true);
    assert_eq!(manifest["source"], "alpha");
    assert_eq!(manifest["run"]["runId"], result.run_id.to_string());
    assert_eq!(manifest["run"]["mode"], "Run");
    assert_eq!(
        manifest["run"]["toolVersion"],
        sftpuploader_engine::TOOL_VERSION
    );
    assert_eq!(manifest["run"]["startedAt"], "2026-12-11T10:00:00Z");
    assert_eq!(
        manifest["members"],
        serde_json::json!([
            { "path": "hello.txt", "type": "file", "size": 11, "sha256": HELLO_SHA256 },
            { "path": "sub/empty.bin", "type": "file", "size": 0, "sha256": EMPTY_SHA256 }
        ])
    );
}

#[tokio::test]
async fn a_failed_file_exits_1_and_the_manifest_says_so() {
    let remote = FakeRemote::new();
    remote.fail_uploads_to("/upload/alpha/hello.txt", "permission denied");
    let w = world_with(remote, two_files());
    let result = w.engine.start(request()).join().await;

    assert_eq!(result.exit_code, ExitCode::SomeFailed);
    assert_eq!(result.exit_code.code(), 1);
    assert_eq!(result.totals.succeeded, 1);
    assert_eq!(result.totals.failed, 1);
    assert!(w.remote.object("/upload/alpha/hello.txt").is_none());

    let manifest = manifest(&w.remote);
    assert_eq!(manifest["complete"], false);
    assert_eq!(manifest["failures"][0]["path"], "hello.txt");
    assert!(
        manifest["failures"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("permission denied")
    );
    assert_eq!(manifest["members"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn events_are_ordered_from_started_to_finished_with_one_final_outcome_per_file() {
    let w = world(two_files());
    let mut handle = w.engine.start(request());
    let events = drain(&mut handle).await;
    let result = handle.join().await;

    assert!(matches!(events.first(), Some(RunEvent::Started { .. })));
    match events.last() {
        Some(RunEvent::Finished { result: finished }) => assert_eq!(finished, &result),
        other => panic!("last event should be Finished, got {other:?}"),
    }
    let finals: Vec<(&str, FileOutcome)> = events
        .iter()
        .filter_map(|e| match e {
            RunEvent::FileOutcome { path, outcome, .. } if outcome.is_final() => {
                Some((path.as_str(), *outcome))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        finals,
        [
            ("hello.txt", FileOutcome::Succeeded),
            ("sub/empty.bin", FileOutcome::Succeeded)
        ]
    );
    let uploading_before_done = events.iter().position(|e| {
        matches!(e, RunEvent::FileOutcome { path, outcome: FileOutcome::Uploading, .. } if path == "hello.txt")
    }) < events.iter().position(|e| {
        matches!(e, RunEvent::FileOutcome { path, outcome: FileOutcome::Succeeded, .. } if path == "hello.txt")
    });
    assert!(uploading_before_done);
    assert!(events.iter().any(|e| matches!(
        e,
        RunEvent::Scanned { source, files: 2, bytes: 11 } if source == "alpha"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        RunEvent::ToolFile { name, outcome: FileOutcome::Succeeded, .. } if name == "manifest.json"
    )));
}

#[tokio::test]
async fn the_last_progress_snapshot_is_a_clearing_one_with_every_file_done() {
    let w = world(two_files());
    let handle = w.engine.start(request());
    let progress = handle.progress();
    handle.join().await;

    let last = progress.latest();
    assert_eq!(last.phase, Phase::Finished);
    assert_eq!(last.files_done, 2);
    assert_eq!(last.files_total, 2);
    assert_eq!(last.bytes_acked, 11);
    assert!(last.active.is_empty());
    assert_eq!(last.total_speed, None);
}

#[tokio::test(start_paused = true)]
async fn progress_reports_acknowledged_bytes_and_speed_while_uploading() {
    let remote = FakeRemote::new();
    // 1 MiB acknowledged in 64 KiB chunks, 100 ms per chunk: 1.6 s in all.
    remote.ack_slowly(64 * 1024, Duration::from_millis(100));
    let w = world_with(
        remote,
        FakeSource::new().file("big.bin", &vec![7u8; 1024 * 1024]),
    );
    let handle = w.engine.start(request());
    let mut progress = handle.progress();

    let mut seen = Vec::new();
    while let Some(snapshot) = progress.changed().await {
        if let Some(active) = snapshot.active.first() {
            seen.push((active.bytes_acked, active.speed));
        }
    }
    handle.join().await;

    assert!(seen.len() >= 4, "about 4 snapshots a second: {seen:?}");
    assert!(
        seen.windows(2).all(|w| w[0].0 <= w[1].0),
        "acknowledged bytes are monotonic: {seen:?}"
    );
    assert_eq!(seen[0].1, None, "no speed from a single sample");
    // 64 KiB per 100 ms is 655,360 bytes per second.
    let speed = seen.last().unwrap().1.expect("a speed after two samples");
    assert!((speed - 655_360.0).abs() < 1.0, "speed {speed}");
    assert!(progress.latest().active.is_empty());
}

#[tokio::test(start_paused = true)]
async fn cancel_stops_the_run_with_exit_130() {
    let remote = FakeRemote::new();
    remote.ack_slowly(1024, Duration::from_secs(1));
    let w = world_with(
        remote,
        FakeSource::new().file("big.bin", &vec![1u8; 1024 * 1024]),
    );
    let handle = w.engine.start(request());
    tokio::time::sleep(Duration::from_secs(3)).await;
    handle.cancel();
    let result = handle.join().await;

    assert_eq!(result.exit_code, ExitCode::Cancelled);
    assert_eq!(result.exit_code.code(), 130);
    assert!(w.remote.object("/upload/alpha/big.bin").is_none());
}

#[tokio::test]
async fn a_refused_connection_exits_3() {
    let remote = FakeRemote::new();
    remote.refuse_connections("host key mismatch");
    let w = world_with(remote, two_files());
    let result = w.engine.start(request()).join().await;
    assert_eq!(result.exit_code, ExitCode::ConnectFailed);
    assert!(w.remote.paths().is_empty());
}

#[tokio::test]
async fn a_source_with_no_adapter_is_a_configuration_error() {
    let w = world(two_files());
    let config = Config::from_toml_str("[[source]]\nname = \"unknown\"\n").unwrap();
    let result = w.engine.start(RunRequest::upload(config)).join().await;
    assert_eq!(result.exit_code, ExitCode::ConfigError);
}
