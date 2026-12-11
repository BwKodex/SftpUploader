//! The Tool files besides the Manifest: the Flat Manifest
//! (`manifest.write_flat`, `manifest.flat_name`), in `sha256sum -c` format
//! and listing only objects on the server, and the In-progress Marker
//! (`<json_name><manifest.in_progress_suffix>`), present only while a
//! Source uploads.

use std::sync::Arc;
use std::time::Duration;

use sftpuploader_core::config::Config;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunRequest};
use time::macros::datetime;

const HELLO_SHA256: &str = "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn config(extra: &str) -> Config {
    Config::from_toml_str(&format!(
        r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"
{extra}

[[source]]
name = "alpha"
"#
    ))
    .unwrap()
}

fn source() -> FakeSource {
    FakeSource::new()
        .file("hello.txt", b"hello world")
        .file("sub/empty.bin", b"")
        .file("logs/a.log", b"a")
        .file("logs/b.log", b"b")
}

fn engine(remote: &FakeRemote, state: Option<&StateStore>) -> Engine {
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source())),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    });
    match state {
        Some(state) => engine.with_state(state.clone()),
        None => engine,
    }
}

async fn run(engine: &Engine, config: Config) -> (ExitCode, Vec<RunEvent>) {
    let mut handle = engine.start(RunRequest::upload(config));
    let mut events = handle.events();
    let result = handle.join().await;
    let mut all = Vec::new();
    while let Some(event) = events.recv().await {
        all.push(event);
    }
    (result.exit_code, all)
}

fn tool_outcomes(events: &[RunEvent], name: &str) -> Vec<FileOutcome> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::ToolFile {
                name: n, outcome, ..
            } if n == name => Some(*outcome),
            _ => None,
        })
        .collect()
}

const ARCHIVE_LOGS: &str = r#"
[[archive.rules]]
name = "logs"
pattern = '^logs/'
grouping = "per_rule"
"#;

#[tokio::test]
async fn the_flat_manifest_lists_every_object_on_the_server_in_sha256sum_format() {
    let remote = FakeRemote::new();
    let config = config(&format!("\n[manifest]\nwrite_flat = true\n{ARCHIVE_LOGS}"));

    let (exit, events) = run(&engine(&remote, None), config).await;

    assert_eq!(exit, ExitCode::Ok);
    let flat = String::from_utf8(remote.object("/upload/alpha/manifest.sha256").unwrap()).unwrap();
    let archive = remote.object("/upload/alpha/logs-alpha.zip").unwrap();
    let archive_sha = sftpuploader_core::hash::sha256_hex(&archive);
    assert_eq!(
        flat,
        format!(
            "{HELLO_SHA256}  hello.txt\n{archive_sha}  logs-alpha.zip\n{EMPTY_SHA256}  sub/empty.bin\n"
        ),
        "plain files and Archives, never Archive members"
    );
    assert_eq!(
        tool_outcomes(&events, "manifest.sha256"),
        [FileOutcome::Uploading, FileOutcome::Succeeded]
    );
}

#[tokio::test]
async fn the_flat_manifest_keeps_unchanged_files_and_honours_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let state = StateStore::open_in(dir.path()).unwrap();
    let remote = FakeRemote::new();
    let config = || config("\n[manifest]\nwrite_flat = true\nflat_name = \"SHA256SUMS\"\n");
    run(&engine(&remote, Some(&state)), config()).await;
    remote.put("/upload/alpha/SHA256SUMS", b"stale");

    let (exit, events) = run(&engine(&remote, Some(&state)), config()).await;

    assert_eq!(exit, ExitCode::Ok);
    let flat = String::from_utf8(remote.object("/upload/alpha/SHA256SUMS").unwrap()).unwrap();
    assert!(
        flat.contains(&format!("{HELLO_SHA256}  hello.txt\n")),
        "{flat}"
    );
    assert_eq!(flat.lines().count(), 4, "{flat}");
    assert_eq!(remote.object("/upload/alpha/manifest.sha256"), None);
    assert_eq!(
        tool_outcomes(&events, "SHA256SUMS"),
        [FileOutcome::Uploading, FileOutcome::Succeeded]
    );
}

#[tokio::test]
async fn no_flat_manifest_by_default() {
    let remote = FakeRemote::new();

    let (_, events) = run(&engine(&remote, None), config("")).await;

    assert_eq!(remote.object("/upload/alpha/manifest.sha256"), None);
    assert!(tool_outcomes(&events, "manifest.sha256").is_empty());
}

/// Every object path the server holds while the first file uploads.
async fn paths_while_uploading(remote: &FakeRemote, config: Config) -> (Vec<String>, ExitCode) {
    remote.ack_slowly(4, Duration::from_millis(100));
    let mut handle = engine(remote, None).start(RunRequest::upload(config));
    let mut events = handle.events();
    let mut seen = Vec::new();
    while let Some(event) = events.recv().await {
        if let RunEvent::FileOutcome {
            outcome: FileOutcome::Uploading,
            ..
        } = event
            && seen.is_empty()
        {
            seen = remote.paths();
        }
    }
    (seen, handle.join().await.exit_code)
}

#[tokio::test(start_paused = true)]
async fn the_in_progress_marker_exists_only_while_the_source_uploads() {
    let remote = FakeRemote::new();

    let (during, exit) = paths_while_uploading(&remote, config("")).await;

    assert_eq!(exit, ExitCode::Ok);
    assert!(
        during.contains(&"/upload/alpha/manifest.json.inprogress".to_owned()),
        "{during:?}"
    );
    assert!(
        !remote.paths().iter().any(|p| p.ends_with(".inprogress")),
        "removed at the end: {:?}",
        remote.paths()
    );
}

#[tokio::test(start_paused = true)]
async fn the_in_progress_suffix_is_configurable() {
    let remote = FakeRemote::new();

    let (during, _) = paths_while_uploading(
        &remote,
        config("\n[manifest]\nin_progress_suffix = \".busy\"\n"),
    )
    .await;

    assert!(
        during.contains(&"/upload/alpha/manifest.json.busy".to_owned()),
        "{during:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_write_only_destination_gets_no_in_progress_marker() {
    let remote = FakeRemote::new();
    remote.write_only();

    let (during, exit) =
        paths_while_uploading(&remote, config("remote_access = \"write_only\"")).await;

    assert_eq!(exit, ExitCode::Ok);
    assert!(
        !during.iter().any(|p| p.ends_with(".inprogress")),
        "{during:?}"
    );
}
