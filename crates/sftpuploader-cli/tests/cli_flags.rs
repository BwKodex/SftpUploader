//! The full flag set of docs/spec/parity-and-cli.md: `--report-format`,
//! `--export-run`, `--limit`, `--rehash-all`, `--check-connection`, the
//! `--help` text, and where each flag may appear.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::Arc;

use sftpuploader_cli::args::Args;
use sftpuploader_cli::{HeadlessOptions, check_connection, headless_run};
use sftpuploader_core::config::{ReportFormat, load};
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{EngineDeps, RunMode};

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
    data_dir: PathBuf,
    home: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("hello.txt"), b"hello world").unwrap();
    let config = dir.path().join("config.toml");
    let directory = toml::Value::String(data.to_string_lossy().into_owned());
    std::fs::write(
        &config,
        format!(
            "schema_version = 1\n[sftp]\nhost = \"sftp.example.invalid\"\nusername = \"u\"\n\
             remote_root = \"/upload\"\n\n[[source]]\nname = \"alpha\"\ndirectory = {directory}\n"
        ),
    )
    .unwrap();
    let data_dir = dir.path().join("state");
    std::fs::create_dir(&data_dir).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    Fixture {
        dir,
        config,
        data_dir,
        home,
    }
}

impl Fixture {
    fn binary(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sftpuploader"));
        for (name, _) in std::env::vars() {
            if name.starts_with("SFTPUPLOADER_") {
                command.env_remove(name);
            }
        }
        command
            .args(args)
            .arg("--config")
            .arg(&self.config)
            .arg("--data-dir")
            .arg(&self.data_dir)
            .env("HOME", &self.home)
            .env("APPDATA", &self.home)
            .env("SFTPUPLOADER_SFTP_PASSWORD", "unused")
            .env(
                "SFTPUPLOADER_LOGGING__DIRECTORY",
                self.dir.path().join("logs"),
            )
            .output()
            .expect("binary runs")
    }

    fn args(&self, args: &[&str]) -> Args {
        let mut all: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        all.extend([
            "--config".into(),
            self.config.display().to_string(),
            "--data-dir".into(),
            self.data_dir.display().to_string(),
        ]);
        Args::parse(&all).unwrap()
    }

    /// Two Runs through the library with the in-memory remote.
    fn two_runs(&self) -> Vec<String> {
        let args = self.args(&["--headless"]);
        (0..2)
            .map(|_| {
                let (mut out, mut err) = (Vec::new(), Vec::new());
                let code = headless_run(
                    &args.config_inputs(),
                    RunMode::Upload,
                    &HeadlessOptions::default(),
                    deps(FakeRemote::new()),
                    sftpuploader_cli::DataDir::Given(&self.data_dir),
                    &mut out,
                    &mut err,
                );
                assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
                String::from_utf8(out).unwrap()
            })
            .collect()
    }
}

