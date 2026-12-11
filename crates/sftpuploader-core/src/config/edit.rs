//! Editing the configuration from a settings screen (terminal UI and GUI).
//!
//! [`SettingsEditor`] holds the Machine Config and the User Overrides as
//! comment-preserving documents (`toml_edit`), applies edits to the right
//! one, shows the merged result with every pending edit and writes both
//! files in one validated save (docs/spec/state-secrets-config.md):
//!
//! - Everyone may edit everything. An edit goes to the User Overrides when
//!   they already hold the key, else to the Machine Config when this
//!   account can write it, else to the User Overrides, where it shadows the
//!   machine value ("your override") and can be reverted.
//! - Locked Settings (environment, flags) cannot be edited.
//! - A user adds Sources of their own (names must not collide) and removes
//!   their own; machine Sources only when the Machine Config is writable.
//! - Lists that concatenate across the two files (rules, ignore lists) are
//!   edited item by item: machine items first, editable only when the
//!   Machine Config is writable.
//! - [`SettingsEditor::save`] validates the merged result and writes
//!   nothing when it has errors; files are replaced atomically (temp file
//!   then rename) keeping their permissions, and a file changed by someone
//!   else since it was read is not overwritten.
//!
//! Key paths are those of [`super::LoadedConfig::origin`]: `sftp.port`,
//! `source[alpha].directory`.

use std::collections::BTreeSet;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use toml::Value;
use toml_edit::{DocumentMut, Item, TableLike};

use super::layers::{DocumentTexts, get_path, load_with, parse_override};
use super::settings::{self, Setting, SettingKey};
use super::validate::{check_value, compile};
use super::{Config, ConfigInputs, Layer, LoadedConfig, Origin, Problem, SCHEMA_VERSION, Severity};

/// Why an edit was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// The key names no setting.
    UnknownSetting { key: String },
    /// `source[<name>]` names no Source.
    UnknownSource { name: String },
    /// Supplied by the environment or a flag (`by`).
    Locked { key: String, by: String },
    /// The value does not fit the setting.
    Invalid(Vec<Problem>),
    /// A concatenated list: edit it with the item methods.
    ListSetting { key: String },
    /// The edit needs the Machine Config, which this account cannot write.
    ReadOnly { what: String },
    /// A Source with this name exists.
    NameTaken { name: String },
    /// No such list item.
    NoItem { key: String, index: usize },
    /// The key cannot be changed here (a Source's name).
    NotEditable { key: String, reason: String },
    /// Nothing to revert: the User Overrides do not set the key.
    NotOverridden { key: String },
    /// The edit needs a file that has no location (no Machine Config or no
    /// per-account folder).
    NoFile { layer: Layer },
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::UnknownSetting { key } => write!(f, "`{key}` is not a setting"),
            EditError::UnknownSource { name } => write!(f, "there is no Source `{name}`"),
            EditError::Locked { key, by } => write!(f, "`{key}` is locked by {by}"),
            EditError::Invalid(problems) => {
                let text: Vec<String> = problems
                    .iter()
                    .map(|p| match &p.suggestion {
                        Some(s) => format!("{}; {s}", p.message),
                        None => p.message.clone(),
                    })
                    .collect();
                write!(f, "{}", text.join("; "))
            }
            EditError::ListSetting { key } => {
                write!(f, "`{key}` is a list: add, change or remove its items")
            }
            EditError::ReadOnly { what } => {
                write!(f, "{what} is in the read-only Machine Config")
            }
            EditError::NameTaken { name } => write!(f, "a Source named `{name}` exists"),
            EditError::NoItem { key, index } => write!(f, "`{key}` has no item {index}"),
            EditError::NotEditable { key, reason } => write!(f, "`{key}` {reason}"),
            EditError::NotOverridden { key } => write!(f, "`{key}` has no override to revert"),
            EditError::NoFile { layer } => match layer {
                Layer::Machine => write!(f, "there is no Machine Config file to write"),
                _ => write!(f, "there is no per-account folder for User Overrides"),
            },
        }
    }
}

impl std::error::Error for EditError {}

/// A file could not be opened for editing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenError {
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

impl std::error::Error for OpenError {}

