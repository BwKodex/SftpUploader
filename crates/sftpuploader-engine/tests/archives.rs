//! Legacy Archives (`archive.rules`) in a Run: built deterministically,
//! uploaded in place of their members and listed in the Manifest.

use std::sync::Arc;

use serde_json::{Value, json};
use sftpuploader_core::config::Config;
use sftpuploader_core::hash::sha256_hex;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::state::StateStore;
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

fn golden_source() -> FakeSource {
    FakeSource::new()
        .file("slide/tile-0001.jpg", FOX)
        .file("slide/ångström.jpg", DIGITS)
        .file("slide/sub/empty.jpg", b"")
        .file("readme.txt", b"hello world")
}

struct World {
    remote: FakeRemote,
    engine: Engine,
    staging: tempfile::TempDir,
}

fn world(source: FakeSource) -> World {
    let remote = FakeRemote::new();
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source)),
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
    fn request(&self, rules: &str) -> RunRequest {
        let toml = format!(
            r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[[source]]
name = "alpha"

[archive]
staging_path = '{}'
{rules}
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
        let manifest: Value = serde_json::from_slice(&bytes).unwrap();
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

    fn staging_is_empty(&self) -> bool {
        std::fs::read_dir(self.staging.path())
            .unwrap()
            .next()
            .is_none()
    }
}

const PER_RULE: &str = r#"
[[archive.rules]]
name = "slides"
pattern = '^slide/'
grouping = "per_rule"
archive_name = "{rule}.zip"
"#;

const PER_DIRECTORY: &str = r#"
[[archive.rules]]
name = "tiles"
pattern = '\.jpg$'
grouping = "per_directory"
"#;

#[tokio::test]
async fn a_per_rule_archive_is_uploaded_byte_identical_to_the_golden_file() {
    let w = world(golden_source());
    let result = w.engine.start(w.request(PER_RULE)).join().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(
        w.remote.object("/upload/alpha/slides.zip"),
        Some(golden()),
        "the uploaded Archive is the golden Archive"
    );
    assert_eq!(
        w.remote.paths(),
        [
            "/upload/alpha/manifest.json",
            "/upload/alpha/readme.txt",
            "/upload/alpha/slides.zip"
        ],
        "members are not uploaded individually"
    );
    assert_eq!(result.totals.succeeded, 2, "one file and one Archive");
    assert!(w.staging_is_empty(), "the staging folder is removed");
}

#[tokio::test]
async fn the_manifest_lists_the_archive_with_its_members_and_their_hashes() {
    let w = world(golden_source());
    w.engine.start(w.request(PER_RULE)).join().await;
    let manifest = w.manifest();

    let golden = golden();
    assert_eq!(
        manifest["members"][1],
        json!({ "path": "slides.zip", "type": "archive", "size": 468,
                "sha256": sha256_hex(&golden), "rule": "slides" })
    );
    let archive = &manifest["root"]["children"][1];
    assert_eq!(archive["type"], "archive");
    assert_eq!(archive["name"], "slides.zip");
    assert_eq!(
        archive["members"],
        json!([
            { "path": "slide/sub/empty.jpg", "size": 0, "sha256": sha256_hex(b""),
              "modified": "2026-01-01T00:00:00Z" },
            { "path": "slide/tile-0001.jpg", "size": 44, "sha256": sha256_hex(FOX),
              "modified": "2026-01-01T00:00:00Z" },
            { "path": "slide/ångström.jpg", "size": 10, "sha256": sha256_hex(DIGITS),
              "modified": "2026-01-01T00:00:00Z" }
        ])
    );
    assert!(archive.get("entryBase").is_none());
}

#[tokio::test]
async fn per_directory_archives_sit_in_their_directory_with_relative_entries() {
    let w = world(golden_source());
    let result = w.engine.start(w.request(PER_DIRECTORY)).join().await;
    assert_eq!(result.exit_code, ExitCode::Ok);

    let slide = w
        .remote
        .object("/upload/alpha/slide/tiles-slide.zip")
        .expect("the slide Archive");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(slide)).unwrap();
    let names: Vec<String> = (0..zip.len())
        .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
        .collect();
    assert_eq!(names, ["tile-0001.jpg", "ångström.jpg"]);
    assert!(
        w.remote
            .object("/upload/alpha/slide/sub/tiles-sub.zip")
            .is_some()
    );

    let manifest = w.manifest();
    let paths: Vec<(&str, &str)> = manifest["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["path"].as_str().unwrap(),
                m["entryBase"].as_str().unwrap_or("-"),
            )
        })
        .collect();
    assert_eq!(
        paths,
        [
            ("readme.txt", "-"),
            ("slide/sub/tiles-sub.zip", "slide/sub"),
            ("slide/tiles-slide.zip", "slide")
        ]
    );
}

#[tokio::test]
async fn an_unreadable_member_fails_its_archive_and_the_run_exits_1() {
    let w = world(golden_source().unreadable("slide/tile-0001.jpg", "permission denied"));
    let mut handle = w.engine.start(w.request(PER_RULE));
    let mut events = handle.events();
    let result = handle.join().await;

    assert_eq!(result.exit_code, ExitCode::SomeFailed);
    assert_eq!(result.totals.failed, 1);
    assert!(w.remote.object("/upload/alpha/slides.zip").is_none());
    assert!(w.staging_is_empty(), "the partial Archive is deleted");

    let mut archive_failed = false;
    while let Some(event) = events.recv().await {
        if let RunEvent::FileOutcome {
            path,
            outcome: FileOutcome::Failed,
            reason,
            ..
        } = event
        {
            assert_eq!(path, "slides.zip");
            assert!(reason.unwrap().contains("permission denied"));
            archive_failed = true;
        }
    }
    assert!(archive_failed);

    let manifest = w.manifest();
    assert_eq!(manifest["complete"], false);
    let failed: Vec<&str> = manifest["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        failed,
        [
            "slide/sub/empty.jpg",
            "slide/tile-0001.jpg",
            "slide/ångström.jpg"
        ],
        "every member of the failed Archive is listed"
    );
}

