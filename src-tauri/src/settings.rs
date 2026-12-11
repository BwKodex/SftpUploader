//! The Settings screen's backend: layered settings with one validated save,
//! the pattern check, packaging profiles, Secrets (write-only), logging and
//! the Diagnostics Bundle. Tauri-free, so it is tested directly.
//!
//! Every configuration write of the app goes through the shared settings
//! editor (`sftpuploader_core::config::edit`) and [`Settings::save`]: the
//! Settings screen's batch, the theme toggle and an accepted host key.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use sftpuploader_core::config::edit::{
    EditError, SaveError, SettingsEditor, required_capture, test_pattern,
};
use sftpuploader_core::config::settings::{Kind, SETTINGS, SOURCE_SETTINGS, source_setting};
use sftpuploader_core::config::{
    Config, ConfigInputs, Layer, LogLevel, Problem, Rule, Severity, SourceType,
};
use sftpuploader_core::profile::{
    LoadedProfile, MaskPattern, Profile, ProfileError, ProfileScope, ProfileStore, check_sources,
};
use sftpuploader_engine::diagnostics::{self, Bundle, DiagnosticsContext};
use sftpuploader_engine::logging::{LogHandle, Redactor, config_secret_names};
use sftpuploader_engine::secrets::{LayeredSecrets, Secret, SecretState, names};

use crate::hub::{AppError, AppErrorCode};

/// The value type of a setting, for the editor control.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum SettingKind {
    String,
    Path,
    Bool,
    Int {
        min: f64,
        max: f64,
    },
    Enum {
        values: Vec<String>,
    },
    StringList,
    Pattern {
        capture: Option<String>,
    },
    PatternList,
    Timestamp,
    /// A table or a list of tables (after-upload actions, rules).
    Table,
}

impl SettingKind {
    fn of(kind: Kind) -> Self {
        match kind {
            Kind::String => Self::String,
            Kind::Path => Self::Path,
            Kind::Bool => Self::Bool,
            Kind::Int { min, max } => Self::Int {
                min: min as f64,
                max: max as f64,
            },
            Kind::Enum(values) => Self::Enum {
                values: values.iter().map(|v| (*v).to_owned()).collect(),
            },
            Kind::StringList => Self::StringList,
            Kind::Pattern { capture } => Self::Pattern {
                capture: capture.map(str::to_owned),
            },
            Kind::PatternList => Self::PatternList,
            Kind::Timestamp => Self::Timestamp,
            Kind::Table(_) | Kind::TableList(_) => Self::Table,
        }
    }
}

/// One item of a list whose machine and user entries concatenate.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ListItemView {
    pub value: Json,
    pub layer: Layer,
    pub editable: bool,
}

/// One setting as the Settings screen shows it.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SettingView {
    /// Key path: `sftp.port`, `source[alpha].directory`.
    pub key: String,
    pub kind: SettingKind,
    /// The effective value (the default when no layer sets it; null when
    /// there is none).
    pub value: Json,
    /// The layer that supplied it.
    pub layer: Layer,
    /// Supplied by the environment or a flag: not editable here.
    pub locked: bool,
    /// The environment variable or flag that locks it.
    pub locked_by: Option<String>,
    /// The Machine Config's value (shown next to the user's override).
    pub machine_value: Option<Json>,
    /// The User Overrides shadow the machine value: revertible.
    pub overridden: bool,
    /// Where an edit is saved (None when locked).
    pub edit_target: Option<Layer>,
    /// For lists that concatenate across layers: the items, machine first.
    pub items: Option<Vec<ListItemView>>,
}

/// One Source with its settings.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SourceSettings {
    pub name: String,
    /// A Source of the user's own (only in the User Overrides).
    pub own: bool,
    pub removable: bool,
    /// Every Source setting but the name, as `source[<name>].<key>`.
    pub fields: Vec<SettingView>,
}

/// Everything the Settings screen shows.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub machine_config_path: Option<String>,
    pub machine_config_writable: bool,
    pub user_overrides_path: Option<String>,
    /// Every global setting, in settings-table order.
    pub settings: Vec<SettingView>,
    pub sources: Vec<SourceSettings>,
    /// Problems of the saved configuration, errors first.
    pub problems: Vec<Problem>,
    /// The log folder (None when the home folder is unknown).
    pub log_dir: Option<String>,
    /// A file that cannot be edited (unreadable or not valid TOML).
    pub open_error: Option<String>,
}

