//! Logging (docs/spec/delivery.md "Logging and diagnostics").
//!
//! One `tracing` subscriber per surface, built by [`LogSetup`]:
//!
//! - **file**: daily files `sftpuploader.YYYY-MM-DD.log` (local date) in the
//!   per-account log folder, text or JSON lines, files older than
//!   `logging.retain_days` deleted;
//! - **pane**: a queue of [`LogRecord`]s the surface drains (the headless
//!   CLI prints it to stderr, the terminal UI and GUI show it in their log
//!   panes), with its own level;
//! - **stderr**: written directly (GUI with `logging.console = always`).
//!
//! Every message and field passes the [`Redactor`] first: the exact known
//! Secret values become `***`. `progress:` lines (target [`TARGET_PROGRESS`])
//! go to the file only. Levels change at runtime through [`LogHandle`].
//! `SFTPUPLOADER_LOG` takes `tracing` filter directives (unstable).

mod events;
mod file;
mod layer;
mod panic;
mod redact;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use sftpuploader_core::config::{Config, ConsoleMode, LogFormat, LogLevel};
use time::UtcOffset;
use tracing::Dispatch;
use tracing::dispatcher::DefaultGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;

use crate::clock::{Clock, SystemClock};

pub use events::{log_progress, log_run_event, progress_line, status_text};
pub use file::{log_file_date, log_file_name, prune_logs};
pub use layer::{LogPane, LogRecord};
pub use panic::{install_panic_hook, log_panic, panic_masker};
pub use redact::{REDACTED, Redactor, config_secret_names, known_secret_names};

/// Per-file events (outcomes, Archives built). Never in a Diagnostics Bundle.
pub const TARGET_FILE: &str = "sftpuploader::file";
/// Run-level events (start, phases, warnings, the end).
pub const TARGET_RUN: &str = "sftpuploader::run";
/// The 10-second `progress:` lines: file sink only.
pub const TARGET_PROGRESS: &str = "sftpuploader::progress";
/// The negotiated key exchange.
pub const TARGET_KEX: &str = "sftpuploader::kex";
/// A caught panic with its masked backtrace.
pub const TARGET_PANIC: &str = "sftpuploader::panic";
/// The variable taking filter directives.
pub const FILTER_ENV: &str = "SFTPUPLOADER_LOG";

/// Which surface logs: decides the sinks [`LogSetup::from_config`] picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// File plus stderr (through the pane queue, so the CLI can keep its
    /// live status line clear of log lines).
    Headless,
    /// File plus its log pane; never stdout or stderr.
    Tui,
    /// File plus its log pane (`ui.log_level`); stderr only when
    /// `logging.console = always`.
    Gui,
}

/// Why logging could not be set up.
#[derive(Debug)]
pub enum LogError {
    /// The log folder cannot be created.
    Folder { dir: PathBuf, message: String },
    /// `SFTPUPLOADER_LOG` does not parse.
    Directives(String),
    /// A global subscriber is already installed.
    AlreadyInstalled,
}

impl std::fmt::Display for LogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogError::Folder { dir, message } => {
                write!(f, "cannot use the log folder {}: {message}", dir.display())
            }
            LogError::Directives(message) => write!(f, "{FILTER_ENV}: {message}"),
            LogError::AlreadyInstalled => f.write_str("logging is already set up"),
        }
    }
}

impl std::error::Error for LogError {}

/// Builds the logging of one surface; see the module documentation.
pub struct LogSetup {
    surface: Surface,
    level: LogLevel,
    file: Option<(PathBuf, u32)>,
    format: LogFormat,
    pane: Option<LogLevel>,
    stderr: bool,
    redactor: Redactor,
    clock: Arc<dyn Clock>,
    custom_clock: bool,
    offset: Option<UtcOffset>,
    directives: Option<String>,
}

impl LogSetup {
    /// No sinks yet, level info, text lines, no Secret values known.
    pub fn new(surface: Surface) -> Self {
        Self {
            surface,
            level: LogLevel::Info,
            file: None,
            format: LogFormat::Text,
            pane: None,
            stderr: false,
            redactor: Redactor::new(),
            clock: Arc::new(SystemClock),
            custom_clock: false,
            offset: None,
            directives: None,
        }
    }

