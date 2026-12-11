//! Scale targets of the Upload State (docs/spec/state-secrets-config.md,
//! docs/spec/delivery.md): 20,000 tiny files commit fewer than once per ten
//! files; 100,000 files per Source keep the state at or below about 670 B per
//! file. Commits are counted by the writer thread. Run with
//! `--features scale-tests`.
#![cfg(feature = "scale-tests")]

use std::sync::Arc;

use sftpuploader_core::config::Config;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, ExitCode, RunRequest};
use time::macros::datetime;

const FILES: u64 = 100_000;

fn tiny_files(count: u64) -> FakeSource {
    let mut source = FakeSource::new();
    for i in 0..count {
        source = source.file(&format!("dir{:03}/file{i:06}.dat", i % 1000), b"x");
    }
    source
}

fn engine(source: FakeSource, store: &StateStore) -> Engine {
    Engine::new(EngineDeps {
        remote: Arc::new(FakeRemote::new()),
        sources: Arc::new(FakeSources::new().with("alpha", source)),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    })
    .with_state(store.clone())
}

fn config() -> Config {
    Config::from_toml_str(
        "[sftp]\nhost = \"sftp.example.invalid\"\nremote_root = \"/upload\"\n\n\
         [[source]]\nname = \"alpha\"\n",
    )
    .unwrap()
}

#[tokio::test]
async fn twenty_thousand_tiny_files_commit_less_than_once_per_ten_files() {
    const TINY: u64 = 20_000;
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let engine = engine(tiny_files(TINY), &store);

    let result = engine.start(RunRequest::upload(config())).join().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(result.totals.succeeded, TINY);
    let stats = store.stats();
    assert!(
        stats.commits * 10 < TINY,
        "fewer than 1 commit per 10 files: {stats:?}"
    );
}

#[tokio::test]
async fn a_hundred_thousand_files_stay_within_the_state_targets() {
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let engine = engine(tiny_files(FILES), &store);
    let config = config();

    let first = engine
        .start(RunRequest::upload(config.clone()))
        .join()
        .await;
    assert_eq!(first.exit_code, ExitCode::Ok);
    let stats = store.stats();
    assert!(
        stats.commits * 10 < FILES,
        "fewer than 1 commit per 10 files: {stats:?}"
    );

    let second = engine.start(RunRequest::upload(config)).join().await;
    assert_eq!(second.totals.skipped, FILES);

    drop(engine);
    drop(store);
    let bytes: u64 = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();
    // Per-file state plus this Run's history rows for every file.
    assert!(bytes / FILES <= 670, "{} bytes per file", bytes / FILES);
}
