//! The Diagnostics Bundle (docs/spec/delivery.md): a JSON document a user
//! can share. It holds the version and build, OS and architecture, the
//! effective configuration (host names, user names and paths as tokens),
//! validation problems, the Data Directory status, the key exchange, the
//! last 20 Runs and the masked tail of the log.
//!
//! Never file lists, Manifests, Reports or Secrets: per-file log lines are
//! dropped (only counted), Secret values never enter it. Masking uses the
//! core [`Masker`] (the Plan Summary's engine). After masking, each part is
//! checked for any known identifier or Secret value; a part that still
//! holds one, or that cannot be masked (no loadable configuration to take
//! the identifiers from), is left out and listed in `omitted`. Nothing is
//! sent anywhere: surfaces show [`Bundle::parts`] and [`Bundle::omitted`]
//! before [`Bundle::write_to`].

use std::path::{Path, PathBuf};

use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use sftpuploader_core::config::{Config, ConfigInputs, LoadedConfig, load};
use sftpuploader_core::mask::Masker;
use sftpuploader_core::profile::ProfileStore;
use time::OffsetDateTime;

use crate::data_dir::LOCK_FILE;
use crate::logging::{Redactor, TARGET_FILE, TARGET_KEX, log_file_date};
use crate::state::{DATABASE_FILE, StateStore};

/// The bundle's format version.
pub const BUNDLE_VERSION: u32 = 1;
/// How many Runs the bundle summarises.
pub const RUNS: usize = 20;
/// How many log entries the tail keeps.
pub const LOG_TAIL: usize = 200;
/// The most bytes read from the end of each log file.
const LOG_READ_LIMIT: u64 = 2 * 1024 * 1024;

/// What the bundle is built from besides the configuration: the account's
/// identifiers to mask and where the logs are.
#[derive(Debug, Clone)]
pub struct DiagnosticsContext {
    pub log_dir: Option<PathBuf>,
    /// The known Secret values: none may appear in the bundle.
    pub redactor: Redactor,
    pub home: Option<String>,
    pub user: Option<String>,
    pub machine: Option<String>,
    pub now: OffsetDateTime,
}

impl DiagnosticsContext {
    /// This process's account, machine and clock.
    pub fn from_process(log_dir: Option<PathBuf>, redactor: Redactor) -> Self {
        Self {
            log_dir,
            redactor,
            home: std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .ok(),
            user: whoami::username().ok(),
            machine: Some(gethostname::gethostname().to_string_lossy().into_owned()),
            now: OffsetDateTime::now_utc(),
        }
    }
}

/// One included part.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundlePart {
    pub id: String,
    /// What the user is shown before saving.
    pub title: String,
    pub content: Value,
}

/// One left-out part and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OmittedPart {
    pub id: String,
    pub title: String,
    pub reason: String,
}

/// A collected bundle; see the module documentation.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bundle {
    pub bundle_version: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub generated_at: OffsetDateTime,
    pub parts: Vec<BundlePart>,
    pub omitted: Vec<OmittedPart>,
}

impl Bundle {
    pub fn part(&self, id: &str) -> Option<&BundlePart> {
        self.parts.iter().find(|p| p.id == id)
    }

    /// Pretty JSON with a final newline.
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }

    pub fn write_to(&self, path: &Path) -> std::io::Result<()> {
        std::fs::write(path, self.to_json())
    }
}

