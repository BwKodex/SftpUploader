//! The `sftpuploader` binary over an S3 Source (MinIO) to a real OpenSSH
//! server, both in containers (container tier: `--features container-tests`).

#![cfg(feature = "container-tests")]

#[path = "../../sftpuploader-engine/tests/support/s3_server.rs"]
mod s3_server;
#[path = "../../sftpuploader-engine/tests/support/sftp_server.rs"]
mod sftp_server;

use std::process::Command;

use s3_server::{ACCESS_KEY, S3Server, SECRET_KEY};
use sftp_server::{PASSWORD, SftpServer};

#[test]
fn a_headless_run_reads_s3_credentials_from_the_environment_and_from_file_variants() {
    let (Some(s3), Some(sftp)) = (S3Server::start(), SftpServer::start()) else {
        return;
    };
    s3.create_bucket("incoming");
    s3.put("incoming", "hello.txt", b"hello world");
    s3.put("incoming", "sub/b.bin", b"\x00\x01");
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "{}\n{}",
            sftp.sftp_toml("/upload"),
            s3.source_toml("raw-s3", "incoming", None)
        ),
    )
    .unwrap();
    // A secret file as written by a container orchestrator: trailing newline.
    let secret_file = dir.path().join("s3-secret");
    std::fs::write(&secret_file, format!("{SECRET_KEY}\n")).unwrap();

    let data_dir = dir.path().join("data");
    std::fs::create_dir(&data_dir).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .args(["--headless", "--config"])
        .arg(&config)
        .arg("--data-dir")
        .arg(&data_dir)
        .env("HOME", dir.path())
        .env("APPDATA", dir.path())
        .env("SFTPUPLOADER_SFTP_PASSWORD", PASSWORD)
        .env("SFTPUPLOADER_S3_RAW_S3_ACCESS_KEY", ACCESS_KEY)
        .env("SFTPUPLOADER_S3_RAW_S3_SECRET_KEY_FILE", &secret_file)
        .output()
        .expect("binary runs");

    let stderr = String::from_utf8_lossy(&output.stderr);
    let summary = String::from_utf8(output.stdout).unwrap();
    assert!(
        summary.starts_with("succeeded=2 skipped=0 failed=0 exit=0 report=")
            && !summary.ends_with("report=-\n"),
        "{summary} stderr: {stderr}"
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(sftp.read("/upload/raw-s3/hello.txt"), b"hello world");
    assert_eq!(sftp.read("/upload/raw-s3/sub/b.bin"), b"\x00\x01");
}
