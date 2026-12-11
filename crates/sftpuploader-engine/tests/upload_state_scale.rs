//! Scale targets of the Upload State (docs/spec/state-secrets-config.md):
//! 100,000 files per Source, fewer than one commit per ten files, state at or
//! below about 670 B per file. Run with `--features scale-tests`.
#![cfg(feature = "scale-tests")]

use std::sync::Arc;

use sftpuploader_core::config::Config;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, ExitCode, RunRequest};
use time::macros::datetime;

const FILES: u64 = 100_000;

#[tokio::test]
async fn a_hundred_thousand_files_stay_within_the_state_targets() {
    let mut source = FakeSource::new();
    for i in 0..FILES {
        source = source.file(&format!("dir{:03}/file{i:06}.dat", i % 1000), b"x");
    }
    let dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(dir.path()).unwrap();
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(FakeRemote::new()),
        sources: Arc::new(FakeSources::new().with("alpha", source)),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    })
    .with_state(store.clone());
    let config = Config::from_toml_str(
        "[sftp]\nhost = \"sftp.example.invalid\"\nremote_root = \"/upload\"\n\n\
         [[source]]\nname = \"alpha\"\n",
    )
    .unwrap();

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