/// Why a save wrote nothing (or, for `Io`, stopped part-way).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// The merged result has errors.
    Invalid(Vec<Problem>),
    /// The file changed on disk since it was read: reopen and edit again.
    Conflict { path: PathBuf },
    /// Writing failed.
    Io { path: PathBuf, message: String },
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::Invalid(problems) => {
                let errors = problems
                    .iter()
                    .filter(|p| p.severity == Severity::Error)
                    .count();
                write!(f, "not saved: the configuration has {errors} error(s)")
            }
            SaveError::Conflict { path } => write!(
                f,
                "not saved: {} was changed by someone else; discard and edit again",
                path.display()
            ),
            SaveError::Io { path, message } => {
                write!(f, "cannot write {}: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for SaveError {}

/// What a save wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveOutcome {
    /// Each file written, with its layer (Machine or User).
    pub written: Vec<(Layer, PathBuf)>,
}

/// One setting as a settings screen shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingView {
    pub key: String,
    /// The value in effect with every pending edit (the default when no
    /// layer sets it; None when the setting has no default).
    pub value: Option<Value>,
    /// The Machine Config's value.
    pub machine: Option<Value>,
    /// The User Overrides' value.
    pub user: Option<Value>,
    /// Where `value` comes from.
    pub origin: Origin,
    /// A Locked Setting (environment or flag): not editable.
    pub locked: bool,
    /// The User Overrides shadow the machine value: shown as "your
    /// override" and revertible. False in a Source of the user's own.
    pub overridden: bool,
    /// Where an edit would be saved; None when locked.
    pub edit_target: Option<Layer>,
}

/// One item of a concatenated list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListItem {
    pub value: Value,
    /// Machine or User (Env or Flag when the list is locked).
    pub layer: Layer,
    /// Can be changed or removed.
    pub editable: bool,
}

/// One merged Source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    pub name: String,
    /// A Source of the user's own (only in the User Overrides).
    pub own: bool,
    /// Can be removed by this account.
    pub removable: bool,
}

/// One file being edited.
#[derive(Debug, Clone)]
struct LayerDoc {
    path: Option<PathBuf>,
    /// The content when read; None when the file did not exist.
    on_disk: Option<String>,
    doc: DocumentMut,
}

impl LayerDoc {
    fn open(path: Option<&Path>) -> Result<LayerDoc, OpenError> {
        let on_disk = match path {
            None => None,
            Some(path) => match std::fs::read_to_string(path) {
                Ok(text) => Some(text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    return Err(OpenError {
                        path: path.to_owned(),
                        message: format!("cannot read: {e}"),
                    });
                }
            },
        };
        let doc = match &on_disk {
            Some(text) => text.parse::<DocumentMut>().map_err(|e| OpenError {
                path: path.expect("read from a path").to_owned(),
                message: format!("not valid TOML: {}", e.message()),
            })?,
            None => DocumentMut::new(),
        };
        Ok(LayerDoc {
            path: path.map(Path::to_owned),
            on_disk,
            doc,
        })
    }

    fn text(&self) -> String {
        self.doc.to_string()
    }

    fn is_dirty(&self) -> bool {
        self.text() != self.on_disk.clone().unwrap_or_default()
    }

    /// The text to validate: None leaves a missing, untouched file missing.
    fn pending(&self) -> Option<String> {
        let text = self.text();
        (self.on_disk.is_some() || !text.is_empty()).then_some(text)
    }

    fn table(&self) -> toml::Table {
        self.text().parse().unwrap_or_default()
    }

    /// Starts a new file with `schema_version`.
    fn ensure_started(&mut self) {
        if self.doc.as_table().is_empty() && self.on_disk.is_none() {
            self.doc.insert(
                "schema_version",
                toml_edit::value(i64::from(SCHEMA_VERSION)),
            );
        }
    }

    fn discard(&mut self) {
        self.doc = self
            .on_disk
            .as_deref()
            .and_then(|t| t.parse().ok())
            .unwrap_or_default();
    }
}

/// The settings being edited. See the module documentation.
#[derive(Debug, Clone)]
pub struct SettingsEditor {
    inputs: ConfigInputs,
    machine: LayerDoc,
    user: LayerDoc,
    machine_writable: bool,
    /// The merged result with the pending edits.
    loaded: LoadedConfig,
    machine_table: toml::Table,
    user_table: toml::Table,
}

/// A resolved key path.
struct Key<'a> {
    setting: &'static Setting,
    /// The Source name for a Source key.
    source: Option<&'a str>,
    /// The key relative to its table (the Source entry for Source keys).
    rel: &'a str,
}

impl SettingsEditor {
    /// Reads the Machine Config and the User Overrides named by `inputs`.
    /// Missing files are fine (they are created on save); unreadable or
    /// unparseable ones cannot be edited here.
    pub fn open(inputs: &ConfigInputs) -> Result<SettingsEditor, OpenError> {
        let machine = LayerDoc::open(inputs.machine_config.as_deref())?;
        let user = LayerDoc::open(inputs.user_overrides.as_deref())?;
        let machine_writable = inputs
            .machine_config
            .as_deref()
            .is_some_and(|p| writable(p, machine.on_disk.is_some()));
        let mut editor = SettingsEditor {
            inputs: inputs.clone(),
            machine,
            user,
            machine_writable,
            loaded: super::load(&ConfigInputs::default()),
            machine_table: toml::Table::new(),
            user_table: toml::Table::new(),
        };
        editor.refresh();
        Ok(editor)
    }

