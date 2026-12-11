//! The S3 Source against a real S3-compatible server (MinIO) in a container
//! (container tier: `cargo test --features container-tests`).

#![cfg(feature = "container-tests")]

#[path = "support/s3_server.rs"]
mod s3_server;
#[path = "support/sftp_server.rs"]
mod sftp_server;

use std::sync::Arc;
use std::time::Duration;

use s3_server::{ACCESS_KEY, S3Server, SECRET_KEY};
use serde_json::Value;
use sftp_server::{PASSWORD, SftpServer};
use sftpuploader_core::config::Config;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::remote::Remote;
use sftpuploader_engine::secrets::names::SFTP_PASSWORD;
use sftpuploader_engine::sftp::SftpRemote;
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{
    Engine, EngineDeps, ExitCode, FileOutcome, RunEvent, RunRequest, RunResult, Totals,
};

const BUCKET: &str = "incoming";

fn secrets() -> FakeSecrets {
    FakeSecrets::new()
        .with(SFTP_PASSWORD, PASSWORD)
        .with("SFTPUPLOADER_S3_RAW_ACCESS_KEY", ACCESS_KEY)
        .with("SFTPUPLOADER_S3_RAW_SECRET_KEY", SECRET_KEY)
}

fn deps(remote: Arc<dyn Remote>, secrets: FakeSecrets) -> EngineDeps {
    EngineDeps {
        remote,
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(secrets),
    }
}

/// A config for a Source `raw` over `BUCKET` under `prefix`, uploading to
/// the given `[sftp]` table.
fn config(s3: &S3Server, sftp_toml: &str, prefix: Option<&str>) -> Config {
    let toml = format!("{sftp_toml}\n{}", s3.source_toml("raw", BUCKET, prefix));
    Config::from_toml_str(&toml).unwrap()
}

const FAKE_SFTP: &str = "[sftp]\nhost = \"sftp.example.invalid\"\nremote_root = \"/upload\"\n";

async fn run(engine: Engine, config: Config) -> (RunResult, Vec<RunEvent>) {
    let mut handle = engine.start(RunRequest::upload(config));
    let mut events = handle.events();
    let mut all = Vec::new();
    while let Some(event) = events.recv().await {
        all.push(event);
    }
    (handle.join().await, all)
}

/// Warnings and failure reasons, for assertion messages.
fn problems(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Warning { message, .. } => Some(message.clone()),
            RunEvent::FileOutcome {
                path,
                reason: Some(reason),
                ..
            } => Some(format!("{path}: {reason}")),
            _ => None,
        })
        .collect()
}

