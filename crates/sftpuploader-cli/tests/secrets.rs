//! `--set-secret`, `--clear-secret` and `--list-secrets`
//! (docs/spec/state-secrets-config.md): values come from a prompt or stdin,
//! never argv, and are never printed.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Runs the binary with a temporary home (so the per-account folder, and
/// with it the Secret Store, is private to the test) and `stdin` piped in.
fn sftpuploader(home: &Path, args: &[&str], env: &[(&str, &str)], stdin: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sftpuploader"));
    for (name, _) in std::env::vars() {
        if name.starts_with("SFTPUPLOADER_") {
            command.env_remove(name);
        }
    }
    let mut child = command
        .env("HOME", home)
        .env("APPDATA", home)
        .env_remove("XDG_CONFIG_HOME")
        .args(args)
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("binary runs");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The `--list-secrets` row of `name`, split on tabs.
fn row(output: &Output, name: &str) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find(|l| l.split('\t').next() == Some(name))
        .unwrap_or_else(|| panic!("no row for {name} in {}", text(output)))
        .split('\t')
        .map(str::to_string)
        .collect()
}

#[test]
fn a_secret_set_from_stdin_is_listed_as_set_without_its_value() {
    let home = tempfile::tempdir().unwrap();
    let set = sftpuploader(
        home.path(),
        &["--set-secret", "sftp_password"],
        &[],
        "pa55word\n",
    );
    assert_eq!(set.status.code(), Some(0), "{}", text(&set));
    assert!(!text(&set).contains("pa55word"));

    let list = sftpuploader(home.path(), &["--list-secrets"], &[], "");
    assert_eq!(list.status.code(), Some(0), "{}", text(&list));
    assert!(!text(&list).contains("pa55word"));
    assert_eq!(
        row(&list, "SFTPUPLOADER_SFTP_PASSWORD"),
        ["SFTPUPLOADER_SFTP_PASSWORD", "set", "store"]
    );
    assert_eq!(
        row(&list, "SFTPUPLOADER_SFTP_KEY_PASSPHRASE"),
        ["SFTPUPLOADER_SFTP_KEY_PASSPHRASE", "unset", "-"]
    );
}

#[test]
fn a_cleared_secret_is_listed_as_unset() {
    let home = tempfile::tempdir().unwrap();
    sftpuploader(
        home.path(),
        &["--set-secret", "SFTPUPLOADER_SFTP_PASSWORD"],
        &[],
        "x",
    );
    let clear = sftpuploader(home.path(), &["--clear-secret", "sftp_password"], &[], "");
    assert_eq!(clear.status.code(), Some(0), "{}", text(&clear));

    let list = sftpuploader(home.path(), &["--list-secrets"], &[], "");
    assert_eq!(row(&list, "SFTPUPLOADER_SFTP_PASSWORD")[1], "unset");
}

#[test]
fn a_value_on_the_command_line_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let output = sftpuploader(
        home.path(),
        &["--set-secret", "sftp_password", "pa55word"],
        &[],
        "",
    );
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    let list = sftpuploader(home.path(), &["--list-secrets"], &[], "");
    assert_eq!(row(&list, "SFTPUPLOADER_SFTP_PASSWORD")[1], "unset");
}

#[test]
fn an_unknown_secret_name_exits_2() {
    let home = tempfile::tempdir().unwrap();
    let output = sftpuploader(home.path(), &["--set-secret", "sftp_host"], &[], "x");
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
    assert!(text(&output).contains("sftp_host"), "{}", text(&output));
}

#[test]
fn an_empty_value_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let output = sftpuploader(home.path(), &["--set-secret", "sftp_password"], &[], "\n");
    assert_eq!(output.status.code(), Some(2), "{}", text(&output));
}

#[test]
fn a_secret_from_the_environment_is_listed_as_such() {
    let home = tempfile::tempdir().unwrap();
    let list = sftpuploader(
        home.path(),
        &["--list-secrets"],
        &[("SFTPUPLOADER_SFTP_PASSWORD", "pa55word")],
        "",
    );
    assert!(!text(&list).contains("pa55word"));
    assert_eq!(
        row(&list, "SFTPUPLOADER_SFTP_PASSWORD"),
        ["SFTPUPLOADER_SFTP_PASSWORD", "set", "environment"]
    );
}

#[test]
fn the_list_includes_the_keys_of_each_s3_source_in_the_config() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.toml");
    std::fs::write(
        &config,
        "schema_version = 1\n[[source]]\nname = \"archive-in\"\ntype = \"s3\"\nbucket = \"b\"\n",
    )
    .unwrap();
    let list = sftpuploader(
        home.path(),
        &["--list-secrets", "--config", config.to_str().unwrap()],
        &[],
        "",
    );
    assert_eq!(list.status.code(), Some(0), "{}", text(&list));
    assert_eq!(
        row(&list, "SFTPUPLOADER_S3_ARCHIVE_IN_ACCESS_KEY")[1],
        "unset"
    );
    assert_eq!(
        row(&list, "SFTPUPLOADER_S3_ARCHIVE_IN_SECRET_KEY")[1],
        "unset"
    );
}
