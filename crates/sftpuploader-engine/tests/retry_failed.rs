//! Retry: a Run limited to the files that failed in a past Run, recorded in
//! the Run History with `retryOf`.

use std::sync::Arc;

use serde_json::Value;
use sftpuploader_core::config::Config;
use sftpuploader_engine::fakes::{
    FAKE_MODIFIED, FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources,
};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{
    Engine, EngineDeps, ExitCode, FileOutcome, HistoryError, RunEvent, RunMode, RunRequest,
    RunResult, SourceSelection, Totals,
};
use time::macros::datetime;
use uuid::Uuid;

const CONFIG: &str = r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[[source]]
name = "alpha"

[[source]]
name = "beta"
"#;

struct World {
    remote: FakeRemote,
    alpha: FakeSource,
    beta: FakeSource,
    clock: FakeClock,
    store: StateStore,
    _dir: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            remote: FakeRemote::new(),
            alpha: FakeSource::new()
                .file("a.txt", b"aaa")
                .file("b.txt", b"bbb")
                .file("c.txt", b"ccc"),
            beta: FakeSource::new().file("d.txt", b"ddd"),
            clock: FakeClock::at(datetime!(2026-12-11 10:00:00 UTC)),
            store: StateStore::open_in(dir.path()).unwrap(),
            _dir: dir,
        }
    }

    fn engine(&self) -> Engine {
        self.engine_on(self.store.clone())
    }

    fn engine_on(&self, store: StateStore) -> Engine {
        Engine::new(EngineDeps {
            remote: Arc::new(self.remote.clone()),
            sources: Arc::new(
                FakeSources::new()
                    .with("alpha", self.alpha.clone())
                    .with("beta", self.beta.clone()),
            ),
            clock: Arc::new(self.clock.clone()),
            secrets: Arc::new(FakeSecrets::new()),
        })
        .with_state(store)
    }

    async fn run(&self, request: RunRequest) -> (RunResult, Vec<RunEvent>) {
        run_on(&self.engine(), request).await
    }

    async fn upload(&self) -> (RunResult, Vec<RunEvent>) {
        self.run(RunRequest::upload(config())).await
    }

    async fn retry(&self, retry_of: Uuid) -> (RunResult, Vec<RunEvent>) {
        self.run(retry_request(retry_of, SourceSelection::All))
            .await
    }

    /// A first Run in which `alpha/b.txt` fails.
    async fn run_with_a_failure(&self) -> Uuid {
        self.remote
            .fail_uploads_to("/upload/alpha/b.txt", "disk full");
        let (result, _) = self.upload().await;
        assert_eq!(result.exit_code, ExitCode::SomeFailed);
        self.remote.stop_failing_uploads_to("/upload/alpha/b.txt");
        result.run_id
    }
}

async fn run_on(engine: &Engine, request: RunRequest) -> (RunResult, Vec<RunEvent>) {
    let mut handle = engine.start(request);
    let mut events = handle.events();
    let mut all = Vec::new();
    while let Some(event) = events.recv().await {
        all.push(event);
    }
    (handle.join().await, all)
}

fn config() -> Config {
    Config::from_toml_str(CONFIG).unwrap()
}

fn retry_request(retry_of: Uuid, sources: SourceSelection) -> RunRequest {
    RunRequest {
        config: config(),
        mode: RunMode::Retry { retry_of },
        sources,
    }
}