/// By path: parallel uploads finish in any order.
fn final_outcomes(events: &[RunEvent]) -> Vec<(String, FileOutcome)> {
    let mut outcomes: Vec<(String, FileOutcome)> = events
        .iter()
        .filter_map(|e| match e {
            RunEvent::FileOutcome { path, outcome, .. } if outcome.is_final() => {
                Some((path.clone(), *outcome))
            }
            _ => None,
        })
        .collect();
    outcomes.sort_by(|a, b| a.0.cmp(&b.0));
    outcomes
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_over_an_s3_source_uploads_the_objects_under_its_prefix_to_the_sftp_server() {
    let (Some(s3), Some(sftp)) = (S3Server::start(), SftpServer::start()) else {
        return;
    };
    s3.create_bucket(BUCKET);
    s3.put(BUCKET, "batch/hello.txt", b"hello world");
    s3.put(BUCKET, "batch/sub/deeper/b.bin", b"\x00\x01");
    s3.put(BUCKET, "batch/empty.bin", b"");
    s3.put(BUCKET, "elsewhere/not-mine.txt", b"outside the prefix");
    s3.put(
        BUCKET,
        "batchmate.txt",
        b"shares the prefix text, not the folder",
    );

    let config = config(&s3, &sftp.sftp_toml("/upload"), Some("batch"));
    let (result, events) = run(
        Engine::new(deps(Arc::new(SftpRemote::new()), secrets())),
        config,
    )
    .await;

    assert_eq!(result.exit_code, ExitCode::Ok, "{:?}", problems(&events));
    assert_eq!(
        sftp.files_under("/upload"),
        [
            "/upload/raw/empty.bin",
            "/upload/raw/hello.txt",
            "/upload/raw/manifest.json",
            "/upload/raw/sub/deeper/b.bin",
        ]
    );
    assert_eq!(sftp.read("/upload/raw/hello.txt"), b"hello world");
    assert_eq!(sftp.read("/upload/raw/sub/deeper/b.bin"), b"\x00\x01");
    let manifest: Value = serde_json::from_slice(&sftp.read("/upload/raw/manifest.json")).unwrap();
    let hello = manifest["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["path"] == "hello.txt")
        .unwrap_or_else(|| panic!("hello.txt in {manifest}"));
    assert_eq!(
        hello["sha256"],
        "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
    );
    assert_eq!(hello["size"], 11);
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_in_the_bucket_are_detected_on_the_next_run() {
    let Some(s3) = S3Server::start() else {
        return;
    };
    s3.create_bucket(BUCKET);
    s3.put(BUCKET, "a.txt", b"first version");
    s3.put(BUCKET, "b.txt", b"stays the same");
    let data_dir = tempfile::tempdir().unwrap();
    let store = StateStore::open_in(data_dir.path()).unwrap();
    let remote = FakeRemote::new();
    let engine = Engine::new(deps(Arc::new(remote.clone()), secrets())).with_state(store);

    let (first, events) = run(engine.clone(), config(&s3, FAKE_SFTP, None)).await;
    assert_eq!(first.exit_code, ExitCode::Ok, "{:?}", problems(&events));
    assert_eq!(first.totals.succeeded, 2);

    // S3 keeps modification times to the second: a same-size overwrite in
    // the same second as the first write would look unchanged.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    s3.put(BUCKET, "a.txt", b"other version");
    s3.put(BUCKET, "c.txt", b"new object");

    let (second, events) = run(engine, config(&s3, FAKE_SFTP, None)).await;

    assert_eq!(second.exit_code, ExitCode::Ok, "{:?}", problems(&events));
    assert_eq!(
        second.totals,
        Totals {
            succeeded: 2,
            skipped: 1,
            failed: 0
        }
    );
    assert_eq!(
        final_outcomes(&events),
        [
            ("a.txt".to_owned(), FileOutcome::Succeeded),
            ("b.txt".to_owned(), FileOutcome::Skipped),
            ("c.txt".to_owned(), FileOutcome::Succeeded),
        ]
    );
    assert_eq!(
        remote.object("/upload/raw/a.txt").unwrap(),
        b"other version"
    );
    assert_eq!(remote.object("/upload/raw/c.txt").unwrap(), b"new object");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bucket_listing_longer_than_one_page_is_read_to_the_end() {
    let Some(s3) = S3Server::start() else {
        return;
    };
    s3.create_bucket(BUCKET);
    // 1,001 objects: one more than an S3 listing page.
    s3.sh(&format!(
        "mkdir -p /tmp/many && for i in $(seq 1 1001); do echo $i > /tmp/many/f$i.txt; done \
         && mc cp --quiet --recursive /tmp/many/ local/{BUCKET}/"
    ));
    let remote = FakeRemote::new();

    let (result, events) = run(
        Engine::new(deps(Arc::new(remote.clone()), secrets())),
        config(&s3, FAKE_SFTP, None),
    )
    .await;

    assert_eq!(result.exit_code, ExitCode::Ok, "{:?}", problems(&events));
    assert_eq!(result.totals.succeeded, 1001);
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_s3_credentials_stop_the_run_with_the_servers_reason_and_no_secret() {
    let Some(s3) = S3Server::start() else {
        return;
    };
    s3.create_bucket(BUCKET);
    s3.put(BUCKET, "a.txt", b"unreachable");
    let secrets = FakeSecrets::new()
        .with("SFTPUPLOADER_S3_RAW_ACCESS_KEY", ACCESS_KEY)
        .with("SFTPUPLOADER_S3_RAW_SECRET_KEY", "not-the-secret");
    let remote = FakeRemote::new();

    let (result, events) = run(
        Engine::new(deps(Arc::new(remote.clone()), secrets)),
        config(&s3, FAKE_SFTP, None),
    )
    .await;

    assert_eq!(result.exit_code, ExitCode::ConfigError);
    let problems = problems(&events).join("\n");
    assert!(problems.contains("SignatureDoesNotMatch"), "{problems}");
    assert!(!problems.contains("not-the-secret"), "{problems}");
    assert!(!problems.contains(ACCESS_KEY), "{problems}");
    assert!(remote.object("/upload/raw/a.txt").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_upload_move_copies_each_object_to_the_target_prefix_and_never_overwrites() {
    let Some(s3) = S3Server::start() else {
        return;
    };
    s3.create_bucket(BUCKET);
    s3.create_bucket("failed");
    s3.put(BUCKET, "batch/a.txt", b"alpha");
    s3.put(BUCKET, "batch/sub/b.txt", b"bravo");
    s3.put(BUCKET, "batch/c.txt", b"charlie");
    s3.put(BUCKET, "done/c.txt", b"already there");
    let remote = FakeRemote::new();
    remote.fail_uploads_to("/upload/raw/sub/b.txt", "permission denied");
    let toml = format!(
        "{FAKE_SFTP}\n{}after_upload.on_success = {{ action = \"move\", prefix = \"done\" }}\n\
         after_upload.on_failure = {{ action = \"move\", bucket = \"failed\", prefix = \"x/\" }}\n",
        s3.source_toml("raw", BUCKET, Some("batch"))
    );

    let (result, events) = run(
        Engine::new(deps(Arc::new(remote), secrets())),
        Config::from_toml_str(&toml).unwrap(),
    )
    .await;

    assert_eq!(result.exit_code, ExitCode::SomeFailed);
    let objects = |bucket: &str| {
        let mut keys: Vec<String> = s3
            .mc(&["ls", "--recursive", &format!("local/{bucket}")], None)
            .lines()
            .filter_map(|line| line.split_whitespace().last().map(str::to_owned))
            .collect();
        keys.sort();
        keys
    };
    assert_eq!(
        objects(BUCKET),
        ["batch/c.txt", "done/a.txt", "done/c.txt"],
        "{:?}",
        problems(&events)
    );
    assert_eq!(objects("failed"), ["x/sub/b.txt"]);
    assert_eq!(
        s3.mc(&["cat", "local/incoming/done/c.txt"], None),
        "already there"
    );
    assert!(
        problems(&events)
            .iter()
            .any(|p| p.contains("c.txt") && p.contains("exists")),
        "{:?}",
        problems(&events)
    );
}
