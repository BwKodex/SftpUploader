//! Logging (docs/spec/delivery.md "Logging and diagnostics"): sinks, levels,
//! formats, daily files and retention, redaction of known Secret values.

use std::path::Path;
use std::sync::Arc;

use sftpuploader_core::config::{LogFormat, LogLevel};
use sftpuploader_engine::fakes::FakeClock;
use sftpuploader_engine::logging::{LogSetup, Redactor, Surface};
use time::macros::datetime;

fn read_logs(dir: &Path) -> String {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    names.sort();
    names
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect()
}

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::at(datetime!(2026-12-11 09:30:00 UTC)))
}

#[test]
fn a_text_line_has_timestamp_level_target_and_message_at_or_above_the_level() {
    let dir = tempfile::tempdir().unwrap();
    let logging = LogSetup::new(Surface::Headless)
        .level(LogLevel::Info)
        .file(dir.path(), 14)
        .clock(clock())
        .build()
        .unwrap();
    tracing::dispatcher::with_default(logging.dispatch(), || {
        tracing::info!(target: "sftpuploader::run", source = "docs", "scanning");
        tracing::debug!("not at info");
    });
    let text = read_logs(dir.path());
    assert_eq!(
        text,
        "2026-12-11T09:30:00.000+00:00 INFO  sftpuploader::run: scanning source=docs\n"
    );
    assert!(dir.path().join("sftpuploader.2026-12-11.log").is_file());
}

#[test]
fn json_lines_carry_the_same_parts() {
    let dir = tempfile::tempdir().unwrap();
    let logging = LogSetup::new(Surface::Headless)
        .file(dir.path(), 14)
        .format(LogFormat::Json)
        .clock(clock())
        .build()
        .unwrap();
    tracing::dispatcher::with_default(logging.dispatch(), || {
        tracing::warn!(target: "sftpuploader::run", files = 3, "slow \"disk\"");
    });
    let line: serde_json::Value = serde_json::from_str(read_logs(dir.path()).trim()).unwrap();
    assert_eq!(
        line,
        serde_json::json!({
            "timestamp": "2026-12-11T09:30:00.000+00:00",
            "level": "WARN",
            "target": "sftpuploader::run",
            "message": "slow \"disk\"",
            "fields": {"files": 3}
        })
    );
}

#[test]
fn known_secret_values_become_stars_in_every_sink_and_format() {
    for format in [LogFormat::Text, LogFormat::Json] {
        let dir = tempfile::tempdir().unwrap();
        let redactor = Redactor::new();
        redactor.set_values(["hunter2-pw", "quote\"pw"]);
        let logging = LogSetup::new(Surface::Tui)
            .file(dir.path(), 14)
            .format(format)
            .pane(LogLevel::Info)
            .redactor(redactor)
            .clock(clock())
            .build()
            .unwrap();
        tracing::dispatcher::with_default(logging.dispatch(), || {
            tracing::error!(
                detail = "x hunter2-pw y",
                "login with hunter2-pw and quote\"pw failed"
            );
        });
        let file = read_logs(dir.path());
        assert!(!file.contains("hunter2"), "{file}");
        assert!(!file.contains("quote"), "{file}");
        assert!(file.contains("***"), "{file}");
        let pane = logging.handle().pane().unwrap().drain();
        assert_eq!(pane.len(), 1);
        assert_eq!(
            pane[0].message,
            "login with *** and *** failed detail=x *** y"
        );
    }
}