    /// The sinks of `surface` as the configuration says: the file in
    /// `logging.directory` or the per-account log folder (none when the home
    /// folder is unknown), the pane or console, `SFTPUPLOADER_LOG` from
    /// `env`.
    pub fn from_config(
        surface: Surface,
        config: &Config,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        let logging = &config.logging;
        let dir = logging
            .directory
            .clone()
            .or_else(|| sftpuploader_core::config::paths::default_log_dir(env));
        let pane = match surface {
            Surface::Headless => (logging.console != ConsoleMode::Never).then_some(logging.level),
            Surface::Tui => Some(logging.level),
            Surface::Gui => Some(config.ui.log_level),
        };
        let mut setup = Self::new(surface)
            .level(logging.level)
            .format(logging.format);
        setup.file = dir.map(|d| (d, logging.retain_days));
        setup.pane = pane;
        setup.stderr = surface == Surface::Gui && logging.console == ConsoleMode::Always;
        setup.directives = env(FILTER_ENV).filter(|d| !d.trim().is_empty());
        setup
    }

    /// The level of the file (and stderr) sink.
    pub fn level(mut self, level: LogLevel) -> Self {
        self.level = level;
        self
    }

    /// Daily files in `dir`, keeping `retain_days` days.
    pub fn file(mut self, dir: impl Into<PathBuf>, retain_days: u32) -> Self {
        self.file = Some((dir.into(), retain_days));
        self
    }

    /// No file sink.
    pub fn no_file(mut self) -> Self {
        self.file = None;
        self
    }

    pub fn format(mut self, format: LogFormat) -> Self {
        self.format = format;
        self
    }

    /// A pane queue at `level`.
    pub fn pane(mut self, level: LogLevel) -> Self {
        self.pane = Some(level);
        self
    }

    /// No pane queue.
    pub fn no_pane(mut self) -> Self {
        self.pane = None;
        self
    }

    /// Also write lines to stderr (never for the terminal UI).
    pub fn stderr(mut self, on: bool) -> Self {
        self.stderr = on && self.surface != Surface::Tui;
        self
    }

    pub fn redactor(mut self, redactor: Redactor) -> Self {
        self.redactor = redactor;
        self
    }

    /// The clock of the timestamps and file dates (tests).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self.custom_clock = true;
        self
    }

    /// The offset of timestamps and file dates; default [`local_offset`],
    /// or UTC once a [`LogSetup::clock`] is given.
    pub fn offset(mut self, offset: UtcOffset) -> Self {
        self.offset = Some(offset);
        self
    }

    /// `tracing` filter directives, replacing the file level.
    pub fn directives(mut self, directives: Option<String>) -> Self {
        self.directives = directives;
        self
    }

    pub fn surface(&self) -> Surface {
        self.surface
    }

    /// The log folder, if any.
    pub fn log_dir(&self) -> Option<&Path> {
        self.file.as_ref().map(|(d, _)| d.as_path())
    }

    pub fn build(self) -> Result<Logging, LogError> {
        let file = match &self.file {
            Some((dir, retain_days)) => Some(Mutex::new(
                file::DailyFile::new(dir, *retain_days).map_err(|e| LogError::Folder {
                    dir: dir.clone(),
                    message: e.to_string(),
                })?,
            )),
            None => None,
        };
        let filter = self
            .directives
            .as_deref()
            .map(|d| EnvFilter::try_new(d).map_err(|e| LogError::Directives(e.to_string())))
            .transpose()?;
        // Directives decide what reaches the sinks; the file then takes all.
        let file_level = if filter.is_some() {
            LogLevel::Trace
        } else {
            self.level
        };
        // A test clock without an offset keeps UTC timestamps.
        let offset = self.offset.unwrap_or_else(|| {
            if self.custom_clock {
                UtcOffset::UTC
            } else {
                local_offset()
            }
        });
        let shared = Arc::new(layer::Shared {
            file_level: AtomicU8::new(rank(file_level)),
            pane_level: AtomicU8::new(self.pane.map_or(0, rank)),
            file,
            pane: self.pane.map(|_| LogPane::new(layer::PANE_CAPACITY)),
            stderr: self.stderr,
            format: self.format,
            redactor: self.redactor.clone(),
            clock: self.clock.clone(),
            offset,
        });
        let subscriber = tracing_subscriber::registry()
            .with(filter)
            .with(layer::LogLayer {
                shared: shared.clone(),
            });
        Ok(Logging {
            dispatch: Dispatch::new(subscriber),
            handle: LogHandle {
                shared,
                log_dir: self.file.map(|(d, _)| d),
            },
        })
    }
}

