//! The `sftpuploader` binary against a real OpenSSH server in a container
//! (container tier: `cargo test --features container-tests`).

#![cfg(feature = "container-tests")]

#[path = "../../sftpuploader-engine/tests/support/sftp_server.rs"]
mod sftp_server;

use std::process::Command;

use sftp_server::{PASSWORD, SftpServer};

#[test]
fn a_headless_run_uploads_to_the_server_and_exits_0() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("sub")).unwrap();
    std::fs::write(data.join("hello.txt"), b"hello world").unwrap();
    std::fs::write(data.join("sub").join("b.bin"), b"\x00\x01").unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "{}\n[[source]]\nname = \"alpha\"\ndirectory = {}\n",
            server.sftp_toml("/upload"),
            toml::Value::String(data.to_string_lossy().into_owned())
        ),
    )
    .unwrap();
    let data_dir = dir.path().join("state");
    std::fs::create_dir(&data_dir).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .args(["--headless", "--config"])
        .arg(&config)
        .arg("--data-dir")
        .arg(&data_dir)
        .env("SFTPUPLOADER_SFTP_PASSWORD", PASSWORD)
        .env("SFTPUPLOADER_LOGGING__DIRECTORY", dir.path().join("logs"))
        .output()
        .expect("binary runs");

    let summary = String::from_utf8(output.stdout).unwrap();
    assert!(
        summary.starts_with("succeeded=2 skipped=0 failed=0 exit=0 report=")
            && !summary.ends_with("report=-\n"),
        "{summary} stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(0));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr
            .lines()
            .any(|l| l == "key exchange: mlkem768x25519-sha256 (post-quantum hybrid)"),
        "the negotiated key exchange is logged: {stderr}"
    );
    assert_eq!(
        server.files_under("/upload"),
        [
            "/upload/alpha/hello.txt",
            "/upload/alpha/manifest.json",
            "/upload/alpha/sub/b.bin",
        ]
    );
}
