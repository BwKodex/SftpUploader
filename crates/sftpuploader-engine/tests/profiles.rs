//! A Source that names a Packaging Profile: the profile's rules and patterns
//! apply, compress patterns deflate matching members, and the Manifest
//! records the profile and the encoder.

use std::io::{Cursor, Read};
use std::sync::Arc;

use serde_json::{Value, json};
use sftpuploader_core::config::Config;
use sftpuploader_core::hash::sha256_hex;
use sftpuploader_core::profile::ProfileStore;
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::{Engine, EngineDeps, RunRequest};
use time::macros::datetime;

const FOX: &[u8] = b"The quick brown fox jumps over the lazy dog\n";
const DIGITS: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9];

/// Keeps `readme`, no compression: with the Source's own ignore rule this is
/// the setup that packs the golden Archive.
const PLAIN: &str = r#"name = "slides"
profile_version = 2

[[rules]]
kind = "keep"
pattern = '^readme'
"#;

/// The same, deflating the fox.
const COMPRESSING: &str = r#"name = "slides"
profile_version = 7
compress_patterns = ['TILE-\d+\.jpg$']

[[rules]]
kind = "keep"
pattern = '^readme'
"#;

fn golden() -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../sftpuploader-core/tests/fixtures/zip/golden-468.zip"
    );
    std::fs::read(path).expect("the golden Archive fixture")
}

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
    dir: tempfile::TempDir,
}

/// An engine whose user profile folder holds `profile` (if any).
fn world(profile: Option<&str>) -> World {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("user-profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    if let Some(text) = profile {
        std::fs::write(profiles.join("slides.toml"), text).unwrap();
    }
    let remote = FakeRemote::new();
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", source())),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    })
    .with_profiles(ProfileStore::new(None, Some(profiles)));
    World {
        remote,
        engine,
        dir,
    }
}

impl World {
    fn request(&self, profile: &str) -> RunRequest {
        let toml = format!(
            r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[archive]
staging_path = '{}'

[[source]]
name = "alpha"
packaging_policy = "archive"
profile = "{profile}"

[[source.rules]]
kind = "ignore"
pattern = '\.tmp$'
"#,
            self.dir.path().join("staging").display()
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

fn validate(manifest: &Value) {
    let schema: Value = serde_json::from_str(sftpuploader_core::manifest::SCHEMA_JSON).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(manifest), "the Manifest fits the schema");
}

#[tokio::test]
async fn the_profiles_rules_merge_with_the_sources_and_a_stored_archive_stays_golden() {
    let w = world(Some(PLAIN));
    let result = w.engine.start(w.request("slides")).join().await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(
        w.remote.paths(),
        [
            "/upload/alpha/_run.zip",
            "/upload/alpha/manifest.json",
            "/upload/alpha/readme.txt",
        ],
        "the profile keeps readme, the Source ignores .tmp"
    );
    assert_eq!(w.remote.object("/upload/alpha/_run.zip"), Some(golden()));

    let manifest = w.manifest();
    validate(&manifest);
    assert_eq!(
        manifest["packaging"],
        json!({
            "policy": "Archive",
            "profile": { "name": "slides", "version": 2, "sha256": sha256_hex(PLAIN.as_bytes()) }
        }),
        "no encoder without a compressed member"
    );
}

#[tokio::test]
async fn members_matching_compress_patterns_are_deflated_and_marked() {
    let w = world(Some(COMPRESSING));
    let result = w.engine.start(w.request("slides")).join().await;
    assert_eq!(result.exit_code, ExitCode::Ok);

    let bytes = w.remote.object("/upload/alpha/_run.zip").unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut methods = Vec::new();
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).unwrap();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        methods.push((file.name().unwrap().into_owned(), file.compression()));
        if file.name().unwrap() == "slide/tile-0001.jpg" {
            assert_eq!(content, FOX);
        }
    }
    assert_eq!(
        methods,
        [
            ("slide/sub/empty.jpg".into(), zip::CompressionMethod::Stored),
            (
                "slide/tile-0001.jpg".into(),
                zip::CompressionMethod::Deflated
            ),
            ("slide/ångström.jpg".into(), zip::CompressionMethod::Stored),
        ]
    );

    let manifest = w.manifest();
    validate(&manifest);
    assert_eq!(
        manifest["packaging"],
        json!({
            "policy": "Archive",
            "profile": { "name": "slides", "version": 7, "sha256": sha256_hex(COMPRESSING.as_bytes()) },
            "encoder": { "name": "miniz_oxide", "version": "0.9.1", "level": 6 }
        })
    );
    let archive = manifest["root"]["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "_run.zip")
        .unwrap();
    let marks: Vec<(&str, Option<&str>)> = archive["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["path"].as_str().unwrap(), m["compression"].as_str()))
        .collect();
    assert_eq!(
        marks,
        [
            ("slide/sub/empty.jpg", None),
            ("slide/tile-0001.jpg", Some("deflate")),
            ("slide/ångström.jpg", None),
        ]
    );
}

#[tokio::test]
async fn a_missing_or_invalid_profile_is_a_configuration_error_before_connecting() {
    let w = world(None);
    let result = w.engine.start(w.request("slides")).join().await;
    assert_eq!(result.exit_code, ExitCode::ConfigError);
    assert_eq!(w.remote.connections(), 0);

    let w = world(Some(
        "name = \"slides\"\nprofile_version = 1\nrun_pattern = '(?=x)'\n",
    ));
    let result = w.engine.start(w.request("slides")).join().await;
    assert_eq!(result.exit_code, ExitCode::ConfigError);
    assert_eq!(w.remote.connections(), 0);
}
