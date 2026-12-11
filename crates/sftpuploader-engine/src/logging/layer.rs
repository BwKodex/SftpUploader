//! The one `tracing` layer: formats each event once (redacted) and hands it
//! to the sinks whose level allows it.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use sftpuploader_core::config::{LogFormat, LogLevel};
use time::{OffsetDateTime, UtcOffset};
use tracing::field::{Field, Visit};
use tracing::subscriber::Interest;
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_log::NormalizeEvent;
use tracing_subscriber::layer::{Context, Layer};

use super::file::DailyFile;
use super::{Redactor, TARGET_PROGRESS};
use crate::clock::Clock;

/// Records a pane keeps before dropping the oldest.
pub(crate) const PANE_CAPACITY: usize = 10_000;

/// One log line for a pane: already redacted, fields appended to the
/// message as `key=value`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LogRecord {
    #[serde(with = "time::serde::rfc3339")]
    #[cfg_attr(feature = "specta", specta(type = String))]
    pub time: OffsetDateTime,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
}

type Listener = Arc<dyn Fn(&LogRecord) + Send + Sync>;

/// The pane sink: a bounded queue the surface drains, or a listener the
/// surface sets to get each record as it is logged (the GUI's push).
#[derive(Clone)]
pub struct LogPane {
    inner: Arc<PaneInner>,
}

struct PaneInner {
    records: Mutex<VecDeque<LogRecord>>,
    capacity: usize,
    listener: Mutex<Option<Listener>>,
}

impl std::fmt::Debug for LogPane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogPane").finish_non_exhaustive()
    }
}

impl LogPane {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(PaneInner {
                records: Mutex::new(VecDeque::new()),
                capacity,
                listener: Mutex::new(None),
            }),
        }
    }

    /// The records logged since the last drain, oldest first.
    pub fn drain(&self) -> Vec<LogRecord> {
        lock(&self.inner.records).drain(..).collect()
    }

    /// Delivers every later record to `listener` instead of the queue
    /// (records already queued stay there). It runs on the logging thread:
    /// keep it short and never log from it.
    pub fn set_listener(&self, listener: impl Fn(&LogRecord) + Send + Sync + 'static) {
        *lock(&self.inner.listener) = Some(Arc::new(listener));
    }

    pub fn clear_listener(&self) {
        *lock(&self.inner.listener) = None;
    }

    fn push(&self, record: LogRecord) {
        let listener = lock(&self.inner.listener).clone();
        if let Some(listener) = listener {
            listener(&record);
            return;
        }
        let mut records = lock(&self.inner.records);
        if records.len() == self.inner.capacity {
            records.pop_front();
        }
        records.push_back(record);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) struct Shared {
    pub(crate) file_level: AtomicU8,
    pub(crate) pane_level: AtomicU8,
    pub(crate) file: Option<Mutex<DailyFile>>,
    pub(crate) pane: Option<LogPane>,
    pub(crate) stderr: bool,
    pub(crate) format: LogFormat,
    pub(crate) redactor: Redactor,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) offset: UtcOffset,
}

impl Shared {
    fn file_allows(&self, level: u8) -> bool {
        (self.file.is_some() || self.stderr) && level <= self.file_level.load(Ordering::Relaxed)
    }

    fn pane_allows(&self, level: u8, target: &str) -> bool {
        self.pane.is_some()
            && level <= self.pane_level.load(Ordering::Relaxed)
            && target != TARGET_PROGRESS
    }
}

pub(crate) struct LogLayer {
    pub(crate) shared: Arc<Shared>,
}

fn level_rank(level: &Level) -> u8 {
    match *level {
        Level::ERROR => 1,
        Level::WARN => 2,
        Level::INFO => 3,
        Level::DEBUG => 4,
        Level::TRACE => 5,
    }
}

