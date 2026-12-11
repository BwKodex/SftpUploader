//! Problems and the checks that find them: the per-document walk against the
//! settings table (unknown keys, types, ranges, enum values, pattern dialect)
//! and the checks on the merged [`Config`].

use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;
use toml::{Table, Value};

use super::settings::{Field, Kind, SETTINGS, SOURCE_SETTINGS, Setting};
use super::{
    AfterUploadAction, AfterUploadKind, AuthMethod, Config, RuleKind, SCHEMA_VERSION, SourceConfig,
    SourceType,
};

/// How bad a [`Problem`] is. Errors stop a Run (exit 2); warnings do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    Error,
    Warning,
}

/// One configuration problem, with the key path it concerns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub severity: Severity,
    /// The TOML key path, such as `sftp.port`, `source[alpha].directory` or
    /// `archive.rules[0].pattern`. Empty for a whole document.
    pub key_path: String,
    pub message: String,
    pub suggestion: Option<String>,
    /// Where the value came from: a file path, an environment variable or a
    /// flag. None for problems of the merged result.
    pub location: Option<String>,
}

impl Problem {
    pub(crate) fn error(key_path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            key_path: key_path.into(),
            message: message.into(),
            suggestion: None,
            location: None,
        }
    }

    pub(crate) fn warning(key_path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            ..Self::error(key_path, message)
        }
    }

    pub(crate) fn suggest(mut self, suggestion: impl Into<String>) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }

    pub(crate) fn at(mut self, location: Option<&str>) -> Self {
        if self.location.is_none() {
            self.location = location.map(str::to_owned);
        }
        self
    }
}

impl fmt::Display for Problem {
    /// `error: sftp.port (config.toml): must be at least 1; use 22`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let severity = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{severity}: ")?;
        if !self.key_path.is_empty() {
            write!(f, "{}", self.key_path)?;
        }
        if let Some(location) = &self.location {
            if self.key_path.is_empty() {
                write!(f, "{location}")?;
            } else {
                write!(f, " ({location})")?;
            }
        }
        write!(f, ": {}", self.message)?;
        if let Some(suggestion) = &self.suggestion {
            write!(f, "; {suggestion}")?;
        }
        Ok(())
    }
}

/// Checks a regex against the Rust `regex` dialect used for every pattern
/// (case-insensitive, linear time: no lookaround, no backreferences).
/// Returns a message and a suggestion on failure.
pub fn check_pattern(pattern: &str) -> Result<(), (String, String)> {
    compile(pattern).map(|_| ())
}

pub(crate) fn compile(pattern: &str) -> Result<regex::Regex, (String, String)> {
    regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .map_err(|e| {
            let detail = e.to_string();
            let lower = detail.to_ascii_lowercase();
            if lower.contains("look-around") || lower.contains("lookaround") {
                (
                    "lookaround (`(?=`, `(?!`, `(?<=`, `(?<!`) is not supported by the pattern dialect".into(),
                    "match the wider path and add an Ignore or Keep rule for the exceptions".into(),
                )
            } else if lower.contains("backreference") {
                (
                    "backreferences (`\\1`, `\\k<name>`) are not supported by the pattern dialect"
                        .into(),
                    "repeat the sub-pattern instead of referring back to it".into(),
                )
            } else {
                let first = detail
                    .lines()
                    .rev()
                    .find(|l| l.trim_start().starts_with("error:"))
                    .map_or(detail.as_str(), |l| l.trim())
                    .to_string();
                (
                    format!("invalid pattern: {first}"),
                    "patterns use the Rust `regex` dialect (https://docs.rs/regex)".into(),
                )
            }
        })
}

/// Walks one configuration document (Machine Config or User Overrides).
pub(crate) fn check_document(doc: &Table, out: &mut Vec<Problem>) {
    match doc.get("schema_version") {
        None => out.push(
            Problem::warning("schema_version", "missing").suggest(format!(
                "add `schema_version = {SCHEMA_VERSION}` at the top"
            )),
        ),
        Some(Value::Integer(v)) if (1..=i64::from(SCHEMA_VERSION)).contains(v) => {}
        Some(Value::Integer(v)) if *v > i64::from(SCHEMA_VERSION) => out.push(
            Problem::error(
                "schema_version",
                format!("version {v} is newer than this tool understands ({SCHEMA_VERSION})"),
            )
            .suggest("upgrade SftpUploader or use a config written for this version"),
        ),
        Some(_) => out.push(
            Problem::error("schema_version", "must be a positive integer")
                .suggest(format!("use `schema_version = {SCHEMA_VERSION}`")),
        ),
    }

    let global: Table = doc
        .iter()
        .filter(|(k, _)| *k != "schema_version" && *k != "source")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    walk(&global, "", "", SETTINGS, out);

    match doc.get("source") {
        None => {}
        Some(Value::Array(entries)) => {
            for (index, entry) in entries.iter().enumerate() {
                let path = source_path(entry, index);
                match entry {
                    Value::Table(table) => {
                        walk(table, "", &format!("{path}."), SOURCE_SETTINGS, out)
                    }
                    _ => out.push(
                        Problem::error(path, "expected a table")
                            .suggest("write each Source as a `[[source]]` table"),
                    ),
                }
            }
        }
        Some(_) => out.push(
            Problem::error("source", "expected an array of tables")
                .suggest("write each Source as a `[[source]]` table"),
        ),
    }
}

