//! `sftpuploader print-scheduler-sample <kind>`: the scheduler samples built
//! into the binary (docs/spec/delivery.md, Naming). Where the OS tool is on
//! hand, a sample is also linted here; the rest stays a release checklist item.

use std::process::{Command, Output};

fn print_sample(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .arg("print-scheduler-sample")
        .args(args)
        .output()
        .expect("binary runs")
}

fn sample(kind: &str) -> String {
    let output = print_sample(&[kind]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "exit status {}",
        output.status
    );
    assert!(
        output.stderr.is_empty(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8 sample")
}

#[test]
fn launchd_sample_is_a_plist_labelled_with_the_bundle_identifier() {
    let plist = sample("launchd");
    assert!(plist.contains("<string>io.github.bwkodex.sftpuploader</string>"));
    assert!(plist.contains("<string>--headless</string>"));
}

/// Splits a multi-file sample at its `# ---- save as <name> ----` lines.
fn split_files(text: &str) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if let Some(name) = line
            .strip_prefix("# ---- save as ")
            .and_then(|rest| rest.strip_suffix(" ----"))
        {
            files.push((name.to_owned(), String::new()));
        } else if let Some((_, body)) = files.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    files
}

#[test]
fn systemd_sample_is_a_oneshot_service_and_its_timer() {
    let files = split_files(&sample("systemd"));
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["sftpuploader.service", "sftpuploader.timer"]);
    let (service, timer) = (&files[0].1, &files[1].1);
    assert!(service.contains("Type=oneshot"));
    assert!(service.contains("ExecStart=/usr/local/bin/sftpuploader --headless"));
    assert!(timer.contains("Unit=sftpuploader.service"));
    assert!(timer.contains("OnCalendar="));
}

#[test]
fn cron_sample_has_one_active_five_field_entry_running_a_headless_run() {
    let text = sample("cron");
    let entries: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.contains('='))
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    let fields: Vec<&str> = entries[0].split_whitespace().collect();
    assert!(fields.len() > 5, "{fields:?}");
    assert_eq!(fields[5], "/usr/local/bin/sftpuploader");
    assert_eq!(fields[6], "--headless");
}

#[test]
fn task_scheduler_sample_is_a_task_definition_running_a_headless_run() {
    let xml = sample("task-scheduler");
    assert!(xml.contains("<Task version="));
    assert!(xml.contains("<URI>\\SftpUploader</URI>"));
    assert!(xml.contains("sftpuploader.exe</Command>"));
    assert!(xml.contains("<Arguments>--headless</Arguments>"));
    // No encoding declaration: valid as UTF-8 and as UTF-16 with a BOM, so
    // both a cmd redirect and PowerShell's default output import.
    assert!(!xml.starts_with("<?xml"));
}

#[test]
fn wrapper_sample_is_a_shell_and_a_powershell_wrapper() {
    let files = split_files(&sample("wrapper"));
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["sftpuploader-run.sh", "sftpuploader-run.ps1"]);
    assert!(files[0].1.starts_with("#!/bin/sh\n"));
    assert!(files[0].1.contains("--headless"));
    assert!(files[1].1.contains("--headless"));
}

#[test]
fn every_sample_carries_the_new_product_name_only() {
    for kind in ["systemd", "cron", "launchd", "task-scheduler", "wrapper"] {
        let text = sample(kind);
        assert!(text.contains("SftpUploader"), "{kind}");
        assert!(!text.to_lowercase().contains("mires"), "{kind}");
    }
}

#[test]
fn an_unknown_or_missing_kind_exits_2_with_the_usage() {
    for args in [&["windows"][..], &[], &["cron", "extra"]] {
        let output = print_sample(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("print-scheduler-sample <systemd|cron|launchd|task-scheduler|wrapper>"),
            "{stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn shell_wrapper_passes_sh_syntax_check() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sftpuploader-run.sh");
    let files = split_files(&sample("wrapper"));
    std::fs::write(&path, &files[0].1).unwrap();
    let check = Command::new("sh").arg("-n").arg(&path).output().unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn launchd_sample_passes_plutil_lint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("io.github.bwkodex.sftpuploader.plist");
    std::fs::write(&path, sample("launchd")).unwrap();
    let lint = Command::new("plutil")
        .arg("-lint")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        lint.status.success(),
        "{}",
        String::from_utf8_lossy(&lint.stdout)
    );
}