    /// Whether edits can go to the Machine Config.
    pub fn machine_writable(&self) -> bool {
        self.machine_writable
    }

    /// The live check of `pattern` for the setting `key` (a rule, ignore
    /// or group/run pattern; None for a plain pattern): the dialect, the
    /// named capture the setting requires, and [`test_pattern`]'s counts in
    /// the folder of the key's Source as edited. Ok(None) when there is no
    /// folder to count in (no Source, or not a directory Source). Blocking:
    /// walks the folder.
    pub fn check_pattern(
        &self,
        key: Option<&str>,
        pattern: &str,
    ) -> Result<Option<PatternCounts>, PatternError> {
        let key = key.map(SettingKey::parse);
        let capture = key.and_then(|k| k.required_capture());
        let folder = key
            .and_then(|k| k.source)
            .filter(|name| !name.is_empty())
            .and_then(|name| self.loaded.value(&format!("source[{name}].directory")))
            .and_then(Value::as_str)
            .map(PathBuf::from);
        match folder {
            Some(folder) => test_pattern(&folder, pattern, capture).map(Some),
            None => {
                // An empty walk: the dialect and capture checks only.
                let nowhere = Path::new("");
                test_pattern(nowhere, pattern, capture).map(|_| None)
            }
        }
    }

    pub fn machine_path(&self) -> Option<&Path> {
        self.machine.path.as_deref()
    }

    pub fn user_path(&self) -> Option<&Path> {
        self.user.path.as_deref()
    }

    /// True while there are unsaved edits.
    pub fn is_dirty(&self) -> bool {
        self.machine.is_dirty() || self.user.is_dirty()
    }

    /// The merged result with every pending edit: problems, origins and,
    /// when valid, the [`Config`].
    pub fn validate(&self) -> &LoadedConfig {
        &self.loaded
    }

    /// Drops every pending edit.
    pub fn discard(&mut self) {
        self.machine.discard();
        self.user.discard();
        self.refresh();
    }

    fn refresh(&mut self) {
        let texts = DocumentTexts {
            machine: self.machine.pending(),
            user: self.user.pending(),
        };
        self.loaded = load_with(&self.inputs, &texts);
        self.machine_table = self.machine.table();
        self.user_table = self.user.table();
    }

