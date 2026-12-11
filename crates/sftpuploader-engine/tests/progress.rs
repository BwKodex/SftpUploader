//! The progress and clock contract (docs/spec/delivery.md, "Progress and
//! clock"): Tokio paused time and the fake Clock, no real sleeps. The meter
//! ticks every 250 ms, acknowledged bytes only grow, a speed needs two
//! samples, the last snapshot clears; a slow `progress()` consumer never
//! blocks the engine and `events()` never loses an event.

use std::sync::Arc;
use std::time::Duration;

use sftpuploader_core::config::Config;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::{Engine, EngineDeps, Phase, ProgressSnapshot, RunEvent, RunRequest};
use time::macros::datetime;
use tokio::time::Instant;

const CONFIG: &str = r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

# One transfer at a time, so each snapshot's single transfer is the file
# under test (parallel transfers: tests/parallel_uploads.rs).
[upload]
max_parallel_uploads = 1

[[source]]
name = "alpha"
"#;

const MIB: usize = 1024 * 1024;
const CHUNK: usize = 64 * 1024;
const CHUNK_DELAY: Duration = Duration::from_millis(100);
/// 64 KiB per 100 ms.
const RATE: f64 = 655_360.0;

fn engine(remote: &FakeRemote, source: FakeSource) -> Engine {
    Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source)),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    })
}

fn request() -> RunRequest {
    RunRequest::upload(Config::from_toml_str(CONFIG).unwrap())
}

/// A remote acknowledging 64 KiB every 100 ms.
fn slow_remote() -> FakeRemote {
    let remote = FakeRemote::new();
    remote.ack_slowly(CHUNK, CHUNK_DELAY);
    remote
}

fn files(count: usize, size: usize) -> FakeSource {
    (0..count).fold(FakeSource::new(), |source, i| {
        source.file(&format!("f{i:04}.bin"), &vec![i as u8; size])
    })
}

/// Every snapshot the watcher sees, with the (paused) time it saw it.
async fn watch_all(engine: &Engine) -> Vec<(Instant, ProgressSnapshot)> {
    let handle = engine.start(request());
    let mut progress = handle.progress();
    let mut seen = Vec::new();
    while let Some(snapshot) = progress.changed().await {
        seen.push((Instant::now(), snapshot));
    }
    let result = handle.join().await;
    assert_eq!(result.exit_code, ExitCode::Ok);
    seen
}

#[tokio::test(start_paused = true)]
async fn the_meter_publishes_a_snapshot_every_250_ms_while_a_file_uploads() {
    // 2 MiB at 64 KiB per 100 ms: 3.2 s of upload.
    let seen = watch_all(&engine(&slow_remote(), files(1, 2 * MIB))).await;

    let uploading: Vec<Instant> = seen
        .iter()
        .filter(|(_, s)| !s.active.is_empty())
        .map(|(at, _)| *at)
        .collect();
    // The first one is published when the transfer begins; ticks follow.
    let gaps: Vec<Duration> = uploading[1..].windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.len() >= 10, "about 4 snapshots a second: {gaps:?}");
    assert!(
        gaps.iter().all(|&gap| gap == Duration::from_millis(250)),
        "{gaps:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn acknowledged_bytes_only_grow_and_end_at_the_planned_total() {
    let seen = watch_all(&engine(&slow_remote(), files(3, MIB / 2))).await;

    let totals: Vec<(u64, u64)> = seen
        .iter()
        .map(|(_, s)| (s.files_done, s.bytes_acked))
        .collect();
    assert!(
        totals
            .windows(2)
            .all(|w| w[0].0 <= w[1].0 && w[0].1 <= w[1].1),
        "files done and acknowledged bytes are monotonic: {totals:?}"
    );
    for (_, snapshot) in &seen {
        for active in &snapshot.active {
            assert!(active.bytes_acked <= active.bytes_total, "{active:?}");
        }
    }
    // Some snapshots show a file part-way through.
    assert!(
        seen.iter()
            .flat_map(|(_, s)| &s.active)
            .any(|a| a.bytes_acked > 0 && a.bytes_acked < a.bytes_total)
    );
    let last = &seen.last().unwrap().1;
    assert_eq!(last.bytes_total, 3 * (MIB / 2) as u64);
    assert_eq!(last.bytes_acked, last.bytes_total);
}