/// `source[<name>]`, or `source[<index>]` for an entry without a name.
pub(crate) fn source_path(entry: &Value, index: usize) -> String {
    match entry.get("name").and_then(Value::as_str) {
        Some(name) if !name.is_empty() => format!("source[{name}]"),
        _ => format!("source[{index}]"),
    }
}

/// Checks the keys of `table` (whose own key path relative to the settings
/// table is `prefix`) and their values.
fn walk(table: &Table, prefix: &str, display: &str, settings: &[Setting], out: &mut Vec<Problem>) {
    for (key, value) in table {
        let rel = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        let shown = format!("{display}{rel}");
        if let Some(setting) = settings.iter().find(|s| s.key == rel) {
            check_value(value, setting.kind, &shown, out);
        } else if settings
            .iter()
            .any(|s| s.key.starts_with(&format!("{rel}.")))
        {
            match value {
                Value::Table(inner) => walk(inner, &rel, display, settings, out),
                _ => out.push(Problem::error(
                    shown,
                    format!("`{key}` is a section; expected a table"),
                )),
            }
        } else {
            let siblings = section_keys(settings, prefix);
            out.push(unknown_key(&shown, key, &siblings));
        }
    }
}

/// The key names directly under `prefix` in a settings table.
fn section_keys(settings: &[Setting], prefix: &str) -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = settings
        .iter()
        .filter_map(|s| {
            let rest = if prefix.is_empty() {
                Some(s.key)
            } else {
                s.key.strip_prefix(prefix).and_then(|r| r.strip_prefix('.'))
            }?;
            rest.split('.').next()
        })
        .collect();
    keys.dedup();
    keys
}