    fn resolve<'a>(&self, key: &'a str) -> Result<Key<'a>, EditError> {
        let unknown = || EditError::UnknownSetting {
            key: key.to_owned(),
        };
        match SettingKey::parse(key) {
            SettingKey {
                source: Some(name),
                rel,
            } => {
                if !self.loaded.source_names().iter().any(|n| n == name) {
                    return Err(EditError::UnknownSource {
                        name: name.to_owned(),
                    });
                }
                let setting = settings::source_setting(rel).ok_or_else(unknown)?;
                Ok(Key {
                    setting,
                    source: Some(name),
                    rel,
                })
            }
            SettingKey { source: None, .. } => Ok(Key {
                setting: settings::setting(key).ok_or_else(unknown)?,
                source: None,
                rel: key,
            }),
        }
    }

    fn is_list(key: &Key) -> bool {
        SettingKey {
            source: key.source,
            rel: key.rel,
        }
        .is_list()
    }

    /// The value a layer's table holds for `key`.
    fn layer_value<'t>(table: &'t toml::Table, key: &Key) -> Option<&'t Value> {
        match key.source {
            Some(name) => get_path(source_entry(table, name)?, key.rel),
            None => get_path(table, key.rel),
        }
    }

    fn in_machine(&self, source: &str) -> bool {
        source_entry(&self.machine_table, source).is_some()
    }

    /// One setting with its value, layers and lock state.
    pub fn entry(&self, key: &str) -> Result<SettingView, EditError> {
        let resolved = self.resolve(key)?;
        let origin = self.loaded.origin(key).clone();
        let locked = origin.is_locked();
        let machine = Self::layer_value(&self.machine_table, &resolved).cloned();
        let user = Self::layer_value(&self.user_table, &resolved).cloned();
        let overridden = user.is_some()
            && !Self::is_list(&resolved)
            && resolved.source.is_none_or(|s| self.in_machine(s));
        let value = self
            .loaded
            .value(key)
            .cloned()
            .or_else(|| default_value(&resolved));
        Ok(SettingView {
            key: key.to_owned(),
            value,
            machine,
            user,
            origin,
            locked,
            overridden,
            edit_target: self.target(key, &resolved).ok(),
        })
    }

    /// Where an edit of `key` goes.
    fn target(&self, key: &str, resolved: &Key) -> Result<Layer, EditError> {
        let origin = self.loaded.origin(key);
        if origin.is_locked() {
            return Err(EditError::Locked {
                key: key.to_owned(),
                by: origin
                    .detail
                    .clone()
                    .unwrap_or_else(|| "the environment".into()),
            });
        }
        let layer = match resolved.source {
            Some(name) if !self.in_machine(name) => Layer::User,
            _ if Self::layer_value(&self.user_table, resolved).is_some() => Layer::User,
            _ if self.machine_writable => Layer::Machine,
            _ => Layer::User,
        };
        self.check_file(layer)?;
        Ok(layer)
    }

    fn check_file(&self, layer: Layer) -> Result<(), EditError> {
        let has_path = match layer {
            Layer::Machine => self.machine.path.is_some(),
            _ => self.user.path.is_some(),
        };
        if has_path {
            Ok(())
        } else {
            Err(EditError::NoFile { layer })
        }
    }

    fn doc_mut(&mut self, layer: Layer) -> &mut LayerDoc {
        match layer {
            Layer::Machine => &mut self.machine,
            _ => &mut self.user,
        }
    }

    /// Sets a setting. See the module documentation for where it goes.
    pub fn set(&mut self, key: &str, value: Value) -> Result<(), EditError> {
        self.set_in(key, value, None)
    }

    /// [`SettingsEditor::set`] into the User Overrides whatever the Machine
    /// Config allows: for per-user choices such as an accepted host key
    /// (`sftp.host_key_fingerprint`) or `ui.theme`.
    pub fn set_for_user(&mut self, key: &str, value: Value) -> Result<(), EditError> {
        self.set_in(key, value, Some(Layer::User))
    }

    fn set_in(&mut self, key: &str, value: Value, forced: Option<Layer>) -> Result<(), EditError> {
        let resolved = self.resolve(key)?;
        if Self::is_list(&resolved) {
            return Err(EditError::ListSetting {
                key: key.to_owned(),
            });
        }
        if resolved.rel == "name" && resolved.source.is_some() {
            return Err(EditError::NotEditable {
                key: key.to_owned(),
                reason: "names the Source: remove it and add a new one".into(),
            });
        }
        let mut problems = Vec::new();
        check_value(&value, resolved.setting.kind, key, &mut problems);
        if problems.iter().any(|p| p.severity == Severity::Error) {
            return Err(EditError::Invalid(problems));
        }
        let mut layer = self.target(key, &resolved)?;
        if let Some(forced) = forced {
            self.check_file(forced)?;
            layer = forced;
        }
        let (source, rel) = (resolved.source.map(str::to_owned), resolved.rel.to_owned());
        let doc = self.doc_mut(layer);
        doc.ensure_started();
        let table = match &source {
            Some(name) => source_entry_mut(&mut doc.doc, name, true).expect("created"),
            None => doc.doc.as_table_mut() as &mut dyn TableLike,
        };
        insert_path(table, &rel, to_item(&value));
        self.refresh();
        Ok(())
    }

    /// [`SettingsEditor::set`] from text, parsed like an environment value:
    /// plain text for strings, paths, enums and patterns, `true`/`false`, a
    /// whole number, TOML syntax for lists and tables.
    pub fn set_text(&mut self, key: &str, text: &str) -> Result<(), EditError> {
        let resolved = self.resolve(key)?;
        let mut problems = Vec::new();
        match parse_override(text, resolved.setting, key, None, &mut problems) {
            Some(value) => self.set(key, value),
            None => Err(EditError::Invalid(problems)),
        }
    }

    /// Removes the user's override of `key`, so the machine value (or the
    /// default) applies again.
    pub fn revert(&mut self, key: &str) -> Result<(), EditError> {
        let resolved = self.resolve(key)?;
        if Self::layer_value(&self.user_table, &resolved).is_none() {
            return Err(EditError::NotOverridden {
                key: key.to_owned(),
            });
        }
        let (source, rel) = (resolved.source.map(str::to_owned), resolved.rel.to_owned());
        if let Some(name) = &source
            && !self.in_machine(name)
        {
            return Err(EditError::NotOverridden {
                key: key.to_owned(),
            });
        }
        remove_key(&mut self.user.doc, source.as_deref(), &rel);
        self.refresh();
        Ok(())
    }

    /// Removes `key` from the file an edit would go to, so the next layer
    /// down (or the default) applies. For optional settings such as
    /// `sftp.host_key_fingerprint`.
    pub fn unset(&mut self, key: &str) -> Result<(), EditError> {
        let resolved = self.resolve(key)?;
        if Self::is_list(&resolved) {
            return Err(EditError::ListSetting {
                key: key.to_owned(),
            });
        }
        let layer = self.target(key, &resolved)?;
        let table = match layer {
            Layer::Machine => &self.machine_table,
            _ => &self.user_table,
        };
        if Self::layer_value(table, &resolved).is_none() {
            if layer == Layer::User && Self::layer_value(&self.machine_table, &resolved).is_some() {
                return Err(EditError::ReadOnly {
                    what: format!("`{key}`"),
                });
            }
            return Ok(());
        }
        let (source, rel) = (resolved.source.map(str::to_owned), resolved.rel.to_owned());
        let doc = &mut self.doc_mut(layer).doc;
        remove_key(doc, source.as_deref(), &rel);
        self.refresh();
        Ok(())
    }

    /// The merged Sources.
    pub fn sources(&self) -> Vec<SourceView> {
        self.loaded
            .source_names()
            .into_iter()
            .map(|name| {
                let own = !self.in_machine(&name);
                SourceView {
                    removable: own || self.machine_writable,
                    own,
                    name,
                }
            })
            .collect()
    }

    /// Adds a Source with only its name (set its other keys next): to the
    /// Machine Config when writable, else as the user's own.
    pub fn add_source(&mut self, name: &str) -> Result<(), EditError> {
        let name = name.trim();
        let mut problems = Vec::new();
        if name.is_empty() {
            problems.push(Problem::error("source", "a Source needs a name"));
            return Err(EditError::Invalid(problems));
        }
        if self.loaded.source_names().iter().any(|n| n == name) {
            return Err(EditError::NameTaken {
                name: name.to_owned(),
            });
        }
        let layer = if self.machine_writable {
            Layer::Machine
        } else {
            Layer::User
        };
        self.check_file(layer)?;
        let doc = self.doc_mut(layer);
        doc.ensure_started();
        source_entry_mut(&mut doc.doc, name, true);
        self.refresh();
        Ok(())
    }

    /// Removes a Source: the user's own always, a machine Source only when
    /// the Machine Config is writable (the user's override entry for it
    /// goes too, or it would become a Source of the user's own).
    pub fn remove_source(&mut self, name: &str) -> Result<(), EditError> {
        if !self.loaded.source_names().iter().any(|n| n == name) {
            return Err(EditError::UnknownSource {
                name: name.to_owned(),
            });
        }
        if self.in_machine(name) {
            if !self.machine_writable {
                return Err(EditError::ReadOnly {
                    what: format!("Source `{name}`"),
                });
            }
            remove_source_entry(&mut self.machine.doc, name);
        }
        remove_source_entry(&mut self.user.doc, name);
        self.refresh();
        Ok(())
    }

    /// The items of a concatenated list (`source[alpha].rules`,
    /// `ignore.patterns`, ...): machine items first, then the user's.
    pub fn items(&self, key: &str) -> Result<Vec<ListItem>, EditError> {
        let resolved = self.list_key(key)?;
        let origin = self.loaded.origin(key);
        if origin.is_locked() {
            let values = self.loaded.value(key).and_then(Value::as_array);
            return Ok(values
                .into_iter()
                .flatten()
                .map(|v| ListItem {
                    value: v.clone(),
                    layer: origin.layer,
                    editable: false,
                })
                .collect());
        }
        let machine_editable = self.machine_writable;
        let mut items = Vec::new();
        for (table, layer, editable) in [
            (&self.machine_table, Layer::Machine, machine_editable),
            (&self.user_table, Layer::User, true),
        ] {
            if let Some(Value::Array(values)) = Self::layer_value(table, &resolved) {
                items.extend(values.iter().map(|v| ListItem {
                    value: v.clone(),
                    layer,
                    editable,
                }));
            }
        }
        Ok(items)
    }

    fn list_key<'a>(&self, key: &'a str) -> Result<Key<'a>, EditError> {
        let resolved = self.resolve(key)?;
        if Self::is_list(&resolved) {
            Ok(resolved)
        } else {
            Err(EditError::UnknownSetting {
                key: key.to_owned(),
            })
        }
    }

    fn check_item(key: &Key, path: &str, value: &Value) -> Result<(), EditError> {
        let mut problems = Vec::new();
        check_value(
            &Value::Array(vec![value.clone()]),
            key.setting.kind,
            path,
            &mut problems,
        );
        if problems.iter().any(|p| p.severity == Severity::Error) {
            Err(EditError::Invalid(problems))
        } else {
            Ok(())
        }
    }

    fn unlocked(&self, key: &str) -> Result<(), EditError> {
        let origin = self.loaded.origin(key);
        if origin.is_locked() {
            return Err(EditError::Locked {
                key: key.to_owned(),
                by: origin
                    .detail
                    .clone()
                    .unwrap_or_else(|| "the environment".into()),
            });
        }
        Ok(())
    }

    /// Appends an item: to the Machine Config when writable (and the list
    /// belongs to a machine Source or is global), else to the user's.
    pub fn add_item(&mut self, key: &str, value: Value) -> Result<(), EditError> {
        let resolved = self.list_key(key)?;
        self.unlocked(key)?;
        Self::check_item(&resolved, key, &value)?;
        let layer = match resolved.source {
            Some(name) if !self.in_machine(name) => Layer::User,
            _ if self.machine_writable => Layer::Machine,
            _ => Layer::User,
        };
        self.check_file(layer)?;
        let table = match layer {
            Layer::Machine => &self.machine_table,
            _ => &self.user_table,
        };
        let mut values = match Self::layer_value(table, &resolved) {
            Some(Value::Array(values)) => values.clone(),
            _ => Vec::new(),
        };
        values.push(value);
        self.write_list(layer, &resolved, values);
        Ok(())
    }

    /// Replaces one layer's items of a concatenated list as a whole (a
    /// rule editor's per-layer table). The Machine layer needs a writable
    /// Machine Config and, for a Source key, a machine Source.
    pub fn set_items(
        &mut self,
        key: &str,
        layer: Layer,
        values: Vec<Value>,
    ) -> Result<(), EditError> {
        let resolved = self.list_key(key)?;
        self.unlocked(key)?;
        for value in &values {
            Self::check_item(&resolved, key, value)?;
        }
        let layer = match layer {
            Layer::Machine => {
                if !self.machine_writable
                    || resolved.source.is_some_and(|name| !self.in_machine(name))
                {
                    return Err(EditError::ReadOnly {
                        what: format!("the machine items of `{key}`"),
                    });
                }
                Layer::Machine
            }
            _ => Layer::User,
        };
        self.check_file(layer)?;
        self.write_list(layer, &resolved, values);
        Ok(())
    }

    /// Replaces item `index` (of [`SettingsEditor::items`]).
    pub fn update_item(&mut self, key: &str, index: usize, value: Value) -> Result<(), EditError> {
        let resolved = self.list_key(key)?;
        self.unlocked(key)?;
        Self::check_item(&resolved, key, &value)?;
        let (layer, mut values, at) = self.locate_item(key, &resolved, index)?;
        values[at] = value;
        self.write_list(layer, &resolved, values);
        Ok(())
    }

    /// Removes item `index` (of [`SettingsEditor::items`]).
    pub fn remove_item(&mut self, key: &str, index: usize) -> Result<(), EditError> {
        let resolved = self.list_key(key)?;
        self.unlocked(key)?;
        let (layer, mut values, at) = self.locate_item(key, &resolved, index)?;
        values.remove(at);
        self.write_list(layer, &resolved, values);
        Ok(())
    }

    /// The layer holding item `index`, that layer's list and the index in it.
    fn locate_item(
        &self,
        key: &str,
        resolved: &Key,
        index: usize,
    ) -> Result<(Layer, Vec<Value>, usize), EditError> {
        let list = |table| match Self::layer_value(table, resolved) {
            Some(Value::Array(values)) => values.clone(),
            _ => Vec::new(),
        };
        let machine = list(&self.machine_table);
        if index < machine.len() {
            if !self.machine_writable {
                return Err(EditError::ReadOnly {
                    what: format!("item {index} of `{key}`"),
                });
            }
            return Ok((Layer::Machine, machine, index));
        }
        let user = list(&self.user_table);
        let at = index - machine.len();
        if at < user.len() {
            return Ok((Layer::User, user, at));
        }
        Err(EditError::NoItem {
            key: key.to_owned(),
            index,
        })
    }

    fn write_list(&mut self, layer: Layer, resolved: &Key, values: Vec<Value>) {
        let (source, rel) = (resolved.source.map(str::to_owned), resolved.rel.to_owned());
        let doc = self.doc_mut(layer);
        if values.is_empty() {
            remove_key(&mut doc.doc, source.as_deref(), &rel);
        } else {
            doc.ensure_started();
            let table = match &source {
                Some(name) => source_entry_mut(&mut doc.doc, name, true).expect("created"),
                None => doc.doc.as_table_mut() as &mut dyn TableLike,
            };
            insert_path(table, &rel, to_item(&Value::Array(values)));
        }
        self.refresh();
    }

    /// Validates the merged result and writes the changed files. Nothing
    /// is written when it has errors or a file changed on disk since it was
    /// read.
    pub fn save(&mut self) -> Result<SaveOutcome, SaveError> {
        if !self.is_dirty() {
            return Ok(SaveOutcome::default());
        }
        if self.loaded.has_errors() {
            return Err(SaveError::Invalid(self.loaded.problems().to_vec()));
        }
        let mut changed = Vec::new();
        for (layer, doc) in [(Layer::Machine, &self.machine), (Layer::User, &self.user)] {
            if !doc.is_dirty() {
                continue;
            }
            let path = doc.path.clone().expect("edited layers have a path");
            let now = match std::fs::read_to_string(&path) {
                Ok(text) => Some(text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    return Err(SaveError::Io {
                        path,
                        message: e.to_string(),
                    });
                }
            };
            if now != doc.on_disk {
                return Err(SaveError::Conflict { path });
            }
            changed.push((layer, path, doc.text()));
        }
        let mut outcome = SaveOutcome::default();
        for (layer, path, text) in changed {
            write_atomically(&path, &text).map_err(|e| SaveError::Io {
                path: path.clone(),
                message: e.to_string(),
            })?;
            self.doc_mut(layer).on_disk = Some(text);
            outcome.written.push((layer, path));
        }
        self.refresh();
        Ok(outcome)
    }
}

