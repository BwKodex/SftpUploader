//! Layering: defaults < Machine Config < User Overrides < environment < flags.
//!
//! Each layer is merged setting by setting (driven by the settings table), so
//! the result records which layer supplied every key. Sources merge by name:
//! a User Overrides `[[source]]` with a machine Source's name overrides that
//! Source field by field; any other name adds a Source of the user's own.
//! Rule and ignore lists concatenate across Machine Config and User Overrides
//! (machine entries first); higher layers replace them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use super::Config;
use super::paths;
use super::settings::{
    ENV_PREFIX, Kind, SETTINGS, SOURCE_SETTINGS, Setting, env_name, env_source_name, source_setting,
};
use super::validate::{
    Problem, Severity, check_document, check_merged, check_value, closest, source_path,
};

/// A configuration layer, low to high.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum Layer {
    Default,
    Machine,
    User,
    Env,
    Flag,
}

/// Where a setting's value came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Origin {
    pub layer: Layer,
    /// The file, environment variable or flag; None for a default.
    pub detail: Option<String>,
}

impl Origin {
    const DEFAULT: Origin = Origin {
        layer: Layer::Default,
        detail: None,
    };

    /// A Locked Setting is one supplied by the environment or a flag.
    pub fn is_locked(&self) -> bool {
        matches!(self.layer, Layer::Env | Layer::Flag)
    }
}

/// A setting given on the command line, such as `--log-level debug`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagSetting {
    /// The flag as typed, for messages and the lock reason (`--log-level`).
    pub flag: String,
    /// The global key path it sets (`logging.level`).
    pub key: String,
    /// The value as text, parsed like an environment value.
    pub value: String,
}

/// What [`load`] reads.
#[derive(Debug, Clone, Default)]
pub struct ConfigInputs {
    /// The Machine Config file. None means none.
    pub machine_config: Option<PathBuf>,
    /// A missing Machine Config is an error (it was named with `--config`)
    /// rather than a warning.
    pub machine_config_required: bool,
    /// The User Overrides file; a missing file is fine.
    pub user_overrides: Option<PathBuf>,
    /// Environment variables (only `SFTPUPLOADER_*` names matter).
    pub env: Vec<(String, String)>,
    pub flags: Vec<FlagSetting>,
}

impl ConfigInputs {
    /// The standard inputs: `--config` if given (required), else
    /// `config.toml` in the Data Directory (`--data-dir`, else
    /// `SFTPUPLOADER_STATE__PATH`, else the OS default); User Overrides in the
    /// per-account folder. `--data-dir` is also the flag for `state.path`.
    pub fn discover(
        config_flag: Option<PathBuf>,
        data_dir_flag: Option<PathBuf>,
        env: Vec<(String, String)>,
    ) -> Self {
        let lookup = |name: &str| {
            env.iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .filter(|v| !v.is_empty())
        };
        let data_dir = data_dir_flag
            .clone()
            .or_else(|| lookup(&env_name("state.path")).map(PathBuf::from))
            .unwrap_or_else(|| paths::default_data_dir(&lookup));
        let machine_config_required = config_flag.is_some();
        let machine_config =
            Some(config_flag.unwrap_or_else(|| data_dir.join(paths::MACHINE_CONFIG_FILE)));
        let user_overrides =
            paths::account_dir(&lookup).map(|d| d.join(paths::USER_OVERRIDES_FILE));
        let flags = data_dir_flag
            .map(|dir| FlagSetting {
                flag: "--data-dir".into(),
                key: "state.path".into(),
                value: dir.display().to_string(),
            })
            .into_iter()
            .collect();
        Self {
            machine_config,
            machine_config_required,
            user_overrides,
            env,
            flags,
        }
    }

    /// [`ConfigInputs::discover`] with the process environment.
    pub fn from_process(config_flag: Option<PathBuf>, data_dir_flag: Option<PathBuf>) -> Self {
        Self::discover(config_flag, data_dir_flag, std::env::vars().collect())
    }
}

