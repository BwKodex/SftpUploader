//! The Diagnostics Bundle (docs/spec/delivery.md): what it holds, that it is
//! masked, that it never holds file lists, Manifests, Reports or Secrets,
//! and that a part whose masking fails is left out.

use std::path::Path;

use sftpuploader_core::config::ConfigInputs;
use sftpuploader_engine::diagnostics::{DiagnosticsContext, collect};
use sftpuploader_engine::logging::Redactor;
use sftpuploader_engine::state::{RunRecord, RunStatus, StateStore};
use sftpuploader_engine::{RunId, Totals};
use time::macros::datetime;

const HOST: &str = "files.example.invalid";
const USER: &str = "uploader-account";
const PASSWORD: &str = "hunter2-pw";
const FILE_NAME: &str = "patient-smith-0042.svs";

struct Fixture {
    _root: tempfile::TempDir,
    home: String,
    data_dir: std::path::PathBuf,
    log_dir: std::path::PathBuf,
    config: std::path::PathBuf,
}

fn fixture(extra_config: &str) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home").join("someone");
    let data_dir = root.path().join("data");
    let log_dir = home.join("logs");
    let source_dir = home.join("scans");
    for dir in [&home, &data_dir, &log_dir, &source_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let config = data_dir.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[sftp]\nhost = \"{HOST}\"\nusername = \"{USER}\"\nremote_root = \"/incoming/lab7\"\n\
             [state]\npath = {data:?}\n\
             [[source]]\nname = \"scans\"\ndirectory = {source:?}\n\
             group_pattern = '^(?<group>case[0-9]+)/'\n{extra_config}",
            data = data_dir,
            source = source_dir,
        ),
    )
    .unwrap();
    let store = StateStore::open_in(&data_dir).unwrap();
    for i in 0..25u128 {
        let started_at = datetime!(2026-12-01 10:00 UTC) + time::Duration::hours(i as i64);
        store.record_run_started(&RunRecord {
            run_id: RunId::from_u128(i + 1),
            mode: "upload".into(),
            retry_of: None,
            started_by: USER.into(),
            machine: "lab-machine".into(),
            started_at,
            finished_at: None,
            status: RunStatus::Running,
            exit_code: None,
            totals: Totals::default(),
        });
        store.record_run_finished(
            RunId::from_u128(i + 1),
            started_at + time::Duration::minutes(5),
            0,
            Totals {
                succeeded: 3,
                skipped: 1,
                failed: 0,
            },
        );
    }
    store.flush_blocking().unwrap();
    drop(store);
    let log = format!(
        "2026-12-10T08:00:00.000+01:00 INFO  sftpuploader::run: run started\n\
         2026-12-10T08:00:01.000+01:00 INFO  sftpuploader::kex: key exchange: mlkem768x25519-sha256 (post-quantum hybrid)\n\
         2026-12-10T08:00:02.000+01:00 WARN  sftpuploader::file: scans/case17/{FILE_NAME} failed: timeout\n\
         2026-12-10T08:00:03.000+01:00 WARN  sftpuploader::run: scans: cannot read {unreadable} for {USER}@{HOST} with {PASSWORD}\n\
         2026-12-10T08:00:04.000+01:00 ERROR sftpuploader::panic: internal error: boom at src/lib.rs:12\n\
         backtrace:\n   0: {home}/.cargo/registry/foo.rs:10\n",
        home = home.display(),
        // As the platform prints it (backslashes on Windows).
        unreadable = source_dir.join("case17").join(FILE_NAME).display(),
    );
    std::fs::write(log_dir.join("sftpuploader.2026-12-10.log"), log).unwrap();
    Fixture {
        home: home.display().to_string(),
        _root: root,
        data_dir,
        log_dir,
        config,
    }
}

fn context(f: &Fixture) -> DiagnosticsContext {
    let redactor = Redactor::new();
    redactor.set_values([PASSWORD]);
    DiagnosticsContext {
        log_dir: Some(f.log_dir.clone()),
        redactor,
        home: Some(f.home.clone()),
        user: Some(USER.into()),
        machine: Some("lab-machine".into()),
        now: datetime!(2026-12-11 09:00 UTC),
    }
}

fn inputs(config: &Path) -> ConfigInputs {
    ConfigInputs {
        machine_config: Some(config.to_path_buf()),
        machine_config_required: true,
        ..ConfigInputs::default()
    }
}

