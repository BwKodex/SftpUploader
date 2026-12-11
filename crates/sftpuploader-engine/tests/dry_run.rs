//! A Dry Run (docs/spec/packaging.md): offline, no Secrets, nothing
//! uploaded or recorded; it ends with a masked Plan Summary and a local
//! per-file Report.

use std::sync::Arc;

use sftpuploader_core::config::Config;
use sftpuploader_core::plan_summary::{PlanSummary, PlanWarning, PlannedFile, PlannedRoute};
use sftpuploader_core::profile::ProfileStore;
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunMode, RunRequest, SourceSelection};
use time::macros::datetime;

const MIB: usize = 1024 * 1024;

const PROFILE: &str = r#"name = "cases"
profile_version = 1
group_pattern = '/(?<group>CASE[A-Z]+)/'
large_file_warn_mib = 1

[[mask_patterns]]
pattern = 'smith'
token = '<name>'
"#;

fn source() -> FakeSource {
    FakeSource::new()
        .file("RUNX/CASEALPHA/slide_4711.tif", &vec![7u8; 2 * MIB])
        .file("RUNX/CASECHARLIE/notes_SMITH.txt", b"notes")
        .file("RUNX/CASEBRAVO/slide_12.tif", b"small")
        .file("readme.txt", b"hello")
        .file("scratch.tmp", b"x")
}

struct World {
    remote: FakeRemote,
    engine: Engine,
    _dir: tempfile::TempDir,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(profiles.join("cases.toml"), PROFILE).unwrap();
    let remote = FakeRemote::new();
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(
            FakeSources::new()
                .with("alpha", source())
                .with("beta", FakeSource::new().file("b/1.txt", b"b")),
        ),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        // No Secrets at all: a Dry Run must not need any.
        secrets: Arc::new(FakeSecrets::new()),
    })
    .with_profiles(ProfileStore::new(None, Some(profiles)));
    World {
        remote,
        engine,
        _dir: dir,
    }
}

const CONFIG: &str = r#"
[sftp]
host = "sftp.example.invalid"
username = "uploader"
auth_method = "password"
remote_root = "/upload"

[[source]]
name = "alpha"
directory = "/data/alpha"
packaging_policy = "archive"
profile = "cases"
run_pattern = '^(?<run>RUN[A-Z]+)/'

[[source.rules]]
kind = "ignore"
pattern = '\.tmp$'

[[source.rules]]
kind = "keep"
pattern = '^readme'

[[source.rules]]
kind = "archive"
name = "images"
pattern = '\.tif$'

[[source]]
name = "beta"
directory = "/data/beta"
"#;

fn dry_run(sources: SourceSelection) -> RunRequest {
    RunRequest {
        config: Config::from_toml_str(CONFIG).unwrap(),
        mode: RunMode::DryRun,
        sources,
    }
}

struct Outcome {
    exit: ExitCode,
    summary: Option<PlanSummary>,
    report: Vec<(String, Vec<PlannedFile>)>,
    events: Vec<RunEvent>,
}

async fn run(engine: &Engine, request: RunRequest) -> Outcome {
    let mut handle = engine.start(request);
    let mut stream = handle.events();
    let mut events = Vec::new();
    while let Some(event) = stream.recv().await {
        events.push(event);
    }
    let result = handle.join().await;
    let summary = events.iter().find_map(|e| match e {
        RunEvent::PlanSummary { summary } => Some(summary.clone()),
        _ => None,
    });
    let report = events
        .iter()
        .filter_map(|e| match e {
            RunEvent::SourcePlanned { source, files } => Some((source.clone(), files.clone())),
            _ => None,
        })
        .collect();
    Outcome {
        exit: result.exit_code,
        summary,
        report,
        events,
    }
}

#[tokio::test]
async fn a_dry_run_never_connects_nor_uploads() {
    let w = world();
    let outcome = run(&w.engine, dry_run(SourceSelection::All)).await;
    assert_eq!(outcome.exit, ExitCode::Ok, "{:?}", outcome.events);
    assert_eq!(w.remote.connections(), 0);
    assert!(w.remote.object("/upload/alpha/manifest.json").is_none());
    assert!(
        !outcome.events.iter().any(|e| matches!(
            e,
            RunEvent::FileOutcome { .. } | RunEvent::ArchiveBuilt { .. }
        )),
        "{:?}",
        outcome.events
    );
}

#[tokio::test]
async fn the_summary_is_masked_with_the_profile_patterns_and_threshold() {
    let w = world();
    let outcome = run(&w.engine, dry_run(SourceSelection::All)).await;
    let summary = outcome.summary.expect("a Plan Summary event");
    let text = summary.to_json();
    for secret in [
        "RUNX",
        "CASEALPHA",
        "CASEBRAVO",
        "CASECHARLIE",
        "SMITH",
        "4711",
        "/data/",
    ] {
        assert!(
            !text
                .to_ascii_uppercase()
                .contains(&secret.to_ascii_uppercase()),
            "{secret}:\n{text}"
        );
    }
    assert!(text.contains("{run}/{group}/notes_<name>.txt"), "{text}");
    let names: Vec<&str> = summary.sources.iter().map(|s| s.source.as_str()).collect();
    assert_eq!(names, ["alpha", "beta"]);
    let profile = summary.sources[0]
        .profile
        .as_ref()
        .expect("alpha's profile");
    assert_eq!((profile.name.as_str(), profile.version), ("cases", 1));
    assert_eq!(profile.sha256.len(), 64);
    assert!(summary.sources[1].profile.is_none());
    assert_eq!(
        summary.warnings,
        vec![PlanWarning::LargeFiles {
            source: "alpha".into(),
            threshold_mib: 1,
            files: 1,
            largest_bytes: 2 * MIB as u64,
            shapes: vec![sftpuploader_core::plan_summary::ShapeTally {
                shape: "{run}/{group}/slide_#.tif".into(),
                files: 1,
                bytes: 2 * MIB as u64,
            }],
        }]
    );
    // Warnings are not fatal.
    assert_eq!(outcome.exit, ExitCode::Ok);
}

#[tokio::test]
async fn the_per_file_report_keeps_real_paths() {
    let w = world();
    let outcome = run(
        &w.engine,
        dry_run(SourceSelection::Only(vec!["alpha".into()])),
    )
    .await;
    assert_eq!(outcome.report.len(), 1);
    let (source, files) = &outcome.report[0];
    assert_eq!(source, "alpha");
    let slide = files
        .iter()
        .find(|f| f.path == "RUNX/CASEALPHA/slide_4711.tif")
        .unwrap();
    assert_eq!(slide.route, PlannedRoute::Archived);
    assert_eq!(slide.archive.as_deref(), Some("RUNX/CASEALPHA.zip"));
    let summary = outcome.summary.unwrap();
    assert_eq!(summary.sources.len(), 1);
}

#[tokio::test]
async fn a_dry_run_records_nothing_in_the_upload_state() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let state = StateStore::open_in(dir.path()).unwrap();
    let engine = w.engine.clone().with_state(state.clone());
    let outcome = run(&engine, dry_run(SourceSelection::All)).await;
    assert_eq!(outcome.exit, ExitCode::Ok);
    assert!(state.list_runs().unwrap().is_empty());
}

#[tokio::test]
async fn an_unknown_source_is_a_configuration_error() {
    let w = world();
    let outcome = run(
        &w.engine,
        dry_run(SourceSelection::Only(vec!["nope".into()])),
    )
    .await;
    assert_eq!(outcome.exit, ExitCode::ConfigError);
    assert!(outcome.summary.is_none());
}
