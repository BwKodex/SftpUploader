//! Read-only views of the configuration for the shell and the Upload screen,
//! the theme setting (`ui.theme`) and accepted host keys
//! (`sftp.host_key_fingerprint`), both saved as User Overrides.

use serde::{Deserialize, Serialize};
use sftpuploader_core::config::{
    Config, ConfigInputs, PackagingPolicy, Problem, Rule, SourceConfig, SourceType, Theme, load,
};

use crate::hub::AppError;

/// What the shell and Help need: version, theme and where releases are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub theme: Theme,
    /// The project's releases page (no auto-update in v1).
    pub releases_url: String,
}

/// The Upload screen's configuration: the Sources to check, the
/// Destination, and whatever stops a Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct UploadView {
    pub sources: Vec<SourceView>,
    /// `host:port`, `None` when no host is configured.
    pub destination: Option<String>,
    /// Configuration problems (errors stop a Run).
    pub problems: Vec<Problem>,
    pub data_dir: String,
    /// False when the Data Directory does not exist yet.
    pub data_dir_ready: bool,
}

/// One Source with its read-only rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    pub name: String,
    pub enabled: bool,
    pub kind: SourceType,
    pub policy: PackagingPolicy,
    /// Where it goes on the server (absolute).
    pub remote_path: String,
    pub profile: Option<String>,
    pub rules: Vec<Rule>,
    pub ignore_patterns: Vec<String>,
    pub group_pattern: Option<String>,
    pub run_pattern: Option<String>,
}

impl SourceView {
    fn of(config: &Config, source: &SourceConfig) -> Self {
        Self {
            name: source.name.clone(),
            enabled: source.enabled,
            kind: source.source_type,
            policy: source.packaging_policy,
            remote_path: config.remote_path_of(source),
            profile: source.profile.clone(),
            rules: source.rules.clone(),
            ignore_patterns: source.ignore.patterns.clone(),
            group_pattern: source.group_pattern.clone(),
            run_pattern: source.run_pattern.clone(),
        }
    }
}

/// The project's releases page (there is no auto-update in v1).
pub const RELEASES_URL: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");

pub fn app_info(inputs: &ConfigInputs) -> AppInfo {
    let loaded = load(inputs);
    AppInfo {
        version: sftpuploader_engine::TOOL_VERSION.to_owned(),
        theme: loaded.config().map(|c| c.ui.theme).unwrap_or_default(),
        releases_url: RELEASES_URL.to_owned(),
    }
}

pub fn upload_view(inputs: &ConfigInputs) -> UploadView {
    let loaded = load(inputs);
    let problems = loaded.problems().to_vec();
    let config = loaded.config().cloned().unwrap_or_default();
    let data_dir = config.data_dir();
    UploadView {
        sources: config
            .source
            .iter()
            .map(|s| SourceView::of(&config, s))
            .collect(),
        destination: config
            .sftp
            .host
            .as_ref()
            .map(|host| format!("{host}:{}", config.sftp.port)),
        problems,
        data_dir_ready: data_dir.is_dir(),
        data_dir: data_dir.display().to_string(),
    }
}

/// Saves `ui.theme` in the User Overrides (a per-user choice).
pub fn set_theme(inputs: &ConfigInputs, theme: Theme) -> Result<(), AppError> {
    crate::settings::save_for_user(inputs, "ui.theme", theme_name(theme).into())
}

/// Saves an accepted host key as `sftp.host_key_fingerprint` in the User
/// Overrides: the account's own pin (Settings can move it to the Machine
/// Config).
pub fn save_host_key(inputs: &ConfigInputs, fingerprint: &str) -> Result<(), AppError> {
    crate::settings::save_for_user(inputs, "sftp.host_key_fingerprint", fingerprint.into())
}

fn theme_name(theme: Theme) -> &'static str {
    match theme {
        Theme::Dark => "dark",
        Theme::Light => "light",
        Theme::System => "system",
    }
}