#[test]
fn levels_change_at_runtime_per_sink() {
    let dir = tempfile::tempdir().unwrap();
    let logging = LogSetup::new(Surface::Gui)
        .level(LogLevel::Warn)
        .file(dir.path(), 14)
        .pane(LogLevel::Error)
        .clock(clock())
        .build()
        .unwrap();
    let handle = logging.handle();
    let pane = handle.pane().unwrap();
    tracing::dispatcher::with_default(logging.dispatch(), || {
        tracing::info!("one");
        tracing::warn!("two");
        handle.set_level(LogLevel::Debug);
        handle.set_pane_level(LogLevel::Info);
        tracing::debug!("three");
        tracing::info!("four");
    });
    let file = read_logs(dir.path());
    let messages: Vec<_> = file
        .lines()
        .map(|l| l.rsplit(": ").next().unwrap())
        .collect();
    assert_eq!(messages, ["two", "three", "four"]);
    let pane: Vec<_> = pane.drain().into_iter().map(|r| r.message).collect();
    assert_eq!(pane, ["four"]);
    assert_eq!(handle.level(), LogLevel::Debug);
}

#[test]
fn progress_lines_go_to_the_file_only() {
    let dir = tempfile::tempdir().unwrap();
    let logging = LogSetup::new(Surface::Headless)
        .file(dir.path(), 14)
        .pane(LogLevel::Info)
        .clock(clock())
        .build()
        .unwrap();
    tracing::dispatcher::with_default(logging.dispatch(), || {
        tracing::info!(target: "sftpuploader::progress", "progress: files 1/2");
    });
    assert!(read_logs(dir.path()).contains("progress: files 1/2"));
    assert!(logging.handle().pane().unwrap().drain().is_empty());
}

#[test]
fn a_new_day_opens_a_new_file_and_files_beyond_retention_are_deleted() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "sftpuploader.2026-11-27.log", // 14 days before 12-11: deleted
        "sftpuploader.2026-11-28.log", // kept (13 days)
        "notes.txt",                   // not ours: kept
    ] {
        std::fs::write(dir.path().join(name), "old\n").unwrap();
    }
    let clock = clock();
    let logging = LogSetup::new(Surface::Headless)
        .file(dir.path(), 14)
        .clock(clock.clone())
        .build()
        .unwrap();
    let names = || {
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    tracing::dispatcher::with_default(logging.dispatch(), || {
        tracing::info!("first day");
        assert_eq!(
            names(),
            [
                "notes.txt",
                "sftpuploader.2026-11-28.log",
                "sftpuploader.2026-12-11.log"
            ]
        );
        clock.set(datetime!(2026-12-12 00:00:01 UTC));
        tracing::info!("second day");
    });
    // 11-28 is now 14 days old.
    assert_eq!(
        names(),
        [
            "notes.txt",
            "sftpuploader.2026-12-11.log",
            "sftpuploader.2026-12-12.log"
        ]
    );
    let second = std::fs::read_to_string(dir.path().join("sftpuploader.2026-12-12.log")).unwrap();
    assert!(second.contains("second day") && !second.contains("first day"));
}

#[test]
fn the_redacting_debug_of_secret_types_hides_values() {
    let secret = sftpuploader_engine::secrets::Secret::new("hunter2-pw");
    let redactor = Redactor::new();
    redactor.set_values(["hunter2-pw"]);
    for shown in [format!("{secret:?}"), format!("{redactor:?}")] {
        assert!(!shown.contains("hunter2"), "{shown}");
    }
}

fn config(text: &str) -> sftpuploader_core::config::Config {
    sftpuploader_core::config::Config::from_toml_str(text).unwrap()
}

#[test]
fn each_surface_gets_its_sinks_from_the_configuration() {
    let env = |name: &str| match name {
        "HOME" => Some("/home/someone".to_owned()),
        "XDG_STATE_HOME" | "LOCALAPPDATA" => Some("/state".to_owned()),
        _ => None,
    };
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(&format!(
        "[logging]\nlevel = \"debug\"\ndirectory = {:?}\n[ui]\nlog_level = \"warn\"\n",
        dir.path()
    ));
    let headless = LogSetup::from_config(Surface::Headless, &cfg, &env)
        .build()
        .unwrap()
        .handle();
    assert_eq!(headless.level(), LogLevel::Debug);
    assert_eq!(headless.pane_level(), Some(LogLevel::Debug));
    assert_eq!(headless.log_dir(), Some(dir.path()));

    let gui = LogSetup::from_config(Surface::Gui, &cfg, &env)
        .build()
        .unwrap()
        .handle();
    assert_eq!(gui.pane_level(), Some(LogLevel::Warn), "ui.log_level");

    let quiet = config("[logging]\nconsole = \"never\"\n");
    let setup = LogSetup::from_config(Surface::Headless, &quiet, &env);
    let expected = if cfg!(windows) {
        "/state/SftpUploader/logs"
    } else if cfg!(target_os = "macos") {
        "/home/someone/Library/Logs/SftpUploader"
    } else {
        "/state/sftpuploader/logs"
    };
    assert_eq!(setup.log_dir(), Some(Path::new(expected)));
    let no_file = setup.no_file().build().unwrap().handle();
    assert_eq!(no_file.pane_level(), None, "console = never: no stderr");
}

