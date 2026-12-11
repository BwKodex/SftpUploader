//! `upload.max_parallel_uploads`: up to that many files upload at once,
//! each over its own session, with per-file acknowledged-byte progress and
//! the event contract unchanged.

use std::sync::Arc;
use std::time::Duration;

use sftpuploader_core::config::Config;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::{Engine, EngineDeps, ProgressSnapshot, RunEvent, RunRequest};
use time::macros::datetime;
use tokio::time::Instant;

const KIB: usize = 1024;

fn config(parallel: u32) -> Config {
    Config::from_toml_str(&format!(
        r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[upload]
max_parallel_uploads = {parallel}

[[source]]
name = "alpha"
"#
    ))
    .unwrap()
}

/// Six 64 KiB files; the remote acknowledges 16 KiB every 250 ms, so each
/// file takes 1 s.
fn world() -> (FakeRemote, Engine) {
    let remote = FakeRemote::new();
    remote.ack_slowly(16 * KIB, Duration::from_millis(250));
    let source = (0..6).fold(FakeSource::new(), |source, i| {
        source.file(&format!("f{i}.bin"), &vec![i as u8; 64 * KIB])
    });
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source)),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    });
    (remote, engine)
}

struct Seen {
    snapshots: Vec<ProgressSnapshot>,
    events: Vec<RunEvent>,
    took: Duration,
    exit: ExitCode,
}

async fn run(engine: &Engine, parallel: u32) -> Seen {
    let start = Instant::now();
    let mut handle = engine.start(RunRequest::upload(config(parallel)));
    let mut events = handle.events();
    let mut progress = handle.progress();
    let mut snapshots = Vec::new();
    while let Some(snapshot) = progress.changed().await {
        snapshots.push(snapshot);
    }
    let result = handle.join().await;
    let mut seen = Vec::new();
    while let Some(event) = events.recv().await {
        seen.push(event);
    }
    Seen {
        snapshots,
        events: seen,
        took: start.elapsed(),
        exit: result.exit_code,
    }
}

fn most_active(seen: &Seen) -> usize {
    seen.snapshots.iter().map(|s| s.active.len()).max().unwrap()
}

#[tokio::test(start_paused = true)]
async fn three_files_upload_at_once_over_three_sessions() {
    let (remote, engine) = world();

    let seen = run(&engine, 3).await;

    assert_eq!(seen.exit, ExitCode::Ok);
    assert_eq!(most_active(&seen), 3);
    assert_eq!(remote.connections(), 3, "one session per upload worker");
    // Six 1 s uploads, three at a time.
    assert!(seen.took < Duration::from_millis(2_500), "{:?}", seen.took);
    for i in 0..6 {
        assert_eq!(
            remote.object(&format!("/upload/alpha/f{i}.bin")),
            Some(vec![i as u8; 64 * KIB])
        );
    }
}

#[tokio::test(start_paused = true)]
async fn one_parallel_upload_means_one_file_at_a_time() {
    let (remote, engine) = world();

    let seen = run(&engine, 1).await;

    assert_eq!(seen.exit, ExitCode::Ok);
    assert_eq!(most_active(&seen), 1);
    assert_eq!(remote.connections(), 1);
    assert!(seen.took >= Duration::from_secs(6), "{:?}", seen.took);
}

#[tokio::test(start_paused = true)]
async fn each_parallel_file_reports_its_own_acknowledged_bytes() {
    let (_, engine) = world();

    let seen = run(&engine, 3).await;

    let totals: Vec<(u64, u64)> = seen
        .snapshots
        .iter()
        .map(|s| (s.files_done, s.bytes_acked))
        .collect();
    assert!(
        totals
            .windows(2)
            .all(|w| w[0].0 <= w[1].0 && w[0].1 <= w[1].1),
        "{totals:?}"
    );
    for snapshot in &seen.snapshots {
        let mut paths: Vec<&str> = snapshot.active.iter().map(|a| a.path.as_str()).collect();
        paths.dedup();
        assert_eq!(paths.len(), snapshot.active.len(), "one entry per file");
        for active in &snapshot.active {
            assert!(active.bytes_acked <= active.bytes_total, "{active:?}");
        }
        let speeds: f64 = snapshot.active.iter().filter_map(|a| a.speed).sum();
        if snapshot.active.iter().any(|a| a.speed.is_some()) {
            assert_eq!(snapshot.total_speed, Some(speeds), "the sum over files");
        }
    }
    let last = seen.snapshots.last().unwrap();
    assert_eq!(last.files_done, 6);
    assert_eq!(last.bytes_acked, 6 * 64 * KIB as u64);
}

#[tokio::test(start_paused = true)]
async fn every_file_still_goes_uploading_then_succeeded_once() {
    let (_, engine) = world();

    let seen = run(&engine, 3).await;

    for i in 0..6 {
        let path = format!("f{i}.bin");
        let outcomes: Vec<FileOutcome> = seen
            .events
            .iter()
            .filter_map(|e| match e {
                RunEvent::FileOutcome {
                    path: p, outcome, ..
                } if *p == path => Some(*outcome),
                _ => None,
            })
            .collect();
        assert_eq!(
            outcomes,
            [FileOutcome::Uploading, FileOutcome::Succeeded],
            "{path}"
        );
    }
    assert!(matches!(
        seen.events.last(),
        Some(RunEvent::Finished { .. })
    ));
}
