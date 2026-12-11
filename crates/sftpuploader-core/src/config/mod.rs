//! Configuration: the model, the settings table, layering and validation.
//!
//! - [`Config`] (this file) is the merged model a Run uses. Every setting of
//!   the spec's settings table (docs/spec/parity-and-cli.md) is a field here.
//! - [`settings::SETTINGS`] lists every key path with its type. It drives
//!   validation (unknown keys, types, enum values, suggestions) and the
//!   environment variable names. A test keeps it and the model in step.
//! - [`load`] reads the layers (defaults, Machine Config, User Overrides,
//!   environment, flags), merges them, validates them and records where each
//!   setting came from, so a setting from the environment or a flag is a
//!   Locked Setting.
//!
//! Keys are `snake_case`, enums lowercase `snake_case`, unknown keys are errors.

pub mod edit;
mod layers;
pub mod paths;
pub mod settings;
mod validate;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

pub use layers::{ConfigInputs, FlagSetting, Layer, LoadedConfig, Origin, load};
pub(crate) use validate::compile as compile_pattern;
pub use validate::{Problem, Severity, check_pattern};

/// The newest `schema_version` this tool understands.
pub const SCHEMA_VERSION: u32 = 1;

/// The merged configuration a Run uses.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub schema_version: Option<u32>,
    pub sftp: SftpConfig,
    pub source: Vec<SourceConfig>,
    pub ignore: IgnoreConfig,
    pub archive: ArchiveConfig,
    pub scan: ScanConfig,
    pub manifest: ManifestConfig,
    pub upload: UploadConfig,
    pub plan: PlanConfig,
    pub retry: RetryConfig,
    pub state: StateConfig,
    pub report: ReportConfig,
    pub logging: LoggingConfig,
    pub ui: UiConfig,
}

/// Declares a lowercase `snake_case` settings enum with its default.
macro_rules! settings_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($(#[$vmeta])* $variant),*
        }
    };
}

/// `[sftp]`: the Destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SftpConfig {
    pub host: Option<String>,
    pub port: u16,
    pub username: Option<String>,
    pub auth_method: AuthMethod,
    pub private_key_path: Option<PathBuf>,
    /// SHA256 or MD5 form; none means prompt on first connection.
    pub host_key_fingerprint: Option<String>,
    pub remote_root: String,
    pub remote_access: RemoteAccess,
    pub upload_strategy: UploadStrategy,
    pub connect_timeout_seconds: u64,
    pub keep_alive_seconds: u64,
    pub key_exchange: KeyExchange,
}

impl Default for SftpConfig {
    fn default() -> Self {
        Self {
            host: None,
            port: 22,
            username: None,
            auth_method: AuthMethod::default(),
            private_key_path: None,
            host_key_fingerprint: None,
            remote_root: "/".into(),
            remote_access: RemoteAccess::default(),
            upload_strategy: UploadStrategy::default(),
            connect_timeout_seconds: 30,
            keep_alive_seconds: 30,
            key_exchange: KeyExchange::default(),
        }
    }
}

