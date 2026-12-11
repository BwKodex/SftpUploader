//! `--tui` refuses to start (exit 2, a clear message on stderr, nothing on
//! stdout) unless it owns an interactive terminal of at least 80x24
//! (docs/spec/ui.md).

use std::process::{Command, Stdio};

fn tui_with(stdin: Stdio, stdout: Stdio) -> std::process::Output {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_sftpuploader"));
    command
        .arg("--tui")
        .env("HOME", home.path())
        .env("APPDATA", home.path())
        .stdin(stdin)
        .stdout(stdout)
        .stderr(Stdio::piped());
    for (name, _) in std::env::vars() {
        if name.starts_with("SFTPUPLOADER_") {
            command.env_remove(name);
        }
    }
    command.output().expect("binary runs")
}

#[test]
fn refuses_when_stdin_and_stdout_are_redirected() {
    let output = tui_with(Stdio::null(), Stdio::piped());
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty(), "nothing on stdout");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("interactive terminal"),
        "clear message: {stderr}"
    );
}

#[test]
fn tui_accepts_only_config_data_dir_and_log_level() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .args(["--tui", "--dry-run"])
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}
