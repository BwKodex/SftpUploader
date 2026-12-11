//! The settings table (docs/spec/parity-and-cli.md): every setting can be set
//! from its environment variable, lands in the model, and is then locked.

use std::collections::BTreeSet;

use sftpuploader_core::config::settings::{SETTINGS, SOURCE_SETTINGS};
use sftpuploader_core::config::{Config, ConfigInputs, Layer, load};
use toml::Value;

/// (key path, environment variable, value as set, expected TOML value).
/// Written out by hand from the spec, not derived from the code.
const GLOBAL: &[(&str, &str, &str, &str)] = &[
    (
        "sftp.host",
        "SFTPUPLOADER_SFTP__HOST",
        "sftp.example.invalid",
        r#""sftp.example.invalid""#,
    ),
    ("sftp.port", "SFTPUPLOADER_SFTP__PORT", "2222", "2222"),
    (
        "sftp.username",
        "SFTPUPLOADER_SFTP__USERNAME",
        "uploader",
        r#""uploader""#,
    ),
    (
        "sftp.auth_method",
        "SFTPUPLOADER_SFTP__AUTH_METHOD",
        "private_key",
        r#""private_key""#,
    ),
    (
        "sftp.private_key_path",
        "SFTPUPLOADER_SFTP__PRIVATE_KEY_PATH",
        "/keys/id",
        r#""/keys/id""#,
    ),
    (
        "sftp.host_key_fingerprint",
        "SFTPUPLOADER_SFTP__HOST_KEY_FINGERPRINT",
        "SHA256:abc",
        r#""SHA256:abc""#,
    ),
    (
        "sftp.remote_root",
        "SFTPUPLOADER_SFTP__REMOTE_ROOT",
        "/incoming",
        r#""/incoming""#,
    ),
    (
        "sftp.remote_access",
        "SFTPUPLOADER_SFTP__REMOTE_ACCESS",
        "write_only",
        r#""write_only""#,
    ),
    (
        "sftp.upload_strategy",
        "SFTPUPLOADER_SFTP__UPLOAD_STRATEGY",
        "direct",
        r#""direct""#,
    ),
    (
        "sftp.connect_timeout_seconds",
        "SFTPUPLOADER_SFTP__CONNECT_TIMEOUT_SECONDS",
        "5",
        "5",
    ),
    (
        "sftp.keep_alive_seconds",
        "SFTPUPLOADER_SFTP__KEEP_ALIVE_SECONDS",
        "7",
        "7",
    ),
    (
        "sftp.key_exchange",
        "SFTPUPLOADER_SFTP__KEY_EXCHANGE",
        "require",
        r#""require""#,
    ),
    (
        "ignore.use_defaults",
        "SFTPUPLOADER_IGNORE__USE_DEFAULTS",
        "false",
        "false",
    ),
    (
        "ignore.files",
        "SFTPUPLOADER_IGNORE__FILES",
        r#"["a.txt", "b/c.txt"]"#,
        r#"["a.txt", "b/c.txt"]"#,
    ),
    (
        "ignore.patterns",
        "SFTPUPLOADER_IGNORE__PATTERNS",
        r#"['\.tmp$']"#,
        r#"['\.tmp$']"#,
    ),
    (
        "archive.staging_path",
        "SFTPUPLOADER_ARCHIVE__STAGING_PATH",
        "/staging",
        r#""/staging""#,
    ),
    (
        "archive.max_parallel_builds",
        "SFTPUPLOADER_ARCHIVE__MAX_PARALLEL_BUILDS",
        "2",
        "2",
    ),
    (
        "archive.min_free_space_bytes",
        "SFTPUPLOADER_ARCHIVE__MIN_FREE_SPACE_BYTES",
        "1024",
        "1024",
    ),
    (
        "archive.warn_above_bytes",
        "SFTPUPLOADER_ARCHIVE__WARN_ABOVE_BYTES",
        "2048",
        "2048",
    ),
    (
        "archive.rules",
        "SFTPUPLOADER_ARCHIVE__RULES",
        r#"[{ name = "logs", pattern = '\.log$', grouping = "per_rule", archive_name = "{rule}.zip", min_files = 2 }]"#,
        r#"[{ name = "logs", pattern = '\.log$', grouping = "per_rule", archive_name = "{rule}.zip", min_files = 2 }]"#,
    ),
    (
        "scan.min_file_age_seconds",
        "SFTPUPLOADER_SCAN__MIN_FILE_AGE_SECONDS",
        "60",
        "60",
    ),
    (
        "scan.modified_before",
        "SFTPUPLOADER_SCAN__MODIFIED_BEFORE",
        "2026-01-31T00:00:00Z",
        r#""2026-01-31T00:00:00Z""#,
    ),
    (
        "manifest.json_name",
        "SFTPUPLOADER_MANIFEST__JSON_NAME",
        "m.json",
        r#""m.json""#,
    ),
    (
        "manifest.flat_name",
        "SFTPUPLOADER_MANIFEST__FLAT_NAME",
        "m.sha256",
        r#""m.sha256""#,
    ),
    (
        "manifest.write_flat",
        "SFTPUPLOADER_MANIFEST__WRITE_FLAT",
        "true",
        "true",
    ),
    (
        "manifest.in_progress_suffix",
        "SFTPUPLOADER_MANIFEST__IN_PROGRESS_SUFFIX",
        ".busy",
        r#"".busy""#,
    ),
    (
        "upload.max_parallel_uploads",
        "SFTPUPLOADER_UPLOAD__MAX_PARALLEL_UPLOADS",
        "8",
        "8",
    ),
    (
        "upload.verify_after_upload",
        "SFTPUPLOADER_UPLOAD__VERIFY_AFTER_UPLOAD",
        "read_back",
        r#""read_back""#,
    ),
    (
        "upload.rehash_all",
        "SFTPUPLOADER_UPLOAD__REHASH_ALL",
        "true",
        "true",
    ),
    (
        "upload.verify_remote",
        "SFTPUPLOADER_UPLOAD__VERIFY_REMOTE",
        "hash",
        r#""hash""#,
    ),
    (
        "upload.verify_command",
        "SFTPUPLOADER_UPLOAD__VERIFY_COMMAND",
        "shasum -a 256 {path}",
        r#""shasum -a 256 {path}""#,
    ),
    (
        "upload.verify_timeout_seconds",
        "SFTPUPLOADER_UPLOAD__VERIFY_TIMEOUT_SECONDS",
        "99",
        "99",
    ),
    (
        "upload.move_failures_are_errors",
        "SFTPUPLOADER_UPLOAD__MOVE_FAILURES_ARE_ERRORS",
        "true",
        "true",
    ),
    (
        "plan.large_file_warn_mib",
        "SFTPUPLOADER_PLAN__LARGE_FILE_WARN_MIB",
        "500",
        "500",
    ),
    (
        "retry.max_attempts",
        "SFTPUPLOADER_RETRY__MAX_ATTEMPTS",
        "5",
        "5",
    ),
    (
        "retry.base_delay_seconds",
        "SFTPUPLOADER_RETRY__BASE_DELAY_SECONDS",
        "1",
        "1",
    ),
    (
        "retry.max_delay_seconds",
        "SFTPUPLOADER_RETRY__MAX_DELAY_SECONDS",
        "30",
        "30",
    ),
    (
        "state.path",
        "SFTPUPLOADER_STATE__PATH",
        "/srv/state",
        r#""/srv/state""#,
    ),
    (
        "state.access_group",
        "SFTPUPLOADER_STATE__ACCESS_GROUP",
        "uploaders",
        r#""uploaders""#,
    ),
    (
        "state.run_files_retention_days",
        "SFTPUPLOADER_STATE__RUN_FILES_RETENTION_DAYS",
        "30",
        "30",
    ),
    (
        "state.missing_retention_days",
        "SFTPUPLOADER_STATE__MISSING_RETENTION_DAYS",
        "10",
        "10",
    ),
    (
        "state.heartbeat_seconds",
        "SFTPUPLOADER_STATE__HEARTBEAT_SECONDS",
        "10",
        "10",
    ),
    (
        "state.stale_after_seconds",
        "SFTPUPLOADER_STATE__STALE_AFTER_SECONDS",
        "90",
        "90",
    ),
    (
        "state.cancel_poll_seconds",
        "SFTPUPLOADER_STATE__CANCEL_POLL_SECONDS",
        "3",
        "3",
    ),
    (
        "report.directory",
        "SFTPUPLOADER_REPORT__DIRECTORY",
        "/reports",
        r#""/reports""#,
    ),
    (
        "report.format",
        "SFTPUPLOADER_REPORT__FORMAT",
        "csv",
        r#""csv""#,
    ),
    (
        "report.file_name_pattern",
        "SFTPUPLOADER_REPORT__FILE_NAME_PATTERN",
        "r-{runId}.{format}",
        r#""r-{runId}.{format}""#,
    ),
    (
        "logging.level",
        "SFTPUPLOADER_LOGGING__LEVEL",
        "debug",
        r#""debug""#,
    ),
    (
        "logging.directory",
        "SFTPUPLOADER_LOGGING__DIRECTORY",
        "/logs",
        r#""/logs""#,
    ),
    (
        "logging.retain_days",
        "SFTPUPLOADER_LOGGING__RETAIN_DAYS",
        "7",
        "7",
    ),
    (
        "logging.console",
        "SFTPUPLOADER_LOGGING__CONSOLE",
        "never",
        r#""never""#,
    ),
    (
        "logging.format",
        "SFTPUPLOADER_LOGGING__FORMAT",
        "json",
        r#""json""#,
    ),
    ("ui.theme", "SFTPUPLOADER_UI__THEME", "light", r#""light""#),
    (
        "ui.log_level",
        "SFTPUPLOADER_UI__LOG_LEVEL",
        "warn",
        r#""warn""#,
    ),
];

/// Source settings for a Source named "Alpha Data" (key relative to the entry).
const SOURCE: &[(&str, &str, &str, &str)] = &[
    (
        "type",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__TYPE",
        "s3",
        r#""s3""#,
    ),
    (
        "enabled",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__ENABLED",
        "false",
        "false",
    ),
    (
        "directory",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__DIRECTORY",
        "/data/other",
        r#""/data/other""#,
    ),
    (
        "follow_symlinks",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__FOLLOW_SYMLINKS",
        "true",
        "true",
    ),
    (
        "endpoint",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__ENDPOINT",
        "https://s3.example.invalid",
        r#""https://s3.example.invalid""#,
    ),
    (
        "bucket",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__BUCKET",
        "bucket",
        r#""bucket""#,
    ),
    (
        "prefix",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__PREFIX",
        "in/",
        r#""in/""#,
    ),
    (
        "region",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__REGION",
        "region-1",
        r#""region-1""#,
    ),
    (
        "force_path_style",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__FORCE_PATH_STYLE",
        "true",
        "true",
    ),
    (
        "remote_path",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__REMOTE_PATH",
        "alpha",
        r#""alpha""#,
    ),
    (
        "packaging_policy",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__PACKAGING_POLICY",
        "archive",
        r#""archive""#,
    ),
    (
        "profile",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__PROFILE",
        "lab",
        r#""lab""#,
    ),
    (
        "ignore.files",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__IGNORE__FILES",
        r#"["x"]"#,
        r#"["x"]"#,
    ),
    (
        "ignore.patterns",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__IGNORE__PATTERNS",
        r#"['^x/']"#,
        r#"['^x/']"#,
    ),
    (
        "rules",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__RULES",
        r#"[{ kind = "keep", pattern = '\.idx$', companion = "{dir}/data.bin" }]"#,
        r#"[{ kind = "keep", pattern = '\.idx$', companion = "{dir}/data.bin" }]"#,
    ),
    (
        "group_pattern",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__GROUP_PATTERN",
        r#"(?<group>g\d+)"#,
        r#"'(?<group>g\d+)'"#,
    ),
    (
        "run_pattern",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__RUN_PATTERN",
        r#"(?<run>r\d+)"#,
        r#"'(?<run>r\d+)'"#,
    ),
    (
        "scan.min_file_age_seconds",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__SCAN__MIN_FILE_AGE_SECONDS",
        "120",
        "120",
    ),
    (
        "scan.modified_before",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__SCAN__MODIFIED_BEFORE",
        "2026-02-01T12:00:00+01:00",
        r#""2026-02-01T12:00:00+01:00""#,
    ),
    (
        "after_upload.on_success",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__AFTER_UPLOAD__ON_SUCCESS",
        r#"{ action = "move", prefix = "done/" }"#,
        r#"{ action = "move", prefix = "done/" }"#,
    ),
    (
        "after_upload.on_failure",
        "SFTPUPLOADER_SOURCE__ALPHA_DATA__AFTER_UPLOAD__ON_FAILURE",
        r#"{ action = "move", bucket = "b", prefix = "failed/" }"#,
        r#"{ action = "move", bucket = "b", prefix = "failed/" }"#,
    ),
];

fn toml_value(literal: &str) -> Value {
    format!("v = {literal}")
        .parse::<toml::Table>()
        .unwrap()
        .remove("v")
        .unwrap()
}

/// The value at `key` in `table`, with absent table fields read as their
/// default (for comparing inline tables that omit defaults).
fn at<'a>(table: &'a toml::Table, key: &str) -> Option<&'a Value> {
    let mut parts = key.split('.');
    let mut value = table.get(parts.next()?)?;
    for part in parts {
        value = value.as_table()?.get(part)?;
    }
    Some(value)
}