/// A packaging profile as the editor sends and shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDraft {
    pub name: String,
    pub group_pattern: Option<String>,
    pub run_pattern: Option<String>,
    pub compress_patterns: Vec<String>,
    pub large_file_warn_mib: Option<u32>,
    pub rules: Vec<Rule>,
    pub mask_patterns: Vec<MaskPatternDraft>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct MaskPatternDraft {
    pub pattern: String,
    pub token: String,
}

impl ProfileDraft {
    fn of(profile: &Profile) -> Self {
        Self {
            name: profile.name.clone(),
            group_pattern: profile.group_pattern.clone(),
            run_pattern: profile.run_pattern.clone(),
            compress_patterns: profile.compress_patterns.clone(),
            large_file_warn_mib: profile
                .large_file_warn_mib
                .map(|v| u32::try_from(v).unwrap_or(u32::MAX)),
            rules: profile.rules.clone(),
            mask_patterns: profile
                .mask_patterns
                .iter()
                .map(|m| MaskPatternDraft {
                    pattern: m.pattern.clone(),
                    token: m.token.clone(),
                })
                .collect(),
        }
    }

    fn into_profile(self, version: u64) -> Profile {
        let blank = |s: Option<String>| s.filter(|v| !v.trim().is_empty());
        Profile {
            name: self.name,
            profile_version: version,
            group_pattern: blank(self.group_pattern),
            run_pattern: blank(self.run_pattern),
            compress_patterns: self
                .compress_patterns
                .into_iter()
                .filter(|p| !p.trim().is_empty())
                .collect(),
            large_file_warn_mib: self.large_file_warn_mib.map(u64::from),
            rules: self.rules,
            mask_patterns: self
                .mask_patterns
                .into_iter()
                .map(|m| MaskPattern {
                    pattern: m.pattern,
                    token: m.token,
                })
                .collect(),
        }
    }
}

/// Which profile folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum ProfileFolder {
    /// Beside the Machine Config, shared by every account.
    Machine,
    /// The account's own.
    User,
}

impl From<ProfileFolder> for ProfileScope {
    fn from(f: ProfileFolder) -> Self {
        match f {
            ProfileFolder::Machine => ProfileScope::Machine,
            ProfileFolder::User => ProfileScope::User,
        }
    }
}

impl From<ProfileScope> for ProfileFolder {
    fn from(s: ProfileScope) -> Self {
        match s {
            ProfileScope::Machine => ProfileFolder::Machine,
            ProfileScope::User => ProfileFolder::User,
        }
    }
}

/// One change of the Settings screen's batch.
#[derive(Debug, Clone, PartialEq, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase", tag = "op")]
pub enum SettingsEdit {
    /// Sets a setting where the editor puts it; `null` removes it from that
    /// file (the layer below or the default applies).
    Set {
        key: String,
        value: Json,
    },
    /// Sets a per-user choice in the User Overrides (theme, host key).
    SetForUser {
        key: String,
        value: Json,
    },
    /// Drops the user's override of a setting.
    Revert {
        key: String,
    },
    /// Replaces one layer's items of a concatenated list (rules, ignore
    /// patterns).
    SetItems {
        key: String,
        layer: Layer,
        items: Vec<Json>,
    },
    /// Adds a Source with these fields (`directory`, `remote_path`, ...).
    AddSource {
        name: String,
        fields: Json,
    },
    RemoveSource {
        name: String,
    },
    /// Saves a profile (version bumped) in the given folder.
    SaveProfile {
        profile: ProfileDraft,
        folder: ProfileFolder,
    },
}

/// The result of a save, or of a validation without saving.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SaveOutcome {
    /// False when there are errors: nothing was written.
    pub saved: bool,
    /// Errors first, then warnings.
    pub problems: Vec<Problem>,
    /// The configuration files written.
    pub written_to: Vec<Layer>,
    /// The profiles written, with their new versions.
    pub profiles_saved: Vec<String>,
}

/// One profile file.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    pub name: String,
    pub folder: ProfileFolder,
    pub path: String,
    pub version: Option<u32>,
    pub sha256: Option<String>,
    /// The Sources naming it (when this file is the one they resolve to).
    pub used_by: Vec<String>,
    /// The account can save it in place.
    pub editable: bool,
    /// Why the file cannot be read, if it cannot.
    pub error: Option<String>,
    pub profile: Option<ProfileDraft>,
}

/// One Secret: name and state, never the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SecretView {
    pub name: String,
    pub state: SecretStateView,
    /// Supplied by the environment, which wins over the store.
    pub via_env: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum SecretStateView {
    Set,
    Unset,
    Unreadable,
}