/// The result of [`load`]: the merged [`Config`] (when it has no errors),
/// every problem, and where each setting came from.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    config: Option<Config>,
    problems: Vec<Problem>,
    origins: BTreeMap<String, Origin>,
    machine_config_path: Option<PathBuf>,
    machine_config_writable: bool,
    user_overrides_path: Option<PathBuf>,
    /// The merged document (known keys only), kept even when it has errors.
    merged: Table,
}

impl LoadedConfig {
    /// The merged configuration; None when there are errors.
    pub fn config(&self) -> Option<&Config> {
        self.config.as_ref().filter(|_| !self.has_errors())
    }

    /// The configuration, or the problems when there are errors.
    pub fn into_config(self) -> Result<Config, Vec<Problem>> {
        match self.config {
            Some(config) if !self.problems.iter().any(|p| p.severity == Severity::Error) => {
                Ok(config)
            }
            _ => Err(self.problems),
        }
    }

    /// Every problem, errors first, then warnings.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn errors(&self) -> impl Iterator<Item = &Problem> {
        self.problems
            .iter()
            .filter(|p| p.severity == Severity::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &Problem> {
        self.problems
            .iter()
            .filter(|p| p.severity == Severity::Warning)
    }

    pub fn has_errors(&self) -> bool {
        self.errors().next().is_some()
    }

    /// Where a setting came from. `key` is a global key path
    /// (`upload.max_parallel_uploads`) or a Source key path
    /// (`source[alpha].directory`); a key inside a table setting answers for
    /// the table.
    pub fn origin(&self, key: &str) -> &Origin {
        let mut candidate = key;
        loop {
            if let Some(origin) = self.origins.get(candidate) {
                return origin;
            }
            match candidate.rfind('.') {
                Some(dot) => candidate = &candidate[..dot],
                None => return &Origin::DEFAULT,
            }
        }
    }

    /// True when the setting is a Locked Setting (environment or flag).
    pub fn is_locked(&self, key: &str) -> bool {
        self.origin(key).is_locked()
    }

    pub fn machine_config_path(&self) -> Option<&Path> {
        self.machine_config_path.as_deref()
    }

    /// Whether this account can write the Machine Config. When it cannot,
    /// edits go to User Overrides; a read-only file locks nothing.
    pub fn machine_config_writable(&self) -> bool {
        self.machine_config_writable
    }

    pub fn user_overrides_path(&self) -> Option<&Path> {
        self.user_overrides_path.as_deref()
    }

    /// The merged value of a setting as TOML, from whichever layer supplied
    /// it; None when no layer sets it (the default applies). `key` is a
    /// global key path or a Source key path (`source[alpha].directory`).
    /// Works even when the configuration has errors.
    pub fn value(&self, key: &str) -> Option<&Value> {
        match split_source_key(key) {
            Some((name, rest)) => {
                let entry = self
                    .merged
                    .get("source")?
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_table)
                    .find(|t| t.get("name").and_then(Value::as_str) == Some(name))?;
                get_path(entry, rest)
            }
            None => get_path(&self.merged, key),
        }
    }