/// True when every field of `expected` appears with the same value in `actual`.
fn contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Table(a), Value::Table(e)) => e
            .iter()
            .all(|(k, v)| a.get(k).is_some_and(|av| contains(av, v))),
        (Value::Array(a), Value::Array(e)) => {
            a.len() == e.len() && a.iter().zip(e).all(|(av, ev)| contains(av, ev))
        }
        _ => actual == expected,
    }
}

#[test]
fn the_settings_table_matches_the_spec() {
    let table: BTreeSet<&str> = SETTINGS.iter().map(|s| s.key).collect();
    let spec: BTreeSet<&str> = GLOBAL.iter().map(|row| row.0).collect();
    assert_eq!(table, spec);
    let table: BTreeSet<&str> = SOURCE_SETTINGS
        .iter()
        .map(|s| s.key)
        .filter(|k| *k != "name")
        .collect();
    let spec: BTreeSet<&str> = SOURCE.iter().map(|row| row.0).collect();
    assert_eq!(table, spec);
}

#[test]
fn every_global_setting_is_set_by_its_environment_variable_and_locked() {
    let env = GLOBAL
        .iter()
        .map(|(_, var, raw, _)| (var.to_string(), raw.to_string()))
        .collect();
    let loaded = load(&ConfigInputs {
        env,
        ..ConfigInputs::default()
    });
    assert!(!loaded.has_errors(), "{:#?}", loaded.problems());
    let config = toml::Table::try_from(loaded.config().unwrap()).unwrap();
    for (key, var, _, expected) in GLOBAL {
        let actual = at(&config, key).unwrap_or_else(|| panic!("{key} missing"));
        assert!(
            contains(actual, &toml_value(expected)),
            "{key}: {actual} != {expected}"
        );
        let origin = loaded.origin(key);
        assert_eq!(origin.layer, Layer::Env, "{key}");
        assert_eq!(origin.detail.as_deref(), Some(*var), "{key}");
        assert!(loaded.is_locked(key), "{key}");
    }
}

