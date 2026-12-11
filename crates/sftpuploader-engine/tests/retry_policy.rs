//! The per-file retry policy (`[retry]`): a transient failure is attempted
//! again up to `max_attempts` times, waiting `base_delay_seconds` doubled
//! per failed attempt (at most `max_delay_seconds`). Refusals are final at
//! once. Paused Tokio time, no real waits.

use std::sync::Arc;
use std::time::Duration;

use sftpuploader_core::config::Config;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunRequest, RunResult};
use time::macros::datetime;
use tokio::time::Instant;

const TARGET: &str = "/upload/alpha/a.txt";

fn config(retry: &str) -> Config {
    Config::from_toml_str(&format!(
        r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[retry]
{retry}

[[source]]
name = "alpha"
"#
    ))
    .unwrap()
}

fn engine(remote: &FakeRemote) -> Engine {
    Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", FakeSource::new().file("a.txt", b"a"))),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    })
}

async fn run(remote: &FakeRemote, retry: &str) -> (RunResult, Vec<RunEvent>, Duration) {
    let start = Instant::now();
    let mut handle = engine(remote).start(RunRequest::upload(config(retry)));
    let mut events = handle.events();
    let result = handle.join().await;
    let mut seen = Vec::new();
    while let Some(event) = events.recv().await {
        seen.push(event);
    }
    (result, seen, start.elapsed())
}

fn outcomes(events: &[RunEvent]) -> Vec<(FileOutcome, Option<String>)> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::FileOutcome {
                outcome, reason, ..
            } => Some((*outcome, reason.clone())),
            _ => None,
        })
        .collect()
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

#[tokio::test(start_paused = true)]
async fn a_transient_failure_is_attempted_again_after_a_growing_delay() {
    let remote = FakeRemote::new();
    remote.fail_uploads_transiently(TARGET, 2, "connection reset");

    let (result, events, took) = run(&remote, "").await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(result.totals.succeeded, 1);
    assert_eq!(remote.upload_attempts(TARGET), 3);
    assert_eq!(remote.object(TARGET).as_deref(), Some(&b"a"[..]));
    // Defaults: 2 s, then 4 s.
    assert_eq!(took, Duration::from_secs(6));
    let warnings = warnings(&events);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings[0].contains("attempt 1 of 3"), "{}", warnings[0]);
    assert!(warnings[0].contains("connection reset"), "{}", warnings[0]);
    assert!(warnings[1].contains("attempt 2 of 3"), "{}", warnings[1]);
    let last = outcomes(&events).pop().unwrap();
    assert_eq!(last.0, FileOutcome::Succeeded);
}

#[tokio::test(start_paused = true)]
async fn the_file_fails_when_every_attempt_fails() {
    let remote = FakeRemote::new();
    remote.fail_uploads_transiently(TARGET, 10, "connection reset");

    let (result, events, _) = run(&remote, "max_attempts = 2\nbase_delay_seconds = 1").await;

    assert_eq!(result.exit_code, ExitCode::SomeFailed);
    assert_eq!(result.totals.failed, 1);
    assert_eq!(remote.upload_attempts(TARGET), 2);
    let (outcome, reason) = outcomes(&events).pop().unwrap();
    assert_eq!(outcome, FileOutcome::Failed);
    assert!(reason.unwrap().contains("connection reset"));
}

#[tokio::test(start_paused = true)]
async fn the_delay_doubles_up_to_the_maximum() {
    let remote = FakeRemote::new();
    remote.fail_uploads_transiently(TARGET, 4, "connection reset");

    let (result, _, took) = run(
        &remote,
        "max_attempts = 5\nbase_delay_seconds = 3\nmax_delay_seconds = 10",
    )
    .await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    // 3 + 6 + 10 + 10.
    assert_eq!(took, Duration::from_secs(29));
}

#[tokio::test(start_paused = true)]
async fn a_refusal_is_not_attempted_again() {
    let remote = FakeRemote::new();
    remote.fail_uploads_to(TARGET, "permission denied");

    let (result, events, took) = run(&remote, "").await;

    assert_eq!(result.exit_code, ExitCode::SomeFailed);
    assert_eq!(remote.upload_attempts(TARGET), 1);
    assert_eq!(took, Duration::ZERO);
    assert!(warnings(&events).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_cancel_during_the_wait_ends_the_run_at_once() {
    let remote = FakeRemote::new();
    remote.fail_uploads_transiently(TARGET, 10, "connection reset");
    let start = Instant::now();
    let handle = engine(&remote).start(RunRequest::upload(config("base_delay_seconds = 60")));
    tokio::time::sleep(Duration::from_secs(5)).await;
    handle.cancel();

    let result = handle.join().await;

    assert_eq!(result.exit_code, ExitCode::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(6));
}
