//! `--retry-failed <run-id>`: a Run limited to the files that failed in a
//! past Run.
//!
//! Retries that upload go through the library entry point with the in-memory
//! remote; argument and history errors use the binary (they exit before
//! anything connects).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use sftpuploader_cli::dry_run::SourceArg;
use sftpuploader_core::config::ConfigInputs;
use sftpuploader_engine::EngineDeps;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::state::StateStore;

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
    data_dir: PathBuf,
    remote: FakeRemote,
}

/// A Source with two files, a config pointing at it and an empty Data
/// Directory.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("hello.txt"), b"hello world").unwrap();
    std::fs::write(data.join("other.txt"), b"other").unwrap();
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
        remote: FakeRemote::new(),
    }
}

impl Fixture {
    fn deps(&self) -> EngineDeps {
        EngineDeps {
            remote: Arc::new(self.remote.clone()),
            sources: Arc::new(DefaultSourceFactory),
            clock: Arc::new(SystemClock),
            secrets: Arc::new(FakeSecrets::new()),
        }
    }

    fn inputs(&self) -> ConfigInputs {
        ConfigInputs::from_process(Some(self.config.clone()), Some(self.data_dir.clone()))
    }

    /// A Headless Run in which `hello.txt` fails; returns its run id.
    fn run_with_a_failure(&self) -> String {
        self.remote
            .fail_uploads_to("/upload/alpha/hello.txt", "disk full");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = sftpuploader_cli::run_headless_in(
            &self.config,
            self.deps(),
            Some(&self.data_dir),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1, "{}", String::from_utf8_lossy(&err));
        self.remote
            .stop_failing_uploads_to("/upload/alpha/hello.txt");
        let runs = StateStore::open_in(&self.data_dir)
            .unwrap()
            .list_runs()
            .unwrap();
        runs[0].run_id.to_string()
    }

    /// `--retry-failed <run_id>` through the library: (exit, stdout, stderr).
    fn retry(&self, run_id: &str) -> (u8, String, String) {
        self.retry_sources(run_id, &[])
    }

    /// `--retry-failed <run_id> --source <name>...` through the library.
    fn retry_sources(&self, run_id: &str, sources: &[&str]) -> (u8, String, String) {
        let sources: Vec<SourceArg> = sources.iter().map(|s| SourceArg::parse(s)).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = sftpuploader_cli::retry_failed_with(
            &self.inputs(),
            run_id.parse().unwrap(),
            &sources,
            self.deps(),
            Some(&self.data_dir),
            &mut out,
            &mut err,
        );
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }
}

/// Runs the binary with a clean environment.
fn sftpuploader(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sftpuploader"));
    for (name, _) in std::env::vars() {
        if name.starts_with("SFTPUPLOADER_") {
            command.env_remove(name);
        }
    }
    command
        .env("HOME", home)
        .env("APPDATA", home)
        .env_remove("XDG_CONFIG_HOME")
        .args(args)
        .output()
        .expect("binary runs")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_retry_uploads_only_the_failed_files_and_is_listed_as_a_retry() {
    let f = fixture();
    let failed_run = f.run_with_a_failure();

    let (code, out, err) = f.retry(&failed_run);

    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("succeeded=1 skipped=0 failed=0 exit=0 report="));
    let runs = StateStore::open_in(&f.data_dir)
        .unwrap()
        .list_runs()
        .unwrap();
    assert_eq!(runs[0].mode, "retry");
    assert_eq!(runs[0].retry_of.map(|id| id.to_string()), Some(failed_run));
}

#[test]
fn source_narrows_a_retry_to_the_named_sources() {
    let f = fixture();
    let failed_run = f.run_with_a_failure();
    // A second Source, without failures in that Run.
    let mut config = std::fs::read_to_string(&f.config).unwrap();
    let directory = toml::Value::String(f.dir.path().join("data").to_string_lossy().into_owned());
    config.push_str(&format!(
        "\n[[source]]\nname = \"beta\"\ndirectory = {directory}\n"
    ));
    std::fs::write(&f.config, config).unwrap();

    let (code, _, err) = f.retry_sources(&failed_run, &["beta"]);
    assert_eq!(code, 2);
    assert!(
        err.contains("no failed files in the selected Sources"),
        "{err}"
    );

    let (code, out, err) = f.retry_sources(&failed_run, &["alpha"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("succeeded=1 skipped=0 failed=0 exit=0 report="));
}

#[test]
fn retrying_a_run_without_failures_exits_2() {
    let f = fixture();
    let failed_run = f.run_with_a_failure();
    let (_, _, _) = f.retry(&failed_run);
    let clean_retry = StateStore::open_in(&f.data_dir)
        .unwrap()
        .list_runs()
        .unwrap()[0]
        .run_id
        .to_string();

    let (code, _, err) = f.retry(&clean_retry);

    assert_eq!(code, 2);
    assert!(err.contains("no failed files"), "{err}");
}

#[test]
fn the_binary_refuses_an_unknown_run_id_with_exit_2() {
    let f = fixture();
    let unknown = "00000000-0000-0000-0000-00000000002a";

    let output = sftpuploader(
        f.dir.path(),
        &[
            "--retry-failed",
            unknown,
            "--config",
            f.config.to_str().unwrap(),
            "--data-dir",
            f.data_dir.to_str().unwrap(),
        ],
    );

    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(stderr(&output).contains(unknown), "{}", stderr(&output));
}

#[test]
fn the_binary_refuses_a_malformed_run_id_with_exit_2() {
    let f = fixture();

    let output = sftpuploader(f.dir.path(), &["--retry-failed", "not-a-run-id"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("not-a-run-id"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn retry_failed_cannot_be_combined_with_dry_run() {
    let f = fixture();

    let output = sftpuploader(
        f.dir.path(),
        &[
            "--retry-failed",
            "00000000-0000-0000-0000-00000000002a",
            "--dry-run",
        ],
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--dry-run"), "{}", stderr(&output));
}