/// Collects the bundle for the configuration `inputs` select.
pub fn collect(inputs: &ConfigInputs, context: &DiagnosticsContext) -> Bundle {
    let loaded = load(inputs);
    let config = loaded.config();
    let data_dir = config
        .map(Config::data_dir)
        .unwrap_or_else(|| Config::default().data_dir());
    let identifiers = Identifiers::new(context, &loaded, &data_dir);
    let masker = identifiers.masker();
    let log = read_log(context.log_dir.as_deref());

    let mut bundle = Bundle {
        bundle_version: BUNDLE_VERSION,
        generated_at: context.now,
        parts: Vec::new(),
        omitted: Vec::new(),
    };
    let mut add = |id: &str, title: &str, content: Result<Value, String>| {
        let content = content.and_then(|value| {
            if identifiers.leaks(&value.to_string(), &context.redactor) {
                Err("masking failed: a known identifier remained".to_owned())
            } else {
                Ok(value)
            }
        });
        match content {
            Ok(content) => bundle.parts.push(BundlePart {
                id: id.into(),
                title: title.into(),
                content,
            }),
            Err(reason) => bundle.omitted.push(OmittedPart {
                id: id.into(),
                title: title.into(),
                reason,
            }),
        }
    };
    add("about", "Version, build, OS and architecture", Ok(about()));
    add(
        "config",
        "Effective configuration (host names, user names and paths as tokens)",
        config
            .map(|c| config_part(c, &masker))
            .unwrap_or_else(|| Err("the configuration does not load (see validation)".to_owned())),
    );
    add(
        "validation",
        "Configuration problems",
        Ok(validation_part(inputs, &loaded, &masker)),
    );
    add(
        "dataDirectory",
        "Data Directory status",
        Ok(data_dir_part(&data_dir)),
    );
    add(
        "keyExchange",
        "Key exchange",
        Ok(json!({
            "configured": config.map(|c| c.sftp.key_exchange),
            "lastNegotiated": log
                .iter()
                .rev()
                .find(|e| e.target == TARGET_KEX)
                .map(|e| Masker::new().keep_digits().and(masker.clone()).mask(&e.lines[0])),
        })),
    );
    add(
        "runs",
        "The last 20 Runs (counts only)",
        runs_part(&data_dir, context),
    );
    add(
        "logTail",
        "The end of the log (per-file lines left out)",
        match config {
            Some(config) => log_masker(config, inputs, &masker)
                .map(|m| log_tail_part(&log, &m, &context.redactor)),
            None => Err("the configuration does not load, so the Sources' \
                         identifiers cannot be masked"
                .to_owned()),
        },
    );
    bundle
}

/// Values that must not appear in the bundle, and their tokens.
struct Identifiers {
    literals: Vec<(String, &'static str)>,
}

impl Identifiers {
    fn new(context: &DiagnosticsContext, loaded: &LoadedConfig, data_dir: &Path) -> Self {
        let mut literals: Vec<(String, &'static str)> = Vec::new();
        let path = |p: &Path| p.display().to_string();
        if let Some(p) = loaded.machine_config_path() {
            literals.push((path(p), "{config_file}"));
        }
        if let Some(p) = loaded.user_overrides_path() {
            literals.push((path(p), "{overrides_file}"));
        }
        literals.push((path(data_dir), "{data_dir}"));
        if let Some(dir) = &context.log_dir {
            literals.push((path(dir), "{log_dir}"));
        }
        if let Some(config) = loaded.config() {
            if let Some(host) = &config.sftp.host {
                literals.push((host.clone(), "{host}"));
            }
            if let Some(user) = &config.sftp.username {
                literals.push((user.clone(), "{user}"));
            }
            if config.sftp.remote_root.trim_matches('/').len() > 1 {
                literals.push((config.sftp.remote_root.clone(), "{remote_root}"));
            }
            for source in &config.source {
                for (value, token) in [
                    (source.directory.as_ref().map(|d| path(d)), "{source_dir}"),
                    (source.endpoint.clone(), "{host}"),
                    (source.bucket.clone(), "{bucket}"),
                    (source.prefix.clone(), "{prefix}"),
                    (source.remote_path.clone(), "{remote_path}"),
                ] {
                    if let Some(value) = value {
                        literals.push((value, token));
                    }
                }
            }
        }
        for (value, token) in [
            (&context.home, "{home}"),
            (&context.user, "{user}"),
            (&context.machine, "{machine}"),
        ] {
            if let Some(value) = value {
                literals.push((value.clone(), token));
            }
        }
        literals.retain(|(v, _)| v.trim().len() >= 2);
        Self { literals }
    }

    /// Literals and digit runs (configuration values, problems).
    fn masker(&self) -> Masker {
        self.literals
            .iter()
            .fold(Masker::new(), |m, (value, token)| m.literal(value, token))
    }

    /// Whether `text` (JSON) still holds an identifier or a Secret value.
    fn leaks(&self, text: &str, redactor: &Redactor) -> bool {
        // Tokens may spell a short identifier (`{user}` for "user").
        let tokens = Regex::new(r"\{[a-z_]+\}").expect("valid");
        let text = tokens.replace_all(text, "").to_lowercase();
        redactor.leaks(&text)
            || self.literals.iter().any(|(value, _)| {
                let value = value.to_lowercase();
                let escaped = serde_json::to_string(&value).unwrap_or_default();
                value.len() >= 3
                    && (text.contains(&value) || text.contains(escaped.trim_matches('"')))
            })
    }
}

fn about() -> Value {
    json!({
        "version": crate::TOOL_VERSION,
        "build": if cfg!(debug_assertions) { "debug" } else { "release" },
        "os": std::env::consts::OS,
        "family": std::env::consts::FAMILY,
        "arch": std::env::consts::ARCH,
    })
}

/// Setting names whose values are replaced whole.
fn token_for(key: &str) -> Option<&'static str> {
    Some(match key {
        "host" | "endpoint" => "{host}",
        "username" => "{user}",
        "bucket" => "{bucket}",
        "host_key_fingerprint" => "{fingerprint}",
        "remote_root" | "remote_path" | "prefix" => "{remote_path}",
        k if k.ends_with("path") || k.ends_with("directory") => "{path}",
        _ => return None,
    })
}

fn config_part(config: &Config, masker: &Masker) -> Result<Value, String> {
    let mut value = serde_json::to_value(config).map_err(|e| e.to_string())?;
    mask_value(&mut value, None, masker);
    Ok(value)
}

fn mask_value(value: &mut Value, key: Option<&str>, masker: &Masker) {
    match value {
        Value::String(text) => {
            *text = match key.and_then(token_for) {
                Some(token) => token.to_owned(),
                None => masker.mask(text),
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| mask_value(v, key, masker)),
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                mask_value(v, Some(k), masker);
            }
        }
        _ => {}
    }
}

