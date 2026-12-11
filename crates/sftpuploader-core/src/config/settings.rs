//! The settings table: every key path, its type and its environment name.
//!
//! [`SETTINGS`] holds the global keys (`sftp.port`, `upload.max_parallel_uploads`,
//! ...) and [`SOURCE_SETTINGS`] the keys of one `[[source]]` entry (`directory`,
//! `ignore.patterns`, ...). Validation, environment variables and flags all
//! go through these tables, so adding a setting means adding a model field
//! (config/mod.rs) and a row here; `tests/config_settings.rs` fails until
//! both agree.

/// The value type of a setting, as checked at load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    String,
    Path,
    Bool,
    /// An integer in `min..=max`.
    Int {
        min: i64,
        max: i64,
    },
    /// One of these lowercase `snake_case` values.
    Enum(&'static [&'static str]),
    /// A list of plain strings (exact paths).
    StringList,
    /// A regex in the Rust `regex` dialect, optionally required to have a
    /// named capture group.
    Pattern {
        capture: Option<&'static str>,
    },
    /// A list of regexes.
    PatternList,
    /// An RFC 3339 timestamp with an offset (TOML date-time or string).
    Timestamp,
    /// An inline table with these fields.
    Table(&'static [Field]),
    /// An array of tables with these fields.
    TableList(&'static [Field]),
}

/// A field of a [`Kind::Table`] or [`Kind::TableList`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
}

/// One row of the settings table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    /// The TOML key path (`section.key`; relative to the entry for Source
    /// settings).
    pub key: &'static str,
    pub kind: Kind,
}

/// The prefix of every environment variable the tool reads.
pub const ENV_PREFIX: &str = "SFTPUPLOADER_";

/// The environment variable of a global setting: `SFTPUPLOADER_` plus the key
/// path uppercased with `.` replaced by `__`
/// (`upload.max_parallel_uploads` -> `SFTPUPLOADER_UPLOAD__MAX_PARALLEL_UPLOADS`).
pub fn env_name(key: &str) -> String {
    format!(
        "{ENV_PREFIX}{}",
        key.to_ascii_uppercase().replace('.', "__")
    )
}

/// The environment variable of a Source setting:
/// `SFTPUPLOADER_SOURCE__<SOURCE>__<KEY>`, where `<SOURCE>` is the Source name
/// uppercased with every character other than `A-Z0-9` replaced by `_` (as
/// for the S3 secret names).
pub fn source_env_name(source: &str, key: &str) -> String {
    format!(
        "{ENV_PREFIX}SOURCE__{}__{}",
        env_source_name(source),
        key.to_ascii_uppercase().replace('.', "__")
    )
}

/// A Source name as it appears in environment variable names.
pub fn env_source_name(source: &str) -> String {
    source
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Looks up a global setting by key path.
pub fn setting(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.key == key)
}

/// Looks up a Source setting by key path (relative to the entry).
pub fn source_setting(key: &str) -> Option<&'static Setting> {
    SOURCE_SETTINGS.iter().find(|s| s.key == key)
}

/// Global keys whose lists concatenate across Machine Config and User Overrides.
pub(crate) const CONCAT: &[&str] = &["ignore.files", "ignore.patterns", "archive.rules"];
/// Source keys whose lists concatenate.
pub(crate) const SOURCE_CONCAT: &[&str] = &["ignore.files", "ignore.patterns", "rules"];

/// A key path as the settings editor and the UIs write it: a global key
/// (`sftp.port`) or a Source key (`source[alpha].directory`). `source[]`
/// (no name) stands for a Source setting of no particular Source, such as a
/// profile's `group_pattern`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingKey<'a> {
    /// The Source name of a Source key.
    pub source: Option<&'a str>,
    /// The key relative to its table (the Source entry for Source keys);
    /// empty for `source[alpha]` itself.
    pub rel: &'a str,
}

