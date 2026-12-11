//! The Settings page (docs/spec/ui.md): the configuration at parity with
//! the GUI Settings screen, minus Appearance. Sections: Destination,
//! Secrets, Sources (with their rules, ignore lists and group/run patterns),
//! Profiles, Upload, Manifest, Data Directory, Reports and logs.
//!
//! Every edit goes through the shared settings editor
//! ([`sftpuploader_core::config::edit`]): edits to a read-only Machine
//! Config become the user's overrides, shown next to the machine value and
//! revertible with Delete. Ctrl+S saves everything in one validated save
//! (configuration and edited profiles), Ctrl+R discards, F4 lists the
//! issues, F5 checks the connection. Secrets show names and states only;
//! setting or clearing one writes the Secret Store at once.
//!
//! Keys: Ctrl+PgUp/PgDn (or Tab/Shift+Tab) change section, Up/Down move,
//! Enter edits or opens, Space toggles, Delete reverts/clears/removes, `A`
//! adds, Esc goes back. Profiles: `D` duplicate, `I` import, `X` export.
//! Reports and logs: `E` exports a Diagnostics Bundle.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use sftpuploader_core::config::edit::{
    EditError, SettingView, SettingsEditor, required_capture, test_pattern,
};
use sftpuploader_core::config::settings::{self, Kind, SETTINGS, SOURCE_SETTINGS};
use sftpuploader_core::config::{Config, Layer, Severity};
use sftpuploader_core::profile::{Profile, ProfileScope, ProfileStore};
use sftpuploader_engine::logging::{LogSetup, Surface};
use sftpuploader_engine::secrets::{Secret, SecretState};
use toml::Value;

use super::{Page, PageId, Tip};
use crate::tui::Context;
use crate::tui::help::{self, TipText};
use crate::tui::input::{InputOutcome, PathInput};

/// The page's key table (bottom line and the Help "Keys" topic).
pub const KEYS: &[(&str, &str)] = &[
    ("^S", "save"),
    ("^R", "discard"),
    ("F4", "issues"),
    ("F5", "connect"),
    ("^PgUp/Dn", "section"),
    ("Enter", "edit"),
    ("Del", "revert/clear"),
    ("A", "add"),
    ("Esc", "back"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Destination,
    Secrets,
    Sources,
    Profiles,
    Upload,
    Manifest,
    DataDirectory,
    ReportsAndLogs,
}

impl Section {
    const ALL: [Section; 8] = [
        Section::Destination,
        Section::Secrets,
        Section::Sources,
        Section::Profiles,
        Section::Upload,
        Section::Manifest,
        Section::DataDirectory,
        Section::ReportsAndLogs,
    ];

    fn title(self) -> &'static str {
        match self {
            Section::Destination => "Destination",
            Section::Secrets => "Secrets",
            Section::Sources => "Sources",
            Section::Profiles => "Profiles",
            Section::Upload => "Upload",
            Section::Manifest => "Manifest",
            Section::DataDirectory => "Data Directory",
            Section::ReportsAndLogs => "Reports and logs",
        }
    }

    /// The global settings shown in the section (key prefixes).
    fn prefixes(self) -> &'static [&'static str] {
        match self {
            Section::Destination => &["sftp."],
            Section::Upload => &["upload.", "retry.", "scan.", "plan.", "ignore.", "archive."],
            Section::Manifest => &["manifest."],
            Section::DataDirectory => &["state."],
            Section::ReportsAndLogs => &["report.", "logging.", "ui.log_level"],
            Section::Secrets | Section::Sources | Section::Profiles => &[],
        }
    }

    fn tip(self) -> TipText {
        match self {
            Section::Destination => help::TIP_SETTINGS_DESTINATION,
            Section::Secrets => help::TIP_SETTINGS_SECRETS,
            Section::Sources => help::TIP_SETTINGS_SOURCES,
            Section::Profiles => help::TIP_SETTINGS_PROFILES,
            _ => help::TIP_SETTINGS,
        }
    }
}

/// A Packaging Profile field the page edits as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProfileField {
    GroupPattern,
    RunPattern,
    LargeFileWarnMib,
    CompressPatterns,
    Rules,
    MaskPatterns,
}

impl ProfileField {
    const ALL: [ProfileField; 6] = [
        ProfileField::GroupPattern,
        ProfileField::RunPattern,
        ProfileField::LargeFileWarnMib,
        ProfileField::CompressPatterns,
        ProfileField::Rules,
        ProfileField::MaskPatterns,
    ];

    fn key(self) -> &'static str {
        match self {
            ProfileField::GroupPattern => "group_pattern",
            ProfileField::RunPattern => "run_pattern",
            ProfileField::LargeFileWarnMib => "large_file_warn_mib",
            ProfileField::CompressPatterns => "compress_patterns",
            ProfileField::Rules => "rules",
            ProfileField::MaskPatterns => "mask_patterns",
        }
    }
}

/// What the page shows: a section, or a level below it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum View {
    Section,
    /// One Source's settings.
    Source(String),
    /// The items of a concatenated list (`source[a].rules`, ...).
    List(String),
    /// One Packaging Profile.
    Profile(ProfileScope, String),
}

/// One selectable line.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    Setting(String),
    List(String),
    Item(String, usize),
    AddItem(String),
    Secret(String),
    Source(String),
    AddSource,
    Profile(ProfileScope, String),
    ProfileField(ProfileScope, String, ProfileField),
    Info(String, String),
    ExportDiagnostics,
}

/// What the open text field edits.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Setting(String),
    AddItem(String),
    Item(String, usize),
    Secret(String),
    NewSource,
    ProfileField(ProfileScope, String, ProfileField),
    DuplicateProfile(ProfileScope, String),
    ImportProfile,
    ExportProfile(ProfileScope, String),
    ExportDiagnostics,
}

struct Editing {
    target: Target,
    input: PathInput,
    /// A Secret value: shown as `*`.
    masked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Info,
    Warn,
    Error,
}

pub struct SettingsPage {
    editor: Result<SettingsEditor, String>,
    /// The runner's configuration generation the editor was opened at.
    generation: u64,
    section: Section,
    view: View,
    cursor: usize,
    /// Where Esc returns to.
    back: Vec<(View, usize)>,
    editing: Option<Editing>,
    issues: bool,
    message: Option<(Tone, String)>,
    check: Option<Receiver<Result<String, String>>>,
    /// The live pattern check: the text it ran for and its answer.
    pattern_check: Option<(String, Result<String, String>)>,
    profiles: ProfileStore,
    /// Edited profiles, saved with Ctrl+S.
    profile_edits: BTreeMap<(ProfileScope, String), Profile>,
    rows_height: usize,
}

