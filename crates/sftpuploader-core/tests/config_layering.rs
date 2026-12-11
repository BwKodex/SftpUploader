//! Layering: defaults < Machine Config < User Overrides < environment < flags,
//! and Locked Settings (docs/spec/state-secrets-config.md, "Configuration").

use std::path::PathBuf;

use sftpuploader_core::config::{ConfigInputs, FlagSetting, Layer, LogLevel, load};

struct Files {
    _dir: tempfile::TempDir,
    machine: PathBuf,
    user: PathBuf,
}

fn files(machine: &str, user: &str) -> Files {
    let dir = tempfile::tempdir().unwrap();
    let machine_path = dir.path().join("config.toml");
    let user_path = dir.path().join("overrides.toml");
    std::fs::write(&machine_path, machine).unwrap();
    std::fs::write(&user_path, user).unwrap();
    Files {
        _dir: dir,
        machine: machine_path,
        user: user_path,
    }
}

impl Files {
    fn inputs(&self) -> ConfigInputs {
        ConfigInputs {
            machine_config: Some(self.machine.clone()),
            user_overrides: Some(self.user.clone()),
            ..ConfigInputs::default()
        }
    }
}

const MACHINE: &str = r#"
schema_version = 1
[sftp]
host = "sftp.example.invalid"
username = "uploader"
port = 2200
[upload]
max_parallel_uploads = 4
[ignore]
patterns = ['\.tmp$']
[[source]]
name = "alpha"
directory = "/data/alpha"
[[source.rules]]
kind = "ignore"
pattern = '^scratch/'
"#;

#[test]
fn each_layer_overrides_the_one_below() {
    let files = files(
        MACHINE,
        "schema_version = 1\n[upload]\nmax_parallel_uploads = 5\n[logging]\nlevel = \"warn\"\n",
    );
    let mut inputs = files.inputs();
    inputs.env = vec![
        ("SFTPUPLOADER_LOGGING__LEVEL".into(), "debug".into()),
        ("SFTPUPLOADER_RETRY__MAX_ATTEMPTS".into(), "9".into()),
        ("HOME".into(), "/ignored".into()),
    ];
    inputs.flags = vec![FlagSetting {
        flag: "--log-level".into(),
        key: "logging.level".into(),
        value: "trace".into(),
    }];
    let loaded = load(&inputs);
    assert!(!loaded.has_errors(), "{:#?}", loaded.problems());
    let config = loaded.config().unwrap();

    assert_eq!(config.retry.base_delay_seconds, 2); // default
    assert_eq!(config.sftp.port, 2200); // machine
    assert_eq!(config.upload.max_parallel_uploads, 5); // user over machine
    assert_eq!(config.retry.max_attempts, 9); // env
    assert_eq!(config.logging.level, LogLevel::Trace); // flag over env and user

    assert_eq!(
        loaded.origin("retry.base_delay_seconds").layer,
        Layer::Default
    );
    assert_eq!(loaded.origin("sftp.port").layer, Layer::Machine);
    assert_eq!(
        loaded.origin("upload.max_parallel_uploads").layer,
        Layer::User
    );
    assert_eq!(loaded.origin("retry.max_attempts").layer, Layer::Env);
    assert_eq!(loaded.origin("logging.level").layer, Layer::Flag);
    assert_eq!(
        loaded.origin("logging.level").detail.as_deref(),
        Some("--log-level")
    );
}

#[test]
fn only_environment_and_flag_settings_are_locked() {
    let files = files(MACHINE, "schema_version = 1\n[upload]\nrehash_all = true\n");
    let mut inputs = files.inputs();
    inputs.env = vec![("SFTPUPLOADER_SFTP__PORT".into(), "22".into())];
    inputs.flags = vec![FlagSetting {
        flag: "--data-dir".into(),
        key: "state.path".into(),
        value: "/srv/uploader".into(),
    }];
    let loaded = load(&inputs);
    assert!(loaded.is_locked("sftp.port"));
    assert!(loaded.is_locked("state.path"));
    assert!(!loaded.is_locked("sftp.host"));
    assert!(!loaded.is_locked("upload.rehash_all"));
    assert!(!loaded.is_locked("retry.max_attempts"));
    assert!(!loaded.is_locked("source[alpha].directory"));
}

#[cfg(unix)]
#[test]
fn a_read_only_machine_config_does_not_lock_settings() {
    use std::os::unix::fs::PermissionsExt;
    let files = files(MACHINE, "");
    std::fs::set_permissions(&files.machine, std::fs::Permissions::from_mode(0o444)).unwrap();
    let loaded = load(&files.inputs());
    assert!(!loaded.has_errors(), "{:#?}", loaded.problems());
    assert!(!loaded.machine_config_writable());
    assert_eq!(loaded.origin("sftp.host").layer, Layer::Machine);
    assert!(!loaded.is_locked("sftp.host"));
    assert!(!loaded.is_locked("source[alpha].directory"));
}