/// Whether this account can write the Machine Config: an existing file when
/// it opens for writing, a missing one when its folder takes a new file.
fn writable(path: &Path, exists: bool) -> bool {
    if exists {
        return std::fs::OpenOptions::new().append(true).open(path).is_ok();
    }
    let Some(dir) = path.parent().filter(|d| d.is_dir()) else {
        return false;
    };
    let probe = dir.join(format!(".sftpuploader-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Writes `text` to a temp file beside `path`, copies the old file's
/// permissions and renames it over `path`. Creates the folder if needed.
fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map_or_else(|| "config".into(), |n| n.to_string_lossy().into_owned());
    let temp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    let result = (|| {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        if let Ok(meta) = std::fs::metadata(path) {
            std::fs::set_permissions(&temp, meta.permissions())?;
        }
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// The default of a setting, from the model's defaults.
fn default_value(key: &Key) -> Option<Value> {
    let table = match key.source {
        Some(name) => {
            let mut source = Value::try_from(super::SourceConfig::directory(name, "")).ok()?;
            if let Value::Table(t) = &mut source {
                t.remove("directory");
            }
            source
        }
        None => Value::try_from(Config::default()).ok()?,
    };
    get_path(table.as_table()?, key.rel).cloned()
}

fn source_entry<'t>(table: &'t toml::Table, name: &str) -> Option<&'t toml::Table> {
    table
        .get("source")?
        .as_array()?
        .iter()
        .filter_map(Value::as_table)
        .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
}

fn entry_name(table: &dyn TableLike) -> Option<&str> {
    table.get("name").and_then(Item::as_str)
}

/// The `[[source]]` entry named `name` in a document, created when asked.
fn source_entry_mut<'d>(
    doc: &'d mut DocumentMut,
    name: &str,
    create: bool,
) -> Option<&'d mut dyn TableLike> {
    if doc.get("source").is_none() {
        if !create {
            return None;
        }
        doc.insert(
            "source",
            Item::ArrayOfTables(toml_edit::ArrayOfTables::new()),
        );
    }
    let item = doc.get_mut("source")?;
    if let Some(array) = item.as_array_of_tables() {
        let position = array.iter().position(|t| entry_name(t) == Some(name));
        let array = item.as_array_of_tables_mut().expect("checked");
        let index = match position {
            Some(i) => i,
            None if create => {
                let mut table = toml_edit::Table::new();
                table.insert("name", toml_edit::value(name));
                array.push(table);
                array.len() - 1
            }
            None => return None,
        };
        return array.get_mut(index).map(|t| t as &mut dyn TableLike);
    }
    // `source = [{ name = ... }]`: an inline array of tables.
    let array = item.as_array_mut()?;
    let position = array.iter().position(|v| {
        v.as_inline_table()
            .and_then(|t| t.get("name"))
            .and_then(toml_edit::Value::as_str)
            == Some(name)
    });
    let index = match position {
        Some(i) => i,
        None if create => {
            let mut table = toml_edit::InlineTable::new();
            table.insert("name", name.into());
            array.push(table);
            array.len() - 1
        }
        None => return None,
    };
    array
        .get_mut(index)?
        .as_inline_table_mut()
        .map(|t| t as &mut dyn TableLike)
}

fn remove_source_entry(doc: &mut DocumentMut, name: &str) {
    let Some(item) = doc.get_mut("source") else {
        return;
    };
    if let Some(array) = item.as_array_of_tables_mut() {
        array.retain(|t| entry_name(t) != Some(name));
        if array.is_empty() {
            doc.remove("source");
        }
    } else if let Some(array) = item.as_array_mut() {
        array.retain(|v| {
            v.as_inline_table()
                .and_then(|t| t.get("name"))
                .and_then(toml_edit::Value::as_str)
                != Some(name)
        });
        if array.is_empty() {
            doc.remove("source");
        }
    }
}

/// Sets `path` (dotted) inside `table`, creating parent tables and keeping
/// the comment that trailed a replaced value.
fn insert_path(table: &mut dyn TableLike, path: &str, mut item: Item) {
    let mut parts: Vec<&str> = path.split('.').collect();
    let leaf = parts.pop().expect("non-empty key");
    let mut current = table;
    for part in parts {
        if current.get(part).and_then(Item::as_table_like).is_none() {
            let mut new = toml_edit::Table::new();
            new.set_implicit(true);
            current.insert(part, Item::Table(new));
        }
        current = current
            .get_mut(part)
            .and_then(Item::as_table_like_mut)
            .expect("just made a table");
    }
    if let (Some(Item::Value(old)), Item::Value(new)) = (current.get(leaf), &mut item) {
        *new.decor_mut() = old.decor().clone();
    }
    current.insert(leaf, item);
}

/// Removes `path` from the document (or from Source `source`), then any
/// table left empty, and a user Source entry left with only its name.
fn remove_key(doc: &mut DocumentMut, source: Option<&str>, path: &str) {
    match source {
        Some(name) => {
            let Some(entry) = source_entry_mut(doc, name, false) else {
                return;
            };
            remove_path(entry, path);
            let only_name = entry.iter().all(|(k, _)| k == "name");
            if only_name {
                remove_source_entry(doc, name);
            }
        }
        None => remove_path(doc.as_table_mut(), path),
    }
}

fn remove_path(table: &mut dyn TableLike, path: &str) {
    match path.split_once('.') {
        None => {
            table.remove(path);
        }
        Some((head, rest)) => {
            if let Some(child) = table.get_mut(head).and_then(Item::as_table_like_mut) {
                remove_path(child, rest);
                if child.is_empty() {
                    table.remove(head);
                }
            }
        }
    }
}

/// A TOML value as a document item: arrays of tables become `[[...]]`.
fn to_item(value: &Value) -> Item {
    match value {
        Value::Array(values) if !values.is_empty() && values.iter().all(Value::is_table) => {
            let mut array = toml_edit::ArrayOfTables::new();
            for v in values {
                let mut table = toml_edit::Table::new();
                if let Value::Table(t) = v {
                    for (k, v) in t {
                        table.insert(k, Item::Value(to_edit_value(v)));
                    }
                }
                array.push(table);
            }
            Item::ArrayOfTables(array)
        }
        _ => Item::Value(to_edit_value(value)),
    }
}

fn to_edit_value(value: &Value) -> toml_edit::Value {
    value
        .to_string()
        .parse::<toml_edit::Value>()
        .expect("a TOML value prints as a TOML value")
}

/// What [`test_pattern`] found: counts only, never file names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatternCounts {
    /// Files looked at.
    pub files: u64,
    /// Files the pattern matches.
    pub matched: u64,
    /// Distinct values of the required capture among the matches.
    pub captures: Option<u64>,
    /// The folder had more files than are looked at.
    pub truncated: bool,
}

