//! `--validate-config` and `--config` (docs/spec/state-secrets-config.md):
//! errors exit 2, warnings are printed without failing.

use std::path::Path;
use std::process::{Command, Output};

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

fn write_config(dir: &Path, text: &str) -> String {
    let path = dir.join("config.toml");
    std::fs::write(&path, text).unwrap();
    path.to_string_lossy().into_owned()
}

const VALID: &str = r#"
schema_version = 1
[sftp]
host = "sftp.example.invalid"
username = "uploader"
[[source]]
name = "alpha"
directory = "/data/alpha"
"#;

#[test]
fn a_valid_config_exits_0() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), VALID);
    let output = sftpuploader(dir.path(), &["--validate-config", "--config", &config], &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("0 errors, 0 warnings"), "{stdout}");
}

#[test]
fn warnings_are_printed_without_failing() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), &VALID.replace("schema_version = 1", ""));
    let output = sftpuploader(dir.path(), &["--config", &config, "--validate-config"], &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("warning: schema_version"), "{stdout}");
    assert!(stdout.contains("0 errors, 1 warning"), "{stdout}");
}

#[test]
fn errors_exit_2_and_are_listed_before_warnings() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "[sftp]\nhots = \"sftp.example.invalid\"\n[[source]]\nname = \"alpha\"\ndirectory = \"/d\"\n",
    );
    let output = sftpuploader(dir.path(), &["--validate-config", "--config", &config], &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(2), "{stdout}");
    let error = stdout.find("error: sftp.hots").expect("error listed");
    let warning = stdout.find("warning:").expect("warnings listed");
    assert!(error < warning, "{stdout}");
    assert!(stdout.contains("did you mean `host`?"), "{stdout}");
}

#[test]
fn environment_settings_are_validated_too() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), VALID);
    let output = sftpuploader(
        dir.path(),
        &["--validate-config", "--config", &config],
        &[("SFTPUPLOADER_SFTP__PORT", "70000")],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(2), "{stdout}");
    assert!(stdout.contains("SFTPUPLOADER_SFTP__PORT"), "{stdout}");
}

#[test]
fn a_missing_config_named_with_config_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope.toml");
    let output = sftpuploader(
        dir.path(),
        &["--validate-config", "--config", &missing.to_string_lossy()],
        &[],
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn the_data_dir_holds_the_machine_config() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), "[sftp]\nhots = 1\n");
    let output = sftpuploader(
        dir.path(),
        &[
            "--validate-config",
            "--data-dir",
            &dir.path().to_string_lossy(),
        ],
        &[],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(2), "{stdout}");
    assert!(stdout.contains("sftp.hots"), "{stdout}");
}

#[test]
fn a_headless_run_refuses_an_invalid_config_with_exit_2() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(
        dir.path(),
        "schema_version = 1\n[upload]\nmax_parallel_uploads = 0\n",
    );
    let output = sftpuploader(dir.path(), &["--headless", "--config", &config], &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("upload.max_parallel_uploads"), "{stderr}");
}

#[test]
fn a_source_naming_a_missing_or_invalid_profile_fails_validation() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path(), &format!("{VALID}profile = \"slides\"\n"));
    let output = sftpuploader(dir.path(), &["--validate-config", "--config", &config], &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(2), "{stdout}");
    assert!(stdout.contains("error: source[alpha].profile"), "{stdout}");
    assert!(stdout.contains("not found"), "{stdout}");

    // Machine profiles live in `profiles/` beside the Machine Config.
    std::fs::create_dir(dir.path().join("profiles")).unwrap();
    let profile = dir.path().join("profiles/slides.toml");
    std::fs::write(
        &profile,
        "name = \"slides\"\nprofile_version = 1\ncompress_patterns = ['(?!x)']\n",
    )
    .unwrap();
    let output = sftpuploader(dir.path(), &["--validate-config", "--config", &config], &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(2), "{stdout}");
    assert!(stdout.contains("compress_patterns[0]"), "{stdout}");

    std::fs::write(
        &profile,
        "name = \"slides\"\nprofile_version = 1\ncompress_patterns = ['\\.txt$']\n",
    )
    .unwrap();
    let output = sftpuploader(dir.path(), &["--validate-config", "--config", &config], &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
}