impl SettingsPage {
    pub fn new(ctx: &Context) -> SettingsPage {
        let inputs = ctx.runner.config_inputs();
        SettingsPage {
            editor: SettingsEditor::open(inputs).map_err(|e| e.to_string()),
            generation: ctx.runner.config_generation(),
            section: Section::Destination,
            view: View::Section,
            cursor: 0,
            back: Vec::new(),
            editing: None,
            issues: false,
            message: None,
            check: None,
            pattern_check: None,
            profiles: ProfileStore::for_inputs(inputs),
            profile_edits: BTreeMap::new(),
            rows_height: 10,
        }
    }

    fn reopen(&mut self, ctx: &Context) {
        self.editor = SettingsEditor::open(ctx.runner.config_inputs()).map_err(|e| e.to_string());
        self.generation = ctx.runner.config_generation();
    }

    fn say(&mut self, tone: Tone, text: impl Into<String>) {
        self.message = Some((tone, text.into()));
    }

    fn dirty(&self) -> bool {
        self.editor.as_ref().is_ok_and(SettingsEditor::is_dirty) || !self.profile_edits.is_empty()
    }

    // ---- rows -----------------------------------------------------------

    fn rows(&self, ctx: &Context) -> Vec<Row> {
        let Ok(editor) = &self.editor else {
            return Vec::new();
        };
        match &self.view {
            View::Section => self.section_rows(editor, ctx),
            View::Source(name) => source_rows(name),
            View::List(key) => {
                let mut rows: Vec<Row> = editor
                    .items(key)
                    .map(|items| {
                        (0..items.len())
                            .map(|i| Row::Item(key.clone(), i))
                            .collect()
                    })
                    .unwrap_or_default();
                rows.push(Row::AddItem(key.clone()));
                rows
            }
            View::Profile(scope, name) => ProfileField::ALL
                .iter()
                .map(|f| Row::ProfileField(*scope, name.clone(), *f))
                .collect(),
        }
    }

    fn section_rows(&self, editor: &SettingsEditor, ctx: &Context) -> Vec<Row> {
        match self.section {
            Section::Secrets => {
                let config = editor.validate().config();
                let (names, _) = crate::secrets::secret_names(&ctx.secrets, config);
                names.into_iter().map(Row::Secret).collect()
            }
            Section::Sources => {
                let mut rows: Vec<Row> = editor
                    .sources()
                    .into_iter()
                    .map(|s| Row::Source(s.name))
                    .collect();
                rows.push(Row::AddSource);
                rows
            }
            Section::Profiles => {
                let mut list = self.profiles.list().unwrap_or_default();
                list.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
                list.into_iter()
                    .map(|(scope, name)| Row::Profile(scope, name))
                    .collect()
            }
            section => {
                let mut rows: Vec<Row> = SETTINGS
                    .iter()
                    .filter(|s| section.prefixes().iter().any(|p| s.key.starts_with(p)))
                    .map(|s| {
                        if is_list_kind(s.kind, s.key) {
                            Row::List(s.key.to_owned())
                        } else {
                            Row::Setting(s.key.to_owned())
                        }
                    })
                    .collect();
                match section {
                    Section::DataDirectory => rows.extend(data_dir_info(editor)),
                    Section::ReportsAndLogs => {
                        let folder = log_dir(editor.validate().config())
                            .map_or_else(|| "(none)".into(), |p| p.display().to_string());
                        rows.push(Row::Info("log folder".into(), folder));
                        rows.push(Row::ExportDiagnostics);
                    }
                    _ => {}
                }
                rows
            }
        }
    }

    // ---- keys -----------------------------------------------------------

    fn move_cursor(&mut self, by: isize, len: usize) {
        if len == 0 {
            self.cursor = 0;
            return;
        }
        let max = isize::try_from(len - 1).unwrap_or(isize::MAX);
        let at = isize::try_from(self.cursor).unwrap_or(0).saturating_add(by);
        self.cursor = usize::try_from(at.clamp(0, max)).unwrap_or(0);
    }

    fn open_view(&mut self, view: View) {
        self.back.push((self.view.clone(), self.cursor));
        self.view = view;
        self.cursor = 0;
    }

    fn go_back(&mut self) -> bool {
        match self.back.pop() {
            Some((view, cursor)) => {
                self.view = view;
                self.cursor = cursor;
                true
            }
            None => false,
        }
    }

    fn switch_section(&mut self, by: isize) {
        let at = Section::ALL
            .iter()
            .position(|s| *s == self.section)
            .unwrap_or(0);
        let len = Section::ALL.len() as isize;
        let next = (at as isize + by).rem_euclid(len);
        self.section = Section::ALL[usize::try_from(next).unwrap_or(0)];
        self.view = View::Section;
        self.back.clear();
        self.cursor = 0;
    }

    fn start_editing(&mut self, target: Target, initial: &str) {
        self.editing = Some(Editing {
            masked: matches!(target, Target::Secret(_)),
            target,
            input: PathInput::new(initial),
        });
        self.pattern_check = None;
    }

