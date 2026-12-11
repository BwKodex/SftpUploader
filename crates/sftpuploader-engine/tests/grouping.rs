//! Group and run patterns in a Run: one Archive per (run unit, group) plus
//! run-level Archives, entry names equal to the Manifest member paths,
//! per-Archive change detection and Too Recent per Archive.

use std::io::{Cursor, Read};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sftpuploader_core::config::Config;
use sftpuploader_core::run::{ExitCode, FileOutcome};
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunRequest};
use time::OffsetDateTime;
use time::macros::datetime;

const NOW: OffsetDateTime = datetime!(2026-12-11 10:00:00 UTC);

fn source() -> FakeSource {
    FakeSource::new()
        .file("run_1/S1_a.tif", b"s1 a")
        .file("run_1/S1_b.tif", b"s1 b")
        .file("run_1/S2_a.tif", b"s2 a")
        .file("run_1/log.txt", b"log")
        .file("run_1/index.csv", b"index")
        .file("run_2/S1_a.tif", b"run 2")
        .file("loose.txt", b"loose")
}

struct World {
    source: FakeSource,
    remote: FakeRemote,
    clock: FakeClock,
    engine: Engine,
    staging: tempfile::TempDir,
}

fn world(source: FakeSource) -> World {
    let remote = FakeRemote::new();
    let clock = FakeClock::at(NOW);
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source.clone())),
        clock: Arc::new(clock.clone()),
        secrets: Arc::new(FakeSecrets::new()),
    });
    World {
        source,
        remote,
        clock,
        engine,
        staging: tempfile::tempdir().unwrap(),
    }
}

const GROUPED: &str = r#"
packaging_policy = "archive"
group_pattern = '(?<group>S\d+)'
run_pattern = '^(?<run>run_\d+)/'

[[source.rules]]
kind = "keep"
pattern = 'index\.csv$'
"#;

impl World {
    fn request(&self, extra: &str) -> RunRequest {
        let toml = format!(
            r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[archive]
staging_path = '{}'

[[source]]
name = "alpha"
{extra}
{GROUPED}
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

    fn with_state(&mut self, dir: &tempfile::TempDir) {
        let store = StateStore::open_in(dir.path()).unwrap();
        self.engine = self.engine.clone().with_state(store);
    }
}

/// `(entry name, content)` of every entry of an uploaded Archive.
fn entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index(i).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            (entry.name().unwrap().into_owned(), content)
        })
        .collect()
}