#[test]
fn the_bundle_holds_every_part_masked() {
    let f = fixture("");
    let bundle = collect(&inputs(&f.config), &context(&f));
    let ids: Vec<_> = bundle.parts.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "about",
            "config",
            "validation",
            "dataDirectory",
            "keyExchange",
            "runs",
            "logTail"
        ]
    );
    assert!(bundle.omitted.is_empty(), "{:?}", bundle.omitted);
    let json = bundle.to_json();
    for leak in [
        HOST,
        USER,
        PASSWORD,
        FILE_NAME,
        "smith",
        "case17",
        "someone",
        "lab-machine",
        "lab7",
        f.data_dir.to_str().unwrap(),
    ] {
        assert!(!json.contains(leak), "{leak} leaked:\n{json}");
    }

    let part = |id: &str| &bundle.part(id).unwrap().content;
    assert_eq!(part("about")["version"], sftpuploader_engine::TOOL_VERSION);
    assert_eq!(part("about")["os"], std::env::consts::OS);
    let config = part("config");
    assert_eq!(config["sftp"]["host"], "{host}");
    assert_eq!(config["sftp"]["username"], "{user}");
    assert_eq!(config["sftp"]["port"], 22);
    assert_eq!(config["source"][0]["directory"], "{path}");
    assert_eq!(config["source"][0]["name"], "scans");
    assert_eq!(part("dataDirectory")["exists"], true);
    assert_eq!(part("dataDirectory")["stateDatabase"], true);
    assert_eq!(
        part("keyExchange")["lastNegotiated"],
        "key exchange: mlkem768x25519-sha256 (post-quantum hybrid)"
    );
    assert_eq!(part("keyExchange")["configured"], "prefer");
    let runs = part("runs").as_array().unwrap();
    assert_eq!(runs.len(), 20, "the last 20 Runs");
    assert_eq!(runs[0]["runId"], RunId::from_u128(25).to_string());
    assert_eq!(runs[0]["startedBy"], "{user}");
    assert_eq!(runs[0]["totals"]["succeeded"], 3);

    let tail = part("logTail");
    assert_eq!(tail["fileLinesOmitted"], 1);
    let lines: Vec<&str> = tail["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(lines.len(), 6, "{lines:?}");
    assert_eq!(
        lines[0],
        "2026-12-10T08:00:00.000+01:00 INFO  sftpuploader::run: run started"
    );
    assert!(lines[2].contains("{source_dir}{path}"), "{}", lines[2]);
    assert!(lines[2].contains("***"), "{}", lines[2]);
    assert!(
        lines[3]
            .starts_with("2026-12-10T08:00:04.000+01:00 ERROR sftpuploader::panic: internal error")
    );
    assert_eq!(lines[4], "backtrace:");
    assert!(lines[5].contains("{home}"), "{}", lines[5]);
}

#[test]
fn a_part_that_cannot_be_masked_is_left_out_and_the_rest_stays() {
    // An unknown key: the configuration does not load, so neither it nor
    // the Source captures the log tail needs can be masked.
    let f = fixture("unknown_key = 1\n");
    let bundle = collect(&inputs(&f.config), &context(&f));
    let omitted: Vec<_> = bundle.omitted.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(omitted, ["config", "logTail"]);
    assert!(bundle.part("config").is_none());
    let validation = bundle.part("validation").unwrap().content.to_string();
    assert!(validation.contains("unknown_key"), "{validation}");
    assert!(!bundle.to_json().contains(HOST));
}

#[test]
fn without_a_data_directory_or_logs_the_bundle_says_so() {
    let f = fixture("");
    let mut ctx = context(&f);
    ctx.log_dir = None;
    let empty = tempfile::tempdir().unwrap();
    let config = empty.path().join("config.toml");
    std::fs::write(&config, "[state]\npath = \"/nonexistent/data\"\n").unwrap();
    let bundle = collect(&inputs(&config), &ctx);
    assert_eq!(
        bundle.part("dataDirectory").unwrap().content["exists"],
        false
    );
    assert_eq!(bundle.part("runs").unwrap().content, serde_json::json!([]));
    assert_eq!(
        bundle.part("logTail").unwrap().content["lines"],
        serde_json::json!([])
    );
}