    fn edit_key(&mut self, key: KeyEvent, ctx: &mut Context) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        match editing.input.handle_key(key) {
            InputOutcome::Editing => {}
            InputOutcome::Cancelled => self.editing = None,
            InputOutcome::Submitted(text) => {
                let target = editing.target.clone();
                if self.submit(target, &text, ctx) {
                    self.editing = None;
                }
            }
        }
    }

    /// Applies a submitted field. False keeps the field open (the error is
    /// in the message line).
    fn submit(&mut self, target: Target, text: &str, ctx: &mut Context) -> bool {
        match target {
            Target::Secret(name) => {
                self.set_secret(&name, text, ctx);
                true
            }
            Target::ImportProfile => self.import_profile(text),
            Target::ExportProfile(scope, name) => self.export_profile(scope, &name, text),
            Target::DuplicateProfile(scope, name) => self.duplicate_profile(scope, &name, text),
            Target::ProfileField(scope, name, field) => {
                self.set_profile_field(scope, &name, field, text)
            }
            Target::ExportDiagnostics => {
                let path = PathBuf::from(text.trim());
                let bundle = crate::diagnostics::bundle_for(ctx.runner.config_inputs());
                match bundle.write_to(&path) {
                    Ok(()) => {
                        let omitted = bundle.omitted.len();
                        self.say(
                            Tone::Info,
                            format!(
                                "wrote {} ({} parts, {omitted} omitted)",
                                path.display(),
                                bundle.parts.len()
                            ),
                        );
                        ctx.log
                            .info(format!("diagnostics written to {}", path.display()));
                        true
                    }
                    Err(e) => {
                        self.say(Tone::Error, format!("cannot write {}: {e}", path.display()));
                        false
                    }
                }
            }
            target => {
                let Ok(editor) = &mut self.editor else {
                    return true;
                };
                let result = match &target {
                    Target::Setting(key) => {
                        if text.is_empty() {
                            editor.unset(key)
                        } else {
                            editor.set_text(key, text)
                        }
                    }
                    Target::AddItem(key) => {
                        parse_item(key, text).and_then(|v| editor.add_item(key, v))
                    }
                    Target::Item(key, i) => {
                        parse_item(key, text).and_then(|v| editor.update_item(key, *i, v))
                    }
                    Target::NewSource => editor.add_source(text).map(|()| {
                        let name = text.trim().to_owned();
                        self.back.push((View::Section, self.cursor));
                        self.view = View::Source(name);
                        self.cursor = 0;
                    }),
                    _ => Ok(()),
                };
                match result {
                    Ok(()) => {
                        self.message = None;
                        true
                    }
                    Err(e) => {
                        self.say(Tone::Error, e.to_string());
                        false
                    }
                }
            }
        }
    }

    fn activate(&mut self, row: &Row, ctx: &mut Context) {
        let Ok(editor) = &mut self.editor else {
            return;
        };
        match row {
            Row::Setting(key) => {
                let Ok(entry) = editor.entry(key) else {
                    return;
                };
                if let Some(problem) = locked_message(&entry) {
                    self.say(Tone::Warn, problem);
                    return;
                }
                if let Some(Value::Boolean(b)) = &entry.value
                    && setting_kind(key) == Some(Kind::Bool)
                {
                    let result = editor.set(key, Value::Boolean(!b));
                    if let Err(e) = result {
                        self.say(Tone::Error, e.to_string());
                    }
                    return;
                }
                let text = entry.value.as_ref().map(value_text).unwrap_or_default();
                self.start_editing(Target::Setting(key.clone()), &text);
            }
            Row::List(key) => self.open_view(View::List(key.clone())),
            Row::Item(key, i) => {
                let items = editor.items(key).unwrap_or_default();
                let Some(item) = items.get(*i) else {
                    return;
                };
                if !item.editable {
                    self.say(
                        Tone::Warn,
                        "a machine item: the Machine Config is read-only (add your own instead)",
                    );
                    return;
                }
                let text = item_text(&item.value);
                self.start_editing(Target::Item(key.clone(), *i), &text);
            }
            Row::AddItem(key) => {
                let initial = if key.ends_with("rules") && key.starts_with("source[") {
                    "{ kind = \"ignore\", pattern = \"\" }".to_owned()
                } else if key == "archive.rules" {
                    "{ name = \"\", pattern = \"\" }".to_owned()
                } else {
                    String::new()
                };
                self.start_editing(Target::AddItem(key.clone()), &initial);
            }
            Row::Secret(name) => {
                if ctx.secrets.store().is_none() {
                    self.say(
                        Tone::Error,
                        "the Secret Store cannot be used on this account",
                    );
                    return;
                }
                self.start_editing(Target::Secret(name.clone()), "");
            }
            Row::Source(name) => self.open_view(View::Source(name.clone())),
            Row::AddSource => self.start_editing(Target::NewSource, ""),
            Row::Profile(scope, name) => self.open_view(View::Profile(*scope, name.clone())),
            Row::ProfileField(scope, name, field) => {
                if !self.profile_editable(*scope) {
                    self.say(
                        Tone::Warn,
                        "a read-only machine profile: D duplicates it into your own folder",
                    );
                    return;
                }
                let text = self
                    .profile(*scope, name)
                    .map(|p| profile_field_text(&p, *field))
                    .unwrap_or_default();
                self.start_editing(Target::ProfileField(*scope, name.clone(), *field), &text);
            }
            Row::ExportDiagnostics => {
                let initial = std::env::current_dir()
                    .unwrap_or_default()
                    .join("sftpuploader-diagnostics.json");
                self.start_editing(Target::ExportDiagnostics, &initial.display().to_string());
            }
            Row::Info(..) => {}
        }
    }

    /// Delete: revert an override, clear a value, a Secret or an item,
    /// remove a Source or a profile.
    fn delete(&mut self, row: &Row, ctx: &mut Context) {
        let Ok(editor) = &mut self.editor else {
            return;
        };
        let result: Result<String, String> = match row {
            Row::Setting(key) => match editor.entry(key) {
                Ok(entry) if entry.overridden => editor
                    .revert(key)
                    .map(|()| format!("{key}: your override reverted"))
                    .map_err(|e| e.to_string()),
                Ok(_) => editor
                    .unset(key)
                    .map(|()| format!("{key}: cleared"))
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            },
            Row::Item(key, i) => editor
                .remove_item(key, *i)
                .map(|()| "item removed".to_owned())
                .map_err(|e| e.to_string()),
            Row::Source(name) => editor
                .remove_source(name)
                .map(|()| format!("Source {name} removed"))
                .map_err(|e| e.to_string()),
            Row::Secret(name) => match ctx.secrets.store().map(|s| s.clear(name)) {
                Some(Ok(true)) => {
                    ctx.log.info(format!("Secret {name} cleared"));
                    Ok(format!("{name} cleared"))
                }
                Some(Ok(false)) => Ok(format!("{name} was not stored")),
                Some(Err(e)) => Err(e.to_string()),
                None => Err("the Secret Store cannot be used on this account".into()),
            },
            Row::Profile(scope, name) => self.delete_profile(*scope, name, ctx),
            _ => return,
        };
        match result {
            Ok(text) => self.say(Tone::Info, text),
            Err(text) => self.say(Tone::Error, text),
        }
        let len = self.rows(ctx).len();
        self.move_cursor(0, len);
    }

    fn set_secret(&mut self, name: &str, value: &str, ctx: &mut Context) {
        if value.is_empty() {
            self.say(Tone::Warn, "an empty value is not stored");
            return;
        }
        let secret = Secret::new(value);
        match ctx.secrets.store().map(|s| s.set(name, &secret)) {
            Some(Ok(())) => {
                self.say(Tone::Info, format!("{name} saved in the Secret Store"));
                ctx.log.info(format!("Secret {name} set"));
                // Keep the new value out of the log file from now on.
                if let Some(redactor) = &ctx.redactor {
                    let (names, _) =
                        crate::secrets::secret_names(&ctx.secrets, ctx.runner.config());
                    redactor.refresh(&ctx.secrets, names);
                }
            }
            Some(Err(e)) => self.say(Tone::Error, e.to_string()),
            None => self.say(
                Tone::Error,
                "the Secret Store cannot be used on this account",
            ),
        }
    }

    fn save(&mut self, ctx: &mut Context) {
        let Ok(editor) = &mut self.editor else {
            return;
        };
        if !editor.is_dirty() && self.profile_edits.is_empty() {
            self.say(Tone::Info, "nothing to save");
            return;
        }
        let mut written = Vec::new();
        match editor.save() {
            Ok(outcome) => {
                for (layer, path) in outcome.written {
                    written.push(format!("{} ({})", layer_name(layer), path.display()));
                }
            }
            Err(e) => {
                self.issues = matches!(e, sftpuploader_core::config::edit::SaveError::Invalid(_));
                self.say(Tone::Error, e.to_string());
                return;
            }
        }
        let edits = std::mem::take(&mut self.profile_edits);
        for ((scope, name), profile) in edits {
            match self.profiles.save(&profile, scope) {
                Ok(saved) => {
                    written.push(format!("profile {name} v{}", saved.profile.profile_version))
                }
                Err(e) => {
                    self.say(Tone::Error, e.to_string());
                    return;
                }
            }
        }
        ctx.runner.reload_config(&mut ctx.log);
        self.generation = ctx.runner.config_generation();
        let text = format!("saved: {}", written.join(", "));
        ctx.log.info(text.clone());
        self.say(Tone::Info, text);
    }

    fn discard(&mut self) {
        if let Ok(editor) = &mut self.editor {
            editor.discard();
        }
        self.profile_edits.clear();
        self.say(Tone::Info, "changes discarded");
    }

    fn check_connection(&mut self, ctx: &mut Context) {
        let config = self
            .editor
            .as_ref()
            .ok()
            .and_then(|e| e.validate().config().cloned())
            .or_else(|| ctx.runner.config().cloned());
        match config {
            Some(config) => {
                self.check = Some(ctx.runner.check_connection(&config));
                self.say(Tone::Info, "checking the connection...");
            }
            None => self.say(Tone::Error, "the configuration has errors (F4)"),
        }
    }

    // ---- profiles -------------------------------------------------------

    fn profile_editable(&self, scope: ProfileScope) -> bool {
        scope == ProfileScope::User
            || self
                .editor
                .as_ref()
                .is_ok_and(SettingsEditor::machine_writable)
    }

    /// The profile as edited (pending edits first), read from its file.
    fn profile(&self, scope: ProfileScope, name: &str) -> Option<Profile> {
        if let Some(p) = self.profile_edits.get(&(scope, name.to_owned())) {
            return Some(p.clone());
        }
        let path = self.profiles.dir(scope)?.join(format!("{name}.toml"));
        Profile::parse(&std::fs::read(path).ok()?).ok()
    }

    fn set_profile_field(
        &mut self,
        scope: ProfileScope,
        name: &str,
        field: ProfileField,
        text: &str,
    ) -> bool {
        let Some(mut profile) = self.profile(scope, name) else {
            self.say(Tone::Error, format!("profile {name} cannot be read"));
            return true;
        };
        if let Err(e) = apply_profile_field(&mut profile, field, text) {
            self.say(Tone::Error, e);
            return false;
        }
        let text = toml::to_string(&profile).unwrap_or_default();
        match Profile::parse(text.as_bytes()) {
            Ok(_) => {
                self.profile_edits.insert((scope, name.to_owned()), profile);
                self.message = None;
                true
            }
            Err(e) => {
                self.say(Tone::Error, e.to_string());
                false
            }
        }
    }

    fn duplicate_profile(&mut self, scope: ProfileScope, name: &str, new_name: &str) -> bool {
        let Some(mut profile) = self.profile(scope, name) else {
            self.say(Tone::Error, format!("profile {name} cannot be read"));
            return true;
        };
        profile.name = new_name.trim().to_owned();
        profile.profile_version = 1;
        let text = toml::to_string(&profile).unwrap_or_default();
        match self
            .profiles
            .import(text.as_bytes(), ProfileScope::User, false)
        {
            Ok(saved) => {
                self.say(
                    Tone::Info,
                    format!("duplicated into your profile {}", saved.profile.name),
                );
                true
            }
            Err(e) => {
                self.say(Tone::Error, e.to_string());
                false
            }
        }
    }

    fn import_profile(&mut self, path: &str) -> bool {
        let path = Path::new(path.trim());
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.say(Tone::Error, format!("cannot read {}: {e}", path.display()));
                return false;
            }
        };
        match self.profiles.import(&bytes, ProfileScope::User, false) {
            Ok(saved) => {
                self.say(
                    Tone::Info,
                    format!("imported profile {} into your folder", saved.profile.name),
                );
                true
            }
            Err(e) => {
                self.say(Tone::Error, e.to_string());
                false
            }
        }
    }

    fn export_profile(&mut self, scope: ProfileScope, name: &str, path: &str) -> bool {
        let Some(from) = self
            .profiles
            .dir(scope)
            .map(|d| d.join(format!("{name}.toml")))
        else {
            return true;
        };
        let to = PathBuf::from(path.trim());
        match std::fs::copy(&from, &to) {
            Ok(_) => {
                self.say(Tone::Info, format!("exported {name} to {}", to.display()));
                true
            }
            Err(e) => {
                self.say(Tone::Error, format!("cannot write {}: {e}", to.display()));
                false
            }
        }
    }

    fn delete_profile(
        &mut self,
        scope: ProfileScope,
        name: &str,
        ctx: &Context,
    ) -> Result<String, String> {
        if !self.profile_editable(scope) {
            return Err("a read-only machine profile cannot be deleted".into());
        }
        let default = Config::default();
        let config = ctx.runner.config().unwrap_or(&default);
        self.profiles
            .delete(name, scope, config)
            .map(|()| {
                self.profile_edits.remove(&(scope, name.to_owned()));
                format!("profile {name} deleted")
            })
            .map_err(|e| e.to_string())
    }

    // ---- rendering ------------------------------------------------------

    fn render_rows(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let title = match &self.view {
            View::Section => self.section.title().to_owned(),
            View::Source(name) => format!("Sources > {name}"),
            View::List(key) => key.clone(),
            View::Profile(scope, name) => format!("Profiles > {name} ({})", scope_name(*scope)),
        };
        let block = theme
            .block()
            .title(format!(" {title} "))
            .title_style(theme.accent());
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let rows = self.rows(ctx);
        self.move_cursor(0, rows.len());
        let height = usize::from(inner.height).saturating_sub(1).max(1);
        self.rows_height = height;
        let Ok(editor) = &self.editor else {
            let text = self.editor.as_ref().err().cloned().unwrap_or_default();
            frame.render_widget(
                Paragraph::new(vec![
                    Line::styled("The configuration cannot be edited here:", theme.error()),
                    Line::raw(text),
                ])
                .wrap(Wrap { trim: false }),
                inner,
            );
            return;
        };
        let start = self.cursor.saturating_sub(height.saturating_sub(1));
        let width = usize::from(inner.width);
        let label_width = (width / 2).clamp(12, 30);
        let mut lines = Vec::new();
        for (i, row) in rows.iter().enumerate().skip(start).take(height) {
            let (label, value, note) = self.row_text(row, editor, ctx);
            let selected = i == self.cursor;
            // The note (override, lock) must stay visible: cut the value.
            let note_width = note.as_ref().map_or(0, |(_, n)| n.chars().count() + 2);
            let value_width = width.saturating_sub(label_width + 1 + note_width).max(8);
            let mut spans = vec![
                Span::raw(format!("{:<label_width$} ", cut(&label, label_width))),
                Span::raw(cut_start(&value, value_width)),
            ];
            if let Some((tone, note)) = note {
                spans.push(Span::raw("  "));
                spans.push(Span::styled(note, tone_style(theme, tone)));
            }
            let mut line = Line::from(spans);
            if selected {
                line = line.style(theme.selected());
            }
            lines.push(line);
        }
        if rows.is_empty() {
            lines.push(Line::styled("(nothing here)", theme.dim()));
        }
        let [list, detail] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
        frame.render_widget(Paragraph::new(lines), list);
        let detail_text = rows
            .get(self.cursor)
            .map(|row| self.row_detail(row, editor))
            .unwrap_or_default();
        frame.render_widget(
            Paragraph::new(Line::styled(detail_text, theme.dim())),
            detail,
        );
    }

    /// Label, value and an optional note for a row.
    fn row_text(
        &self,
        row: &Row,
        editor: &SettingsEditor,
        ctx: &Context,
    ) -> (String, String, Option<(Tone, String)>) {
        match row {
            Row::Setting(key) => {
                let label = short_key(key);
                match editor.entry(key) {
                    Ok(entry) => {
                        let value = entry
                            .value
                            .as_ref()
                            .map_or_else(|| "(not set)".into(), value_text);
                        (label, value, setting_note(&entry))
                    }
                    Err(e) => (label, String::new(), Some((Tone::Error, e.to_string()))),
                }
            }
            Row::List(key) => {
                let items = editor.items(key).unwrap_or_default();
                let users = items.iter().filter(|i| i.layer == Layer::User).count();
                let note = (users > 0).then(|| (Tone::Info, format!("{users} yours")));
                let locked = editor.entry(key).is_ok_and(|e| e.locked);
                let note = if locked {
                    Some((Tone::Warn, "locked".into()))
                } else {
                    note
                };
                (
                    short_key(key),
                    format!("[{} item(s)] {}", items.len(), self.arrow(ctx)),
                    note,
                )
            }
            Row::Item(key, i) => {
                let items = editor.items(key).unwrap_or_default();
                let Some(item) = items.get(*i) else {
                    return (String::new(), String::new(), None);
                };
                let owner = match item.layer {
                    Layer::Machine => "machine",
                    Layer::User => "yours",
                    _ => "locked",
                };
                let note = (!item.editable).then(|| (Tone::Info, "read-only".to_owned()));
                (format!("{}. {owner}", i + 1), item_text(&item.value), note)
            }
            Row::AddItem(_) => ("+ add".into(), "(A or Enter)".into(), None),
            Row::Secret(name) => {
                let status = ctx.secrets.status(name);
                let state = match status.state {
                    SecretState::Set => "set",
                    SecretState::Unset => "unset",
                    SecretState::Unreadable => "unreadable",
                };
                let note = status
                    .via_env
                    .then(|| (Tone::Warn, "from the environment".to_owned()));
                (name.clone(), state.into(), note)
            }
            Row::Source(name) => {
                let own = editor.sources().into_iter().find(|s| &s.name == name);
                let enabled = editor
                    .entry(&format!("source[{name}].enabled"))
                    .ok()
                    .and_then(|e| e.value)
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let dir = editor
                    .entry(&format!("source[{name}].directory"))
                    .ok()
                    .and_then(|e| e.value)
                    .map(|v| value_text(&v))
                    .unwrap_or_default();
                let note = match own {
                    Some(s) if s.own => Some((Tone::Info, "yours".to_owned())),
                    _ => None,
                };
                let state = if enabled { "" } else { "(disabled) " };
                (name.clone(), format!("{state}{dir}"), note)
            }
            Row::AddSource => ("+ add Source".into(), "(A or Enter)".into(), None),
            Row::Profile(scope, name) => {
                let edited = self.profile_edits.contains_key(&(*scope, name.clone()));
                let version = self
                    .profile(*scope, name)
                    .map(|p| format!("v{}", p.profile_version))
                    .unwrap_or_else(|| "invalid".into());
                let note = edited.then(|| (Tone::Warn, "edited".to_owned()));
                (
                    name.clone(),
                    format!("{} {version}", scope_name(*scope)),
                    note,
                )
            }
            Row::ProfileField(scope, name, field) => {
                let value = self
                    .profile(*scope, name)
                    .map(|p| profile_field_text(&p, *field))
                    .unwrap_or_default();
                let value = if value.is_empty() {
                    "(not set)".into()
                } else {
                    value
                };
                (field.key().into(), value, None)
            }
            Row::Info(label, text) => (label.clone(), text.clone(), None),
            Row::ExportDiagnostics => (
                "diagnostics".into(),
                "E export a Diagnostics Bundle...".into(),
                None,
            ),
        }
    }

    fn arrow(&self, ctx: &Context) -> &'static str {
        if ctx.theme.unicode { "›" } else { ">" }
    }

    /// The dim line under the rows: where the selected value comes from and
    /// where an edit goes.
    fn row_detail(&self, row: &Row, editor: &SettingsEditor) -> String {
        match row {
            Row::Setting(key) => match editor.entry(key) {
                Ok(entry) => {
                    let from = match (&entry.origin.layer, &entry.origin.detail) {
                        (Layer::Default, _) => "default".to_owned(),
                        (Layer::Env | Layer::Flag, Some(detail)) => {
                            format!("{} ({detail})", layer_name(entry.origin.layer))
                        }
                        (layer, _) => layer_name(*layer).to_owned(),
                    };
                    match entry.edit_target {
                        Some(target) => format!(
                            "{key}: from {from}; edits go to {}",
                            layer_name(target)
                        ),
                        None => format!("{key}: from {from}; locked"),
                    }
                }
                Err(_) => key.clone(),
            },
            Row::Item(key, _) | Row::AddItem(key) | Row::List(key) => {
                let target = if editor.machine_writable() || is_own_source_key(editor, key) {
                    if is_own_source_key(editor, key) {
                        "your User Overrides"
                    } else {
                        "the Machine Config"
                    }
                } else {
                    "your User Overrides"
                };
                format!("{key}: machine items first, then yours; new items go to {target}")
            }
            Row::Secret(_) => "Enter sets the value (never shown), Delete clears it".into(),
            Row::Source(_) | Row::AddSource => {
                "Enter opens, A adds a Source, Delete removes (your own, or any when the Machine Config is writable)".into()
            }
            Row::Profile(..) => {
                "Enter opens, D duplicates into your folder, I imports, X exports, Delete deletes".into()
            }
            Row::ProfileField(..) => {
                "lists in TOML: [\"a\", \"b\"]; rules: [{ kind = \"ignore\", pattern = '...' }]".into()
            }
            Row::Info(..) => String::new(),
            Row::ExportDiagnostics => {
                "writes one JSON file; identifiers and Secrets are masked or omitted".into()
            }
        }
    }

    fn render_sections(&self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let lines: Vec<Line> = Section::ALL
            .iter()
            .map(|s| {
                let text = format!(" {}", s.title());
                if *s == self.section {
                    Line::styled(text, theme.accent().add_modifier(Modifier::REVERSED))
                } else {
                    Line::raw(text)
                }
            })
            .collect();
        let block = theme
            .block()
            .title(" Settings ")
            .title_style(theme.accent());
        frame.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn render_status(&self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let mut spans = Vec::new();
        if self.dirty() {
            spans.push(Span::styled("unsaved changes  ", theme.warning()));
        }
        if let Ok(editor) = &self.editor {
            let errors = editor.validate().errors().count();
            if errors > 0 {
                spans.push(Span::styled(
                    format!("{errors} error(s), F4  "),
                    theme.error(),
                ));
            }
        }
        if let Some((tone, text)) = &self.message {
            spans.push(Span::styled(text.clone(), tone_style(theme, *tone)));
        } else if let Ok(editor) = &self.editor {
            let text = if editor.machine_writable() {
                "edits go to the Machine Config"
            } else {
                "the Machine Config is read-only: edits become your overrides"
            };
            spans.push(Span::styled(text, theme.dim()));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).wrap(Wrap { trim: true }),
            area,
        );
    }

    fn render_editing(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let Some(editing) = &self.editing else {
            return;
        };
        let title = match &editing.target {
            Target::Setting(key) => key.clone(),
            Target::AddItem(key) => format!("add to {key}"),
            Target::Item(key, i) => format!("{key} item {}", i + 1),
            Target::Secret(name) => format!("{name} (not shown)"),
            Target::NewSource => "new Source name".into(),
            Target::ProfileField(_, name, field) => format!("{name}: {}", field.key()),
            Target::DuplicateProfile(_, name) => format!("duplicate {name} as"),
            Target::ImportProfile => "import profile from file".into(),
            Target::ExportProfile(_, name) => format!("export {name} to file"),
            Target::ExportDiagnostics => "write the Diagnostics Bundle to".into(),
        };
        let width = area.width.saturating_sub(4).min(76);
        let height = 6;
        let [row] = Layout::vertical([Constraint::Length(height)])
            .flex(ratatui::layout::Flex::Center)
            .areas(area);
        let [box_area] = Layout::horizontal([Constraint::Length(width)])
            .flex(ratatui::layout::Flex::Center)
            .areas(row);
        let block = theme
            .block()
            .title(format!(" {title} "))
            .title_style(theme.accent())
            .border_style(theme.accent());
        let inner_width = usize::from(width.saturating_sub(2));
        let field = if editing.masked {
            let stars = "*".repeat(editing.input.text().chars().count());
            Line::from(vec![
                Span::raw(stars),
                Span::styled(" ", Style::new().add_modifier(Modifier::REVERSED)),
            ])
        } else {
            editing
                .input
                .line(inner_width, Style::new().add_modifier(Modifier::REVERSED))
        };
        let text = editing.input.text();
        let check = self.live_check(&editing.target, &text);
        if let Some(check) = &check {
            self.pattern_check = Some((text.clone(), check.clone()));
        }
        let check_line = match check {
            Some(Ok(text)) => Line::styled(text, theme.fg(ratatui::style::Color::Green)),
            Some(Err(text)) => Line::styled(text, theme.error()),
            None => Line::raw(""),
        };
        let message = match &self.message {
            Some((Tone::Error, text)) => Line::styled(text.clone(), theme.error()),
            _ => Line::styled("Enter applies, Esc cancels", theme.dim()),
        };
        frame.render_widget(Clear, box_area);
        frame.render_widget(
            Paragraph::new(vec![field, check_line, message])
                .wrap(Wrap { trim: false })
                .block(block),
            box_area,
        );
    }

    /// The live pattern check for pattern fields: dialect, required
    /// capture and match counts in the Source's folder (never names).
    fn live_check(&self, target: &Target, text: &str) -> Option<Result<String, String>> {
        if let Some((last, answer)) = &self.pattern_check
            && last == text
        {
            return Some(answer.clone());
        }
        let editor = self.editor.as_ref().ok()?;
        let (key, pattern, capture) = match target {
            Target::Setting(key) => {
                let kind = setting_kind(key)?;
                let Kind::Pattern { .. } = kind else {
                    return None;
                };
                (key.as_str(), text.to_owned(), required_capture(kind))
            }
            Target::AddItem(key) | Target::Item(key, _) => {
                let kind = setting_kind(key)?;
                let pattern = match kind {
                    Kind::PatternList => text.to_owned(),
                    Kind::TableList(_) => {
                        let value = parse_inline(text).ok()?;
                        value.get("pattern")?.as_str()?.to_owned()
                    }
                    _ => return None,
                };
                (key.as_str(), pattern, None)
            }
            Target::ProfileField(_, _, ProfileField::GroupPattern) => {
                return Some(dialect_only(text, Some("group")));
            }
            Target::ProfileField(_, _, ProfileField::RunPattern) => {
                return Some(dialect_only(text, Some("run")));
            }
            _ => return None,
        };
        if pattern.is_empty() {
            return None;
        }
        let dir = key
            .strip_prefix("source[")
            .and_then(|rest| rest.split_once(']'))
            .and_then(|(name, _)| editor.entry(&format!("source[{name}].directory")).ok())
            .and_then(|e| e.value)
            .and_then(|v| v.as_str().map(PathBuf::from));
        Some(match dir {
            Some(dir) => match test_pattern(&dir, &pattern, capture) {
                Ok(counts) => {
                    let mut text =
                        format!("ok: matches {} of {} files", counts.matched, counts.files);
                    if let (Some(name), Some(n)) = (capture, counts.captures) {
                        text.push_str(&format!(", {n} {name}(s)"));
                    }
                    if counts.truncated {
                        text.push_str(" (first files only)");
                    }
                    Ok(text)
                }
                Err(e) => Err(e.message),
            },
            None => dialect_only(&pattern, capture),
        })
    }

    fn render_issues(&self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let Ok(editor) = &self.editor else {
            return;
        };
        let problems = editor.validate().problems();
        let mut lines: Vec<Line> = problems
            .iter()
            .map(|p| {
                let style = match p.severity {
                    Severity::Error => theme.error(),
                    Severity::Warning => theme.warning(),
                };
                Line::styled(p.to_string(), style)
            })
            .collect();
        if lines.is_empty() {
            lines.push(Line::raw("No issues."));
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled("F4 or Esc closes this.", theme.dim()));
        let block = theme
            .block()
            .title(format!(" Issues ({}) ", problems.len()))
            .title_style(theme.accent())
            .border_style(theme.accent());
        let inner = Rect {
            x: area.x + 2,
            y: area.y + 1,
            width: area.width.saturating_sub(4),
            height: area.height.saturating_sub(2),
        };
        frame.render_widget(Clear, inner);
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(block),
            inner,
        );
    }
}

