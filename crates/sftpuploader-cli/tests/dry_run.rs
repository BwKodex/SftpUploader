//! `sftpuploader --dry-run` (docs/spec/packaging.md, "Dry Run and Plan
//! Summary"): offline, the Plan Summary on stdout, the per-file Report only
//! where `--report` says, `--strict` turns warnings into exit 1.

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;

const MIB: usize = 1024 * 1024;

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
    /// A copy of the Source's data, outside the configured path.
    copy: PathBuf,
}

/// A config whose Source path does not exist (the data lives elsewhere, as
/// a copy), an unreachable server and no Secrets.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("copy");
    for (path, size) in [
        ("RUNX/CASEALPHA/slide_4711.tif", 2 * MIB),
        ("RUNX/CASEBRAVO/slide_12.tif", 10),
        ("RUNX/CASECHARLIE/notes_0815.txt", 5),
        ("readme.txt", 3),
    ] {
        let path = copy.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; size]).unwrap();
    }
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        r#"
[sftp]
host = "sftp.example.invalid"
username = "uploader"
remote_root = "/upload"

[plan]
large_file_warn_mib = 1

[[source]]
name = "alpha"
directory = "/nonexistent/original"
packaging_policy = "archive"
run_pattern = '^(?<run>RUN[A-Z]+)/'
group_pattern = '/(?<group>CASE[A-Z]+)/'

[[source.rules]]
kind = "keep"
pattern = '^readme'

[[source.rules]]
kind = "archive"
name = "images"
pattern = '\.tif$'
"#,
    )
    .unwrap();
    Fixture { dir, config, copy }
}

impl Fixture {
    fn source_arg(&self) -> String {
        format!("alpha={}", self.copy.display())
    }

    fn run(&self, extra: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sftpuploader"));
        for (name, _) in std::env::vars() {
            if name.starts_with("SFTPUPLOADER_") {
                command.env_remove(name);
            }
        }
        command
            .env("HOME", self.dir.path())
            .env("APPDATA", self.dir.path())
            .env_remove("XDG_CONFIG_HOME")
            .arg("--config")
            .arg(&self.config)
            .args(extra)
            .output()
            .expect("binary runs")
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_dry_run_prints_the_masked_plan_summary_without_connecting() {
    let f = fixture();
    let output = f.run(&["--dry-run", "--source", &f.source_arg()]);
    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    let summary: Value = serde_json::from_str(&stdout).expect("stdout is the Plan Summary");
    assert_eq!(summary["summaryVersion"], 1);
    assert_eq!(summary["sources"][0]["files"], 4);
    for secret in [
        "RUNX",
        "CASEALPHA",
        "CASEBRAVO",
        "CASECHARLIE",
        "4711",
        "0815",
    ] {
        assert!(!stdout.contains(secret), "{secret} leaked:\n{stdout}");
    }
    assert!(!stdout.contains(&*f.copy.to_string_lossy()), "{stdout}");
    assert!(stdout.contains("{run}/{group}/notes_#.txt"), "{stdout}");
    assert!(
        stderr.ends_with("dry-run: sources=1 warnings=1 exit=0 report=-\n"),
        "{stderr}"
    );
}

#[test]
fn headless_dry_run_is_the_same_dry_run() {
    let f = fixture();
    let output = f.run(&["--headless", "--dry-run", "--source", &f.source_arg()]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    serde_json::from_slice::<Value>(&output.stdout).unwrap();
}

#[test]
fn strict_turns_a_warning_into_exit_1() {
    let f = fixture();
    let output = f.run(&["--dry-run", "--strict", "--source", &f.source_arg()]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("above 1 MiB"));
    // The summary is printed all the same.
    serde_json::from_slice::<Value>(&output.stdout).unwrap();
}

#[test]
fn without_the_source_override_the_configured_path_is_scanned() {
    let f = fixture();
    let output = f.run(&["--dry-run"]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    assert!(
        text(&output.stderr).contains("cannot scan"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn two_dry_runs_differ_only_in_the_header_timestamp() {
    let f = fixture();
    let first = text(&f.run(&["--dry-run", "--source", &f.source_arg()]).stdout);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let second = text(&f.run(&["--dry-run", "--source", &f.source_arg()]).stdout);
    let body = |s: &str| -> Vec<String> {
        s.lines()
            .filter(|l| !l.trim_start().starts_with("\"generatedAt\""))
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(body(&first), body(&second));
    assert!(first.lines().count() > 20, "one field per line:\n{first}");
}

#[test]
fn the_report_keeps_real_paths_and_stays_out_of_the_summary() {
    let f = fixture();
    let report = f.dir.path().join("report.json");
    let output = f.run(&[
        "--dry-run",
        "--source",
        &f.source_arg(),
        "--report",
        report.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let written: Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
    let files = written["sources"][0]["files"].as_array().unwrap();
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "RUNX/CASEALPHA/slide_4711.tif"
                && f["archive"] == "RUNX/CASEALPHA.zip"),
        "{written}"
    );
    assert!(!text(&output.stdout).contains("CASEALPHA"));
    assert!(text(&output.stderr).contains(&format!("report={}", report.display())));
}

#[test]
fn unknown_source_and_misplaced_flags_exit_2() {
    let f = fixture();
    let cases: &[&[&str]] = &[
        &["--dry-run", "--source", "nope=/tmp"],
        &["--headless", "--source", "alpha=/tmp"],
        &["--headless", "--strict"],
        &["--validate-config", "--source", "alpha"],
    ];
    for args in cases {
        let output = f.run(args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            text(&output.stderr)
        );
        assert!(output.stdout.is_empty() || !text(&output.stdout).contains("summaryVersion"));
    }
}