fn deps(remote: FakeRemote) -> EngineDeps {
    EngineDeps {
        remote: Arc::new(remote),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(FakeSecrets::new()),
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run_ids(listing: &str) -> Vec<String> {
    listing
        .lines()
        .skip(1)
        .map(|l| l.split('\t').next().unwrap().to_owned())
        .collect()
}

#[test]
fn help_lists_every_flag_and_subcommand_of_the_spec() {
    let output = Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .arg("--help")
        .output()
        .unwrap();
    let help = text(&output.stdout);
    for flag in [
        "--source",
        "--report",
        "--report-format",
        "--export-run",
        "--limit",
        "--log-level",
        "--data-dir",
        "--set-secret",
        "--clear-secret",
        "--config",
        "--retry-failed",
        "--headless",
        "--dry-run",
        "--strict",
        "--rehash-all",
        "--list-runs",
        "--validate-config",
        "--check-connection",
        "--init-data-dir",
        "--list-secrets",
        "--version",
        "--help",
        "--configure",
        "--tui",
        "restore",
        "diagnostics",
        "print-scheduler-sample",
    ] {
        assert!(help.contains(flag), "--help lacks {flag}:\n{help}");
    }
}

#[test]
fn flags_outside_their_action_exit_2() {
    let f = fixture();
    let cases: &[&[&str]] = &[
        &["--list-runs", "--rehash-all"],
        &["--validate-config", "--report-format", "csv"],
        &["--headless", "--limit", "3"],
        &["--list-runs", "--limit", "none"],
        &["--list-runs", "--limit", "0"],
        &["--check-connection", "--source", "alpha"],
        &["--export-run"],
        // A Source path override is for a Dry Run only.
        &["--headless", "--source", "alpha=/tmp"],
        &[
            "--retry-failed",
            "0b5c6f9e-1d2a-4c3b-9e8f-7a6b5c4d3e2f",
            "--source",
            "alpha=/tmp",
        ],
    ];
    for args in cases {
        let output = f.binary(args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            text(&output.stderr)
        );
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn setting_flags_lock_their_settings() {
    let f = fixture();
    let args = f.args(&["--headless", "--rehash-all", "--report-format", "csv"]);
    let loaded = load(&args.config_inputs());
    let config = loaded.config().unwrap();
    assert!(config.upload.rehash_all);
    assert_eq!(config.report.format, ReportFormat::Csv);
    assert!(loaded.is_locked("upload.rehash_all"));
    assert!(loaded.is_locked("report.format"));
}

#[test]
fn an_unknown_report_format_is_a_configuration_error() {
    let f = fixture();
    let output = f.binary(&["--headless", "--report-format", "xml"]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("report.format"));
}

#[test]
fn limit_lists_only_the_newest_runs() {
    let f = fixture();
    f.two_runs();

    let all = f.binary(&["--list-runs"]);
    let one = f.binary(&["--list-runs", "--limit", "1"]);

    assert_eq!(one.status.code(), Some(0), "{}", text(&one.stderr));
    let (all, one) = (run_ids(&text(&all.stdout)), run_ids(&text(&one.stdout)));
    assert_eq!(all.len(), 2);
    assert_eq!(one, all[..1], "newest first");
}

#[test]
fn export_run_writes_the_report_of_a_past_run() {
    let f = fixture();
    f.two_runs();
    let listing = text(&f.binary(&["--list-runs"]).stdout);
    let id = run_ids(&listing).pop().unwrap();

    let json = f.binary(&["--export-run", &id]);
    assert_eq!(json.status.code(), Some(0), "{}", text(&json.stderr));
    let path = PathBuf::from(text(&json.stdout).trim());
    assert_eq!(
        path,
        f.data_dir.join("reports").join(format!("run-{id}.json"))
    );
    let report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(report["run"]["runId"], id.as_str());

    let target = f.dir.path().join("out").join("first.csv");
    let csv = f.binary(&[
        "--export-run",
        &id,
        "--report-format",
        "csv",
        "--report",
        target.to_str().unwrap(),
    ]);
    assert_eq!(csv.status.code(), Some(0), "{}", text(&csv.stderr));
    assert_eq!(text(&csv.stdout).trim(), target.display().to_string());
    let written = std::fs::read_to_string(&target).unwrap();
    assert!(written.starts_with("Kind,Source,Path,"), "{written}");
    assert!(
        written.contains("File,alpha,hello.txt,succeeded"),
        "{written}"
    );
}

#[test]
fn export_run_of_an_unknown_or_malformed_id_exits_2() {
    let f = fixture();
    f.two_runs();
    for id in ["0b5c6f9e-1d2a-4c3b-9e8f-7a6b5c4d3e2f", "not-an-id"] {
        let output = f.binary(&["--export-run", id]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{id}: {}",
            text(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn check_connection_reports_the_destination_and_exits_0() {
    let f = fixture();
    let remote = FakeRemote::new();
    remote.negotiate_kex("mlkem768x25519-sha256");
    let (mut out, mut err) = (Vec::new(), Vec::new());

    let code = check_connection(
        &f.args(&["--check-connection"]).config_inputs(),
        deps(remote.clone()),
        &mut out,
        &mut err,
    );

    assert_eq!(code, 0, "{}", text(&err));
    assert_eq!(
        text(&out),
        "connected to sftp.example.invalid:22 (key exchange mlkem768x25519-sha256, \
         post-quantum hybrid)\n"
    );
    assert_eq!(remote.connections(), 1);
}

#[test]
fn check_connection_that_fails_exits_3_with_the_reason() {
    let f = fixture();
    let output = f.binary(&["--check-connection"]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    assert!(output.stdout.is_empty());
    assert!(
        text(&output.stderr).contains("cannot connect to sftp.example.invalid:22"),
        "{}",
        text(&output.stderr)
    );
}
