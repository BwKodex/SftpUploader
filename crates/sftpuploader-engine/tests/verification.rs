//! Verification after upload (`upload.verify_after_upload`), of unchanged
//! files (`upload.verify_remote`) and Write-only Access
//! (`sftp.remote_access`), through the engine API and the fakes.

use std::sync::Arc;

use sftpuploader_core::config::Config;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunRequest, RunResult};
use time::macros::datetime;

const LEVELS: [&str; 3] = ["size", "hash", "read_back"];

fn config(level: &str, access: &str) -> Config {
    Config::from_toml_str(&format!(
        r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"
remote_access = "{access}"

[upload]
verify_after_upload = "{level}"

[[source]]
name = "alpha"
"#
    ))
    .unwrap()
}

fn source() -> FakeSource {
    FakeSource::new()
        .file("hello.txt", b"hello world")
        .file("sub/other.txt", b"other")
}

async fn run(remote: &FakeRemote, config: Config) -> (RunResult, Vec<RunEvent>) {
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source())),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    });
    let mut handle = engine.start(RunRequest::upload(config));
    let mut receiver = handle.events();
    let result = handle.join().await;
    let mut events = Vec::new();
    while let Some(event) = receiver.recv().await {
        events.push(event);
    }
    (result, events)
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

/// The outcomes of `path`, in order.
fn outcomes(events: &[RunEvent], path: &str) -> Vec<(FileOutcome, Option<String>)> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::FileOutcome {
                path: p,
                outcome,
                reason,
                ..
            } if p == path => Some((*outcome, reason.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn each_level_verifies_the_upload_before_the_rename() {
    for level in LEVELS {
        let remote = FakeRemote::new();
        let (result, events) = run(&remote, config(level, "read_write")).await;

        assert_eq!(result.exit_code, ExitCode::Ok, "{level}: {events:?}");
        assert_eq!(result.totals.succeeded, 2, "{level}");
        let seen: Vec<FileOutcome> = outcomes(&events, "hello.txt")
            .into_iter()
            .map(|(o, _)| o)
            .collect();
        assert_eq!(
            seen,
            [
                FileOutcome::Uploading,
                FileOutcome::Verifying,
                FileOutcome::Succeeded
            ],
            "{level}"
        );
        assert_eq!(
            remote.verified_paths(),
            [
                "/upload/alpha/hello.txt.part",
                "/upload/alpha/sub/other.txt.part"
            ],
            "{level}: the temporary upload is what gets checked"
        );
    }
}

#[tokio::test]
async fn verification_off_reads_nothing_back() {
    let remote = FakeRemote::new();
    let (result, _) = run(&remote, config("off", "read_write")).await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert!(remote.verified_paths().is_empty());
}

// Paused time: a mismatch is attempted again after the retry delays.
#[tokio::test(start_paused = true)]
async fn a_size_mismatch_fails_the_file_and_never_publishes_it() {
    let remote = FakeRemote::new();
    remote.corrupt_uploads_to("/upload/alpha/hello.txt", b"hello");

    let (result, events) = run(&remote, config("size", "read_write")).await;

    assert_eq!(result.exit_code, ExitCode::SomeFailed);
    assert_eq!(result.totals.failed, 1);
    let (outcome, reason) = outcomes(&events, "hello.txt").pop().unwrap();
    assert_eq!(outcome, FileOutcome::Failed);
    let reason = reason.unwrap();
    assert!(reason.contains("verification failed"), "{reason}");
    assert!(reason.contains("11"), "names the expected size: {reason}");
    assert_eq!(remote.object("/upload/alpha/hello.txt"), None);
}

// Paused time: a mismatch is attempted again after the retry delays.
#[tokio::test(start_paused = true)]
async fn hash_and_read_back_catch_a_same_size_corruption_that_size_misses() {
    let corrupt = b"HELLO WORLD";
    for (level, caught) in [("size", false), ("hash", true), ("read_back", true)] {
        let remote = FakeRemote::new();
        remote.corrupt_uploads_to("/upload/alpha/hello.txt", corrupt);

        let (result, events) = run(&remote, config(level, "read_write")).await;

        let (outcome, reason) = outcomes(&events, "hello.txt").pop().unwrap();
        if caught {
            assert_eq!(outcome, FileOutcome::Failed, "{level}");
            assert_eq!(result.exit_code, ExitCode::SomeFailed, "{level}");
            assert!(
                reason.unwrap().contains("SHA-256"),
                "{level}: the reason names the hash"
            );
        } else {
            assert_eq!(outcome, FileOutcome::Succeeded, "{level}");
        }
    }
}

#[tokio::test]
async fn write_only_access_skips_verification_at_every_level_and_reads_nothing() {
    for level in LEVELS {
        let remote = FakeRemote::new();
        remote.write_only();

        let (result, events) = run(&remote, config(level, "write_only")).await;

        assert_eq!(result.exit_code, ExitCode::Ok, "{level}: {events:?}");
        assert_eq!(result.totals.succeeded, 2, "{level}");
        assert_eq!(
            remote.read_attempts(),
            0,
            "{level}: no STAT, READ or command"
        );
        let warnings = warnings(&events);
        assert_eq!(
            warnings.iter().filter(|w| w.contains("write-only")).count(),
            1,
            "{level}: one warning per Run: {warnings:?}"
        );
        assert_eq!(
            remote.object("/upload/alpha/hello.txt").as_deref(),
            Some(&b"hello world"[..])
        );
    }
}

#[tokio::test]
async fn auto_access_falls_back_to_write_only_once_the_server_refuses_to_be_read() {
    for level in LEVELS {
        let remote = FakeRemote::new();
        remote.write_only();

        let (result, events) = run(&remote, config(level, "auto")).await;

        assert_eq!(result.exit_code, ExitCode::Ok, "{level}: {events:?}");
        assert_eq!(result.totals.succeeded, 2, "{level}");
        assert_eq!(
            remote.read_attempts(),
            1,
            "{level}: tried once, then trusted the Upload State"
        );
        let warnings = warnings(&events);
        assert!(
            warnings.iter().any(|w| w.contains("write-only")),
            "{level}: {warnings:?}"
        );
    }
}

#[tokio::test]
async fn read_write_access_fails_files_the_server_refuses_to_verify() {
    let remote = FakeRemote::new();
    remote.write_only();

    let (result, events) = run(&remote, config("size", "read_write")).await;

    assert_eq!(result.exit_code, ExitCode::SomeFailed);
    assert_eq!(result.totals.failed, 2);
    let (_, reason) = outcomes(&events, "hello.txt").pop().unwrap();
    assert!(reason.unwrap().contains("cannot verify"));
}

// ------------------------------------------- unchanged files (verify_remote)

fn remote_config(level: &str, access: &str) -> Config {
    Config::from_toml_str(&format!(
        r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"
remote_access = "{access}"

[upload]
verify_remote = "{level}"

[[source]]
name = "alpha"
"#
    ))
    .unwrap()
}

/// Runs twice over the same Source with an Upload State; `between` changes
/// the server after the first Run.
async fn second_run(
    remote: &FakeRemote,
    config: Config,
    between: impl FnOnce(&FakeRemote),
) -> (RunResult, Vec<RunEvent>) {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source())),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    })
    .with_state(store);
    let first = engine
        .start(RunRequest::upload(config.clone()))
        .join()
        .await;
    assert_eq!(first.exit_code, ExitCode::Ok);
    between(remote);
    let mut handle = engine.start(RunRequest::upload(config));
    let mut receiver = handle.events();
    let result = handle.join().await;
    let mut events = Vec::new();
    while let Some(event) = receiver.recv().await {
        events.push(event);
    }
    (result, events)
}