fn level_of(level: &Level) -> LogLevel {
    match *level {
        Level::ERROR => LogLevel::Error,
        Level::WARN => LogLevel::Warn,
        Level::INFO => LogLevel::Info,
        Level::DEBUG => LogLevel::Debug,
        Level::TRACE => LogLevel::Trace,
    }
}

impl<S: Subscriber> Layer<S> for LogLayer {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        // Levels change at runtime: ask on every event.
        Interest::sometimes()
    }

    fn enabled(&self, metadata: &Metadata<'_>, _: Context<'_, S>) -> bool {
        let level = level_rank(metadata.level());
        self.shared.file_allows(level) || self.shared.pane_allows(level, metadata.target())
    }

    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let normalized = event.normalized_metadata();
        let metadata = normalized.as_ref().unwrap_or_else(|| event.metadata());
        let rank_ = level_rank(metadata.level());
        let target = metadata.target();
        let to_file = self.shared.file_allows(rank_);
        let to_pane = self.shared.pane_allows(rank_, target);
        if !to_file && !to_pane {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        let redactor = &self.shared.redactor;
        let message = redactor.redact(&fields.message);
        let extra: Vec<(&str, serde_json::Value)> = fields
            .extra
            .iter()
            .map(|(name, value)| {
                let value = match value {
                    serde_json::Value::String(s) => serde_json::Value::String(redactor.redact(s)),
                    other => other.clone(),
                };
                (*name, value)
            })
            .collect();
        let mut text_fields = String::new();
        for (name, value) in &extra {
            match value {
                serde_json::Value::String(s) => {
                    let _ = write!(text_fields, " {name}={s}");
                }
                other => {
                    let _ = write!(text_fields, " {name}={other}");
                }
            }
        }
        let time = self.shared.clock.now().to_offset(self.shared.offset);
        if to_file {
            let line = match self.shared.format {
                LogFormat::Text => format!(
                    "{} {:<5} {target}: {message}{text_fields}\n",
                    timestamp(time),
                    metadata.level().as_str()
                ),
                LogFormat::Json => {
                    let mut object = serde_json::Map::new();
                    object.insert("timestamp".into(), timestamp(time).into());
                    object.insert("level".into(), metadata.level().as_str().into());
                    object.insert("target".into(), target.into());
                    object.insert("message".into(), message.clone().into());
                    if !extra.is_empty() {
                        let fields: serde_json::Map<String, serde_json::Value> = extra
                            .iter()
                            .map(|(n, v)| ((*n).to_owned(), v.clone()))
                            .collect();
                        object.insert("fields".into(), fields.into());
                    }
                    format!("{}\n", serde_json::Value::Object(object))
                }
            };
            if let Some(file) = &self.shared.file {
                let _ = lock(file).write(time.date(), line.as_bytes());
            }
            if self.shared.stderr {
                let _ = std::io::stderr().write_all(line.as_bytes());
            }
        }
        if to_pane && let Some(pane) = &self.shared.pane {
            pane.push(LogRecord {
                time,
                level: level_of(metadata.level()),
                target: target.to_owned(),
                message: format!("{message}{text_fields}"),
            });
        }
    }
}

/// Local RFC 3339 with milliseconds.
fn timestamp(time: OffsetDateTime) -> String {
    let format = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3][offset_hour sign:mandatory]:[offset_minute]"
    );
    time.format(&format).unwrap_or_default()
}

#[derive(Default)]
struct Fields {
    message: String,
    extra: Vec<(&'static str, serde_json::Value)>,
}

impl Fields {
    fn add(&mut self, field: &Field, value: serde_json::Value) {
        let name = field.name();
        if name == "message" {
            self.message = match value {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            };
        } else if !name.starts_with("log.") {
            self.extra.push((name, value));
        }
    }
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.add(field, value.into());
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.add(field, value.into());
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.add(field, value.into());
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.add(field, value.into());
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.add(field, value.into());
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.add(field, format!("{value:?}").into());
    }
}