/// A built subscriber and its [`LogHandle`].
pub struct Logging {
    dispatch: Dispatch,
    handle: LogHandle,
}

impl Logging {
    pub fn dispatch(&self) -> &Dispatch {
        &self.dispatch
    }

    pub fn handle(&self) -> LogHandle {
        self.handle.clone()
    }

    /// The subscriber of this thread until the guard drops (tests, and
    /// library calls that may run more than once in a process).
    pub fn set_default(&self) -> DefaultGuard {
        tracing::dispatcher::set_default(&self.dispatch)
    }

    /// The subscriber of the whole process (binaries; once). Also routes
    /// `log` records (russh) into it.
    pub fn install_global(&self) -> Result<LogHandle, LogError> {
        tracing::dispatcher::set_global_default(self.dispatch.clone())
            .map_err(|_| LogError::AlreadyInstalled)?;
        let _ = tracing_log::LogTracer::init();
        Ok(self.handle.clone())
    }
}

/// Controls a running logging setup: levels, the pane, the redactor.
#[derive(Clone)]
pub struct LogHandle {
    shared: Arc<layer::Shared>,
    log_dir: Option<PathBuf>,
}

impl std::fmt::Debug for LogHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogHandle")
            .field("level", &self.level())
            .field("log_dir", &self.log_dir)
            .finish_non_exhaustive()
    }
}

impl LogHandle {
    /// The level of the file (and stderr) sink.
    pub fn level(&self) -> LogLevel {
        unrank(self.shared.file_level.load(Ordering::Relaxed))
    }

    pub fn set_level(&self, level: LogLevel) {
        self.shared.file_level.store(rank(level), Ordering::Relaxed);
    }

    /// The pane's level; None without a pane.
    pub fn pane_level(&self) -> Option<LogLevel> {
        self.shared
            .pane
            .as_ref()
            .map(|_| unrank(self.shared.pane_level.load(Ordering::Relaxed)))
    }

    pub fn set_pane_level(&self, level: LogLevel) {
        if self.shared.pane.is_some() {
            self.shared.pane_level.store(rank(level), Ordering::Relaxed);
        }
    }

    pub fn pane(&self) -> Option<LogPane> {
        self.shared.pane.clone()
    }

    /// The log folder ("Open log folder", the Diagnostics Bundle).
    pub fn log_dir(&self) -> Option<&Path> {
        self.log_dir.as_deref()
    }

    /// Update its values when Secrets change (`Redactor::set_values`).
    pub fn redactor(&self) -> &Redactor {
        &self.shared.redactor
    }
}

/// 1 (error) to 5 (trace); 0 is off.
fn rank(level: LogLevel) -> u8 {
    match level {
        LogLevel::Error => 1,
        LogLevel::Warn => 2,
        LogLevel::Info => 3,
        LogLevel::Debug => 4,
        LogLevel::Trace => 5,
    }
}

fn unrank(rank: u8) -> LogLevel {
    match rank {
        0 | 1 => LogLevel::Error,
        2 => LogLevel::Warn,
        3 => LogLevel::Info,
        4 => LogLevel::Debug,
        _ => LogLevel::Trace,
    }
}

static LOCAL_OFFSET: OnceLock<UtcOffset> = OnceLock::new();

/// Reads the local UTC offset once. Call it first thing in `main`: the
/// `time` crate refuses to read it once other threads run (it then stays
/// UTC).
pub fn capture_local_offset() -> UtcOffset {
    *LOCAL_OFFSET.get_or_init(|| UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC))
}

/// The offset [`capture_local_offset`] read (or reads now).
pub fn local_offset() -> UtcOffset {
    capture_local_offset()
}
