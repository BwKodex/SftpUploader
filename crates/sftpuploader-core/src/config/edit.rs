//! Editing the layered configuration from a UI (GUI and terminal Settings).
//!
//! A [`SettingsEditor`] holds the Machine Config and the User Overrides as
//! comment-preserving `toml_edit` documents. Edits ([`Edit`]) change those
//! documents in memory; [`SettingsEditor::validate`] loads the edited result
//! like a Run would (every layer, the profiles the Sources name, any staged
//! profiles), and [`SettingsEditor::save`] writes only when the whole result
//! has no errors: staged profiles first, then each changed file atomically
//! (temporary file, then rename, keeping the file's permissions).
//!
//! Where an edit goes ([`Target::Auto`]): Machine Config when this account
//! can write it, else the User Overrides, where it shadows the machine value
//! for this user only and can be reverted ([`Edit::revert`]). A Source field
//! goes where its Source lives: a Source of the user's own stays in the User
//! Overrides. Rule and ignore lists concatenate (machine entries first), so
//! a list edit names its layer with [`Target::Machine`] or [`Target::User`].

use std::fmt;
use std::path::{Path, PathBuf};

use toml_edit::{ArrayOfTables, DocumentMut, Item, Table as EditTable, Value as EditValue};

use super::layers::{LoadedConfig, Texts, load_with};
use super::settings::{setting, source_setting};
use super::{ConfigInputs, Layer, Problem, SCHEMA_VERSION, Severity};
use crate::profile::{
    LoadedProfile, Profile, ProfileError, ProfileScope, ProfileStore, check_sources,
};

/// Which file an edit is written to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Target {
    /// Machine Config when writable for this account, else the User
    /// Overrides. A Source field follows its Source.
    #[default]
    Auto,
    /// Machine Config; refused when this account cannot write it.
    Machine,
    /// The User Overrides (per-user preferences such as `ui.theme`, or the
    /// user's own rules).
    User,
}

/// One change. Keys are key paths as in problems: `sftp.port`,
/// `source[alpha].directory`, `source[alpha].rules`.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Sets a setting in the target file.
    Set {
        key: String,
        value: toml::Value,
        target: Target,
    },
    /// Removes a setting from the target file (a lower layer or the default
    /// applies again).
    Unset { key: String, target: Target },
    /// Adds a Source (`fields` without the name). Its name must not be taken.
    AddSource { name: String, fields: toml::Table },
    /// Removes a Source: the user's own from the User Overrides, a machine
    /// Source only when Machine Config is writable.
    RemoveSource { name: String },
    /// Saves a packaging profile with the batch (validated with it; the
    /// version is bumped on save).
    SaveProfile {
        profile: Profile,
        scope: ProfileScope,
    },
}

impl Edit {
    /// Sets `key` to `value` in the automatic target.
    pub fn set(key: impl Into<String>, value: impl Into<toml::Value>) -> Self {
        Edit::Set {
            key: key.into(),
            value: value.into(),
            target: Target::Auto,
        }
    }

    /// Drops the user's override of `key`.
    pub fn revert(key: impl Into<String>) -> Self {
        Edit::Unset {
            key: key.into(),
            target: Target::User,
        }
    }
}

/// Why an edit cannot be applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    UnknownSetting(String),
    /// Supplied by the environment or a flag; a saved value would not apply.
    Locked {
        key: String,
        by: Option<String>,
    },
    MachineConfigReadOnly,
    /// No per-account folder for User Overrides (or no Machine Config path).
    NoFile(Layer),
    /// The file is not valid TOML, so it cannot be edited safely.
    Unparsable {
        path: PathBuf,
        message: String,
    },
    UnknownSource(String),
    SourceExists(String),
    InvalidName(String),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::UnknownSetting(key) => write!(f, "`{key}` is not a setting"),
            EditError::Locked { key, by } => match by {
                Some(by) => write!(f, "`{key}` is locked by {by}"),
                None => write!(f, "`{key}` is locked by the environment or a flag"),
            },
            EditError::MachineConfigReadOnly => {
                write!(f, "the Machine Config is read-only for this account")
            }
            EditError::NoFile(Layer::User) => write!(f, "no per-account folder for User Overrides"),
            EditError::NoFile(_) => write!(f, "no Machine Config file"),
            EditError::Unparsable { path, message } => {
                write!(f, "{} is not valid TOML: {message}", path.display())
            }
            EditError::UnknownSource(name) => write!(f, "no Source named `{name}`"),
            EditError::SourceExists(name) => write!(f, "a Source named `{name}` already exists"),
            EditError::InvalidName(name) => write!(f, "`{name}` is not a usable Source name"),
        }
    }
}