fn member(manifest: &Value, path: &str) -> Value {
    manifest["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["path"] == path)
        .unwrap_or_else(|| panic!("{path} is not in the Manifest"))
        .clone()
}

fn validate(manifest: &Value) {
    let schema: Value = serde_json::from_str(sftpuploader_core::manifest::SCHEMA_JSON).unwrap();
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap();
    let errors: Vec<String> = validator
        .iter_errors(manifest)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

#[tokio::test]
async fn a_run_uploads_one_archive_per_run_unit_and_group_plus_run_level_archives() {
    let w = world(source());
    let result = w.engine.start(w.request("")).join().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(
        w.remote.paths(),
        [
            "/upload/alpha/_run.zip",
            "/upload/alpha/manifest.json",
            "/upload/alpha/run_1/S1.zip",
            "/upload/alpha/run_1/S2.zip",
            "/upload/alpha/run_1/_run.zip",
            "/upload/alpha/run_1/index.csv",
            "/upload/alpha/run_2/S1.zip",
        ]
    );
    let s1 = w.remote.object("/upload/alpha/run_1/S1.zip").unwrap();
    assert_eq!(
        entries(&s1),
        [
            ("run_1/S1_a.tif".to_owned(), b"s1 a".to_vec()),
            ("run_1/S1_b.tif".to_owned(), b"s1 b".to_vec()),
        ],
        "entry names are the Source-relative paths"
    );

    let manifest = w.manifest();
    validate(&manifest);
    assert_eq!(manifest["schemaVersion"], 1);
    assert_eq!(manifest["packaging"]["policy"], "Archive");
    let s1 = member(&manifest, "run_1/S1.zip");
    assert_eq!(
        (&s1["runUnit"], &s1["group"]),
        (&"run_1".into(), &"S1".into())
    );
    assert!(s1.get("entryBase").is_none() && s1.get("rule").is_none());
    let run_level = member(&manifest, "run_1/_run.zip");
    assert_eq!(run_level["runUnit"], "run_1");
    assert!(run_level.get("group").is_none());
    let source_level = member(&manifest, "_run.zip");
    assert!(source_level.get("runUnit").is_none() && source_level.get("group").is_none());

    // Every Archive's entry names equal its Manifest member paths.
    let tree = manifest["root"]["children"].as_array().unwrap();
    let run_1 = tree.iter().find(|n| n["name"] == "run_1").unwrap();
    for node in run_1["children"].as_array().unwrap() {
        if node["type"] != "archive" {
            continue;
        }
        let bytes = w
            .remote
            .object(&format!(
                "/upload/alpha/run_1/{}",
                node["name"].as_str().unwrap()
            ))
            .unwrap();
        let names: Vec<String> = entries(&bytes).into_iter().map(|(n, _)| n).collect();
        let paths: Vec<String> = node["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["path"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, paths);
    }
}

#[tokio::test]
async fn a_changed_member_uploads_only_its_own_archive_again() {
    let state = tempfile::tempdir().unwrap();
    let mut w = world(source());
    w.with_state(&state);
    let first = w.engine.start(w.request("")).join().await;
    assert_eq!(first.totals.succeeded, 6);

    w.source.set_file(
        "run_1/S2_a.tif",
        b"s2 changed",
        datetime!(2026-02-01 00:00:00 UTC),
    );
    let mut handle = w.engine.start(w.request(""));
    let mut events = handle.events();
    let second = handle.join().await;
    assert_eq!(second.exit_code, ExitCode::Ok);

    let mut uploaded = Vec::new();
    while let Some(event) = events.recv().await {
        if let RunEvent::FileOutcome {
            path,
            outcome: FileOutcome::Succeeded,
            ..
        } = event
        {
            uploaded.push(path);
        }
    }
    assert_eq!(uploaded, ["run_1/S2.zip"]);
    assert_eq!(second.totals.skipped, 5);
}

#[tokio::test]
async fn an_archive_with_a_too_recent_member_is_deferred_as_a_whole() {
    let source = source().file_modified("run_1/S1_b.tif", b"s1 b", NOW - Duration::from_secs(30));
    let w = world(source);
    let request = w.request("scan.min_file_age_seconds = 60");
    let mut handle = w.engine.start(request);
    let mut events = handle.events();
    let result = handle.join().await;

    assert_eq!(result.exit_code, ExitCode::Ok, "deferring is not a failure");
    assert!(w.remote.object("/upload/alpha/run_1/S1.zip").is_none());
    assert!(w.remote.object("/upload/alpha/run_1/S2.zip").is_some());
    assert!(w.remote.object("/upload/alpha/run_2/S1.zip").is_some());

    let mut deferred = Vec::new();
    while let Some(event) = events.recv().await {
        if let RunEvent::FileOutcome {
            path,
            outcome: FileOutcome::Skipped,
            reason,
            ..
        } = event
        {
            deferred.push((path, reason));
        }
    }
    assert_eq!(
        deferred,
        [
            ("run_1/S1.zip".to_owned(), Some("Too Recent".to_owned())),
            ("run_1/_run.zip".to_owned(), Some("Too Recent".to_owned())),
        ],
        "the run-level Archive waits for its run unit to settle"
    );

    let manifest = w.manifest();
    validate(&manifest);
    assert_eq!(manifest["complete"], false);
    let paths: Vec<&str> = manifest["deferred"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        ["run_1/S1_a.tif", "run_1/S1_b.tif", "run_1/log.txt"],
        "every member of a deferred Archive is listed"
    );
}

#[tokio::test]
async fn a_run_level_archive_keeps_deferring_while_a_kept_file_of_its_run_unit_is_too_recent() {
    let source = source().file_modified("run_1/index.csv", b"index", NOW);
    let w = world(source);
    let result = w
        .engine
        .start(w.request("scan.min_file_age_seconds = 60"))
        .join()
        .await;
    assert_eq!(result.exit_code, ExitCode::Ok);
    assert!(w.remote.object("/upload/alpha/run_1/index.csv").is_none());
    assert!(w.remote.object("/upload/alpha/run_1/_run.zip").is_none());
    assert!(
        w.remote.object("/upload/alpha/run_1/S1.zip").is_some(),
        "grouped Archives of a settled group go up"
    );
    assert!(
        w.remote.object("/upload/alpha/_run.zip").is_some(),
        "other run units are not held back"
    );

    // Once the file is old enough, a later Run delivers everything.
    w.clock.advance(Duration::from_secs(120));
    let later = w
        .engine
        .start(w.request("scan.min_file_age_seconds = 60"))
        .join()
        .await;
    assert_eq!(later.exit_code, ExitCode::Ok);
    assert!(w.remote.object("/upload/alpha/run_1/_run.zip").is_some());
    assert!(w.remote.object("/upload/alpha/run_1/index.csv").is_some());
    assert_eq!(w.manifest()["complete"], true);
}

#[tokio::test]
async fn files_modified_after_the_cutoff_are_too_recent() {
    let source = source().file_modified("loose.txt", b"loose", datetime!(2026-12-01 00:00 UTC));
    let w = world(source);
    let result = w
        .engine
        .start(w.request("scan.modified_before = 2026-11-01T00:00:00Z"))
        .join()
        .await;
    assert_eq!(result.exit_code, ExitCode::Ok);
    assert!(w.remote.object("/upload/alpha/_run.zip").is_none());
    assert!(w.remote.object("/upload/alpha/run_1/S1.zip").is_some());
    let manifest = w.manifest();
    assert_eq!(manifest["deferred"][0]["path"], "loose.txt");
}