fn validation_part(inputs: &ConfigInputs, loaded: &LoadedConfig, masker: &Masker) -> Value {
    let profile_problems = loaded
        .config()
        .map(|c| sftpuploader_core::profile::check_sources(c, &ProfileStore::for_inputs(inputs)))
        .unwrap_or_default();
    let problems: Vec<String> = loaded
        .problems()
        .iter()
        .chain(&profile_problems)
        .map(|p| masker.mask(&p.to_string()))
        .collect();
    json!(problems)
}

fn data_dir_part(dir: &Path) -> Value {
    json!({
        "path": "{data_dir}",
        "exists": dir.exists(),
        "isDirectory": dir.is_dir(),
        "stateDatabase": dir.join(DATABASE_FILE).is_file(),
        "lockFile": dir.join(LOCK_FILE).is_file(),
        "readOnly": std::fs::metadata(dir).map(|m| m.permissions().readonly()).ok(),
    })
}

fn runs_part(data_dir: &Path, context: &DiagnosticsContext) -> Result<Value, String> {
    // Never create a database just to look at it.
    if !data_dir.join(DATABASE_FILE).is_file() {
        return Ok(json!([]));
    }
    let runs = StateStore::open_in(data_dir)
        .and_then(|s| s.list_runs())
        .map_err(|_| "the Run History cannot be read".to_owned())?;
    let same = |value: &str, mine: &Option<String>, token: &'static str, other: &'static str| {
        if mine.as_deref() == Some(value) {
            token
        } else {
            other
        }
    };
    let rfc = |t: OffsetDateTime| {
        t.format(&time::format_description::well_known::Rfc3339)
            .ok()
    };
    Ok(Value::Array(
        runs.into_iter()
            .take(RUNS)
            .map(|run| {
                json!({
                    "runId": run.run_id.to_string(),
                    "mode": run.mode,
                    "retryOf": run.retry_of.map(|r| r.to_string()),
                    "status": run.status.to_string(),
                    "exitCode": run.exit_code,
                    "startedAt": rfc(run.started_at),
                    "finishedAt": run.finished_at.and_then(rfc),
                    "totals": run.totals,
                    "startedBy": same(&run.started_by, &context.user, "{user}", "{other_user}"),
                    "machine": same(&run.machine, &context.machine, "{machine}", "{other_machine}"),
                })
            })
            .collect(),
    ))
}