impl std::error::Error for EditError {}

/// Why a save wrote nothing (or failed while writing).
#[derive(Debug)]
pub enum SaveError {
    /// The edited configuration has errors (warnings included for display).
    Invalid(Vec<Problem>),
    Io {
        path: PathBuf,
        error: std::io::Error,
    },
    Profile(ProfileError),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::Invalid(problems) => {
                let errors = problems
                    .iter()
                    .filter(|p| p.severity == Severity::Error)
                    .count();
                write!(f, "the settings have {errors} error(s); nothing was saved")
            }
            SaveError::Io { path, error } => write!(f, "{}: {error}", path.display()),
            SaveError::Profile(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for SaveError {}

/// What a save wrote.
#[derive(Debug)]
pub struct Saved {
    /// The configuration files written (Machine and/or User), in that order.
    pub written: Vec<Layer>,
    /// The profiles written, with their new version and SHA-256.
    pub profiles: Vec<LoadedProfile>,
    /// Warnings of the saved configuration.
    pub problems: Vec<Problem>,
}

/// One editable file.
#[derive(Debug, Clone)]
struct Doc {
    path: PathBuf,
    doc: Result<DocumentMut, String>,
    existed: bool,
    dirty: bool,
}

impl Doc {
    fn open(path: &Path) -> Self {
        let (text, existed) = match std::fs::read_to_string(path) {
            Ok(text) => (Ok(text), true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Ok(String::new()), false),
            Err(e) => (Err(e.to_string()), true),
        };
        Doc {
            path: path.to_owned(),
            doc: text.and_then(|t| t.parse::<DocumentMut>().map_err(|e| e.to_string())),
            existed,
            dirty: false,
        }
    }

    fn get(&self) -> Option<&DocumentMut> {
        self.doc.as_ref().ok()
    }

    fn get_mut(&mut self) -> Result<&mut DocumentMut, EditError> {
        match &mut self.doc {
            Ok(doc) => {
                self.dirty = true;
                Ok(doc)
            }
            Err(message) => Err(EditError::Unparsable {
                path: self.path.clone(),
                message: message.clone(),
            }),
        }
    }

    fn text(&self) -> Option<String> {
        let doc = self.get()?;
        if !self.existed && !doc.contains_key("schema_version") {
            return Some(format!("schema_version = {SCHEMA_VERSION}\n\n{doc}"));
        }
        Some(doc.to_string())
    }
}

/// Edits the Machine Config and User Overrides as one batch.
#[derive(Debug, Clone)]
pub struct SettingsEditor {
    inputs: ConfigInputs,
    loaded: LoadedConfig,
    machine: Option<Doc>,
    user: Option<Doc>,
    profiles: Vec<(Profile, ProfileScope)>,
}

impl SettingsEditor {
    /// Reads both files. A file that cannot be parsed is reported by
    /// [`SettingsEditor::loaded`]; edits to it are refused.
    pub fn open(inputs: &ConfigInputs) -> Self {
        Self {
            loaded: super::load(inputs),
            machine: inputs.machine_config.as_deref().map(Doc::open),
            user: inputs.user_overrides.as_deref().map(Doc::open),
            inputs: inputs.clone(),
            profiles: Vec::new(),
        }
    }

    /// The configuration as it was when the editor opened (origins, locks).
    pub fn loaded(&self) -> &LoadedConfig {
        &self.loaded
    }

    pub fn inputs(&self) -> &ConfigInputs {
        &self.inputs
    }

    pub fn machine_config_writable(&self) -> bool {
        self.loaded.machine_config_writable()
    }

    /// True when an edit has been applied.
    pub fn is_dirty(&self) -> bool {
        self.machine.as_ref().is_some_and(|d| d.dirty)
            || self.user.as_ref().is_some_and(|d| d.dirty)
            || !self.profiles.is_empty()
    }

    /// The value one file holds for `key` (with the edits so far), if any.
    /// Only [`Layer::Machine`] and [`Layer::User`] have files.
    pub fn value_in(&self, layer: Layer, key: &str) -> Option<toml::Value> {
        let doc = match layer {
            Layer::Machine => self.machine.as_ref()?.get()?,
            Layer::User => self.user.as_ref()?.get()?,
            _ => return None,
        };
        let table: toml::Table = doc.to_string().parse().ok()?;
        let (source, rest) = split_key(key);
        let mut value: &toml::Value = match source {
            Some(name) => table
                .get("source")?
                .as_array()?
                .iter()
                .find(|s| s.get("name").and_then(toml::Value::as_str) == Some(name))?,
            None => {
                let first = rest.split('.').next()?;
                let v = table.get(first)?;
                return walk(v, rest.split('.').skip(1)).cloned();
            }
        };
        if rest.is_empty() {
            return Some(value.clone());
        }
        value = walk(value, rest.split('.'))?;
        Some(value.clone())
    }

    /// The names of the Sources a file defines (with the edits so far).
    pub fn sources_in(&self, layer: Layer) -> Vec<String> {
        let doc = match layer {
            Layer::Machine => self.machine.as_ref().and_then(Doc::get),
            Layer::User => self.user.as_ref().and_then(Doc::get),
            _ => None,
        };
        doc.and_then(|d| d.get("source"))
            .map(|item| {
                source_entries(item)
                    .into_iter()
                    .filter_map(|t| t.get("name").and_then(Item::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Applies one edit to the documents in memory.
    pub fn apply(&mut self, edit: Edit) -> Result<(), EditError> {
        match edit {
            Edit::Set { key, value, target } => self.set(&key, Some(value), target),
            Edit::Unset { key, target } => self.set(&key, None, target),
            Edit::AddSource { name, fields } => self.add_source(&name, fields),
            Edit::RemoveSource { name } => self.remove_source(&name),
            Edit::SaveProfile { profile, scope } => {
                self.profiles
                    .retain(|(p, s)| !(p.name == profile.name && *s == scope));
                self.profiles.push((profile, scope));
                Ok(())
            }
        }
    }

    fn set(
        &mut self,
        key: &str,
        value: Option<toml::Value>,
        target: Target,
    ) -> Result<(), EditError> {
        let (source, rest) = split_key(key);
        let known = match source {
            Some(_) => source_setting(rest).is_some_and(|s| s.key != "name"),
            None => setting(rest).is_some(),
        };
        if !known {
            return Err(EditError::UnknownSetting(key.to_owned()));
        }
        let origin = self.loaded.origin(key);
        if origin.is_locked() && value.is_some() {
            return Err(EditError::Locked {
                key: key.to_owned(),
                by: origin.detail.clone(),
            });
        }
        let value = value.map(|v| to_edit_value(&v));
        match source {
            None => {
                let layer = self.resolve(target)?;
                let doc = self.doc_mut(layer)?;
                match value {
                    Some(v) => set_path(doc.as_table_mut(), rest, v),
                    None => unset_path(doc.as_table_mut(), rest),
                }
            }
            Some(name) => {
                let in_machine = self.sources_in(Layer::Machine).iter().any(|s| s == name);
                let in_user = self.sources_in(Layer::User).iter().any(|s| s == name);
                if !in_machine && !in_user {
                    return Err(EditError::UnknownSource(name.to_owned()));
                }
                let layer = match target {
                    Target::Auto if in_machine && self.machine_config_writable() => Layer::Machine,
                    Target::Auto => Layer::User,
                    other => self.resolve(other)?,
                };
                if layer == Layer::Machine && !in_machine {
                    return Err(EditError::UnknownSource(name.to_owned()));
                }
                let doc = self.doc_mut(layer)?;
                match value {
                    Some(v) => {
                        let entry = source_entry(doc, name, true).expect("created");
                        set_path(entry, rest, v);
                    }
                    None => {
                        if let Some(entry) = source_entry(doc, name, false) {
                            unset_path(entry, rest);
                            // A user entry left with only its name overrides nothing.
                            if layer == Layer::User && in_machine && entry.len() <= 1 {
                                remove_source_entry(doc, name);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn add_source(&mut self, name: &str, fields: toml::Table) -> Result<(), EditError> {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed != name {
            return Err(EditError::InvalidName(name.to_owned()));
        }
        let taken = self.sources_in(Layer::Machine).iter().any(|s| s == name)
            || self.sources_in(Layer::User).iter().any(|s| s == name)
            || self
                .loaded
                .config()
                .is_some_and(|c| c.source.iter().any(|s| s.name == name));
        if taken {
            return Err(EditError::SourceExists(name.to_owned()));
        }
        for key in fields.keys() {
            if source_setting(key).is_none() && !fields[key].is_table() {
                return Err(EditError::UnknownSetting(format!("source[{name}].{key}")));
            }
        }
        let layer = self.resolve(Target::Auto)?;
        let doc = self.doc_mut(layer)?;
        let entry = source_entry(doc, name, true).expect("created");
        for (key, value) in &fields {
            if key != "name" {
                set_path(entry, key, to_edit_value(value));
            }
        }
        Ok(())
    }

    fn remove_source(&mut self, name: &str) -> Result<(), EditError> {
        let in_machine = self.sources_in(Layer::Machine).iter().any(|s| s == name);
        let in_user = self.sources_in(Layer::User).iter().any(|s| s == name);
        if !in_machine && !in_user {
            return Err(EditError::UnknownSource(name.to_owned()));
        }
        if in_machine {
            if !self.machine_config_writable() {
                return Err(EditError::MachineConfigReadOnly);
            }
            remove_source_entry(self.doc_mut(Layer::Machine)?, name);
        }
        if in_user {
            remove_source_entry(self.doc_mut(Layer::User)?, name);
        }
        Ok(())
    }

    fn resolve(&self, target: Target) -> Result<Layer, EditError> {
        match target {
            Target::Auto if self.machine_config_writable() => Ok(Layer::Machine),
            Target::Auto | Target::User => Ok(Layer::User),
            Target::Machine if self.machine_config_writable() => Ok(Layer::Machine),
            Target::Machine => Err(EditError::MachineConfigReadOnly),
        }
    }

    fn doc_mut(&mut self, layer: Layer) -> Result<&mut DocumentMut, EditError> {
        let doc = match layer {
            Layer::Machine => self.machine.as_mut(),
            _ => self.user.as_mut(),
        };
        doc.ok_or(EditError::NoFile(layer))?.get_mut()
    }

    fn texts(&self) -> Texts {
        let text = |d: &Option<Doc>| d.as_ref().filter(|d| d.dirty).and_then(Doc::text);
        Texts {
            machine: text(&self.machine),
            user: text(&self.user),
        }
    }

    /// Every problem of the edited configuration (errors first), as a Run
    /// would see it, plus problems of the staged profiles and of the
    /// profiles the Sources name. Writes nothing.
    pub fn validate(&self) -> Vec<Problem> {
        self.check().1
    }

    fn check(&self) -> (LoadedConfig, Vec<Problem>) {
        let loaded = load_with(&self.inputs, &self.texts());
        let mut problems = loaded.problems().to_vec();
        for (profile, _) in &self.profiles {
            if let Err(e) = toml::to_string(profile)
                .map_err(|e| ProfileError::Invalid {
                    name: Some(profile.name.clone()),
                    problems: vec![e.to_string()],
                })
                .and_then(|text| Profile::parse(text.as_bytes()))
            {
                let messages = match e {
                    ProfileError::Invalid { problems, .. } => problems,
                    other => vec![other.to_string()],
                };
                problems.extend(messages.into_iter().map(|m| {
                    let (field, message) = match m.split_once(": ") {
                        Some((field, message)) if !field.contains(' ') => {
                            (format!(".{field}"), message.to_owned())
                        }
                        _ => (String::new(), m),
                    };
                    Problem::error(format!("profile[{}]{field}", profile.name), message)
                }));
            }
        }
        if let Some(config) = loaded.config() {
            let store = ProfileStore::for_inputs(&self.inputs);
            let staged: Vec<&str> = self.profiles.iter().map(|(p, _)| p.name.as_str()).collect();
            problems.extend(check_sources(config, &store).into_iter().filter(|p| {
                !config.source.iter().any(|s| {
                    p.key_path == format!("source[{}].profile", s.name)
                        && s.profile.as_deref().is_some_and(|n| staged.contains(&n))
                })
            }));
        }
        problems.sort_by_key(|p| p.severity);
        (loaded, problems)
    }

    /// Validates the edited configuration as a whole and, when it has no
    /// errors, writes the staged profiles and every changed file.
    pub fn save(&self) -> Result<Saved, SaveError> {
        let (_, problems) = self.check();
        if problems.iter().any(|p| p.severity == Severity::Error) {
            return Err(SaveError::Invalid(problems));
        }
        let store = ProfileStore::for_inputs(&self.inputs);
        let mut profiles = Vec::new();
        for (profile, scope) in &self.profiles {
            profiles.push(store.save(profile, *scope).map_err(SaveError::Profile)?);
        }
        let mut written = Vec::new();
        for (layer, doc) in [(Layer::Machine, &self.machine), (Layer::User, &self.user)] {
            if let Some(doc) = doc.as_ref().filter(|d| d.dirty)
                && let Some(text) = doc.text()
            {
                write_atomically(&doc.path, text.as_bytes()).map_err(|error| SaveError::Io {
                    path: doc.path.clone(),
                    error,
                })?;
                written.push(layer);
            }
        }
        Ok(Saved {
            written,
            profiles,
            problems,
        })
    }
}

/// `source[alpha].rules` -> (Some("alpha"), "rules"); `sftp.port` -> (None, "sftp.port").
fn split_key(key: &str) -> (Option<&str>, &str) {
    if let Some(rest) = key.strip_prefix("source[")
        && let Some((name, rest)) = rest.split_once(']')
    {
        return (Some(name), rest.strip_prefix('.').unwrap_or(rest));
    }
    (None, key)
}

fn walk<'a>(
    mut value: &'a toml::Value,
    parts: impl Iterator<Item = &'a str>,
) -> Option<&'a toml::Value> {
    for part in parts {
        value = value.as_table()?.get(part)?;
    }
    Some(value)
}

/// A converted value: inline, or an array of tables written as `[[...]]`.
enum Converted {
    Inline(EditValue),
    Tables(ArrayOfTables),
}

fn to_edit_value(value: &toml::Value) -> Converted {
    match value {
        toml::Value::Array(items)
            if !items.is_empty() && items.iter().all(toml::Value::is_table) =>
        {
            let mut array = ArrayOfTables::new();
            for item in items {
                let mut table = EditTable::new();
                for (k, v) in item.as_table().expect("checked") {
                    table.insert(k, Item::Value(inline(v)));
                }
                array.push(table);
            }
            Converted::Tables(array)
        }
        other => Converted::Inline(inline(other)),
    }
}

fn inline(value: &toml::Value) -> EditValue {
    match value {
        toml::Value::String(s) => s.as_str().into(),
        toml::Value::Integer(i) => (*i).into(),
        toml::Value::Float(f) => (*f).into(),
        toml::Value::Boolean(b) => (*b).into(),
        toml::Value::Datetime(d) => d
            .to_string()
            .parse::<EditValue>()
            .unwrap_or_else(|_| d.to_string().into()),
        toml::Value::Array(items) => {
            let mut array = toml_edit::Array::new();
            for item in items {
                array.push(inline(item));
            }
            EditValue::Array(array)
        }
        toml::Value::Table(table) => {
            let mut inline = toml_edit::InlineTable::new();
            for (k, v) in table {
                inline.insert(k, self::inline(v));
            }
            EditValue::InlineTable(inline)
        }
    }
}

/// Sets a dotted key path in `table`, creating (implicit) tables on the way
/// and keeping the decoration of a replaced value.
fn set_path(table: &mut EditTable, key: &str, value: Converted) {
    let (parents, leaf) = match key.rsplit_once('.') {
        Some((parents, leaf)) => (Some(parents), leaf),
        None => (None, key),
    };
    let mut current = table;
    for part in parents.into_iter().flat_map(|p| p.split('.')) {
        let item = current.entry(part).or_insert_with(|| {
            let mut t = EditTable::new();
            t.set_implicit(true);
            Item::Table(t)
        });
        if !item.is_table() {
            let converted = std::mem::take(item).into_table();
            *item = Item::Table(converted.unwrap_or_default());
        }
        current = item.as_table_mut().expect("just made a table");
    }
    match value {
        Converted::Inline(mut v) => {
            if let Some(Item::Value(old)) = current.get(leaf) {
                *v.decor_mut() = old.decor().clone();
            }
            current.insert(leaf, Item::Value(v));
        }
        Converted::Tables(array) => {
            current.insert(leaf, Item::ArrayOfTables(array));
        }
    }
}

/// Removes a dotted key path and any table it leaves empty.
fn unset_path(table: &mut EditTable, key: &str) {
    match key.split_once('.') {
        None => {
            table.remove(key);
        }
        Some((first, rest)) => {
            let Some(item) = table.get_mut(first) else {
                return;
            };
            let empty = match item {
                Item::Table(child) => {
                    unset_path(child, rest);
                    child.is_empty()
                }
                Item::Value(EditValue::InlineTable(child)) => {
                    unset_inline(child, rest);
                    child.is_empty()
                }
                _ => false,
            };
            if empty {
                table.remove(first);
            }
        }
    }
}

fn unset_inline(table: &mut toml_edit::InlineTable, key: &str) {
    match key.split_once('.') {
        None => {
            table.remove(key);
        }
        Some((first, rest)) => {
            if let Some(EditValue::InlineTable(child)) = table.get_mut(first) {
                unset_inline(child, rest);
                if child.is_empty() {
                    table.remove(first);
                }
            }
        }
    }
}

fn source_entries(item: &Item) -> Vec<&EditTable> {
    match item {
        Item::ArrayOfTables(a) => a.iter().collect(),
        _ => Vec::new(),
    }
}

/// The `[[source]]` entry named `name`; created when `create` is set.
fn source_entry<'a>(
    doc: &'a mut DocumentMut,
    name: &str,
    create: bool,
) -> Option<&'a mut EditTable> {
    let item = doc
        .entry("source")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    if !item.is_array_of_tables() {
        let converted = std::mem::take(item).into_array_of_tables();
        *item = Item::ArrayOfTables(converted.unwrap_or_default());
    }
    let array = item.as_array_of_tables_mut().expect("just made one");
    let position = array
        .iter()
        .position(|t| t.get("name").and_then(Item::as_str) == Some(name));
    let index = match position {
        Some(i) => i,
        None if create => {
            let mut table = EditTable::new();
            table.insert("name", toml_edit::value(name));
            array.push(table);
            array.len() - 1
        }
        None => {
            if array.is_empty() {
                doc.remove("source");
            }
            return None;
        }
    };
    doc.get_mut("source")
        .and_then(Item::as_array_of_tables_mut)
        .and_then(|a| a.get_mut(index))
}

fn remove_source_entry(doc: &mut DocumentMut, name: &str) {
    if let Some(array) = doc.get_mut("source").and_then(Item::as_array_of_tables_mut) {
        array.retain(|t| t.get("name").and_then(Item::as_str) != Some(name));
        if array.is_empty() {
            doc.remove("source");
        }
    }
}

/// Writes through a temporary file in the same folder, then renames; an
/// existing file's permissions are kept.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&temp, bytes)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&temp, meta.permissions());
    }
    std::fs::rename(&temp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}