#[tokio::test(start_paused = true)]
async fn each_transfer_needs_two_samples_of_its_own_for_a_speed() {
    let remote = slow_remote();
    let engine = engine(&remote, files(2, MIB));
    let handle = engine.start(request());
    let mut progress = handle.progress();

    // (path, speed, total speed) of every snapshot with a transfer.
    let mut seen: Vec<(String, Option<f64>, Option<f64>)> = Vec::new();
    while let Some(snapshot) = progress.changed().await {
        if let Some(active) = snapshot.active.first() {
            if active.path == "f0000.bin" {
                // The second file is acknowledged twice as fast.
                remote.ack_slowly(CHUNK, CHUNK_DELAY / 2);
            }
            seen.push((active.path.clone(), active.speed, snapshot.total_speed));
        } else {
            assert_eq!(snapshot.total_speed, None, "no transfer, no speed");
        }
    }
    handle.join().await;

    for path in ["f0000.bin", "f0001.bin"] {
        let first = seen.iter().find(|(p, ..)| p == path).unwrap();
        assert_eq!(first.1, None, "{path}: no speed from a single sample");
        assert_eq!(first.2, None, "{path}: no total speed either");
    }
    let last_speed = |path: &str| {
        seen.iter()
            .rev()
            .find(|(p, ..)| p == path)
            .and_then(|(_, speed, _)| *speed)
            .expect("a speed after two samples")
    };
    assert!((last_speed("f0000.bin") - RATE).abs() < 1.0);
    // The first file's samples never leak into the second one's speed.
    assert!((last_speed("f0001.bin") - 2.0 * RATE).abs() < 1.0);
    for (_, speed, total) in &seen {
        assert_eq!(speed, total, "one transfer: the total is its speed");
    }
}

#[tokio::test(start_paused = true)]
async fn the_last_snapshot_clears_and_the_watch_then_ends() {
    let engine = engine(&slow_remote(), files(2, MIB));
    let handle = engine.start(request());
    let mut progress = handle.progress();
    let mut last = None;
    while let Some(snapshot) = progress.changed().await {
        last = Some(snapshot);
    }
    handle.join().await;

    let last = last.expect("snapshots were published");
    assert_eq!(last.phase, Phase::Finished);
    assert!(last.active.is_empty());
    assert_eq!(last.total_speed, None);
    assert_eq!((last.files_done, last.files_total), (2, 2));
    assert_eq!(last.bytes_acked, last.bytes_total);
    assert_eq!(progress.latest(), last);
    assert_eq!(
        progress.changed().await,
        None,
        "nothing follows the last one"
    );
}

#[tokio::test(start_paused = true)]
async fn elapsed_time_is_tokio_time_and_wall_clock_time_is_the_clock() {
    let engine = engine(&slow_remote(), files(1, MIB));
    let mut handle = engine.start(request());
    let mut events = handle.events();
    let result = handle.join().await;

    let started_at = datetime!(2026-12-11 10:00:00 UTC);
    assert_eq!(result.started_at, started_at);
    assert_eq!(
        result.finished_at, started_at,
        "the fake Clock never moved, however long the Run took"
    );
    let mut upload_time = None;
    while let Some(event) = events.recv().await {
        if let RunEvent::FileOutcome {
            outcome: FileOutcome::Succeeded,
            upload_time: time,
            ..
        } = event
        {
            upload_time = time;
        }
    }
    // 16 chunks of 64 KiB, 100 ms each.
    assert_eq!(upload_time, Some(Duration::from_millis(1_600)));
}

/// How long (in paused time) a Run takes with the given consumer running
/// alongside it.
async fn run_time<F, Fut>(consumer: F) -> Duration
where
    F: FnOnce(sftpuploader_engine::ProgressWatch) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let engine = engine(&slow_remote(), files(4, MIB / 2));
    let begun = Instant::now();
    let handle = engine.start(request());
    let consuming = tokio::spawn(consumer(handle.progress()));
    let result = handle.join().await;
    let took = begun.elapsed();
    assert_eq!(result.exit_code, ExitCode::Ok);
    consuming.abort();
    took
}

#[tokio::test(start_paused = true)]
async fn a_slow_progress_consumer_never_slows_the_run() {
    let alone = run_time(|_progress| async {}).await;
    let with_slow_consumer = run_time(|mut progress| async move {
        while progress.changed().await.is_some() {
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    })
    .await;
    let with_idle_consumer = run_time(|progress| async move {
        // Holds the watch and never reads it.
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        drop(progress);
    })
    .await;

    assert_eq!(with_slow_consumer, alone);
    assert_eq!(with_idle_consumer, alone);
}

#[tokio::test(start_paused = true)]
async fn the_event_stream_loses_nothing_however_late_it_is_read() {
    const FILES: usize = 2_000;
    let engine = engine(&FakeRemote::new(), files(FILES, 1));
    let mut handle = engine.start(request());
    let mut events = handle.events();
    // Read nothing until the Run is over.
    let result = handle.join().await;
    assert_eq!(result.exit_code, ExitCode::Ok);

    let mut all = Vec::new();
    while let Some(event) = events.recv().await {
        all.push(event);
    }
    assert!(matches!(all.first(), Some(RunEvent::Started { .. })));
    assert!(matches!(all.last(), Some(RunEvent::Finished { .. })));
    for outcome in [FileOutcome::Uploading, FileOutcome::Succeeded] {
        let paths: Vec<&str> = all
            .iter()
            .filter_map(|e| match e {
                RunEvent::FileOutcome {
                    path, outcome: o, ..
                } if *o == outcome => Some(path.as_str()),
                _ => None,
            })
            .collect();
        let expected: Vec<String> = (0..FILES).map(|i| format!("f{i:04}.bin")).collect();
        assert_eq!(paths, expected, "{outcome:?}: every file, once, in order");
    }
}