fn uploads(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::FileOutcome {
                source,
                path,
                outcome: FileOutcome::Uploading,
                ..
            } => Some(format!("{source}/{path}")),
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

fn manifest(remote: &FakeRemote, source: &str) -> Value {
    let bytes = remote
        .object(&format!("/upload/{source}/manifest.json"))
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_retry_uploads_only_the_files_that_failed() {
    let world = World::new();
    let failed_run = world.run_with_a_failure().await;

    let (result, events) = world.retry(failed_run).await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(uploads(&events), vec!["alpha/b.txt".to_owned()]);
    assert_eq!(
        result.totals,
        Totals {
            succeeded: 1,
            skipped: 0,
            failed: 0
        }
    );
    assert_eq!(world.remote.object("/upload/alpha/b.txt").unwrap(), b"bbb");
}

#[tokio::test(start_paused = true)]
async fn a_retry_is_a_run_of_its_own_in_the_history_with_retry_of() {
    let world = World::new();
    let failed_run = world.run_with_a_failure().await;

    let (result, _) = world.retry(failed_run).await;

    let runs = world.store.list_runs().unwrap();
    let retry = runs.iter().find(|r| r.run_id == result.run_id).unwrap();
    assert_eq!(retry.mode, "retry");
    assert_eq!(retry.retry_of, Some(failed_run));
    assert_eq!(retry.exit_code, Some(0));
    assert_eq!(retry.totals.succeeded, 1);
    // The retried Run keeps its own record.
    let original = runs.iter().find(|r| r.run_id == failed_run).unwrap();
    assert_eq!(original.totals.failed, 1);
}

#[tokio::test(start_paused = true)]
async fn a_retrys_manifest_still_lists_every_delivered_file() {
    let world = World::new();
    let failed_run = world.run_with_a_failure().await;

    let (result, _) = world.retry(failed_run).await;

    let manifest = manifest(&world.remote, "alpha");
    assert_eq!(manifest["run"]["mode"], "Retry");
    assert_eq!(manifest["run"]["runId"], result.run_id.to_string());
    assert_eq!(manifest["complete"], true);
    let paths: Vec<&str> = manifest["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, vec!["a.txt", "b.txt", "c.txt"]);
    // A Source without failures is not part of the retry.
    let beta = self::manifest(&world.remote, "beta");
    assert_eq!(beta["run"]["mode"], "Run");
}

#[tokio::test(start_paused = true)]
async fn a_changed_file_that_did_not_fail_is_left_out_and_reported_in_the_manifest() {
    let world = World::new();
    let failed_run = world.run_with_a_failure().await;
    world
        .alpha
        .set_file("a.txt", b"changed", datetime!(2026-12-11 11:00:00 UTC));

    let (result, events) = world.retry(failed_run).await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(uploads(&events), vec!["alpha/b.txt".to_owned()]);
    assert_eq!(world.remote.object("/upload/alpha/a.txt").unwrap(), b"aaa");
    let manifest = manifest(&world.remote, "alpha");
    assert_eq!(manifest["complete"], false);
    assert_eq!(manifest["failures"][0]["path"], "a.txt");
}

#[tokio::test(start_paused = true)]
async fn retrying_an_unknown_run_exits_2_before_connecting() {
    let world = World::new();
    let unknown = Uuid::from_u128(42);

    let (result, events) = world.retry(unknown).await;

    assert_eq!(result.exit_code, ExitCode::ConfigError);
    assert_eq!(world.remote.connections(), 0);
    assert!(
        warnings(&events)
            .iter()
            .any(|w| w.contains(&unknown.to_string())),
        "{events:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn retrying_a_run_without_failures_exits_2() {
    let world = World::new();
    let (clean, _) = world.upload().await;
    assert_eq!(clean.exit_code, ExitCode::Ok);

    let (result, events) = world.retry(clean.run_id).await;

    assert_eq!(result.exit_code, ExitCode::ConfigError);
    assert!(
        warnings(&events)
            .iter()
            .any(|w| w.contains("no failed files")),
        "{events:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_retry_without_upload_state_exits_2() {
    let world = World::new();
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(world.remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", world.alpha.clone())),
        clock: Arc::new(world.clock.clone()),
        secrets: Arc::new(FakeSecrets::new()),
    });

    let request = retry_request(Uuid::from_u128(1), SourceSelection::All);
    let (result, _) = run_on(&engine, request).await;

    assert_eq!(result.exit_code, ExitCode::ConfigError);
}

/// `alpha/b.txt` and `beta/d.txt` fail.
async fn run_with_two_failing_sources(world: &World) -> Uuid {
    world
        .remote
        .fail_uploads_to("/upload/alpha/b.txt", "disk full");
    world
        .remote
        .fail_uploads_to("/upload/beta/d.txt", "disk full");
    let (result, _) = world.upload().await;
    assert_eq!(result.totals.failed, 2);
    world.remote.stop_failing_uploads_to("/upload/alpha/b.txt");
    world.remote.stop_failing_uploads_to("/upload/beta/d.txt");
    result.run_id
}

#[tokio::test(start_paused = true)]
async fn a_retry_covers_every_source_with_failures() {
    let world = World::new();
    let failed_run = run_with_two_failing_sources(&world).await;

    let (_, events) = world.retry(failed_run).await;

    assert_eq!(
        uploads(&events),
        vec!["alpha/b.txt".to_owned(), "beta/d.txt".to_owned()]
    );
}

#[tokio::test(start_paused = true)]
async fn naming_sources_narrows_a_retry() {
    let world = World::new();
    let failed_run = run_with_two_failing_sources(&world).await;

    let only_beta = SourceSelection::Only(vec!["beta".to_owned()]);
    let (result, events) = world.run(retry_request(failed_run, only_beta)).await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(uploads(&events), vec!["beta/d.txt".to_owned()]);
}

#[tokio::test(start_paused = true)]
async fn naming_only_sources_without_failures_exits_2() {
    let world = World::new();
    let failed_run = world.run_with_a_failure().await;

    let only_beta = SourceSelection::Only(vec!["beta".to_owned()]);
    let (result, _) = world.run(retry_request(failed_run, only_beta)).await;

    assert_eq!(result.exit_code, ExitCode::ConfigError);
}

#[tokio::test(start_paused = true)]
async fn a_failed_file_gone_from_the_source_is_reported_not_retried() {
    let world = World::new();
    let failed_run = world.run_with_a_failure().await;
    world.alpha.remove_file("b.txt");

    let (result, events) = world.retry(failed_run).await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert!(uploads(&events).is_empty());
    assert!(
        warnings(&events)
            .iter()
            .any(|w| w.contains("b.txt") && w.contains("no longer in the Source")),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_failed_archive_is_retried_under_the_name_its_run_gave_it() {
    let world = World::new();
    world.alpha.set_file("slide/x.jpg", b"xx", FAKE_MODIFIED);
    let config = Config::from_toml_str(&format!(
        "{CONFIG}\n[[archive.rules]]\nname = \"slides\"\npattern = '^slide/'\n\
         grouping = \"per_rule\"\narchive_name = \"{{rule}}-{{date}}.zip\"\n"
    ))
    .unwrap();
    let archive = "/upload/alpha/slides-2026-12-11.zip";
    world.remote.fail_uploads_to(archive, "disk full");
    let (first, _) = world.run(RunRequest::upload(config.clone())).await;
    assert_eq!(first.totals.failed, 1);
    world.remote.stop_failing_uploads_to(archive);
    world.clock.set(datetime!(2026-12-12 09:00:00 UTC));

    let (result, events) = world
        .run(RunRequest {
            config,
            mode: RunMode::Retry {
                retry_of: first.run_id,
            },
            sources: SourceSelection::All,
        })
        .await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(
        uploads(&events),
        vec!["alpha/slides-2026-12-11.zip".to_owned()]
    );
    assert!(world.remote.object(archive).is_some());
}

#[tokio::test(start_paused = true)]
async fn the_engine_lists_the_failed_files_a_retry_would_upload() {
    let world = World::new();
    let failed_run = world.run_with_a_failure().await;

    let failed = world.engine().failed_files(failed_run).unwrap();

    let paths: Vec<(&str, &str)> = failed
        .iter()
        .map(|f| (f.source.as_str(), f.relative_path.as_str()))
        .collect();
    assert_eq!(paths, vec![("alpha", "b.txt")]);
    assert_eq!(
        world.engine().failed_files(Uuid::from_u128(9)),
        Err(HistoryError::UnknownRun(Uuid::from_u128(9)))
    );
}