    /// The names of the merged Sources, in order.
    pub fn source_names(&self) -> Vec<String> {
        match self.merged.get("source") {
            Some(Value::Array(entries)) => entries
                .iter()
                .filter_map(|e| e.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Splits `source[alpha].directory` into `("alpha", "directory")`.
pub(crate) fn split_source_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("source[")?;
    let close = rest.find("].")?;
    Some((&rest[..close], &rest[close + 2..]))
}

/// File contents to use instead of reading the files: the settings editor
/// validates its pending edits this way before writing anything.
#[derive(Debug, Clone, Default)]
pub(crate) struct DocumentTexts {
    /// Some(text) replaces the Machine Config file's content.
    pub machine: Option<String>,
    /// Some(text) replaces the User Overrides file's content.
    pub user: Option<String>,
}

/// Reads, merges and validates every layer. Never fails: problems are in the
/// result.
pub fn load(inputs: &ConfigInputs) -> LoadedConfig {
    load_with(inputs, &DocumentTexts::default())
}

/// [`load`] with some file contents given instead of read.
pub(crate) fn load_with(inputs: &ConfigInputs, texts: &DocumentTexts) -> LoadedConfig {
    let mut merged = Merged::default();
    let mut problems = Vec::new();

    let mut machine_config_writable = false;
    if let Some(path) = &inputs.machine_config {
        match read_document(path, texts.machine.as_deref(), &mut problems) {
            Some(doc) => {
                machine_config_writable =
                    std::fs::OpenOptions::new().append(true).open(path).is_ok();
                merged.apply(&doc, &origin(Layer::Machine, path));
            }
            None if texts.machine.is_none() && !path.exists() => {
                let problem = Problem::error("", "configuration file not found")
                    .at(Some(&path.display().to_string()));
                problems.push(if inputs.machine_config_required {
                    problem.suggest("check the `--config` path")
                } else {
                    Problem {
                        severity: Severity::Warning,
                        message: "no Machine Config; using defaults".into(),
                        ..problem
                    }
                    .suggest("create it, or name one with `--config`")
                });
            }
            None => {}
        }
    }
    if let Some(path) = &inputs.user_overrides
        && (texts.user.is_some() || path.exists())
        && let Some(doc) = read_document(path, texts.user.as_deref(), &mut problems)
    {
        merged.apply(&doc, &origin(Layer::User, path));
    }

    let env = env_layer(&inputs.env, &merged, &mut problems);
    merged.apply(
        &env.doc,
        &Origin {
            layer: Layer::Env,
            detail: None,
        },
    );
    merged.origins.extend(env.origins);

    let flags = flag_layer(&inputs.flags, &mut problems);
    merged.apply(
        &flags.doc,
        &Origin {
            layer: Layer::Flag,
            detail: None,
        },
    );
    merged.origins.extend(flags.origins);

    let merged_doc = merged.doc;
    let config = match Value::Table(merged_doc.clone()).try_into::<Config>() {
        Ok(config) => {
            check_merged(&config, &mut problems);
            Some(config)
        }
        Err(e) => {
            if !problems.iter().any(|p| p.severity == Severity::Error) {
                problems.push(Problem::error("", format!("invalid configuration: {e}")));
            }
            None
        }
    };
    problems.sort_by_key(|p| p.severity);

    LoadedConfig {
        config,
        problems,
        origins: merged.origins,
        machine_config_path: inputs.machine_config.clone(),
        machine_config_writable,
        user_overrides_path: inputs.user_overrides.clone(),
        merged: merged_doc,
    }
}

fn origin(layer: Layer, path: &Path) -> Origin {
    Origin {
        layer,
        detail: Some(path.display().to_string()),
    }
}

/// Reads and walks one TOML file; None if it cannot be read or parsed.
fn read_document(path: &Path, given: Option<&str>, problems: &mut Vec<Problem>) -> Option<Table> {
    let location = path.display().to_string();
    let read = match given {
        Some(text) => Ok(text.to_owned()),
        None => std::fs::read_to_string(path),
    };
    let text = match read {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            problems.push(Problem::error("", format!("cannot read: {e}")).at(Some(&location)));
            return None;
        }
    };
    match text.parse::<Table>() {
        Ok(doc) => {
            let mut found = Vec::new();
            check_document(&doc, &mut found);
            problems.extend(found.into_iter().map(|p| p.at(Some(&location))));
            Some(doc)
        }
        Err(e) => {
            problems.push(
                Problem::error("", format!("not valid TOML: {}", e.message()))
                    .at(Some(&location))
                    .suggest(match e.span() {
                        Some(span) => format!("check line {}", line_of(&text, span.start)),
                        None => "check the file's syntax".into(),
                    }),
            );
            None
        }
    }
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

/// Global keys whose lists concatenate across Machine Config and User Overrides.
pub(crate) const CONCAT: &[&str] = &["ignore.files", "ignore.patterns", "archive.rules"];
/// Source keys whose lists concatenate.
pub(crate) const SOURCE_CONCAT: &[&str] = &["ignore.files", "ignore.patterns", "rules"];

/// The merged document so far, holding known keys only.
#[derive(Default)]
struct Merged {
    doc: Table,
    origins: BTreeMap<String, Origin>,
}

impl Merged {
    /// Merges one layer's document. Env and flag documents carry no
    /// per-key detail here; their origins are added by the caller.
    fn apply(&mut self, over: &Table, from: &Origin) {
        let concat = from.layer == Layer::User;
        for setting in SETTINGS {
            if let Some(value) = get_path(over, setting.key) {
                let lists = concat && CONCAT.contains(&setting.key);
                set_or_concat(&mut self.doc, setting.key, value.clone(), lists);
                self.origins.insert(setting.key.to_owned(), from.clone());
            }
        }
        if let Some(Value::Array(entries)) = over.get("source") {
            let base_len = self.sources().len();
            for (index, entry) in entries.iter().enumerate() {
                let Value::Table(entry_table) = entry else {
                    continue;
                };
                let name = entry_table
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let existing = (!name.is_empty())
                    .then(|| {
                        self.sources()[..base_len]
                            .iter()
                            .position(|s| s.get("name").and_then(Value::as_str) == Some(name))
                    })
                    .flatten();
                let path = source_path(entry, index + base_len);
                let target = match existing {
                    Some(i) => i,
                    None => {
                        self.origins.insert(path.clone(), from.clone());
                        self.sources_mut().push(Value::Table(Table::new()));
                        self.sources().len() - 1
                    }
                };
                let Value::Table(target_table) = &mut self.sources_mut()[target] else {
                    unreachable!("sources are tables")
                };
                let mut set = Vec::new();
                for setting in SOURCE_SETTINGS {
                    // The name identifies an existing Source; it is not changed.
                    if existing.is_some() && setting.key == "name" {
                        continue;
                    }
                    if let Some(value) = get_path(entry_table, setting.key) {
                        let lists = concat && SOURCE_CONCAT.contains(&setting.key);
                        set_or_concat(target_table, setting.key, value.clone(), lists);
                        set.push(format!("{path}.{}", setting.key));
                    }
                }
                for key in set {
                    self.origins.insert(key, from.clone());
                }
            }
        }
    }

    fn sources(&self) -> &[Value] {
        match self.doc.get("source") {
            Some(Value::Array(a)) => a,
            _ => &[],
        }
    }

    fn sources_mut(&mut self) -> &mut Vec<Value> {
        let entry = self
            .doc
            .entry("source")
            .or_insert_with(|| Value::Array(Vec::new()));
        match entry {
            Value::Array(a) => a,
            _ => unreachable!("source is only ever set to an array"),
        }
    }
}

pub(crate) fn get_path<'a>(table: &'a Table, key: &str) -> Option<&'a Value> {
    let mut parts = key.split('.');
    let mut value = table.get(parts.next()?)?;
    for part in parts {
        value = value.as_table()?.get(part)?;
    }
    Some(value)
}

fn set_or_concat(table: &mut Table, key: &str, value: Value, concat: bool) {
    let (parents, leaf) = match key.rsplit_once('.') {
        Some((parents, leaf)) => (Some(parents), leaf),
        None => (None, key),
    };
    let mut current = table;
    for part in parents.into_iter().flat_map(|p| p.split('.')) {
        let next = current
            .entry(part)
            .or_insert_with(|| Value::Table(Table::new()));
        if !next.is_table() {
            *next = Value::Table(Table::new());
        }
        current = next.as_table_mut().expect("just made a table");
    }
    match (concat, current.get_mut(leaf), value) {
        (true, Some(Value::Array(existing)), Value::Array(more)) => existing.extend(more),
        (_, _, value) => {
            current.insert(leaf.to_owned(), value);
        }
    }
}

/// A layer built from environment variables or flags.
#[derive(Default)]
struct OverrideLayer {
    doc: Table,
    origins: BTreeMap<String, Origin>,
}

/// Environment names with the prefix that are not settings.
fn is_known_non_setting(rest: &str) -> bool {
    let rest = rest.strip_suffix("_FILE").unwrap_or(rest);
    matches!(rest, "LOG" | "SFTP_PASSWORD" | "SFTP_KEY_PASSPHRASE")
        || (rest.starts_with("S3_")
            && (rest.ends_with("_ACCESS_KEY") || rest.ends_with("_SECRET_KEY")))
}

fn env_layer(
    env: &[(String, String)],
    merged: &Merged,
    problems: &mut Vec<Problem>,
) -> OverrideLayer {
    let mut layer = OverrideLayer::default();
    let all_env_names: Vec<String> = SETTINGS.iter().map(|s| env_name(s.key)).collect();
    let all_env_refs: Vec<&str> = all_env_names.iter().map(String::as_str).collect();
    let source_names: Vec<String> = merged
        .sources()
        .iter()
        .filter_map(|s| s.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect();

    let mut sorted: Vec<&(String, String)> = env.iter().collect();
    sorted.sort();
    for (name, raw) in sorted {
        let Some(rest) = name.strip_prefix(ENV_PREFIX) else {
            continue;
        };
        let at = Some(name.as_str());
        let origin = Origin {
            layer: Layer::Env,
            detail: Some(name.clone()),
        };
        if !rest.contains("__") {
            if is_known_non_setting(rest) {
                continue;
            }
            let mut problem =
                Problem::warning("", format!("`{name}` is not a setting; ignored")).at(at);
            let best = all_env_refs
                .iter()
                .copied()
                .find(|n| n.replace("__", "_") == *name)
                .or_else(|| closest(name, &all_env_refs));
            if let Some(best) = best {
                problem = problem.suggest(format!(
                    "did you mean `{best}`? (`__` separates the levels of a key path)"
                ));
            }
            problems.push(problem);
            continue;
        }

        if let Some(source_rest) = rest.strip_prefix("SOURCE__") {
            let mut parts = source_rest.splitn(2, "__");
            let (wanted, key_part) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let key = key_part.to_ascii_lowercase().replace("__", ".");
            let Some(source) = source_names.iter().find(|s| env_source_name(s) == wanted) else {
                problems.push(
                    Problem::error("source", format!("no Source matches `{wanted}`"))
                        .at(at)
                        .suggest(format!(
                            "environment variables can change existing Sources only; known: {}",
                            source_names
                                .iter()
                                .map(|s| env_source_name(s))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )),
                );
                continue;
            };
            let path = format!("source[{source}].{key}");
            let Some(setting) = source_setting(&key).filter(|s| s.key != "name") else {
                let keys: Vec<&str> = SOURCE_SETTINGS.iter().map(|s| s.key).collect();
                let mut problem =
                    Problem::error(&path, format!("unknown Source setting `{key}`")).at(at);
                if let Some(best) = closest(&key, &keys) {
                    problem = problem.suggest(format!(
                        "did you mean `{}`?",
                        super::settings::source_env_name(source, best)
                    ));
                }
                problems.push(problem);
                continue;
            };
            if let Some(value) = parse_override(raw, setting, &path, at, problems) {
                let mut entry = Table::new();
                entry.insert("name".into(), Value::String(source.clone()));
                set_or_concat(&mut entry, setting.key, value, false);
                match layer
                    .doc
                    .entry("source")
                    .or_insert_with(|| Value::Array(Vec::new()))
                {
                    Value::Array(entries) => entries.push(Value::Table(entry)),
                    _ => unreachable!(),
                }
                layer.origins.insert(path, origin);
            }
            continue;
        }

        let key = rest.to_ascii_lowercase().replace("__", ".");
        match super::settings::setting(&key) {
            Some(setting) => {
                if let Some(value) = parse_override(raw, setting, &key, at, problems) {
                    set_or_concat(&mut layer.doc, setting.key, value, false);
                    layer.origins.insert(key, origin);
                }
            }
            None => {
                let mut problem = Problem::error(&key, format!("`{name}` names no setting")).at(at);
                if let Some(best) = closest(name, &all_env_refs) {
                    problem = problem.suggest(format!("did you mean `{best}`?"));
                }
                problems.push(problem);
            }
        }
    }
    layer
}

fn flag_layer(flags: &[FlagSetting], problems: &mut Vec<Problem>) -> OverrideLayer {
    let mut layer = OverrideLayer::default();
    for flag in flags {
        let at = Some(flag.flag.as_str());
        match super::settings::setting(&flag.key) {
            Some(setting) => {
                if let Some(value) = parse_override(&flag.value, setting, &flag.key, at, problems) {
                    set_or_concat(&mut layer.doc, setting.key, value, false);
                    layer.origins.insert(
                        flag.key.clone(),
                        Origin {
                            layer: Layer::Flag,
                            detail: Some(flag.flag.clone()),
                        },
                    );
                }
            }
            None => problems.push(
                Problem::error(&flag.key, format!("`{}` names no setting", flag.flag)).at(at),
            ),
        }
    }
    layer
}

/// Parses an environment or flag value for a setting: plain text for strings,
/// paths, enums, patterns and timestamps; `true`/`false`; an integer; TOML
/// syntax (`["a", "b"]`, `{ action = "move", path = "/x" }`) for lists and
/// tables. Then checks it like a file value.
pub(crate) fn parse_override(
    raw: &str,
    setting: &Setting,
    path: &str,
    at: Option<&str>,
    problems: &mut Vec<Problem>,
) -> Option<Value> {
    let value = match setting.kind {
        Kind::String | Kind::Path | Kind::Enum(_) | Kind::Pattern { .. } | Kind::Timestamp => {
            Value::String(raw.to_owned())
        }
        Kind::Bool => match raw.trim().to_ascii_lowercase().as_str() {
            "true" => Value::Boolean(true),
            "false" => Value::Boolean(false),
            _ => {
                problems.push(
                    Problem::error(path, format!("`{raw}` is not a boolean"))
                        .at(at)
                        .suggest("use `true` or `false`"),
                );
                return None;
            }
        },
        Kind::Int { .. } => match raw.trim().parse::<i64>() {
            Ok(v) => Value::Integer(v),
            Err(_) => {
                problems.push(
                    Problem::error(path, format!("`{raw}` is not an integer"))
                        .at(at)
                        .suggest("write a whole number"),
                );
                return None;
            }
        },
        Kind::StringList | Kind::PatternList | Kind::Table(_) | Kind::TableList(_) => {
            match format!("v = {raw}").parse::<Table>() {
                Ok(mut t) => t.remove("v").expect("parsed key"),
                Err(e) => {
                    problems.push(
                        Problem::error(path, format!("not a TOML value: {}", e.message()))
                            .at(at)
                            .suggest("write lists as `[\"a\", \"b\"]` and tables as `{ key = \"value\" }`"),
                    );
                    return None;
                }
            }
        }
    };
    let mut found = Vec::new();
    check_value(&value, setting.kind, path, &mut found);
    let ok = !found.iter().any(|p| p.severity == Severity::Error);
    problems.extend(found.into_iter().map(|p| p.at(at)));
    ok.then_some(value)
}
