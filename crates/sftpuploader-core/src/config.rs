//! Configuration model.
//!
//! Minimal for now: only what a first Run needs. Ticket #24 adds the full
//! settings table (docs/spec/parity-and-cli.md), layering and validation.
//! Keys are `snake_case`, enums lowercase `snake_case`, unknown keys are errors.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The merged configuration a Run uses.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub schema_version: Option<u32>,
    #[serde(default)]
    pub sftp: SftpConfig,
    #[serde(default)]
    pub source: Vec<SourceConfig>,
    #[serde(default)]
    pub manifest: ManifestConfig,
    #[serde(default)]
    pub archive: ArchiveConfig,
}

/// `[sftp]`: the Destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SftpConfig {
    pub host: Option<String>,
    pub port: u16,
    pub username: Option<String>,
    pub remote_root: String,
    pub upload_strategy: UploadStrategy,
}

impl Default for SftpConfig {
    fn default() -> Self {
        Self {
            host: None,
            port: 22,
            username: None,
            remote_root: "/".into(),
            upload_strategy: UploadStrategy::default(),
        }
    }
}

/// `sftp.upload_strategy`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadStrategy {
    /// Upload to `<name>.part`, then rename over the final name.
    #[default]
    PartThenRename,
    /// Write straight to the final name.
    Direct,
}

/// One `[[source]]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceConfig {
    pub name: String,
    #[serde(rename = "type", default)]
    pub source_type: SourceType,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The directory of a `directory` Source.
    #[serde(default)]
    pub directory: Option<PathBuf>,
    /// Remote Path; relative values are under `sftp.remote_root`.
    #[serde(default)]
    pub remote_path: Option<String>,
}

fn yes() -> bool {
    true
}

/// `source.type`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceType {
    #[default]
    Directory,
    S3,
}

/// `[manifest]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ManifestConfig {
    pub json_name: String,
}

impl Default for ManifestConfig {
    fn default() -> Self {
        Self {
            json_name: "manifest.json".into(),
        }
    }
}

/// `[archive]`: Archive building and the legacy `archive.rules`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ArchiveConfig {
    /// Where Archives are built; a Run uses its own subfolder and removes
    /// it at the end. Default: a folder in the system temporary directory.
    pub staging_path: Option<PathBuf>,
    /// Legacy Archive rules, first match wins (see [`crate::archive`]).
    pub rules: Vec<LegacyArchiveRule>,
}

/// One `[[archive.rules]]` entry (the .NET rule shape).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyArchiveRule {
    pub name: String,
    /// Case-insensitive regex searched in the Source-relative path.
    pub pattern: String,
    pub grouping: ArchiveGrouping,
    /// Template with `{rule}`, `{dir}` and `{date}`.
    #[serde(default = "default_archive_name")]
    pub archive_name: String,
    /// Groups with fewer files stay individual files.
    #[serde(default = "one")]
    pub min_files: u32,
}

fn default_archive_name() -> String {
    "{rule}-{dir}.zip".into()
}

fn one() -> u32 {
    1
}

/// `archive.rules[].grouping`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveGrouping {
    /// One Archive per rule and directory; entry names relative to it.
    PerDirectory,
    /// One Archive per rule; entry names are full Source-relative paths.
    PerRule,
}

/// A configuration file that cannot be read as a [`Config`].
#[derive(Debug)]
pub struct ConfigError(pub(crate) String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Parses one TOML document (no layering yet).
    pub fn from_toml_str(text: &str) -> Result<Self, ConfigError> {
        toml::from_str(text).map_err(|e| ConfigError(e.to_string()))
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