impl Page for SettingsPage {
    fn id(&self) -> PageId {
        PageId::Settings
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        if ctx.runner.config_generation() != self.generation && !self.dirty() {
            self.reopen(ctx);
        }
        if let Some(rx) = &self.check
            && let Ok(result) = rx.try_recv()
        {
            self.check = None;
            match result {
                Ok(text) => self.say(Tone::Info, text),
                Err(text) => self.say(Tone::Error, text),
            }
        }
        let [main, status] =
            Layout::vertical([Constraint::Min(3), Constraint::Length(2)]).areas(area);
        let [sections, rows] =
            Layout::horizontal([Constraint::Length(20), Constraint::Min(10)]).areas(main);
        self.render_sections(frame, sections, ctx);
        self.render_rows(frame, rows, ctx);
        self.render_status(frame, status, ctx);
        if self.issues {
            self.render_issues(frame, area, ctx);
        }
        if self.editing.is_some() {
            self.render_editing(frame, area, ctx);
        }
    }

    fn handle_key(&mut self, key: KeyEvent, ctx: &mut Context) -> bool {
        if self.editing.is_some() {
            self.edit_key(key, ctx);
            return true;
        }
        if self.issues {
            if matches!(key.code, KeyCode::F(4) | KeyCode::Esc) {
                self.issues = false;
            }
            return true;
        }
        if ctx.runner.config_generation() != self.generation && !self.dirty() {
            self.reopen(ctx);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let rows = self.rows(ctx);
        let row = rows.get(self.cursor).cloned();
        let page = isize::try_from(self.rows_height.max(1)).unwrap_or(1);
        match key.code {
            KeyCode::Char('s' | 'S') if ctrl => self.save(ctx),
            KeyCode::Char('r' | 'R') if ctrl => self.discard(),
            KeyCode::PageDown if ctrl => self.switch_section(1),
            KeyCode::PageUp if ctrl => self.switch_section(-1),
            _ if ctrl => return false,
            KeyCode::Tab => self.switch_section(1),
            KeyCode::BackTab => self.switch_section(-1),
            KeyCode::F(4) => self.issues = true,
            KeyCode::F(5) => self.check_connection(ctx),
            KeyCode::Up => self.move_cursor(-1, rows.len()),
            KeyCode::Down => self.move_cursor(1, rows.len()),
            KeyCode::PageUp => self.move_cursor(-page, rows.len()),
            KeyCode::PageDown => self.move_cursor(page, rows.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.move_cursor(isize::MAX / 2, rows.len()),
            KeyCode::Esc | KeyCode::Left => return self.go_back(),
            KeyCode::Enter | KeyCode::Right => {
                if let Some(row) = row {
                    self.activate(&row, ctx);
                }
            }
            KeyCode::Char(' ') => {
                if let Some(row @ Row::Setting(key)) = &row
                    && setting_kind(key) == Some(Kind::Bool)
                {
                    self.activate(row, ctx);
                }
            }
            KeyCode::Delete | KeyCode::Backspace => {
                if let Some(row) = row {
                    self.delete(&row, ctx);
                }
            }
            KeyCode::Char('a' | 'A') => match &self.view {
                View::List(key) => {
                    let row = Row::AddItem(key.clone());
                    self.activate(&row, ctx);
                }
                View::Section if self.section == Section::Sources => {
                    self.start_editing(Target::NewSource, "");
                }
                _ => return false,
            },
            KeyCode::Char('d' | 'D') => match row {
                Some(Row::Profile(scope, name)) => {
                    let initial = format!("{name}-copy");
                    self.start_editing(Target::DuplicateProfile(scope, name), &initial);
                }
                _ => return false,
            },
            KeyCode::Char('i' | 'I') if self.section == Section::Profiles => {
                let initial = std::env::current_dir()
                    .map(|d| format!("{}{}", d.display(), std::path::MAIN_SEPARATOR))
                    .unwrap_or_default();
                self.start_editing(Target::ImportProfile, &initial);
            }
            KeyCode::Char('x' | 'X') => match row {
                Some(Row::Profile(scope, name)) => {
                    let initial = std::env::current_dir()
                        .unwrap_or_default()
                        .join(format!("{name}.toml"));
                    self.start_editing(
                        Target::ExportProfile(scope, name),
                        &initial.display().to_string(),
                    );
                }
                _ => return false,
            },
            KeyCode::Char('e' | 'E') if self.section == Section::ReportsAndLogs => {
                self.activate(&Row::ExportDiagnostics, ctx);
            }
            _ => return false,
        }
        true
    }

    fn key_hints(&self) -> &'static [(&'static str, &'static str)] {
        KEYS
    }

    fn tip(&self, ctx: &Context) -> Tip {
        let rows = self.rows(ctx);
        let row = rows.get(self.cursor);
        match row {
            Some(Row::Setting(key)) if key.ends_with(".packaging_policy") => {
                let policy = ctx
                    .runner
                    .config()
                    .and_then(|c| {
                        let name = key.strip_prefix("source[")?.split_once(']')?.0;
                        c.source.iter().find(|s| s.name == name)
                    })
                    .map(|s| s.packaging_policy)
                    .unwrap_or_default();
                help::policy_tip("packaging_policy", policy)
            }
            Some(Row::Item(key, _) | Row::AddItem(key) | Row::List(key))
                if key.ends_with("rules") =>
            {
                help::tip(help::TIP_RULE_KINDS)
            }
            _ => help::tip(self.section.tip()),
        }
    }

    fn captures_keys(&self) -> bool {
        self.editing.is_some()
    }

    fn has_unsaved_changes(&self) -> bool {
        self.dirty()
    }
}

// ---- helpers ------------------------------------------------------------

fn source_rows(name: &str) -> Vec<Row> {
    SOURCE_SETTINGS
        .iter()
        .filter(|s| s.key != "name")
        .map(|s| {
            let key = format!("source[{name}].{}", s.key);
            if is_list_kind(s.kind, s.key) {
                Row::List(key)
            } else {
                Row::Setting(key)
            }
        })
        .collect()
}

/// The concatenated lists, edited item by item.
fn is_list_kind(kind: Kind, key: &str) -> bool {
    matches!(
        kind,
        Kind::StringList | Kind::PatternList | Kind::TableList(_)
    ) && matches!(
        key,
        "ignore.files" | "ignore.patterns" | "archive.rules" | "rules"
    )
}

fn setting_kind(key: &str) -> Option<Kind> {
    match key
        .strip_prefix("source[")
        .and_then(|rest| rest.split_once("]."))
    {
        Some((_, rel)) => settings::source_setting(rel).map(|s| s.kind),
        None => settings::setting(key).map(|s| s.kind),
    }
}

fn is_own_source_key(editor: &SettingsEditor, key: &str) -> bool {
    key.strip_prefix("source[")
        .and_then(|rest| rest.split_once(']'))
        .is_some_and(|(name, _)| editor.sources().iter().any(|s| s.name == name && s.own))
}

/// The key without its section (`sftp.port` -> `port`), Source keys
/// without `source[name].`.
fn short_key(key: &str) -> String {
    if let Some((_, rel)) = key
        .strip_prefix("source[")
        .and_then(|rest| rest.split_once("]."))
    {
        return rel.to_owned();
    }
    key.to_owned()
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn item_text(value: &Value) -> String {
    value_text(value)
}

/// An item from text: plain text for string and pattern lists, an inline
/// TOML table (`{ kind = "ignore", pattern = '...' }`) for rules.
fn parse_item(key: &str, text: &str) -> Result<Value, EditError> {
    match setting_kind(key) {
        Some(Kind::TableList(_)) => parse_inline(text).map_err(|message| {
            EditError::Invalid(vec![sftpuploader_core::config::Problem {
                severity: Severity::Error,
                key_path: key.to_owned(),
                message,
                suggestion: Some("write it as { kind = \"ignore\", pattern = '...' }".into()),
                location: None,
            }])
        }),
        _ => Ok(Value::String(text.to_owned())),
    }
}

fn parse_inline(text: &str) -> Result<Value, String> {
    format!("v = {text}")
        .parse::<toml::Table>()
        .map_err(|e| format!("not a TOML table: {}", e.message()))
        .and_then(|mut t| t.remove("v").ok_or_else(|| "empty".to_owned()))
}

fn dialect_only(pattern: &str, capture: Option<&str>) -> Result<String, String> {
    if pattern.is_empty() {
        return Ok(String::new());
    }
    match test_pattern(
        Path::new("/nonexistent-folder-for-dialect-check"),
        pattern,
        capture,
    ) {
        Ok(_) => Ok("ok (no folder to count matches in)".into()),
        Err(e) => Err(e.message),
    }
}

fn setting_note(entry: &SettingView) -> Option<(Tone, String)> {
    if entry.locked {
        let by = entry.origin.detail.clone().unwrap_or_default();
        return Some((Tone::Warn, format!("locked by {by}")));
    }
    if entry.overridden {
        let machine = entry
            .machine
            .as_ref()
            .map_or_else(|| "default".into(), value_text);
        return Some((Tone::Info, format!("your override (machine: {machine})")));
    }
    if entry.origin.layer == Layer::Default {
        return Some((Tone::Info, "default".into()));
    }
    None
}

fn locked_message(entry: &SettingView) -> Option<String> {
    entry.locked.then(|| {
        format!(
            "{} is locked by {}: change it there",
            entry.key,
            entry.origin.detail.clone().unwrap_or_default()
        )
    })
}

fn layer_name(layer: Layer) -> &'static str {
    match layer {
        Layer::Default => "default",
        Layer::Machine => "Machine Config",
        Layer::User => "your User Overrides",
        Layer::Env => "environment",
        Layer::Flag => "flag",
    }
}

fn scope_name(scope: ProfileScope) -> &'static str {
    match scope {
        ProfileScope::Machine => "machine",
        ProfileScope::User => "yours",
    }
}

