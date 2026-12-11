//! A Source's Packaging Policy and rules in a Run: ignored files are not
//! uploaded, kept files go up as-is, everything else follows the rules or
//! the policy.

use std::sync::Arc;

use serde_json::Value;
use sftpuploader_core::config::Config;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunRequest};
use time::macros::datetime;

const FOX: &[u8] = b"The quick brown fox jumps over the lazy dog\n";
const DIGITS: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9];

fn golden() -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../sftpuploader-core/tests/fixtures/zip/golden-468.zip"
    );
    std::fs::read(path).expect("the golden Archive fixture")
}

/// The golden Archive's members, plus a file to keep and one to ignore.
fn source() -> FakeSource {
    FakeSource::new()
        .file("slide/tile-0001.jpg", FOX)
        .file("slide/ångström.jpg", DIGITS)
        .file("slide/sub/empty.jpg", b"")
        .file("readme.txt", b"hello world")
        .file("slide/scratch.tmp", b"scratch")
}

struct World {
    remote: FakeRemote,
    engine: Engine,
    staging: tempfile::TempDir,
}

fn world() -> World {
    let remote = FakeRemote::new();
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source())),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    });
    World {
        remote,
        engine,
        staging: tempfile::tempdir().unwrap(),
    }
}

impl World {
    fn request(&self, source: &str) -> RunRequest {
        let toml = format!(
            r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[archive]
staging_path = '{}'

[[source]]
name = "alpha"
{source}
"#,
            self.staging.path().display()
        );
        RunRequest::upload(Config::from_toml_str(&toml).unwrap())
    }

    fn manifest(&self) -> Value {
        let bytes = self
            .remote
            .object("/upload/alpha/manifest.json")
            .expect("the Manifest was uploaded");
        serde_json::from_slice(&bytes).unwrap()
    }
}

const ARCHIVE_POLICY: &str = r#"
packaging_policy = "archive"

[[source.rules]]
kind = "keep"
pattern = '^readme'

[[source.rules]]
kind = "ignore"
pattern = '\.tmp$'
"#;

#[tokio::test]
async fn under_the_archive_policy_everything_not_kept_or_ignored_is_packed() {
    let w = world();
    let mut handle = w.engine.start(w.request(ARCHIVE_POLICY));
    let mut events = handle.events();
    let result = handle.join().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(
        w.remote.paths(),
        [
            "/upload/alpha/_run.zip",
            "/upload/alpha/manifest.json",
            "/upload/alpha/readme.txt",
        ]
    );
    assert_eq!(
        w.remote.object("/upload/alpha/_run.zip"),
        Some(golden()),
        "the packed files make the golden Archive"
    );

    let mut ignored = Vec::new();
    while let Some(event) = events.recv().await {
        if let RunEvent::FileOutcome {
            path,
            outcome: FileOutcome::Ignored,
            ..
        } = event
        {
            ignored.push(path);
        }
    }
    assert_eq!(ignored, ["slide/scratch.tmp"]);

    let manifest = w.manifest();
    let paths: Vec<&str> = manifest["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["_run.zip", "readme.txt"]);
    assert!(
        manifest["members"][0].get("rule").is_none(),
        "a policy Archive has no rule"
    );
}

#[tokio::test]
async fn under_the_upload_policy_only_archive_rule_matches_are_packed() {
    let w = world();
    let request = w.request(
        r#"
[[source.rules]]
kind = "archive"
name = "slides"
pattern = '\.jpg$'
"#,
    );
    let result = w.engine.start(request).join().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(
        w.remote.paths(),
        [
            "/upload/alpha/manifest.json",
            "/upload/alpha/readme.txt",
            "/upload/alpha/slide/scratch.tmp",
            "/upload/alpha/slides-alpha.zip",
        ]
    );
    assert_eq!(
        w.remote.object("/upload/alpha/slides-alpha.zip"),
        Some(golden())
    );
    assert_eq!(w.manifest()["members"][2]["rule"], "slides");
}

#[tokio::test]
async fn an_unsupported_rule_pattern_is_a_configuration_error_before_connecting() {
    let w = world();
    let request = w.request(
        r#"
[[source.rules]]
kind = "ignore"
pattern = '^(?!keep)'
"#,
    );
    let result = w.engine.start(request).join().await;
    assert_eq!(result.exit_code, ExitCode::ConfigError);
    assert_eq!(w.remote.connections(), 0);
}
