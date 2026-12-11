//! The binary and the Data Directory: `--init-data-dir`, `--data-dir`,
//! `state.path`, and the run lock (exit 4).

use std::path::Path;
use std::process::{Command, Output};

use sftpuploader_engine::data_dir::RunLock;

/// Runs the binary with a clean environment (no real User Overrides, no
/// `SFTPUPLOADER_*` from the developer's shell).
fn sftpuploader(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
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
        .envs(env.iter().copied())
        .output()
        .expect("binary runs")
}

fn config(dir: &Path) -> String {
    let source = dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("a.txt"), b"a").unwrap();
    let path = dir.join("config.toml");
    let directory = toml::Value::String(source.to_string_lossy().into_owned());
    std::fs::write(
        &path,
        format!(
            "schema_version = 1\n[sftp]\nhost = \"sftp.example.invalid\"\nusername = \"u\"\n\
             remote_root = \"/upload\"\n\n[[source]]\nname = \"alpha\"\ndirectory = {directory}\n"
        ),
    )
    .unwrap();
    path.to_string_lossy().into_owned()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_second_run_on_a_locked_data_directory_exits_4_and_names_the_holder() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path());
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let _held = RunLock::acquire(&data).unwrap();

    let output = sftpuploader(
        dir.path(),
        &[
            "--headless",
            "--config",
            &config,
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &[],
    );

    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
    assert!(output.stdout.is_empty(), "no summary line before a Run");
    let stderr = text(&output.stderr);
    assert!(stderr.contains("run lock"), "{stderr}");
    if cfg!(unix) {
        assert!(
            stderr.contains(&std::process::id().to_string()),
            "holder shown: {stderr}"
        );
    }
}

#[test]
fn a_missing_data_directory_exits_2_and_shows_the_init_command() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path());
    let missing = dir.path().join("missing");

    let output = sftpuploader(
        dir.path(),
        &["--headless", "--config", &config],
        &[("SFTPUPLOADER_STATE__PATH", missing.to_str().unwrap())],
    );

    assert_eq!(output.status.code(), Some(2));
    let stderr = text(&output.stderr);
    assert!(stderr.contains(missing.to_str().unwrap()), "{stderr}");
    assert!(stderr.contains("--init-data-dir"), "{stderr}");
    assert!(!missing.exists());
}

#[test]
fn state_path_selects_the_data_directory_for_the_run_history() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();

    let output = sftpuploader(
        dir.path(),
        &["--list-runs"],
        &[("SFTPUPLOADER_STATE__PATH", data.to_str().unwrap())],
    );

    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(data.join("state.db").is_file(), "the state lives there");
}

#[test]
fn state_path_selects_the_data_directory_for_the_run_lock() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path());
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let _held = RunLock::acquire(&data).unwrap();

    let output = sftpuploader(
        dir.path(),
        &["--headless", "--config", &config],
        &[("SFTPUPLOADER_STATE__PATH", data.to_str().unwrap())],
    );

    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
}

#[cfg(unix)]
#[test]
fn init_data_dir_creates_a_shared_directory_for_the_access_group() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("srv").join("sftpuploader");
    let group = nix::unistd::Group::from_gid(nix::unistd::getegid())
        .unwrap()
        .unwrap();

    let output = sftpuploader(
        dir.path(),
        &["--init-data-dir", "--data-dir", data.to_str().unwrap()],
        &[("SFTPUPLOADER_STATE__ACCESS_GROUP", &group.name)],
    );

    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let meta = std::fs::metadata(&data).unwrap();
    assert_eq!(meta.mode() & 0o7777, 0o2770);
    assert_eq!(meta.gid(), group.gid.as_raw());
    assert!(text(&output.stdout).contains(data.to_str().unwrap()));
}

#[cfg(unix)]
#[test]
fn init_data_dir_with_an_unknown_group_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");

    let output = sftpuploader(
        dir.path(),
        &["--init-data-dir", "--data-dir", data.to_str().unwrap()],
        &[(
            "SFTPUPLOADER_STATE__ACCESS_GROUP",
            "no-such-group-sftpuploader-test",
        )],
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("no-such-group"));
    assert!(!data.exists());
}