impl<'a> SettingKey<'a> {
    pub fn parse(key: &'a str) -> Self {
        let source = key.strip_prefix("source[").and_then(|rest| {
            let close = rest.find(']')?;
            let after = &rest[close + 1..];
            let rel = if after.is_empty() {
                ""
            } else {
                after.strip_prefix('.')?
            };
            Some((&rest[..close], rel))
        });
        match source {
            Some((name, rel)) => SettingKey {
                source: Some(name),
                rel,
            },
            None => SettingKey {
                source: None,
                rel: key,
            },
        }
    }

    /// The row of the settings table, if the key names one.
    pub fn setting(&self) -> Option<&'static Setting> {
        match self.source {
            Some(_) => source_setting(self.rel),
            None => setting(self.rel),
        }
    }

    pub fn kind(&self) -> Option<Kind> {
        self.setting().map(|s| s.kind)
    }

    /// Whether the value is a list that concatenates across the layers
    /// (edited item by item).
    pub fn is_list(&self) -> bool {
        match self.source {
            Some(_) => SOURCE_CONCAT.contains(&self.rel),
            None => CONCAT.contains(&self.rel),
        }
    }

    /// The named capture a pattern setting must have (`group_pattern` needs
    /// `group`).
    pub fn required_capture(&self) -> Option<&'static str> {
        match self.kind()? {
            Kind::Pattern { capture } => capture,
            _ => None,
        }
    }
}

impl std::fmt::Display for SettingKey<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.source, self.rel) {
            (Some(name), "") => write!(f, "source[{name}]"),
            (Some(name), rel) => write!(f, "source[{name}].{rel}"),
            (None, rel) => f.write_str(rel),
        }
    }
}

const U16: i64 = u16::MAX as i64;
const U32: i64 = u32::MAX as i64;
const U64: i64 = i64::MAX;

const fn int(min: i64, max: i64) -> Kind {
    Kind::Int { min, max }
}

const fn s(key: &'static str, kind: Kind) -> Setting {
    Setting { key, kind }
}

const fn field(name: &'static str, kind: Kind, required: bool) -> Field {
    Field {
        name,
        kind,
        required,
    }
}

const VERIFICATION: Kind = Kind::Enum(&["off", "size", "hash", "read_back"]);
const LOG_LEVEL: Kind = Kind::Enum(&["error", "warn", "info", "debug", "trace"]);
const PATTERN: Kind = Kind::Pattern { capture: None };

const AFTER_UPLOAD_ACTION: Kind = Kind::Table(&[
    field("action", Kind::Enum(&["none", "move"]), false),
    field("path", Kind::String, false),
    field("bucket", Kind::String, false),
    field("prefix", Kind::String, false),
]);

/// `[[source.rules]]`: Ignore, Keep and Archive rules (docs/spec/packaging.md).
const RULES: Kind = Kind::TableList(&[
    field("kind", Kind::Enum(&["ignore", "keep", "archive"]), true),
    field("pattern", PATTERN, true),
    field("name", Kind::String, false),
    field("companion", Kind::String, false),
]);

/// `[[archive.rules]]`: legacy Archive rules.
const LEGACY_ARCHIVE_RULES: Kind = Kind::TableList(&[
    field("name", Kind::String, true),
    field("pattern", PATTERN, true),
    field(
        "grouping",
        Kind::Enum(&["per_directory", "per_rule"]),
        false,
    ),
    field("archive_name", Kind::String, false),
    field("min_files", int(1, U32), false),
]);