settings_enum!(
    /// `sftp.auth_method`.
    AuthMethod { #[default] Password, PrivateKey }
);
settings_enum!(
    /// `sftp.remote_access`.
    RemoteAccess { #[default] Auto, ReadWrite, WriteOnly }
);
settings_enum!(
    /// `sftp.upload_strategy`: `part_then_rename` uploads to `<name>.part`
    /// then renames over the final name; `direct` writes the final name.
    UploadStrategy { #[default] PartThenRename, Direct }
);
settings_enum!(
    /// `sftp.key_exchange`: post-quantum hybrid key exchange.
    KeyExchange { #[default] Prefer, Require, Classical }
);

/// One `[[source]]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceConfig {
    /// Required and unique; [`load`] reports a missing one.
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub source_type: SourceType,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The directory of a `directory` Source.
    #[serde(default)]
    pub directory: Option<PathBuf>,
    #[serde(default)]
    pub follow_symlinks: bool,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub force_path_style: bool,
    /// Remote Path; relative values are under `sftp.remote_root`.
    #[serde(default)]
    pub remote_path: Option<String>,
    #[serde(default)]
    pub packaging_policy: PackagingPolicy,
    /// Packaging profile name.
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub ignore: SourceIgnoreConfig,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub group_pattern: Option<String>,
    #[serde(default)]
    pub run_pattern: Option<String>,
    #[serde(default)]
    pub scan: SourceScanConfig,
    #[serde(default)]
    pub after_upload: AfterUploadConfig,
}

fn yes() -> bool {
    true
}

impl SourceConfig {
    /// A `directory` Source with every other setting at its default.
    pub fn directory(name: impl Into<String>, directory: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            source_type: SourceType::Directory,
            enabled: true,
            directory: Some(directory.into()),
            follow_symlinks: false,
            endpoint: None,
            bucket: None,
            prefix: None,
            region: None,
            force_path_style: false,
            remote_path: None,
            packaging_policy: PackagingPolicy::default(),
            profile: None,
            ignore: SourceIgnoreConfig::default(),
            rules: Vec::new(),
            group_pattern: None,
            run_pattern: None,
            scan: SourceScanConfig::default(),
            after_upload: AfterUploadConfig::default(),
        }
    }
}

settings_enum!(
    /// `source.type`.
    SourceType { #[default] Directory, S3 }
);
settings_enum!(
    /// `source.packaging_policy`.
    PackagingPolicy { #[default] Upload, Archive }
);

/// `source.ignore`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SourceIgnoreConfig {
    /// Exact Source-relative paths.
    pub files: Vec<String>,
    /// Regexes on the Source-relative path.
    pub patterns: Vec<String>,
}

/// One `[[source.rules]]` entry (docs/spec/packaging.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub kind: RuleKind,
    /// Regex on the Source-relative path (case-insensitive, linear-time dialect).
    pub pattern: String,
    /// Archive rules: the `{rule}` placeholder value.
    #[serde(default)]
    pub name: Option<String>,
    /// Keep rules: path template naming the companion's data file.
    #[serde(default)]
    pub companion: Option<String>,
}

settings_enum!(
    /// `source.rules[].kind`.
    RuleKind { #[default] Ignore, Keep, Archive }
);

/// `source.scan`: overrides of the global `[scan]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SourceScanConfig {
    pub min_file_age_seconds: Option<u64>,
    #[serde(with = "timestamp")]
    pub modified_before: Option<OffsetDateTime>,
}

/// `source.after_upload`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AfterUploadConfig {
    pub on_success: AfterUploadAction,
    pub on_failure: AfterUploadAction,
}

/// `{ action = "none"|"move", path, bucket, prefix }`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields, default)]
pub struct AfterUploadAction {
    pub action: AfterUploadKind,
    pub path: Option<String>,
    pub bucket: Option<String>,
    pub prefix: Option<String>,
}

settings_enum!(
    /// `after_upload.*.action`.
    AfterUploadKind { #[default] None, Move }
);

/// Global `[ignore]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct IgnoreConfig {
    /// The built-in junk patterns (such as `.DS_Store`).
    pub use_defaults: bool,
    pub files: Vec<String>,
    pub patterns: Vec<String>,
}

impl Default for IgnoreConfig {
    fn default() -> Self {
        Self {
            use_defaults: true,
            files: Vec::new(),
            patterns: Vec::new(),
        }
    }
}

/// `[archive]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ArchiveConfig {
    /// None means automatic (under the Data Directory).
    pub staging_path: Option<PathBuf>,
    pub max_parallel_builds: u32,
    pub min_free_space_bytes: u64,
    pub warn_above_bytes: u64,
    /// Legacy Archive rules.
    pub rules: Vec<LegacyArchiveRule>,
}