fn tone_style(theme: &crate::tui::Theme, tone: Tone) -> Style {
    match tone {
        Tone::Info => theme.dim(),
        Tone::Warn => theme.warning(),
        Tone::Error => theme.error(),
    }
}

fn cut(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        text.to_owned()
    } else {
        let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
        cut.push('~');
        cut
    }
}

/// Keeps the end of a long value (paths end in what matters).
fn cut_start(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len <= width {
        text.to_owned()
    } else {
        let tail: String = text.chars().skip(len - width.saturating_sub(1)).collect();
        format!("~{tail}")
    }
}

fn data_dir_info(editor: &SettingsEditor) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(config) = editor.validate().config() {
        let dir = config.data_dir();
        let state = if !dir.is_dir() {
            "missing (sftpuploader --init-data-dir creates it)"
        } else if dir.join(sftpuploader_engine::state::DATABASE_FILE).exists() {
            "ready"
        } else {
            "no Upload State yet"
        };
        rows.push(Row::Info(
            "Data Directory".into(),
            dir.display().to_string(),
        ));
        rows.push(Row::Info("status".into(), state.into()));
    }
    let machine = editor.machine_path().map_or_else(
        || "(none)".into(),
        |p| {
            let access = if editor.machine_writable() {
                "writable"
            } else {
                "read-only"
            };
            format!("{} ({access})", p.display())
        },
    );
    rows.push(Row::Info("Machine Config".into(), machine));
    rows.push(Row::Info(
        "User Overrides".into(),
        editor
            .user_path()
            .map_or_else(|| "(none)".into(), |p| p.display().to_string()),
    ));
    rows
}