/// Why a pattern failed [`test_pattern`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatternError {
    pub message: String,
    pub suggestion: Option<String>,
}

/// The most files [`test_pattern`] looks at.
pub const PATTERN_TEST_LIMIT: u64 = 100_000;

/// The live pattern check of a rule editor: checks the dialect (and the
/// named capture `capture`, for group and run patterns), then counts the
/// files under `dir` whose Source-relative path (with `/`) it matches.
/// Symlinks are not followed. Never returns file names.
pub fn test_pattern(
    dir: &Path,
    pattern: &str,
    capture: Option<&str>,
) -> Result<PatternCounts, PatternError> {
    let regex = compile(pattern).map_err(|(message, suggestion)| PatternError {
        message,
        suggestion: Some(suggestion),
    })?;
    if let Some(name) = capture
        && !regex.capture_names().any(|n| n == Some(name))
    {
        return Err(PatternError {
            message: format!("needs a named capture `(?<{name}>...)`"),
            suggestion: Some(format!(
                "wrap the part that names the {name} in `(?<{name}>...)`"
            )),
        });
    }
    let mut counts = PatternCounts {
        files: 0,
        matched: 0,
        captures: None,
        truncated: false,
    };
    let mut seen = BTreeSet::new();
    let mut stack = vec![(dir.to_owned(), String::new())];
    while let Some((folder, prefix)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = format!("{prefix}{name}");
            if kind.is_dir() {
                stack.push((entry.path(), format!("{rel}/")));
            } else if kind.is_file() {
                if counts.files >= PATTERN_TEST_LIMIT {
                    counts.truncated = true;
                    break;
                }
                counts.files += 1;
                if let Some(caps) = regex.captures(&rel) {
                    counts.matched += 1;
                    if let Some(m) = capture.and_then(|c| caps.name(c)) {
                        seen.insert(m.as_str().to_owned());
                    }
                }
            }
        }
    }
    if capture.is_some() {
        counts.captures = Some(seen.len() as u64);
    }
    Ok(counts)
}
