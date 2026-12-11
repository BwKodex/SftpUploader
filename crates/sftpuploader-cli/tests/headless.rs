//! A Headless Run: stdout carries exactly one summary line, the exit code
//! says how it went (docs/spec/parity-and-cli.md).

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use sftpuploader_cli::run_headless;
use sftpuploader_engine::EngineDeps;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::source::DefaultSourceFactory;

/// A Source directory with two files and a config pointing at it.
fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("sub")).unwrap();
    std::fs::write(data.join("hello.txt"), b"hello world").unwrap();
    std::fs::write(data.join("sub").join("b.bin"), b"\x00\x01").unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[sftp]\nhost = \"sftp.example.invalid\"\nusername = \"uploader\"\n\
             remote_root = \"/upload\"\n\n\
             [[source]]\nname = \"alpha\"\ndirectory = {}\n",
            toml_string(&data)
        ),
    )
    .unwrap();
    (dir, config)
}

fn toml_string(path: &Path) -> String {
    toml::Value::String(path.to_string_lossy().into_owned()).to_string()
}

/// The binary talks real SFTP; a server it cannot reach is exit 3. The
/// successful binary Run is in the container tier (`headless_container.rs`).
#[test]
fn a_headless_run_that_cannot_connect_prints_the_summary_line_and_exits_3() {
    let (dir, config) = fixture();
    // A Run needs a Data Directory (its run lock and Upload State).
    let data_dir = dir.path().join("state");
    std::fs::create_dir(&data_dir).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .args(["--headless", "--config"])
        .arg(&config)
        .arg("--data-dir")
        .arg(&data_dir)
        .env("SFTPUPLOADER_SFTP_PASSWORD", "unused")
        .env("SFTPUPLOADER_LOGGING__DIRECTORY", dir.path().join("logs"))
        .output()
        .expect("binary runs");

    let stdout = String::from_utf8(output.stdout).unwrap();
    // A Run with a Data Directory writes its Report there.
    let report = data_dir.join("reports");
    assert!(
        stdout.starts_with(&format!(
            "succeeded=0 skipped=0 failed=0 exit=3 report={}",
            report.display()
        )),
        "{stdout} stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&output.stderr).contains("sftp.example.invalid"));
}

#[test]
fn a_failed_file_exits_1_and_the_summary_counts_it() {
    let (_dir, config) = fixture();
    let remote = FakeRemote::new();
    remote.fail_uploads_to("/upload/alpha/hello.txt", "permission denied");
    let deps = EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(FakeSecrets::new()),
    };
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let code = run_headless(&config, deps, &mut stdout, &mut stderr);

    assert_eq!(code, 1);
    assert_eq!(
        String::from_utf8(stdout).unwrap(),
        "succeeded=1 skipped=0 failed=1 exit=1 report=-\n"
    );
    let stderr = String::from_utf8(stderr).unwrap();
    assert!(
        stderr.contains("hello.txt"),
        "the failure is logged: {stderr}"
    );
    assert_eq!(
        remote.object("/upload/alpha/sub/b.bin").as_deref(),
        Some(&b"\x00\x01"[..])
    );
    assert!(remote.object("/upload/alpha/manifest.json").is_some());
}

#[test]
fn an_unreadable_config_exits_2_with_nothing_on_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .args(["--headless", "--config"])
        .arg(dir.path().join("missing.toml"))
        .output()
        .expect("binary runs");
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty(), "the reason goes to stderr");
}

#[test]
fn an_invalid_config_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[sftp]\nunknown_key = 1\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .args(["--headless", "--config"])
        .arg(&config)
        .output()
        .expect("binary runs");
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown_key"));
}