fn unknown_key(shown: &str, key: &str, candidates: &[&str]) -> Problem {
    let problem = Problem::error(shown, format!("unknown key `{key}`"));
    match closest(key, candidates) {
        Some(best) => problem.suggest(format!("did you mean `{best}`?")),
        None => problem.suggest(format!(
            "valid keys here: {}",
            candidates
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// The candidate closest to `word` by edit distance, if close enough.
pub(crate) fn closest<'a>(word: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let limit = (word.len() / 3).max(2);
    candidates
        .iter()
        .map(|c| (edit_distance(word, c), *c))
        .filter(|(d, _)| *d <= limit)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            let next = (row[j + 1] + 1).min(row[j] + 1).min(prev + cost);
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "a string",
        Value::Integer(_) => "an integer",
        Value::Float(_) => "a float",
        Value::Boolean(_) => "a boolean",
        Value::Datetime(_) => "a date-time",
        Value::Array(_) => "an array",
        Value::Table(_) => "a table",
    }
}

fn expected(path: &str, what: &str, value: &Value) -> Problem {
    Problem::error(path, format!("expected {what}, found {}", type_name(value)))
}

/// Checks one value against its kind.
pub(crate) fn check_value(value: &Value, kind: Kind, path: &str, out: &mut Vec<Problem>) {
    match (kind, value) {
        (Kind::String | Kind::Path, Value::String(_)) => {}
        (Kind::String | Kind::Path, _) => {
            out.push(expected(path, "a string", value).suggest("quote the value"))
        }
        (Kind::Bool, Value::Boolean(_)) => {}
        (Kind::Bool, _) => {
            out.push(expected(path, "a boolean", value).suggest("use `true` or `false`"));
        }
        (Kind::Int { min, max }, Value::Integer(v)) => {
            if *v < min || *v > max {
                let range = if max == i64::MAX {
                    format!("must be at least {min}")
                } else {
                    format!("must be between {min} and {max}")
                };
                out.push(Problem::error(
                    path,
                    format!("{v} is out of range: {range}"),
                ));
            }
        }
        (Kind::Int { .. }, _) => out.push(
            expected(path, "an integer", value).suggest("write a whole number without quotes"),
        ),
        (Kind::Enum(values), Value::String(v)) => {
            if !values.contains(&v.as_str()) {
                let allowed = values
                    .iter()
                    .map(|v| format!("`{v}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let problem = Problem::error(path, format!("unknown value `{v}`"));
                out.push(match closest(v, values) {
                    Some(best) => {
                        problem.suggest(format!("did you mean `{best}`? (one of {allowed})"))
                    }
                    None => problem.suggest(format!("use one of {allowed}")),
                });
            }
        }
        (Kind::Enum(values), _) => out.push(
            expected(path, "a string", value).suggest(format!("use one of {}", values.join(", "))),
        ),
        (Kind::StringList, Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                check_value(item, Kind::String, &format!("{path}[{i}]"), out);
            }
        }
        (Kind::PatternList, Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                check_value(
                    item,
                    Kind::Pattern { capture: None },
                    &format!("{path}[{i}]"),
                    out,
                );
            }
        }
        (Kind::StringList | Kind::PatternList, _) => {
            out.push(expected(path, "an array of strings", value).suggest("write `[\"a\", \"b\"]`"))
        }
        (Kind::Pattern { capture }, Value::String(pattern)) => match compile(pattern) {
            Err((message, suggestion)) => {
                out.push(Problem::error(path, message).suggest(suggestion));
            }
            Ok(regex) => {
                if let Some(capture) = capture
                    && !regex.capture_names().flatten().any(|n| n == capture)
                {
                    out.push(
                        Problem::error(path, format!("needs a named group `{capture}`")).suggest(
                            format!("wrap the part that names it in `(?<{capture}>...)`"),
                        ),
                    );
                }
            }
        },
        (Kind::Pattern { .. }, _) => out.push(expected(path, "a string", value)),
        (Kind::Timestamp, Value::Datetime(dt)) => {
            if dt.offset.is_none() || dt.date.is_none() || dt.time.is_none() {
                out.push(
                    Problem::error(path, "a timestamp needs a date, a time and an offset")
                        .suggest("write it like 2026-01-31T00:00:00Z"),
                );
            }
        }
        (Kind::Timestamp, Value::String(text)) => {
            if let Err(message) = super::timestamp::parse(text) {
                out.push(
                    Problem::error(path, message).suggest("write it like 2026-01-31T00:00:00Z"),
                );
            }
        }
        (Kind::Timestamp, _) => out.push(expected(path, "a timestamp", value)),
        (Kind::Table(fields), Value::Table(table)) => check_fields(table, fields, path, out),
        (Kind::Table(_), _) => out.push(expected(path, "a table", value)),
        (Kind::TableList(fields), Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                let item_path = format!("{path}[{i}]");
                match item {
                    Value::Table(table) => check_fields(table, fields, &item_path, out),
                    _ => out.push(expected(&item_path, "a table", item)),
                }
            }
        }
        (Kind::TableList(_), _) => out.push(expected(path, "an array of tables", value)),
    }
}

fn check_fields(table: &Table, fields: &[Field], path: &str, out: &mut Vec<Problem>) {
    let names: Vec<&str> = fields.iter().map(|f| f.name).collect();
    for (key, value) in table {
        match fields.iter().find(|f| f.name == key) {
            Some(field) => check_value(value, field.kind, &format!("{path}.{key}"), out),
            None => out.push(unknown_key(&format!("{path}.{key}"), key, &names)),
        }
    }
    for field in fields.iter().filter(|f| f.required) {
        if !table.contains_key(field.name) {
            out.push(Problem::error(
                format!("{path}.{}", field.name),
                format!("`{}` is required", field.name),
            ));
        }
    }
}

/// Checks of the merged result that need more than one key.
/// A Post-upload Move target: a `path` for a Directory Source, a `prefix`
/// (and optionally another `bucket`) for an S3 Source, never inside the
/// Source itself (moved files would be listed again).
fn check_move(
    source: &SourceConfig,
    path: &str,
    action: &AfterUploadAction,
    out: &mut Vec<Problem>,
) {
    if action.action != AfterUploadKind::Move {
        return;
    }
    let mut error = |key: &str, message: &str| {
        out.push(Problem::error(format!("{path}.{key}"), message));
    };
    match source.source_type {
        SourceType::Directory => {
            if action.bucket.is_some() || action.prefix.is_some() {
                let key = if action.bucket.is_some() {
                    "bucket"
                } else {
                    "prefix"
                };
                error(
                    key,
                    "a `directory` Source moves to a `path`; remove this key",
                );
            }
            match action.path.as_deref().filter(|p| !p.is_empty()) {
                None => error("path", "a move needs a target `path`"),
                Some(target) => {
                    if let Some(directory) = &source.directory
                        && std::path::Path::new(target).starts_with(directory)
                    {
                        error(
                            "path",
                            "the target is inside the Source; moved files would be listed again",
                        );
                    }
                }
            }
        }
        SourceType::S3 => {
            if action.path.is_some() {
                error(
                    "path",
                    "an `s3` Source moves to a `prefix`; remove this key",
                );
            }
            match action.prefix.as_deref().map(|p| p.trim_start_matches('/')) {
                None | Some("") => error("prefix", "a move needs a target `prefix`"),
                Some(target) => {
                    let same_bucket = action.bucket.is_none() || action.bucket == source.bucket;
                    let own = source
                        .prefix
                        .as_deref()
                        .unwrap_or("")
                        .trim_start_matches('/');
                    if same_bucket && target.starts_with(own) {
                        error(
                            "prefix",
                            "the target is inside the Source; moved files would be listed again",
                        );
                    }
                }
            }
        }
    }
}

pub(crate) fn check_merged(config: &Config, out: &mut Vec<Problem>) {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, source) in config.source.iter().enumerate() {
        if source.name.trim().is_empty() {
            out.push(
                Problem::error(
                    format!("source[{index}].name"),
                    "every Source needs a `name`",
                )
                .suggest("add `name = \"...\"` to this `[[source]]`"),
            );
            continue;
        }
        let path = format!("source[{}]", source.name);
        *seen.entry(source.name.as_str()).or_default() += 1;
        if seen[source.name.as_str()] == 2 {
            out.push(
                Problem::error(format!("{path}.name"), "Source names must be unique")
                    .suggest("rename one of the Sources"),
            );
        }
        match source.source_type {
            SourceType::Directory if source.directory.is_none() => out.push(
                Problem::error(
                    format!("{path}.directory"),
                    "a `directory` Source needs a `directory`",
                )
                .suggest("add `directory = \"/path/to/data\"`"),
            ),
            SourceType::S3 if source.bucket.is_none() => out.push(Problem::error(
                format!("{path}.bucket"),
                "an `s3` Source needs a `bucket`",
            )),
            _ => {}
        }
        for (when, action) in [
            ("on_success", &source.after_upload.on_success),
            ("on_failure", &source.after_upload.on_failure),
        ] {
            check_move(source, &format!("{path}.after_upload.{when}"), action, out);
        }
        for (i, rule) in source.rules.iter().enumerate() {
            if rule.kind == RuleKind::Archive && rule.name.as_deref().unwrap_or("").is_empty() {
                out.push(
                    Problem::error(
                        format!("{path}.rules[{i}].name"),
                        "an Archive rule needs a `name`",
                    )
                    .suggest("the name fills the `{rule}` placeholder of Archive names"),
                );
            }
            if rule.kind != RuleKind::Keep && rule.companion.is_some() {
                out.push(Problem::warning(
                    format!("{path}.rules[{i}].companion"),
                    "only Keep rules use `companion`; it is ignored here",
                ));
            }
            // An invalid pattern is reported by the per-document walk.
            if rule.kind == RuleKind::Keep
                && let Some(template) = &rule.companion
                && let Ok(pattern) = compile(&rule.pattern)
                && let Err((message, suggestion)) =
                    crate::packaging::check_companion(template, &pattern)
            {
                out.push(
                    Problem::error(format!("{path}.rules[{i}].companion"), message)
                        .suggest(suggestion),
                );
            }
        }
    }

    let sftp = &config.sftp;
    if sftp.auth_method == AuthMethod::PrivateKey && sftp.private_key_path.is_none() {
        out.push(
            Problem::error(
                "sftp.private_key_path",
                "`auth_method = \"private_key\"` needs a key file",
            )
            .suggest("set `private_key_path`"),
        );
    }
    if sftp.host.as_deref().unwrap_or("").is_empty() {
        out.push(
            Problem::warning("sftp.host", "not set; uploads cannot connect").suggest("set `host`"),
        );
    }
    if sftp.username.as_deref().unwrap_or("").is_empty() {
        out.push(
            Problem::warning("sftp.username", "not set; uploads cannot authenticate")
                .suggest("set `username`"),
        );
    }
    if !config.source.iter().any(|s| s.enabled) {
        out.push(
            Problem::warning("source", "no enabled Source; a Run has nothing to upload")
                .suggest("add a `[[source]]`"),
        );
    }
    if !config.upload.verify_command.contains("{path}") {
        out.push(
            Problem::error(
                "upload.verify_command",
                "must contain the `{path}` placeholder",
            )
            .suggest("for example `sha256sum -- {path}`"),
        );
    }
    if config.retry.base_delay_seconds > config.retry.max_delay_seconds {
        out.push(Problem::warning(
            "retry.base_delay_seconds",
            "is larger than `retry.max_delay_seconds`, so every delay is the maximum",
        ));
    }
    if config.state.stale_after_seconds <= config.state.heartbeat_seconds {
        out.push(
            Problem::warning(
                "state.stale_after_seconds",
                "is not above `state.heartbeat_seconds`; active Runs may be marked Abandoned",
            )
            .suggest("keep it several heartbeats long"),
        );
    }
}