#[test]
fn a_writable_machine_config_is_reported_writable() {
    let files = files(MACHINE, "");
    assert!(load(&files.inputs()).machine_config_writable());
}

#[test]
fn user_overrides_shadow_machine_sources_by_name_and_add_their_own() {
    let files = files(
        MACHINE,
        r#"
        schema_version = 1
        [ignore]
        patterns = ['\.bak$']
        [[source]]
        name = "alpha"
        remote_path = "mine/alpha"
        [[source.rules]]
        kind = "keep"
        pattern = '\.idx$'
        [[source]]
        name = "personal"
        directory = "/home/someone/data"
        "#,
    );
    let loaded = load(&files.inputs());
    assert!(!loaded.has_errors(), "{:#?}", loaded.problems());
    let config = loaded.config().unwrap();
    let names: Vec<&str> = config.source.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["alpha", "personal"]);

    let alpha = &config.source[0];
    assert_eq!(alpha.directory.as_deref(), Some("/data/alpha".as_ref()));
    assert_eq!(alpha.remote_path.as_deref(), Some("mine/alpha"));
    assert_eq!(
        loaded.origin("source[alpha].directory").layer,
        Layer::Machine
    );
    assert_eq!(
        loaded.origin("source[alpha].remote_path").layer,
        Layer::User
    );
    assert_eq!(loaded.origin("source[personal]").layer, Layer::User);

    // Rule lists concatenate: machine rules first, then the user's own.
    let patterns: Vec<&str> = alpha.rules.iter().map(|r| r.pattern.as_str()).collect();
    assert_eq!(patterns, ["^scratch/", r"\.idx$"]);
    assert_eq!(config.ignore.patterns, [r"\.tmp$", r"\.bak$"]);
}

#[test]
fn environment_values_are_checked_like_file_values() {
    let inputs = ConfigInputs {
        env: vec![
            ("SFTPUPLOADER_SFTP__PORT".into(), "0".into()),
            ("SFTPUPLOADER_UPLOAD__REHASH_ALL".into(), "yes".into()),
            (
                "SFTPUPLOADER_UPLOAD__MAX_PARALEL_UPLOADS".into(),
                "3".into(),
            ),
        ],
        ..ConfigInputs::default()
    };
    let loaded = load(&inputs);
    let errors: Vec<String> = loaded.errors().map(ToString::to_string).collect();
    assert!(
        errors
            .iter()
            .any(|e| e.contains("sftp.port") && e.contains("SFTPUPLOADER_SFTP__PORT")),
        "{errors:#?}"
    );
    assert!(
        errors.iter().any(|e| e.contains("upload.rehash_all")),
        "{errors:#?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("SFTPUPLOADER_UPLOAD__MAX_PARALLEL_UPLOADS")),
        "{errors:#?}"
    );
}

#[test]
fn a_single_underscore_environment_name_is_a_warning_with_the_right_name() {
    let inputs = ConfigInputs {
        env: vec![
            ("SFTPUPLOADER_RETRY_MAX_ATTEMPTS".into(), "4".into()),
            ("SFTPUPLOADER_SFTP_PASSWORD".into(), "not-a-setting".into()),
            ("SFTPUPLOADER_LOG".into(), "debug".into()),
        ],
        ..ConfigInputs::default()
    };
    let loaded = load(&inputs);
    assert!(!loaded.has_errors(), "{:#?}", loaded.problems());
    let warnings: Vec<String> = loaded.warnings().map(ToString::to_string).collect();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("SFTPUPLOADER_RETRY__MAX_ATTEMPTS")),
        "{warnings:#?}"
    );
    assert!(
        !warnings.iter().any(|w| w.contains("PASSWORD")),
        "{warnings:#?}"
    );
    assert!(
        !warnings.iter().any(|w| w.contains("SFTPUPLOADER_LOG`")),
        "{warnings:#?}"
    );
}

#[test]
fn discover_uses_the_data_dir_and_the_account_folder() {
    let env = vec![
        ("HOME".into(), "/home/someone".into()),
        ("APPDATA".into(), r"C:\Users\someone\AppData\Roaming".into()),
        ("XDG_CONFIG_HOME".into(), String::new()),
    ];
    let inputs = ConfigInputs::discover(None, Some("/srv/uploader".into()), env.clone());
    assert_eq!(
        inputs.machine_config.as_deref(),
        Some(PathBuf::from("/srv/uploader").join("config.toml").as_path())
    );
    assert!(!inputs.machine_config_required);
    assert!(
        inputs
            .user_overrides
            .as_deref()
            .unwrap()
            .ends_with("overrides.toml")
    );
    assert_eq!(inputs.flags[0].key, "state.path");

    let explicit = ConfigInputs::discover(Some("/etc/custom.toml".into()), None, env);
    assert_eq!(
        explicit.machine_config.as_deref(),
        Some(std::path::Path::new("/etc/custom.toml"))
    );
    assert!(explicit.machine_config_required);
    assert!(explicit.flags.is_empty());
}
