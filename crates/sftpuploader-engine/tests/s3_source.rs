//! S3 Sources without a server: what is decided before any request is sent.
//! Runs against a real S3-compatible server are in `s3_container.rs`.

use std::sync::Arc;

use sftpuploader_core::config::Config;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{Engine, EngineDeps, ExitCode, RunEvent, RunRequest};

const CONFIG: &str = r#"
[sftp]
host = "sftp.example.invalid"
remote_root = "/upload"

[[source]]
name = "raw-data"
type = "s3"
endpoint = "http://127.0.0.1:9"
bucket = "incoming"
region = "us-east-1"
force_path_style = true
"#;

async fn run(secrets: FakeSecrets) -> (ExitCode, Vec<String>, FakeRemote) {
    let remote = FakeRemote::new();
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(secrets),
    });
    let mut handle = engine.start(RunRequest::upload(Config::from_toml_str(CONFIG).unwrap()));
    let mut events = handle.events();
    let result = handle.join().await;
    let mut warnings = Vec::new();
    while let Some(event) = events.recv().await {
        if let RunEvent::Warning { message, .. } = event {
            warnings.push(message);
        }
    }
    (result.exit_code, warnings, remote)
}

#[tokio::test]
async fn an_s3_source_without_credentials_is_a_configuration_error_naming_the_secrets() {
    let (exit, warnings, remote) = run(FakeSecrets::new()).await;

    assert_eq!(exit, ExitCode::ConfigError);
    let all = warnings.join("\n");
    assert!(
        all.contains("SFTPUPLOADER_S3_RAW_DATA_ACCESS_KEY")
            && all.contains("SFTPUPLOADER_S3_RAW_DATA_SECRET_KEY"),
        "{all}"
    );
    assert_eq!(
        remote.connections(),
        0,
        "nothing is sent before the config is complete"
    );
}

#[tokio::test]
async fn an_s3_source_with_only_one_key_is_a_configuration_error_naming_the_missing_one() {
    let secrets = FakeSecrets::new().with("SFTPUPLOADER_S3_RAW_DATA_ACCESS_KEY", "id");
    let (exit, warnings, _) = run(secrets).await;

    assert_eq!(exit, ExitCode::ConfigError);
    let all = warnings.join("\n");
    assert!(all.contains("SFTPUPLOADER_S3_RAW_DATA_SECRET_KEY"), "{all}");
    assert!(
        !all.contains("SFTPUPLOADER_S3_RAW_DATA_ACCESS_KEY"),
        "{all}"
    );
}
