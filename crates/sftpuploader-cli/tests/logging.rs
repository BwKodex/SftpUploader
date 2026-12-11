//! Logging and diagnostics through the binary and the headless library
//! (docs/spec/delivery.md, parity-and-cli.md).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use sftpuploader_cli::run_headless;
use sftpuploader_engine::EngineDeps;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::source::DefaultSourceFactory;

/// Doubles as a host name, so the connect error carries it.
const SECRET: &str = "pw-secret-7.invalid";

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
    data_dir: PathBuf,
}

fn fixture(host: &str, extra: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("hello.txt"), b"hello").unwrap();
    let data_dir = dir.path().join("state");
    std::fs::create_dir(&data_dir).unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "schema_version = 1\n[sftp]\nhost = \"{host}\"\nusername = \"uploader\"\nconnect_timeout_seconds = 5\n\
             remote_root = \"/upload\"\n{extra}\n\
             [[source]]\nname = \"alpha\"\ndirectory = {}\n",
            toml::Value::String(source.display().to_string())
        ),
    )
    .unwrap();
    Fixture {
        dir,
        config,
        data_dir,
    }
}

impl Fixture {
    fn env(&self, name: &str) -> Option<String> {
        match name {
            "HOME" | "APPDATA" | "LOCALAPPDATA" | "XDG_STATE_HOME" => {
                Some(self.dir.path().display().to_string())
            }
            _ => None,
        }
    }

    fn log_dir(&self) -> PathBuf {
        sftpuploader_core::config::paths::default_log_dir(&|n| self.env(n)).unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sftpuploader"));
        for (name, _) in std::env::vars() {
            if name.starts_with("SFTPUPLOADER_") || name == "CI" {
                command.env_remove(name);
            }
        }
        for name in ["HOME", "APPDATA", "LOCALAPPDATA", "XDG_STATE_HOME"] {
            command.env(name, self.env(name).unwrap());
        }
        command.env_remove("XDG_CONFIG_HOME").args(args);
        command
    }

    fn headless(&self, extra: &[&str]) -> Output {
        let mut args = vec!["--headless", "--config"];
        let config = self.config.display().to_string();
        let data_dir = self.data_dir.display().to_string();
        args.extend([config.as_str(), "--data-dir", data_dir.as_str()]);
        args.extend(extra);
        self.command(&args)
            .env("SFTPUPLOADER_SFTP_PASSWORD", SECRET)
            .output()
            .unwrap()
    }
}

fn read_dir_text(dir: &Path) -> String {
    let mut text = String::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        text.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    text
}

#[test]
fn a_headless_run_logs_to_the_account_log_folder_and_stderr_with_secrets_redacted() {
    let f = fixture(SECRET, "");
    let output = f.headless(&[]);
    assert_eq!(output.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("***"), "{stderr}");
    assert!(
        stderr.contains(" started"),
        "info lines at the default level: {stderr}"
    );
    assert!(!stderr.contains(SECRET), "{stderr}");
    assert!(!stderr.contains('\x1b'), "no status line when redirected");

    let file = read_dir_text(&f.log_dir());
    assert!(file.contains(" INFO  sftpuploader::run: run "), "{file}");
    assert!(file.contains("***"), "{file}");
    assert!(!file.contains(SECRET), "{file}");
}

#[test]
fn the_log_level_flag_and_json_format_apply_to_both_sinks() {
    let f = fixture(
        "unreachable.example.invalid",
        "[logging]\nformat = \"json\"\n",
    );
    let output = f.headless(&["--log-level", "warn"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains(" started"), "{stderr}");
    let file = read_dir_text(&f.log_dir());
    assert!(!file.is_empty());
    for line in file.lines() {
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(
            value["level"] == "WARN" || value["level"] == "ERROR",
            "{line}"
        );
    }
}

#[test]
fn console_never_keeps_run_lines_off_stderr() {
    let f = fixture("sftp.example.invalid", "[logging]\nconsole = \"never\"\n");
    let remote = FakeRemote::new();
    remote.fail_uploads_to("/upload/alpha/hello.txt", "permission denied");
    let deps = EngineDeps {
        remote: Arc::new(remote),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(FakeSecrets::new()),
    };
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    assert_eq!(run_headless(&f.config, deps, &mut stdout, &mut stderr), 1);
    assert_eq!(String::from_utf8(stderr).unwrap(), "");
    assert!(
        String::from_utf8(stdout)
            .unwrap()
            .starts_with("succeeded=0")
    );
}

#[test]
fn the_diagnostics_subcommand_writes_the_masked_bundle_and_lists_its_parts() {
    let f = fixture("files.example.invalid", "");
    let out = f.dir.path().join("bundle.json");
    let output = f
        .command(&[
            "diagnostics",
            "--out",
            out.to_str().unwrap(),
            "--config",
            f.config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("included: about"), "{stdout}");
    assert!(stdout.contains("included: logTail"), "{stdout}");
    assert!(
        stdout.ends_with(&format!("wrote {}\n", out.display())),
        "{stdout}"
    );
    let text = std::fs::read_to_string(&out).unwrap();
    let bundle: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(bundle["bundleVersion"], 1);
    assert!(!text.contains("files.example.invalid"), "{text}");
    assert!(!text.contains("hello.txt"), "{text}");
}

#[test]
fn diagnostics_without_out_is_a_usage_error() {
    let f = fixture("files.example.invalid", "");
    let output = f.command(&["diagnostics"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--out <file>"));
}

#[test]
fn a_caught_panic_exits_70() {
    let code = sftpuploader_cli::run_guarded(|| panic!("boom"));
    assert_eq!(code, 70);
    assert_eq!(sftpuploader_cli::run_guarded(|| 4), 4);
}
