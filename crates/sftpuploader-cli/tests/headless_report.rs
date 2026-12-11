//! The Report a Headless Run writes at its end (GLOSSARY "Report"): into
//! `report.directory` (the Data Directory's `reports` by default) under
//! `report.file_name_pattern`, in `report.format`, or where `--report`
//! says; the summary line names it. It lists every file outcome of the
//! Run, skipped ones included, and the Tool files.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use sftpuploader_cli::args::Args;
use sftpuploader_cli::{DataDir, HeadlessOptions, headless_run};
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{EngineDeps, RunMode};

struct Fixture {
    dir: tempfile::TempDir,
    data_dir: PathBuf,
}

fn fixture(extra_config: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("hello.txt"), b"hello world").unwrap();
    std::fs::write(data.join("b.bin"), b"\x00\x01").unwrap();
    let directory = toml::Value::String(data.to_string_lossy().into_owned());
    std::fs::write(
        dir.path().join("config.toml"),
        format!(
            "schema_version = 1\n{extra_config}\n[sftp]\nhost = \"sftp.example.invalid\"\n\
             remote_root = \"/upload\"\n\n[[source]]\nname = \"alpha\"\ndirectory = {directory}\n"
        ),
    )
    .unwrap();
    let data_dir = dir.path().join("state");
    std::fs::create_dir(&data_dir).unwrap();
    Fixture { dir, data_dir }
}

impl Fixture {
    /// One Headless Run with the in-memory remote; returns the summary line.
    fn run(&self, flags: &[&str], data_dir: bool, remote: &FakeRemote) -> (u8, String) {
        let mut all: Vec<String> = vec![
            "--headless".into(),
            "--config".into(),
            self.dir.path().join("config.toml").display().to_string(),
        ];
        all.extend(flags.iter().map(|f| f.to_string()));
        let args = Args::parse(&all).unwrap();
        let options = HeadlessOptions {
            sources: args.sources.clone(),
            report: args.report.clone(),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = headless_run(
            &args.config_inputs(),
            RunMode::Upload,
            &options,
            EngineDeps {
                remote: Arc::new(remote.clone()),
                sources: Arc::new(DefaultSourceFactory),
                clock: Arc::new(SystemClock),
                secrets: Arc::new(FakeSecrets::new()),
            },
            if data_dir {
                DataDir::Given(&self.data_dir)
            } else {
                DataDir::None
            },
            &mut out,
            &mut err,
        );
        (code, String::from_utf8(out).unwrap())
    }
}

/// The `report=` value of a summary line.
fn report_path(summary: &str) -> PathBuf {
    PathBuf::from(
        summary
            .trim_end()
            .rsplit_once(" report=")
            .expect("a report field")
            .1,
    )
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn a_headless_run_writes_its_report_into_the_data_directory_by_default() {
    let f = fixture("");
    let remote = FakeRemote::new();

    let (code, summary) = f.run(&[], true, &remote);

    assert_eq!(code, 0);
    let path = report_path(&summary);
    assert_eq!(path.parent().unwrap(), f.data_dir.join("reports"));
    let report = read_json(&path);
    let id = report["run"]["runId"].as_str().unwrap();
    assert_eq!(path.file_name().unwrap(), format!("run-{id}.json").as_str());
    assert_eq!(report["run"]["exitCode"], 0);
    assert_eq!(report["run"]["mode"], "upload");
    let files: Vec<(&str, &str)> = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["path"].as_str().unwrap(), f["outcome"].as_str().unwrap()))
        .collect();
    assert_eq!(files, [("b.bin", "succeeded"), ("hello.txt", "succeeded")]);
    assert_eq!(
        report["toolFiles"],
        serde_json::json!([{
            "source": "alpha", "name": "manifest.json", "outcome": "succeeded", "reason": null
        }])
    );
}

#[test]
fn the_report_lists_skipped_files_too() {
    let f = fixture("");
    let remote = FakeRemote::new();
    f.run(&[], true, &remote);

    let (_, summary) = f.run(&[], true, &remote);

    let report = read_json(&report_path(&summary));
    let skipped: Vec<&Value> = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["outcome"] == "skipped" && f["reason"] == "unchanged")
        .collect();
    assert_eq!(skipped.len(), 2, "{report}");
    assert_eq!(report["run"]["totals"]["skipped"], 2);
}

#[test]
fn report_and_report_format_choose_the_file_and_its_format() {
    let f = fixture("");
    let target = f.dir.path().join("reports-here").join("last.csv");
    let remote = FakeRemote::new();
    remote.fail_uploads_to("/upload/alpha/b.bin", "permission denied");

    let (code, summary) = f.run(
        &[
            "--report",
            target.to_str().unwrap(),
            "--report-format",
            "csv",
        ],
        true,
        &remote,
    );

    assert_eq!(code, 1);
    assert_eq!(report_path(&summary), target);
    let csv = std::fs::read_to_string(&target).unwrap();
    assert!(csv.starts_with("Kind,Source,Path,Outcome,Reason,BytesSent,UploadTimeMs\r\n"));
    assert!(
        csv.contains("File,alpha,b.bin,failed,upload failed: permission denied,,\r\n"),
        "{csv}"
    );
    assert!(
        csv.contains("Tool,alpha,manifest.json,succeeded,,,\r\n"),
        "{csv}"
    );
}

#[test]
fn report_settings_name_the_folder_and_the_file() {
    let f = fixture("");
    let folder = f.dir.path().join("my-reports");
    let config = format!(
        "[report]\ndirectory = {}\nformat = \"csv\"\nfile_name_pattern = \"upload-{{runId}}.{{format}}\"\n",
        toml::Value::String(folder.display().to_string())
    );
    let f2 = fixture(&config);

    let (_, summary) = f2.run(&[], true, &FakeRemote::new());

    let path = report_path(&summary);
    assert_eq!(path.parent().unwrap(), folder);
    let name = path.file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with("upload-") && name.ends_with(".csv"),
        "{name}"
    );
    assert!(path.is_file());
    drop(f);
}

#[test]
fn without_a_data_directory_or_report_flag_no_report_is_written() {
    let f = fixture("");

    let (code, summary) = f.run(&[], false, &FakeRemote::new());

    assert_eq!(code, 0);
    assert!(summary.ends_with(" report=-\n"), "{summary}");
}