/// Every global setting (docs/spec/parity-and-cli.md, settings table).
pub static SETTINGS: &[Setting] = &[
    // [sftp]: the Destination
    s("sftp.host", Kind::String),
    s("sftp.port", int(1, U16)),
    s("sftp.username", Kind::String),
    s("sftp.auth_method", Kind::Enum(&["password", "private_key"])),
    s("sftp.private_key_path", Kind::Path),
    s("sftp.host_key_fingerprint", Kind::String),
    s("sftp.remote_root", Kind::String),
    s(
        "sftp.remote_access",
        Kind::Enum(&["auto", "read_write", "write_only"]),
    ),
    s(
        "sftp.upload_strategy",
        Kind::Enum(&["part_then_rename", "direct"]),
    ),
    s("sftp.connect_timeout_seconds", int(1, U64)),
    s("sftp.keep_alive_seconds", int(0, U64)),
    s(
        "sftp.key_exchange",
        Kind::Enum(&["prefer", "require", "classical"]),
    ),
    // [ignore]
    s("ignore.use_defaults", Kind::Bool),
    s("ignore.files", Kind::StringList),
    s("ignore.patterns", Kind::PatternList),
    // [archive]
    s("archive.staging_path", Kind::Path),
    s("archive.max_parallel_builds", int(1, U32)),
    s("archive.min_free_space_bytes", int(0, U64)),
    s("archive.warn_above_bytes", int(0, U64)),
    s("archive.rules", LEGACY_ARCHIVE_RULES),
    // [scan]
    s("scan.min_file_age_seconds", int(0, U64)),
    s("scan.modified_before", Kind::Timestamp),
    // [manifest]
    s("manifest.json_name", Kind::String),
    s("manifest.flat_name", Kind::String),
    s("manifest.write_flat", Kind::Bool),
    s("manifest.in_progress_suffix", Kind::String),
    // [upload]
    s("upload.max_parallel_uploads", int(1, U32)),
    s("upload.verify_after_upload", VERIFICATION),
    s("upload.rehash_all", Kind::Bool),
    s("upload.verify_remote", VERIFICATION),
    s("upload.verify_command", Kind::String),
    s("upload.verify_timeout_seconds", int(1, U64)),
    s("upload.move_failures_are_errors", Kind::Bool),
    // [plan]
    s("plan.large_file_warn_mib", int(0, U64)),
    // [retry]
    s("retry.max_attempts", int(1, U32)),
    s("retry.base_delay_seconds", int(0, U64)),
    s("retry.max_delay_seconds", int(0, U64)),
    // [state]
    s("state.path", Kind::Path),
    s("state.access_group", Kind::String),
    s("state.run_files_retention_days", int(1, U32)),
    s("state.missing_retention_days", int(1, U32)),
    s("state.heartbeat_seconds", int(1, U64)),
    s("state.stale_after_seconds", int(1, U64)),
    s("state.cancel_poll_seconds", int(1, U64)),
    // [report]
    s("report.directory", Kind::Path),
    s("report.format", Kind::Enum(&["json", "csv"])),
    s("report.file_name_pattern", Kind::String),
    // [logging]
    s("logging.level", LOG_LEVEL),
    s("logging.directory", Kind::Path),
    s("logging.retain_days", int(1, U32)),
    s("logging.console", Kind::Enum(&["auto", "always", "never"])),
    s("logging.format", Kind::Enum(&["text", "json"])),
    // [ui]
    s("ui.theme", Kind::Enum(&["dark", "light", "system"])),
    s("ui.log_level", LOG_LEVEL),
];

/// Every setting of one `[[source]]` entry.
pub static SOURCE_SETTINGS: &[Setting] = &[
    s("name", Kind::String),
    s("type", Kind::Enum(&["directory", "s3"])),
    s("enabled", Kind::Bool),
    s("directory", Kind::Path),
    s("follow_symlinks", Kind::Bool),
    s("endpoint", Kind::String),
    s("bucket", Kind::String),
    s("prefix", Kind::String),
    s("region", Kind::String),
    s("force_path_style", Kind::Bool),
    s("remote_path", Kind::String),
    s("packaging_policy", Kind::Enum(&["upload", "archive"])),
    s("profile", Kind::String),
    s("ignore.files", Kind::StringList),
    s("ignore.patterns", Kind::PatternList),
    s("rules", RULES),
    s(
        "group_pattern",
        Kind::Pattern {
            capture: Some("group"),
        },
    ),
    s(
        "run_pattern",
        Kind::Pattern {
            capture: Some("run"),
        },
    ),
    s("scan.min_file_age_seconds", int(0, U64)),
    s("scan.modified_before", Kind::Timestamp),
    s("after_upload.on_success", AFTER_UPLOAD_ACTION),
    s("after_upload.on_failure", AFTER_UPLOAD_ACTION),
];