impl Default for ArchiveConfig {
    fn default() -> Self {
        Self {
            staging_path: None,
            max_parallel_builds: 1,
            min_free_space_bytes: 1_073_741_824,
            warn_above_bytes: 53_687_091_200,
            rules: Vec::new(),
        }
    }
}

/// One `[[archive.rules]]` (legacy, as in .NET).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyArchiveRule {
    pub name: String,
    /// Case-insensitive regex on the Source-relative path.
    pub pattern: String,
    #[serde(default)]
    pub grouping: ArchiveGrouping,
    #[serde(default = "default_archive_name")]
    pub archive_name: String,
    #[serde(default = "one")]
    pub min_files: u32,
}

fn default_archive_name() -> String {
    "{rule}-{dir}.zip".into()
}

fn one() -> u32 {
    1
}

settings_enum!(
    /// `archive.rules[].grouping`.
    ArchiveGrouping { #[default] PerDirectory, PerRule }
);

/// Global `[scan]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ScanConfig {
    pub min_file_age_seconds: u64,
    #[serde(with = "timestamp")]
    pub modified_before: Option<OffsetDateTime>,
}

/// `[manifest]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ManifestConfig {
    pub json_name: String,
    pub flat_name: String,
    pub write_flat: bool,
    pub in_progress_suffix: String,
}

impl Default for ManifestConfig {
    fn default() -> Self {
        Self {
            json_name: "manifest.json".into(),
            flat_name: "manifest.sha256".into(),
            write_flat: false,
            in_progress_suffix: ".inprogress".into(),
        }
    }
}

/// `[upload]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UploadConfig {
    pub max_parallel_uploads: u32,
    pub verify_after_upload: Verification,
    pub rehash_all: bool,
    pub verify_remote: Verification,
    /// Contains `{path}`.
    pub verify_command: String,
    pub verify_timeout_seconds: u64,
    pub move_failures_are_errors: bool,
}

impl Default for UploadConfig {
    fn default() -> Self {
        Self {
            max_parallel_uploads: 3,
            verify_after_upload: Verification::Off,
            rehash_all: false,
            verify_remote: Verification::Off,
            verify_command: "sha256sum -- {path}".into(),
            verify_timeout_seconds: 3600,
            move_failures_are_errors: false,
        }
    }
}

settings_enum!(
    /// `upload.verify_after_upload`, `upload.verify_remote`.
    Verification { #[default] Off, Size, Hash, ReadBack }
);

/// `[plan]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PlanConfig {
    pub large_file_warn_mib: u64,
}

impl Default for PlanConfig {
    fn default() -> Self {
        Self {
            large_file_warn_mib: 100,
        }
    }
}

/// `[retry]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RetryConfig {
    pub max_attempts: u32,
    pub base_delay_seconds: u64,
    pub max_delay_seconds: u64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay_seconds: 2,
            max_delay_seconds: 60,
        }
    }
}

/// `[state]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct StateConfig {
    /// The Data Directory; None means the OS default ([`paths::default_data_dir`]).
    pub path: Option<PathBuf>,
    /// None means the OS default.
    pub access_group: Option<String>,
    pub run_files_retention_days: u32,
    pub missing_retention_days: u32,
    pub heartbeat_seconds: u64,
    pub stale_after_seconds: u64,
    pub cancel_poll_seconds: u64,
}

impl Default for StateConfig {
    fn default() -> Self {
        Self {
            path: None,
            access_group: None,
            run_files_retention_days: 180,
            missing_retention_days: 90,
            heartbeat_seconds: 15,
            stale_after_seconds: 60,
            cancel_poll_seconds: 5,
        }
    }
}

/// `[report]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ReportConfig {
    /// None means automatic.
    pub directory: Option<PathBuf>,
    pub format: ReportFormat,
    pub file_name_pattern: String,
}

impl Default for ReportConfig {
    fn default() -> Self {
        Self {
            directory: None,
            format: ReportFormat::Json,
            file_name_pattern: "run-{runId}.{format}".into(),
        }
    }
}