/// The log masker: the identifiers, every Source's Group and Run Unit
/// captures and profile mask patterns, then anything path-like and any
/// file name.
fn log_masker(config: &Config, inputs: &ConfigInputs, base: &Masker) -> Result<Masker, String> {
    let profiles = ProfileStore::for_inputs(inputs);
    let mut masker = base.clone();
    for source in &config.source {
        let (source, masks) = match &source.profile {
            Some(name) => {
                let loaded = profiles.load(name).map_err(|_| {
                    format!("Source {:?}: its profile cannot be loaded", source.name)
                })?;
                (
                    loaded.profile.apply_to(source),
                    loaded.profile.mask_patterns.clone(),
                )
            }
            None => (source.clone(), Vec::new()),
        };
        let source_masker = Masker::for_source(&source, &masks)
            .map_err(|_| format!("Source {:?}: its patterns cannot mask", source.name))?;
        masker = masker.and(source_masker);
    }
    masker
        .pattern(r#"[^\s"'(),;=]*[/\\][^\s"'(),;]*"#, "{path}")
        .and_then(|m| m.pattern(r#"[^\s"'(),;=/\\]+\.[a-z][a-z0-9]{0,9}\b"#, "{file}"))
        .map_err(|e| e.to_string())
}

fn log_tail_part(entries: &[LogEntry], masker: &Masker, redactor: &Redactor) -> Value {
    let file_lines = entries.iter().filter(|e| e.target == TARGET_FILE).count();
    let kept: Vec<&LogEntry> = entries.iter().filter(|e| e.target != TARGET_FILE).collect();
    let start = kept.len().saturating_sub(LOG_TAIL);
    let mut lines = Vec::new();
    for entry in &kept[start..] {
        for (i, line) in entry.lines.iter().enumerate() {
            let masked = masker.mask(&redactor.redact(line));
            lines.push(match (&entry.header, i) {
                (Some(header), 0) => format!("{header}{masked}"),
                _ => masked,
            });
        }
    }
    json!({ "lines": lines, "fileLinesOmitted": file_lines })
}

/// One log entry: the kept header (`<timestamp> <LEVEL> <target>: `), the
/// message line and any continuation lines (backtraces).
struct LogEntry {
    header: Option<String>,
    target: String,
    lines: Vec<String>,
}

/// Every entry of the log files in `dir`, oldest first.
fn read_log(dir: Option<&Path>) -> Vec<LogEntry> {
    let Some(dir) = dir else { return Vec::new() };
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = read
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .and_then(log_file_date)
                .is_some()
        })
        .collect();
    files.sort();
    let text_line =
        Regex::new(r"^(\S+ (?:ERROR|WARN |INFO |DEBUG|TRACE) (\S+): )(.*)$").expect("valid");
    let mut entries: Vec<LogEntry> = Vec::new();
    for file in files {
        for line in tail_of(&file).lines() {
            if let Some(entry) = json_entry(line) {
                entries.push(entry);
            } else if let Some(c) = text_line.captures(line) {
                entries.push(LogEntry {
                    header: Some(c[1].to_owned()),
                    target: c[2].to_owned(),
                    lines: vec![c[3].to_owned()],
                });
            } else if let Some(last) = entries.last_mut() {
                last.lines.push(line.to_owned());
            }
        }
    }
    entries
}

fn json_entry(line: &str) -> Option<LogEntry> {
    let value: Value = serde_json::from_str(line).ok()?;
    let field = |name: &str| value.get(name)?.as_str().map(str::to_owned);
    let target = field("target")?;
    let mut message = field("message").unwrap_or_default();
    if let Some(Value::Object(fields)) = value.get("fields") {
        for (k, v) in fields {
            match v {
                Value::String(s) => message.push_str(&format!(" {k}={s}")),
                other => message.push_str(&format!(" {k}={other}")),
            }
        }
    }
    let mut lines = message.lines().map(str::to_owned);
    let first = lines.next().unwrap_or_default();
    Some(LogEntry {
        header: Some(format!(
            "{} {:<5} {target}: ",
            field("timestamp").unwrap_or_default(),
            field("level").unwrap_or_default()
        )),
        target,
        lines: std::iter::once(first).chain(lines).collect(),
    })
}

/// The last [`LOG_READ_LIMIT`] bytes of `path`, from a line start.
fn tail_of(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(LOG_READ_LIMIT);
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(start)).is_err() || file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if start > 0 {
        text.split_once('\n')
            .map(|(_, rest)| rest.to_owned())
            .unwrap_or_default()
    } else {
        text
    }
}