#[tokio::test]
async fn an_unchanged_file_that_no_longer_matches_on_the_server_is_uploaded_again() {
    for level in LEVELS {
        let remote = FakeRemote::new();
        // Changed by someone else, size and content.
        let (result, events) = second_run(&remote, remote_config(level, "read_write"), |r| {
            r.put("/upload/alpha/hello.txt", b"replaced")
        })
        .await;

        assert_eq!(result.exit_code, ExitCode::Ok, "{level}: {events:?}");
        assert_eq!(result.totals.succeeded, 1, "{level}");
        assert_eq!(result.totals.skipped, 1, "{level}");
        assert_eq!(
            outcomes(&events, "hello.txt").pop().unwrap().0,
            FileOutcome::Succeeded,
            "{level}"
        );
        assert_eq!(
            remote.object("/upload/alpha/hello.txt").as_deref(),
            Some(&b"hello world"[..]),
            "{level}"
        );
    }
}

#[tokio::test]
async fn unchanged_files_that_still_match_stay_skipped() {
    for level in LEVELS {
        let remote = FakeRemote::new();
        let (result, _) = second_run(&remote, remote_config(level, "read_write"), |_| {}).await;

        assert_eq!(result.totals.skipped, 2, "{level}");
        assert_eq!(
            remote.verified_paths(),
            ["/upload/alpha/hello.txt", "/upload/alpha/sub/other.txt"],
            "{level}"
        );
    }
}

#[tokio::test]
async fn write_only_access_trusts_the_upload_state_for_unchanged_files() {
    for level in LEVELS {
        let remote = FakeRemote::new();
        remote.write_only();
        let (result, events) = second_run(&remote, remote_config(level, "write_only"), |r| {
            r.put("/upload/alpha/hello.txt", b"HELLO WORLD")
        })
        .await;

        assert_eq!(result.exit_code, ExitCode::Ok, "{level}");
        assert_eq!(result.totals.skipped, 2, "{level}");
        assert_eq!(remote.read_attempts(), 0, "{level}");
        assert!(
            warnings(&events).iter().any(|w| w.contains("write-only")),
            "{level}"
        );
    }
}
