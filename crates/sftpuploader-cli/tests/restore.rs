//! `sftpuploader restore --from <dir> --to <dir> [--dry-run]`: the binary
//! over the core restore function.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const HASH_HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn restore(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .arg("restore")
        .args(args)
        .output()
        .expect("binary runs")
}

/// A downloaded Source with one kept file `a.txt` ("hello").
fn download(dir: &Path, content: &[u8]) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("a.txt"), content).unwrap();
    let manifest = serde_json::json!({
        "schemaVersion": 1,
        "hashAlgorithm": "sha256",
        "generatedAt": "2026-12-11T10:00:00Z",
        "complete": true,
        "source": "alpha",
        "run": {
            "runId": "6f1c1a52-6c1e-4d8a-9a52-1f0f4b1c2d3e",
            "startedAt": "2026-12-11T10:00:00Z",
            "completedAt": "2026-12-11T10:00:00Z",
            "mode": "Run",
            "toolVersion": "2026.12.0",
            "machineName": "host-1"
        },
        "failures": [],
        "root": { "type": "directory", "name": "", "children": [
            { "type": "file", "name": "a.txt", "size": 5, "sha256": HASH_HELLO }
        ]},
        "members": [ { "path": "a.txt", "type": "file", "size": 5, "sha256": HASH_HELLO } ]
    });
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn restore_prints_one_summary_line_and_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("in"), dir.path().join("out"));
    download(&from, b"hello");

    let output = restore(&[
        "--from",
        from.to_str().unwrap(),
        "--to",
        to.to_str().unwrap(),
    ]);

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        text(&output.stderr)
    );
    assert_eq!(
        text(&output.stdout).trim_end(),
        "restored=1 present=0 verified=0 failed=0 exit=0"
    );
    assert_eq!(fs::read(to.join("a.txt")).unwrap(), b"hello");
}

#[test]
fn dry_run_verifies_only() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("in"), dir.path().join("out"));
    download(&from, b"hello");

    let output = restore(&[
        "--dry-run",
        "--from",
        from.to_str().unwrap(),
        "--to",
        to.to_str().unwrap(),
    ]);

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        text(&output.stderr)
    );
    assert!(text(&output.stdout).starts_with("restored=0 present=0 verified=1 failed=0 exit=0"));
    assert!(!to.exists());
}

#[test]
fn a_failed_file_is_named_on_stderr_and_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("in"), dir.path().join("out"));
    download(&from, b"jello");

    let output = restore(&[
        "--from",
        from.to_str().unwrap(),
        "--to",
        to.to_str().unwrap(),
    ]);

    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stdout).contains("failed=1 exit=1"));
    assert!(
        text(&output.stderr).contains("a.txt"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn missing_manifest_or_arguments_exit_2() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().to_str().unwrap();

    assert_eq!(
        restore(&["--from", empty, "--to", empty]).status.code(),
        Some(2)
    );
    assert_eq!(restore(&["--from", empty]).status.code(), Some(2));
    assert_eq!(restore(&["--to", empty, "--bogus"]).status.code(), Some(2));
}