#[test]
fn every_source_setting_is_set_by_its_environment_variable_and_locked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "schema_version = 1\n[[source]]\nname = \"Alpha Data\"\ndirectory = \"/data/alpha\"\n",
    )
    .unwrap();
    let env = SOURCE
        .iter()
        .map(|(_, var, raw, _)| (var.to_string(), raw.to_string()))
        .collect();
    let loaded = load(&ConfigInputs {
        machine_config: Some(path),
        env,
        ..ConfigInputs::default()
    });
    assert!(!loaded.has_errors(), "{:#?}", loaded.problems());
    let config = loaded.config().unwrap();
    assert_eq!(config.source.len(), 1);
    let source = toml::Table::try_from(&config.source[0]).unwrap();
    for (key, var, _, expected) in SOURCE {
        let actual = at(&source, key).unwrap_or_else(|| panic!("{key} missing"));
        assert!(
            contains(actual, &toml_value(expected)),
            "{key}: {actual} != {expected}"
        );
        let full = format!("source[Alpha Data].{key}");
        assert_eq!(loaded.origin(&full).detail.as_deref(), Some(*var), "{key}");
        assert!(loaded.is_locked(&full), "{key}");
    }
    assert!(!loaded.is_locked("source[Alpha Data].name"));
}

#[test]
fn the_model_and_the_settings_table_agree() {
    // A document setting every key parses into the model, and the model
    // writes back exactly the keys of the table.
    let mut doc = toml::Table::new();
    doc.insert("schema_version".into(), Value::Integer(1));
    for (key, _, _, value) in GLOBAL {
        let (section, leaf) = key.split_once('.').unwrap();
        doc.entry(section)
            .or_insert_with(|| Value::Table(toml::Table::new()))
            .as_table_mut()
            .unwrap()
            .insert(leaf.into(), toml_value(value));
    }
    let mut source = toml::Table::new();
    source.insert("name".into(), Value::String("alpha".into()));
    for (key, _, _, value) in SOURCE {
        match key.split_once('.') {
            Some((section, leaf)) => {
                source
                    .entry(section)
                    .or_insert_with(|| Value::Table(toml::Table::new()))
                    .as_table_mut()
                    .unwrap()
                    .insert(leaf.into(), toml_value(value));
            }
            None => {
                source.insert(key.to_string(), toml_value(value));
            }
        }
    }
    doc.insert("source".into(), Value::Array(vec![Value::Table(source)]));

    let config = Config::from_toml_str(&toml::to_string(&doc).unwrap()).unwrap();
    let written = toml::Table::try_from(&config).unwrap();

    let mut keys = BTreeSet::new();
    for (section, value) in &written {
        match (section.as_str(), value) {
            ("schema_version", _) => {}
            ("source", Value::Array(entries)) => {
                for (key, value) in entries[0].as_table().unwrap() {
                    match value {
                        Value::Table(t) => {
                            for leaf in t.keys() {
                                keys.insert(format!("source.{key}.{leaf}"));
                            }
                        }
                        _ => {
                            keys.insert(format!("source.{key}"));
                        }
                    }
                }
            }
            (_, Value::Table(t)) => {
                for leaf in t.keys() {
                    keys.insert(format!("{section}.{leaf}"));
                }
            }
            _ => panic!("unexpected top-level key {section}"),
        }
    }
    let expected: BTreeSet<String> = SETTINGS
        .iter()
        .map(|s| s.key.to_string())
        .chain(SOURCE_SETTINGS.iter().map(|s| format!("source.{}", s.key)))
        .collect();
    assert_eq!(keys, expected);
}
