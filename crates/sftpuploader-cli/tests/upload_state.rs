//! The binary keeps Upload State in the Data Directory: a second Headless
//! Run skips unchanged files, and `--list-runs` shows the Run History.
//!
//! Runs that upload go through the headless library entry point with the
//! in-memory remote (the binary talks real SFTP; its Runs are in the
//! container tier); everything else uses the binary.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use sftpuploader_engine::EngineDeps;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::source::DefaultSourceFactory;

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
    data_dir: PathBuf,
}

/// A Source directory with two files, a config pointing at it and an empty
/// Data Directory.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("sub")).unwrap();
    std::fs::write(data.join("hello.txt"), b"hello world").unwrap();
    std::fs::write(data.join("sub").join("b.bin"), b"\x00\x01").unwrap();
    let config = dir.path().join("config.toml");
    let directory = toml::Value::String(data.to_string_lossy().into_owned());
    std::fs::write(
        &config,
        format!(
            "[sftp]\nhost = \"sftp.example.invalid\"\nremote_root = \"/upload\"\n\n\
             [[source]]\nname = \"alpha\"\ndirectory = {directory}\n"
        ),
    )
    .unwrap();
    let data_dir = dir.path().join("state");
    std::fs::create_dir(&data_dir).unwrap();
    Fixture {
        dir,
        config,
        data_dir,
    }
}

fn sftpuploader(args: &[&str], paths: &[(&str, &Path)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sftpuploader"));
    let logs = tempfile::tempdir().unwrap();
    command
        .args(args)
        .env("SFTPUPLOADER_LOGGING__DIRECTORY", logs.path());
    for (flag, path) in paths {
        command.arg(flag).arg(path);
    }
    command.output().expect("binary runs")
}

/// A Headless Run to an in-memory remote: (exit code, stdout, stderr).
fn headless(f: &Fixture) -> (u8, String, String) {
    let deps = EngineDeps {
        remote: Arc::new(FakeRemote::new()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(FakeSecrets::new()),
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code =
        sftpuploader_cli::run_headless_in(&f.config, deps, Some(&f.data_dir), &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn a_second_headless_run_skips_unchanged_files() {
    let f = fixture();
    let (_, first, first_err) = headless(&f);
    assert!(
        first.starts_with("succeeded=2 skipped=0 failed=0 exit=0 report="),
        "{first} stderr: {first_err}"
    );

    let (code, second, _) = headless(&f);
    assert!(second.starts_with("succeeded=0 skipped=2 failed=0 exit=0 report="));
    assert_eq!(code, 0);
    assert!(f.data_dir.join("state.db").is_file());
}

#[test]
fn list_runs_shows_the_run_history_newest_first() {
    let f = fixture();
    headless(&f);
    std::fs::write(f.dir.path().join("data").join("new.txt"), b"new").unwrap();
    headless(&f);

    let output = sftpuploader(&["--list-runs"], &[("--data-dir", &f.data_dir)]);

    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "a header and two Runs: {text}");
    let columns: Vec<&str> = lines[0].split('\t').collect();
    assert_eq!(
        columns,
        [
            "run_id",
            "started_at",
            "mode",
            "status",
            "exit",
            "succeeded",
            "skipped",
            "failed",
            "started_by"
        ]
    );
    let newest: Vec<&str> = lines[1].split('\t').collect();
    let oldest: Vec<&str> = lines[2].split('\t').collect();
    assert_eq!(newest[2..8], ["upload", "finished", "0", "1", "2", "0"]);
    assert_eq!(oldest[2..8], ["upload", "finished", "0", "2", "0", "0"]);
    assert_eq!(newest[0].len(), 36, "a run id: {}", newest[0]);
    assert!(newest[1] >= oldest[1], "newest first");
}

#[test]
fn list_runs_without_a_data_directory_exits_2() {
    let f = fixture();
    let missing = f.dir.path().join("missing");
    let output = sftpuploader(&["--list-runs"], &[("--data-dir", &missing)]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stdout(&output).is_empty());
}

#[test]
fn a_database_from_a_newer_tool_exits_2() {
    let f = fixture();
    let db = rusqlite::Connection::open(f.data_dir.join("state.db")).unwrap();
    db.execute_batch("PRAGMA user_version = 999").unwrap();
    drop(db);

    let output = sftpuploader(
        &["--headless"],
        &[("--config", &f.config), ("--data-dir", &f.data_dir)],
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(stdout(&output).is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("newer"), "{stderr}");
}