/// The rule editor's pattern check: dialect errors and counts over the
/// Source's files. Never file names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PatternCheck {
    pub ok: bool,
    pub error: Option<String>,
    pub suggestion: Option<String>,
    /// Files looked at (0 when the Source has no local folder).
    pub files: u32,
    pub matched: u32,
    /// Distinct group/run values among the matches.
    pub captures: Option<u32>,
    /// The folder had more files than are looked at.
    pub truncated: bool,
}

/// What the Diagnostics Bundle will hold, shown before it is saved.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsPreview {
    pub parts: Vec<DiagnosticsPartView>,
    pub omitted: Vec<DiagnosticsOmittedView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsPartView {
    pub id: String,
    pub title: String,
    /// The part as it will be written (pretty JSON).
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsOmittedView {
    pub id: String,
    pub title: String,
    pub reason: String,
}

/// An applied batch: the editor, the staged profiles, refused edits.
type Applied = (SettingsEditor, Vec<(Profile, ProfileScope)>, Vec<Problem>);

/// The Settings backend of one app process.
pub struct Settings {
    inputs: ConfigInputs,
    secrets: LayeredSecrets,
    redactor: Redactor,
    logs: Option<LogHandle>,
    log_dir: Option<PathBuf>,
    /// The bundle last previewed: exported exactly as shown.
    previewed: Mutex<Option<Bundle>>,
    /// Serialises saves.
    saving: Mutex<()>,
}

fn err(code: AppErrorCode, message: impl ToString) -> AppError {
    AppError::new(code, message.to_string())
}

fn io(e: impl ToString) -> AppError {
    err(AppErrorCode::Io, e)
}

fn problem(key: &str, message: impl ToString) -> Problem {
    Problem {
        severity: Severity::Error,
        key_path: key.to_owned(),
        message: message.to_string(),
        suggestion: None,
        location: None,
    }
}

/// An edit the editor refused, as problems at its key.
fn edit_problems(key: &str, e: EditError) -> Vec<Problem> {
    match e {
        EditError::Invalid(problems) => problems,
        other => vec![problem(key, other)],
    }
}

/// The key of a list setting, for [`SettingView::items`].
fn is_list(key: &str) -> bool {
    const LISTS: &[&str] = &["ignore.files", "ignore.patterns", "archive.rules"];
    const SOURCE_LISTS: &[&str] = &["ignore.files", "ignore.patterns", "rules"];
    match key.strip_prefix("source[").and_then(|r| r.split_once("].")) {
        Some((_, rel)) => SOURCE_LISTS.contains(&rel),
        None => LISTS.contains(&key),
    }
}

impl Settings {
    /// `logs` is the installed logging (None in tests); without it the
    /// redactor is the Settings' own and `log_dir` is used as given.
    pub fn new(
        inputs: ConfigInputs,
        secrets: LayeredSecrets,
        logs: Option<LogHandle>,
        log_dir: Option<PathBuf>,
    ) -> Self {
        let redactor = logs
            .as_ref()
            .map(|l| l.redactor().clone())
            .unwrap_or_default();
        let log_dir = logs
            .as_ref()
            .and_then(|l| l.log_dir().map(Path::to_path_buf))
            .or(log_dir);
        let settings = Self {
            inputs,
            secrets,
            redactor,
            logs,
            log_dir,
            previewed: Mutex::new(None),
            saving: Mutex::new(()),
        };
        settings.refresh_redactor();
        settings
    }

    pub fn inputs(&self) -> &ConfigInputs {
        &self.inputs
    }

    /// The redactor every log line goes through.
    pub fn redactor(&self) -> &Redactor {
        &self.redactor
    }

    pub fn log_dir(&self) -> Option<&Path> {
        self.log_dir.as_deref()
    }

    /// Re-reads every known Secret value, so a Secret saved (or an S3
    /// Source added) since is redacted from now on.
    fn refresh_redactor(&self) {
        let loaded = sftpuploader_core::config::load(&self.inputs);
        let names =
            sftpuploader_engine::logging::known_secret_names(&self.secrets, loaded.config());
        self.redactor.refresh(&self.secrets, names);
    }

    // ---- settings ---------------------------------------------------

    pub fn view(&self) -> SettingsView {
        let loaded = sftpuploader_core::config::load(&self.inputs);
        let log_dir = self.log_dir.as_ref().map(|p| p.display().to_string());
        let editor = match SettingsEditor::open(&self.inputs) {
            Ok(editor) => editor,
            Err(e) => {
                return SettingsView {
                    machine_config_path: loaded
                        .machine_config_path()
                        .map(|p| p.display().to_string()),
                    machine_config_writable: false,
                    user_overrides_path: loaded
                        .user_overrides_path()
                        .map(|p| p.display().to_string()),
                    settings: Vec::new(),
                    sources: Vec::new(),
                    problems: loaded.problems().to_vec(),
                    log_dir,
                    open_error: Some(format!("{}: {}", e.path.display(), e.message)),
                };
            }
        };
        let view = |key: String, kind: Kind| -> Option<SettingView> {
            let entry = editor.entry(&key).ok()?;
            let items = is_list(&key).then(|| {
                editor
                    .items(&key)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|i| ListItemView {
                        value: to_json(&i.value),
                        layer: i.layer,
                        editable: i.editable,
                    })
                    .collect()
            });
            Some(SettingView {
                kind: SettingKind::of(kind),
                value: entry.value.as_ref().map(to_json).unwrap_or(Json::Null),
                layer: entry.origin.layer,
                locked: entry.locked,
                locked_by: entry.locked.then(|| entry.origin.detail.clone()).flatten(),
                machine_value: entry
                    .overridden
                    .then(|| entry.machine.as_ref().map(to_json))
                    .flatten(),
                overridden: entry.overridden,
                edit_target: entry.edit_target,
                items,
                key,
            })
        };
        let settings = SETTINGS
            .iter()
            .filter_map(|s| view(s.key.to_owned(), s.kind))
            .collect();
        let sources = editor
            .sources()
            .into_iter()
            .map(|source| SourceSettings {
                fields: SOURCE_SETTINGS
                    .iter()
                    .filter(|s| s.key != "name")
                    .filter_map(|s| view(format!("source[{}].{}", source.name, s.key), s.kind))
                    .collect(),
                name: source.name,
                own: source.own,
                removable: source.removable,
            })
            .collect();
        SettingsView {
            machine_config_path: editor.machine_path().map(|p| p.display().to_string()),
            machine_config_writable: editor.machine_writable(),
            user_overrides_path: editor.user_path().map(|p| p.display().to_string()),
            settings,
            sources,
            problems: loaded.problems().to_vec(),
            log_dir,
            open_error: None,
        }
    }

    /// Applies the batch to a fresh editor. Problems of refused edits are
    /// collected; the staged profiles are returned for the save.
    fn apply(&self, edits: Vec<SettingsEdit>) -> Result<Applied, AppError> {
        let mut editor = SettingsEditor::open(&self.inputs).map_err(|e| {
            err(
                AppErrorCode::ConfigError,
                format!("{}: {}", e.path.display(), e.message),
            )
        })?;
        let store = ProfileStore::for_inputs(&self.inputs);
        let mut profiles = Vec::new();
        let mut problems = Vec::new();
        for edit in edits {
            let (key, result) = match edit {
                SettingsEdit::Set { key, value } => {
                    let result = match json_to_toml(&value) {
                        Some(v) => editor.set(&key, v),
                        None => editor.unset(&key),
                    };
                    (key, result)
                }
                SettingsEdit::SetForUser { key, value } => {
                    let result = match json_to_toml(&value) {
                        Some(v) => editor.set_for_user(&key, v),
                        None => editor.unset(&key),
                    };
                    (key, result)
                }
                SettingsEdit::Revert { key } => {
                    let result = editor.revert(&key);
                    (key, result)
                }
                SettingsEdit::SetItems { key, layer, items } => {
                    let values = items.iter().filter_map(json_to_toml).collect();
                    let result = editor.set_items(&key, layer, values);
                    (key, result)
                }
                SettingsEdit::AddSource { name, fields } => {
                    let key = format!("source[{name}]");
                    let result = editor.add_source(&name);
                    if result.is_ok()
                        && let Some(toml::Value::Table(fields)) = json_to_toml(&fields)
                    {
                        let name = name.trim();
                        for (field, value) in fields {
                            let field_key = format!("source[{name}].{field}");
                            let outcome = if is_list(&field_key) {
                                let values = value.as_array().cloned().unwrap_or_default();
                                let layer = if editor.machine_writable() {
                                    Layer::Machine
                                } else {
                                    Layer::User
                                };
                                editor.set_items(&field_key, layer, values)
                            } else if source_setting(&field).is_some() {
                                editor.set(&field_key, value)
                            } else {
                                Err(EditError::UnknownSetting {
                                    key: field_key.clone(),
                                })
                            };
                            if let Err(e) = outcome {
                                problems.extend(edit_problems(&field_key, e));
                            }
                        }
                    }
                    (key, result)
                }
                SettingsEdit::RemoveSource { name } => {
                    let result = editor.remove_source(&name);
                    (format!("source[{name}]"), result)
                }
                SettingsEdit::SaveProfile { profile, folder } => {
                    let version = store
                        .load(&profile.name)
                        .map(|p| p.profile.profile_version)
                        .unwrap_or(0);
                    profiles.push((profile.into_profile(version), folder.into()));
                    continue;
                }
            };
            if let Err(e) = result {
                problems.extend(edit_problems(&key, e));
            }
        }
        Ok((editor, profiles, problems))
    }

    /// Every problem the batch would leave: refused edits, the merged
    /// configuration, the staged profiles and the profiles Sources name.
    fn check(
        &self,
        editor: &SettingsEditor,
        profiles: &[(Profile, ProfileScope)],
        mut problems: Vec<Problem>,
    ) -> Vec<Problem> {
        let loaded = editor.validate();
        problems.extend(loaded.problems().iter().cloned());
        for (profile, _) in profiles {
            let parsed = toml::to_string(profile)
                .map_err(|e| ProfileError::Invalid {
                    name: Some(profile.name.clone()),
                    problems: vec![e.to_string()],
                })
                .and_then(|text| Profile::parse(text.as_bytes()));
            if let Err(e) = parsed {
                let messages = match e {
                    ProfileError::Invalid { problems, .. } => problems,
                    other => vec![other.to_string()],
                };
                problems.extend(
                    messages
                        .into_iter()
                        .map(|m| problem(&format!("profile[{}]", profile.name), m)),
                );
            }
        }
        if let Some(config) = loaded.config() {
            let store = ProfileStore::for_inputs(&self.inputs);
            let staged: Vec<&str> = profiles.iter().map(|(p, _)| p.name.as_str()).collect();
            problems.extend(check_sources(config, &store).into_iter().filter(|p| {
                !config.source.iter().any(|s| {
                    p.key_path == format!("source[{}].profile", s.name)
                        && s.profile.as_deref().is_some_and(|n| staged.contains(&n))
                })
            }));
        }
        problems.sort_by_key(|p| p.severity);
        problems
    }

    /// Every problem the batch would leave, without saving.
    pub fn validate(&self, edits: Vec<SettingsEdit>) -> Result<Vec<Problem>, AppError> {
        let (editor, profiles, problems) = self.apply(edits)?;
        Ok(self.check(&editor, &profiles, problems))
    }

    /// Validates the batch as a whole and, when it has no errors, writes the
    /// staged profiles and the changed files. Then applies the logging
    /// levels and refreshes the redactor.
    pub fn save(&self, edits: Vec<SettingsEdit>) -> Result<SaveOutcome, AppError> {
        let _guard = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        let (mut editor, profiles, problems) = self.apply(edits)?;
        let problems = self.check(&editor, &profiles, problems);
        if problems.iter().any(|p| p.severity == Severity::Error) {
            return Ok(SaveOutcome {
                saved: false,
                problems,
                written_to: Vec::new(),
                profiles_saved: Vec::new(),
            });
        }
        let store = ProfileStore::for_inputs(&self.inputs);
        let mut profiles_saved = Vec::new();
        for (profile, scope) in &profiles {
            let saved = store.save(profile, *scope).map_err(profile_error)?;
            profiles_saved.push(saved.profile.name);
        }
        let written_to = match editor.save() {
            Ok(outcome) => outcome
                .written
                .into_iter()
                .map(|(layer, _)| layer)
                .collect(),
            Err(SaveError::Invalid(problems)) => {
                return Ok(SaveOutcome {
                    saved: false,
                    problems,
                    written_to: Vec::new(),
                    profiles_saved,
                });
            }
            Err(e @ SaveError::Conflict { .. }) => {
                return Err(err(
                    AppErrorCode::ConfigError,
                    format!("{e}; reload Settings"),
                ));
            }
            Err(e) => return Err(io(e)),
        };
        self.after_save();
        Ok(SaveOutcome {
            saved: true,
            problems,
            written_to,
            profiles_saved,
        })
    }

    /// Saves one per-user choice (theme, accepted host key) through
    /// [`Settings::save`]; refusal becomes one error.
    pub fn save_for_user(&self, key: &str, value: Json) -> Result<(), AppError> {
        save_for_user(&self.inputs, key, value)?;
        self.after_save();
        Ok(())
    }

    fn after_save(&self) {
        let loaded = sftpuploader_core::config::load(&self.inputs);
        if let (Some(logs), Some(config)) = (&self.logs, loaded.config()) {
            logs.set_level(config.logging.level);
            logs.set_pane_level(config.ui.log_level);
        }
        self.refresh_redactor();
    }

    /// The logging levels in effect: (file, window).
    pub fn log_levels(&self) -> Option<(LogLevel, Option<LogLevel>)> {
        self.logs.as_ref().map(|l| (l.level(), l.pane_level()))
    }

    // ---- pattern check ----------------------------------------------

    /// Checks `pattern` for the setting `key` (its required named capture,
    /// for group and run patterns) and counts the files of Source `source`
    /// it matches. Blocking: walks the folder.
    pub fn test_pattern(
        &self,
        source: Option<&str>,
        key: Option<&str>,
        pattern: &str,
    ) -> PatternCheck {
        let capture = key
            .and_then(|k| {
                let rel = k.rsplit_once('.').map_or(k, |(_, r)| r);
                source_setting(rel).or_else(|| sftpuploader_core::config::settings::setting(k))
            })
            .and_then(|s| required_capture(s.kind));
        let loaded = sftpuploader_core::config::load(&self.inputs);
        let directory = source.and_then(|name| {
            loaded
                .config()?
                .source
                .iter()
                .find(|s| s.name == name && s.source_type == SourceType::Directory)?
                .directory
                .clone()
        });
        // A Source without a local folder: dialect check only.
        let dir = directory.unwrap_or_default();
        let count = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
        match test_pattern(&dir, pattern, capture) {
            Ok(counts) => PatternCheck {
                ok: true,
                error: None,
                suggestion: None,
                files: count(counts.files),
                matched: count(counts.matched),
                captures: counts.captures.map(count),
                truncated: counts.truncated,
            },
            Err(e) => PatternCheck {
                ok: false,
                error: Some(e.message),
                suggestion: e.suggestion,
                files: 0,
                matched: 0,
                captures: None,
                truncated: false,
            },
        }
    }

    // ---- profiles ---------------------------------------------------

    fn store(&self) -> ProfileStore {
        ProfileStore::for_inputs(&self.inputs)
    }

    pub fn list_profiles(&self) -> Result<Vec<ProfileView>, AppError> {
        let store = self.store();
        let loaded = sftpuploader_core::config::load(&self.inputs);
        let config = loaded.config().cloned().unwrap_or_default();
        let writable = loaded.machine_config_writable();
        let list = store.list().map_err(profile_error)?;
        Ok(list
            .into_iter()
            .map(|(scope, name)| {
                let path = store
                    .dir(scope)
                    .map(|d| d.join(format!("{name}.toml")))
                    .unwrap_or_default();
                // The Sources use the user's own profile when both exist.
                let resolves_here =
                    scope == ProfileScope::User || !list_has(&store, ProfileScope::User, &name);
                let used_by = if resolves_here {
                    used_by(&config, &name)
                } else {
                    Vec::new()
                };
                let editable = scope == ProfileScope::User || writable;
                match read_profile(&path) {
                    Ok(loaded) => ProfileView {
                        name,
                        folder: scope.into(),
                        path: path.display().to_string(),
                        version: Some(
                            u32::try_from(loaded.profile.profile_version).unwrap_or(u32::MAX),
                        ),
                        sha256: Some(loaded.sha256.clone()),
                        used_by,
                        editable,
                        error: None,
                        profile: Some(ProfileDraft::of(&loaded.profile)),
                    },
                    Err(e) => ProfileView {
                        name,
                        folder: scope.into(),
                        path: path.display().to_string(),
                        version: None,
                        sha256: None,
                        used_by,
                        editable,
                        error: Some(e),
                        profile: None,
                    },
                }
            })
            .collect())
    }

    /// Copies a profile into the user's own folder under `new_name` (how a
    /// read-only machine profile is edited).
    pub fn duplicate_profile(&self, name: &str, new_name: &str) -> Result<(), AppError> {
        let store = self.store();
        if list_has(&store, ProfileScope::User, new_name) {
            return Err(err(
                AppErrorCode::ConfigError,
                format!("you already have a profile named {new_name:?}"),
            ));
        }
        let mut profile = store.load(name).map_err(profile_error)?.profile;
        profile.name = new_name.to_owned();
        profile.profile_version = 0;
        store
            .save(&profile, ProfileScope::User)
            .map_err(profile_error)?;
        Ok(())
    }

    /// Imports a profile file into the user's own folder after validating
    /// it (schema and pattern dialect).
    pub fn import_profile(&self, path: &Path, replace: bool) -> Result<String, AppError> {
        let bytes = std::fs::read(path).map_err(|e| io(format!("{}: {e}", path.display())))?;
        let loaded = self
            .store()
            .import(&bytes, ProfileScope::User, replace)
            .map_err(profile_error)?;
        Ok(loaded.profile.name)
    }

    /// Writes the profile file's bytes unchanged to `path`.
    pub fn export_profile(
        &self,
        name: &str,
        folder: ProfileFolder,
        path: &Path,
    ) -> Result<(), AppError> {
        let store = self.store();
        let from = store
            .dir(folder.into())
            .map(|d| d.join(format!("{name}.toml")))
            .filter(|p| p.is_file())
            .ok_or_else(|| err(AppErrorCode::NotFound, format!("no profile {name:?}")))?;
        std::fs::copy(&from, path)
            .map(|_| ())
            .map_err(|e| io(format!("{}: {e}", path.display())))
    }

    /// Deletes a profile file. Machine profiles only when Machine Config is
    /// writable; never while a Source uses it.
    pub fn delete_profile(&self, name: &str, folder: ProfileFolder) -> Result<(), AppError> {
        let loaded = sftpuploader_core::config::load(&self.inputs);
        if folder == ProfileFolder::Machine && !loaded.machine_config_writable() {
            return Err(err(
                AppErrorCode::ConfigError,
                "machine profiles are read-only for this account",
            ));
        }
        let config = loaded.config().cloned().unwrap_or_default();
        self.store()
            .delete(name, folder.into(), &config)
            .map_err(profile_error)
    }

    // ---- secrets ----------------------------------------------------

    /// The Secret names that matter (both SFTP Secrets, the S3 keys of S3
    /// Sources, any named in the environment or stored) with their state.
    pub fn list_secrets(&self) -> Vec<SecretView> {
        let loaded = sftpuploader_core::config::load(&self.inputs);
        let config = loaded.config();
        let s3: BTreeSet<String> = config
            .map(|c| c.source.as_slice())
            .unwrap_or_default()
            .iter()
            .filter(|s| s.source_type == SourceType::S3)
            .flat_map(|s| [names::s3_access_key(&s.name), names::s3_secret_key(&s.name)])
            .collect();
        let mut list: Vec<String> = config_secret_names(None);
        list.extend(s3);
        let mut extra: Vec<String> = self.secrets.env_secret_names();
        if let Some(store) = self.secrets.store() {
            extra.extend(store.names().unwrap_or_default());
        }
        extra.sort();
        for name in extra {
            if !list.contains(&name) {
                list.push(name);
            }
        }
        list.into_iter()
            .map(|name| {
                let status = self.secrets.status(&name);
                SecretView {
                    state: match status.state {
                        SecretState::Set => SecretStateView::Set,
                        SecretState::Unset => SecretStateView::Unset,
                        SecretState::Unreadable => SecretStateView::Unreadable,
                    },
                    via_env: status.via_env,
                    name,
                }
            })
            .collect()
    }

    fn secret_store(&self) -> Result<&sftpuploader_engine::secrets::SecretStore, AppError> {
        self.secrets
            .store()
            .ok_or_else(|| io("the Secret Store cannot be used on this account"))
    }

    fn secret_name(input: &str) -> Result<String, AppError> {
        names::canonical(input).ok_or_else(|| {
            err(
                AppErrorCode::ConfigError,
                format!("{input:?} is not a Secret name"),
            )
        })
    }

    /// Stores a Secret (never returned again) and redacts it from now on.
    pub fn set_secret(&self, name: &str, value: Secret) -> Result<(), AppError> {
        let name = Self::secret_name(name)?;
        if value.expose().is_empty() {
            return Err(err(AppErrorCode::ConfigError, "the value is empty"));
        }
        self.secret_store()?.set(&name, &value).map_err(io)?;
        self.refresh_redactor();
        Ok(())
    }

    pub fn clear_secret(&self, name: &str) -> Result<(), AppError> {
        let name = Self::secret_name(name)?;
        self.secret_store()?.clear(&name).map_err(io)?;
        self.refresh_redactor();
        Ok(())
    }

    // ---- diagnostics ------------------------------------------------

    /// Collects the Diagnostics Bundle and shows what it holds; the same
    /// bundle is what [`Settings::export_diagnostics`] writes.
    pub fn diagnostics_preview(&self) -> DiagnosticsPreview {
        let context = DiagnosticsContext::from_process(self.log_dir.clone(), self.redactor.clone());
        self.preview_with(&context)
    }

    /// [`Settings::diagnostics_preview`] with a given context (tests).
    pub fn preview_with(&self, context: &DiagnosticsContext) -> DiagnosticsPreview {
        let bundle = diagnostics::collect(&self.inputs, context);
        let preview = DiagnosticsPreview {
            parts: bundle
                .parts
                .iter()
                .map(|p| DiagnosticsPartView {
                    id: p.id.clone(),
                    title: p.title.clone(),
                    content: serde_json::to_string_pretty(&p.content).unwrap_or_default(),
                })
                .collect(),
            omitted: bundle
                .omitted
                .iter()
                .map(|o| DiagnosticsOmittedView {
                    id: o.id.clone(),
                    title: o.title.clone(),
                    reason: o.reason.clone(),
                })
                .collect(),
        };
        *self.previewed.lock().unwrap_or_else(|e| e.into_inner()) = Some(bundle);
        preview
    }

    /// Writes the previewed bundle to `path`.
    pub fn export_diagnostics(&self, path: &Path) -> Result<(), AppError> {
        let bundle = self
            .previewed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| err(AppErrorCode::NotFound, "preview the bundle first"))?;
        bundle
            .write_to(path)
            .map_err(|e| io(format!("{}: {e}", path.display())))
    }
}