fn log_dir(config: Option<&Config>) -> Option<PathBuf> {
    let default = Config::default();
    let env = |name: &str| std::env::var(name).ok();
    LogSetup::from_config(Surface::Tui, config.unwrap_or(&default), &env)
        .log_dir()
        .map(PathBuf::from)
}

fn profile_field_text(profile: &Profile, field: ProfileField) -> String {
    let list = |values: Value| match values {
        Value::Array(a) if a.is_empty() => String::new(),
        v => v.to_string(),
    };
    match field {
        ProfileField::GroupPattern => profile.group_pattern.clone().unwrap_or_default(),
        ProfileField::RunPattern => profile.run_pattern.clone().unwrap_or_default(),
        ProfileField::LargeFileWarnMib => profile
            .large_file_warn_mib
            .map(|v| v.to_string())
            .unwrap_or_default(),
        ProfileField::CompressPatterns => {
            list(Value::try_from(&profile.compress_patterns).unwrap_or(Value::Array(vec![])))
        }
        ProfileField::Rules => {
            list(Value::try_from(&profile.rules).unwrap_or(Value::Array(vec![])))
        }
        ProfileField::MaskPatterns => {
            list(Value::try_from(&profile.mask_patterns).unwrap_or(Value::Array(vec![])))
        }
    }
}

fn apply_profile_field(
    profile: &mut Profile,
    field: ProfileField,
    text: &str,
) -> Result<(), String> {
    let text = text.trim();
    let optional = |t: &str| (!t.is_empty()).then(|| t.to_owned());
    fn list<T: serde::de::DeserializeOwned>(text: &str) -> Result<Vec<T>, String> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        parse_inline(text)?
            .try_into()
            .map_err(|e: toml::de::Error| format!("not a valid list: {}", e.message()))
    }
    match field {
        ProfileField::GroupPattern => profile.group_pattern = optional(text),
        ProfileField::RunPattern => profile.run_pattern = optional(text),
        ProfileField::LargeFileWarnMib => {
            profile.large_file_warn_mib = if text.is_empty() {
                None
            } else {
                Some(
                    text.parse()
                        .map_err(|_| format!("`{text}` is not a whole number"))?,
                )
            };
        }
        ProfileField::CompressPatterns => profile.compress_patterns = list(text)?,
        ProfileField::Rules => profile.rules = list(text)?,
        ProfileField::MaskPatterns => profile.mask_patterns = list(text)?,
    }
    Ok(())
}