#[test]
fn filter_directives_from_the_environment_decide_what_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let logging = LogSetup::new(Surface::Headless)
        .level(LogLevel::Error)
        .file(dir.path(), 14)
        .directives(Some("sftpuploader::kex=trace,warn".into()))
        .clock(clock())
        .build()
        .unwrap();
    tracing::dispatcher::with_default(logging.dispatch(), || {
        tracing::trace!(target: "sftpuploader::kex", "kex detail");
        tracing::info!(target: "sftpuploader::run", "run info");
        tracing::warn!(target: "sftpuploader::run", "run warning");
    });
    let text = read_logs(dir.path());
    assert!(
        text.contains("kex detail") && text.contains("run warning"),
        "{text}"
    );
    assert!(!text.contains("run info"), "{text}");

    let bad = LogSetup::new(Surface::Headless)
        .directives(Some("=[".into()))
        .build();
    assert!(bad.is_err());
}

#[test]
fn the_redactor_knows_every_secret_the_process_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("key");
    std::fs::write(&file, "from-a-file\n").unwrap();
    let secrets = sftpuploader_engine::secrets::LayeredSecrets::new(
        [
            ("SFTPUPLOADER_SFTP_PASSWORD".to_owned(), "env-pw".to_owned()),
            (
                "SFTPUPLOADER_S3_PICS_SECRET_KEY_FILE".to_owned(),
                file.display().to_string(),
            ),
            (
                "SFTPUPLOADER_S3_ARCHIVE_ACCESS_KEY".to_owned(),
                "akid".to_owned(),
            ),
            ("HOME".to_owned(), "/home/someone".to_owned()),
        ],
        None,
    );
    let cfg = config("[[source]]\nname = \"pics\"\ndirectory = \"/data\"\n");
    let redactor = Redactor::for_secrets(&secrets, Some(&cfg));
    assert_eq!(
        redactor.redact("env-pw from-a-file akid /home/someone"),
        "*** *** *** /home/someone"
    );
    redactor.set_values(Vec::<String>::new());
    assert_eq!(redactor.redact("env-pw"), "env-pw");
}

#[test]
fn a_progress_line_holds_counts_bytes_speed_and_eta_only() {
    use sftpuploader_engine::{ActiveTransfer, Phase, ProgressSnapshot, RunId};
    let snapshot = ProgressSnapshot {
        run_id: RunId::new_v4(),
        phase: Phase::Uploading,
        source: Some("pics".into()),
        files_done: 12,
        files_total: 340,
        bytes_acked: 1_000,
        bytes_total: 31_000,
        active: vec![ActiveTransfer {
            source: "pics".into(),
            path: "secret-name.txt".into(),
            bytes_acked: 10,
            bytes_total: 20,
            speed: Some(100.0),
        }],
        total_speed: Some(100.0),
    };
    assert_eq!(
        sftpuploader_engine::logging::progress_line(&snapshot),
        "progress: files 12/340 bytes 1000/31000 speed 100B/s eta 0:05:00"
    );
    assert_eq!(
        sftpuploader_engine::logging::status_text(&snapshot),
        "uploading pics  12/340 files  1000 B / 30.3 KiB  100 B/s  ETA 0:05:00"
    );
}