fn profile_error(e: ProfileError) -> AppError {
    let code = match e {
        ProfileError::NotFound { .. } => AppErrorCode::NotFound,
        ProfileError::Io { .. } | ProfileError::NoFolder { .. } => AppErrorCode::Io,
        _ => AppErrorCode::ConfigError,
    };
    err(code, e)
}

fn list_has(store: &ProfileStore, scope: ProfileScope, name: &str) -> bool {
    store
        .dir(scope)
        .is_some_and(|d| d.join(format!("{name}.toml")).is_file())
}

fn used_by(config: &Config, name: &str) -> Vec<String> {
    config
        .source
        .iter()
        .filter(|s| s.profile.as_deref() == Some(name))
        .map(|s| s.name.clone())
        .collect()
}

fn read_profile(path: &Path) -> Result<LoadedProfile, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let profile = Profile::parse(&bytes).map_err(|e| e.to_string())?;
    Ok(LoadedProfile {
        profile,
        scope: ProfileScope::User,
        path: path.to_owned(),
        sha256: sftpuploader_core::hash::sha256_hex(&bytes),
    })
}

fn to_json(value: &toml::Value) -> Json {
    match value {
        toml::Value::String(s) => Json::String(s.clone()),
        toml::Value::Integer(i) => Json::from(*i),
        toml::Value::Float(f) => Json::from(*f),
        toml::Value::Boolean(b) => Json::Bool(*b),
        toml::Value::Datetime(d) => Json::String(d.to_string()),
        toml::Value::Array(a) => Json::Array(a.iter().map(to_json).collect()),
        toml::Value::Table(t) => {
            Json::Object(t.iter().map(|(k, v)| (k.clone(), to_json(v))).collect())
        }
    }
}