#[tokio::test]
async fn a_member_that_changes_while_archived_fails_the_archive() {
    let w = world(golden_source().changes_on_read("slide/ångström.jpg", b"longer than before"));
    let mut handle = w.engine.start(w.request(PER_RULE));
    let mut events = handle.events();
    let result = handle.join().await;

    assert_eq!(result.exit_code, ExitCode::SomeFailed);
    assert!(w.remote.object("/upload/alpha/slides.zip").is_none());
    assert!(w.staging_is_empty());
    let mut reasons = Vec::new();
    while let Some(event) = events.recv().await {
        if let RunEvent::FileOutcome {
            outcome: FileOutcome::Failed,
            reason: Some(reason),
            ..
        } = event
        {
            reasons.push(reason);
        }
    }
    assert_eq!(reasons.len(), 1);
    assert!(reasons[0].contains("ChangedDuringArchive"), "{reasons:?}");
}

#[tokio::test]
async fn an_archive_named_like_a_file_is_not_uploaded() {
    let w = world(golden_source().file("slides.zip", b"a plain file"));
    let result = w.engine.start(w.request(PER_RULE)).join().await;

    assert_eq!(result.exit_code, ExitCode::SomeFailed);
    assert_eq!(
        w.remote.object("/upload/alpha/slides.zip").as_deref(),
        Some(&b"a plain file"[..]),
        "the plain file keeps its name"
    );
    let manifest = w.manifest();
    assert!(
        manifest["failures"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("NameCollision")
    );
}

#[tokio::test]
async fn an_invalid_rule_pattern_is_a_configuration_error() {
    let w = world(golden_source());
    let request = w.request(
        r#"
[[archive.rules]]
name = "broken"
pattern = '(unclosed'
grouping = "per_rule"
"#,
    );
    let result = w.engine.start(request).join().await;
    assert_eq!(result.exit_code, ExitCode::ConfigError);
    assert_eq!(w.remote.connections(), 0);
}

#[tokio::test]
async fn with_upload_state_an_unchanged_archive_is_skipped_and_a_changed_member_reuploads_it() {
    let source = golden_source();
    let state_dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(state_dir.path()).unwrap();
    let mut w = world(source.clone());
    w.engine = w.engine.clone().with_state(store.clone());

    let first = w.engine.start(w.request(PER_RULE)).join().await;
    assert_eq!(first.totals.succeeded, 2);

    w.remote.put("/upload/alpha/slides.zip", b"marker");
    let second = w.engine.start(w.request(PER_RULE)).join().await;
    assert_eq!(second.exit_code, ExitCode::Ok);
    assert_eq!(second.totals.skipped, 2, "file and Archive unchanged");
    assert_eq!(
        w.remote.object("/upload/alpha/slides.zip").as_deref(),
        Some(&b"marker"[..]),
        "the unchanged Archive was not uploaded again"
    );
    let manifest = w.manifest();
    assert_eq!(manifest["members"][1]["sha256"], sha256_hex(&golden()));
    assert_eq!(manifest["members"][1]["rule"], "slides");

    source.set_file(
        "slide/tile-0001.jpg",
        b"changed",
        datetime!(2026-02-01 0:00 UTC),
    );
    let third = w.engine.start(w.request(PER_RULE)).join().await;
    assert_eq!((third.totals.succeeded, third.totals.skipped), (1, 1));
    assert_ne!(
        w.remote.object("/upload/alpha/slides.zip").as_deref(),
        Some(&b"marker"[..]),
        "a changed member uploads its Archive again"
    );
}

async fn run_collecting(w: &World, rules: &str) -> (ExitCode, Vec<RunEvent>) {
    let mut handle = w.engine.start(w.request(rules));
    let mut events = handle.events();
    let result = handle.join().await;
    let mut all = Vec::new();
    while let Some(event) = events.recv().await {
        all.push(event);
    }
    (result.exit_code, all)
}

#[tokio::test]
async fn an_archive_is_not_built_when_the_staging_volume_would_drop_below_its_free_space_floor() {
    let w = world(golden_source());
    // More than any volume holds.
    let rules = format!("min_free_space_bytes = {}\n{PER_RULE}", u64::MAX / 2);

    let (exit, events) = run_collecting(&w, &rules).await;

    assert_eq!(exit, ExitCode::SomeFailed);
    assert!(w.remote.object("/upload/alpha/slides.zip").is_none());
    assert!(w.remote.object("/upload/alpha/readme.txt").is_some());
    let reason = events.iter().find_map(|e| match e {
        RunEvent::FileOutcome {
            path,
            outcome: FileOutcome::Failed,
            reason,
            ..
        } if path == "slides.zip" => reason.clone(),
        _ => None,
    });
    let reason = reason.expect("the Archive failed");
    assert!(reason.contains("free space"), "{reason}");
}

#[tokio::test]
async fn an_archive_above_the_warning_size_is_a_warning_and_still_uploads() {
    let w = world(golden_source());
    let rules = format!("warn_above_bytes = 10\n{PER_RULE}");

    let (exit, events) = run_collecting(&w, &rules).await;

    assert_eq!(exit, ExitCode::Ok);
    assert_eq!(w.remote.object("/upload/alpha/slides.zip"), Some(golden()));
    let warnings: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Warning { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("slides.zip") && w.contains("warn_above_bytes")),
        "{warnings:?}"
    );
}