settings_enum!(
    /// `report.format`.
    ReportFormat { #[default] Json, Csv }
);

/// `[logging]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LoggingConfig {
    pub level: LogLevel,
    /// None means the per-account log folder.
    pub directory: Option<PathBuf>,
    pub retain_days: u32,
    pub console: ConsoleMode,
    pub format: LogFormat,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: LogLevel::Info,
            directory: None,
            retain_days: 14,
            console: ConsoleMode::Auto,
            format: LogFormat::Text,
        }
    }
}

settings_enum!(
    /// `logging.level`, `ui.log_level`.
    LogLevel { Error, Warn, #[default] Info, Debug, Trace }
);
settings_enum!(
    /// `logging.console`.
    ConsoleMode { #[default] Auto, Always, Never }
);
settings_enum!(
    /// `logging.format`.
    LogFormat { #[default] Text, Json }
);

/// `[ui]` (GUI only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UiConfig {
    pub theme: Theme,
    pub log_level: LogLevel,
}

settings_enum!(
    /// `ui.theme`.
    Theme { #[default] Dark, Light, System }
);

/// A configuration document that cannot be read as a [`Config`].
#[derive(Debug)]
pub struct ConfigError(pub(crate) String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Parses one TOML document strictly, without layering or the checks of
    /// [`load`] (handy for tests and fixtures).
    pub fn from_toml_str(text: &str) -> Result<Self, ConfigError> {
        toml::from_str(text).map_err(|e| ConfigError(e.to_string()))
    }

    /// The Data Directory: `state.path` (which `--data-dir` and
    /// `SFTPUPLOADER_STATE__PATH` set) or the OS default.
    pub fn data_dir(&self) -> PathBuf {
        self.state
            .path
            .clone()
            .unwrap_or_else(|| paths::default_data_dir(&|name| std::env::var(name).ok()))
    }

    /// The Remote Path of a Source: `remote_root/<name>` by default; a
    /// relative `remote_path` is joined to the root, an absolute one is used
    /// as is. Placeholders such as `{date}` are not expanded yet.
    pub fn remote_path_of(&self, source: &SourceConfig) -> String {
        match &source.remote_path {
            Some(path) if path.starts_with('/') => path.trim_end_matches('/').to_string(),
            Some(path) => join_remote(&self.sftp.remote_root, path),
            None => join_remote(&self.sftp.remote_root, &source.name),
        }
    }
}

/// Joins remote (POSIX) path segments with exactly one `/` between them.
pub fn join_remote(base: &str, rest: &str) -> String {
    let base = base.trim_end_matches('/');
    let rest = rest.trim_matches('/');
    match (base.is_empty(), rest.is_empty()) {
        (_, true) if base.is_empty() => "/".into(),
        (_, true) => base.into(),
        (true, false) => format!("/{rest}"),
        (false, false) => format!("{base}/{rest}"),
    }
}

/// Timestamps: a TOML offset date-time or an RFC 3339 string; written as an
/// RFC 3339 string.
mod timestamp {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use time::OffsetDateTime;
    use time::format_description::well_known::Rfc3339;

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Datetime(toml::value::Datetime),
        Text(String),
    }

    pub fn parse(text: &str) -> Result<OffsetDateTime, String> {
        OffsetDateTime::parse(text, &Rfc3339)
            .map_err(|_| format!("`{text}` is not an RFC 3339 timestamp with an offset"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<OffsetDateTime>, D::Error> {
        let text = match Option::<Raw>::deserialize(deserializer)? {
            None => return Ok(None),
            Some(Raw::Datetime(dt)) => dt.to_string(),
            Some(Raw::Text(text)) => text,
        };
        parse(&text).map(Some).map_err(D::Error::custom)
    }

    pub fn serialize<S: Serializer>(
        value: &Option<OffsetDateTime>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(value) => serializer
                .serialize_str(&value.format(&Rfc3339).map_err(serde::ser::Error::custom)?),
            None => serializer.serialize_none(),
        }
    }
}