/// JSON from the window to TOML; `null` (and nulls inside tables) mean
/// "not set". Whole numbers become integers.
fn json_to_toml(value: &Json) -> Option<toml::Value> {
    Some(match value {
        Json::Null => return None,
        Json::Bool(b) => toml::Value::Boolean(*b),
        Json::Number(n) => match n.as_i64() {
            Some(i) => toml::Value::Integer(i),
            None => {
                let f = n.as_f64()?;
                if f.fract() == 0.0 && f.abs() < 9.0e15 {
                    toml::Value::Integer(f as i64)
                } else {
                    toml::Value::Float(f)
                }
            }
        },
        Json::String(s) => toml::Value::String(s.clone()),
        Json::Array(items) => toml::Value::Array(items.iter().filter_map(json_to_toml).collect()),
        Json::Object(map) => toml::Value::Table(
            map.iter()
                .filter_map(|(k, v)| Some((k.clone(), json_to_toml(v)?)))
                .collect(),
        ),
    })
}

/// Saves one per-user choice (`ui.theme`, an accepted
/// `sftp.host_key_fingerprint`) in the User Overrides through the settings
/// editor: comments kept, the merged result validated first.
pub fn save_for_user(inputs: &ConfigInputs, key: &str, value: Json) -> Result<(), AppError> {
    let mut editor = SettingsEditor::open(inputs).map_err(|e| {
        err(
            AppErrorCode::ConfigError,
            format!("{}: {}", e.path.display(), e.message),
        )
    })?;
    let value = json_to_toml(&value)
        .ok_or_else(|| err(AppErrorCode::ConfigError, format!("no value for `{key}`")))?;
    editor
        .set_for_user(key, value)
        .map_err(|e| err(AppErrorCode::ConfigError, e))?;
    match editor.save() {
        Ok(_) => Ok(()),
        Err(SaveError::Invalid(problems)) => {
            let first = problems
                .iter()
                .find(|p| p.severity == Severity::Error)
                .map(ToString::to_string)
                .unwrap_or_default();
            Err(err(
                AppErrorCode::ConfigError,
                format!("not saved: the settings have errors ({first})"),
            ))
        }
        Err(e) => Err(io(e)),
    }
}
