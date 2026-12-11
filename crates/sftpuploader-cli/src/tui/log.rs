//! The terminal UI's log: what the log pane shows. The terminal UI never
//! writes to stdout or stderr; the log file comes with the logging ticket.

use sftpuploader_engine::{FileOutcome, Phase, RunEvent, RunMode};

/// The most lines kept; older ones are dropped.
pub const MAX_LINES: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub level: Level,
    pub text: String,
}

/// An append-only list of lines, capped at [`MAX_LINES`].
#[derive(Debug, Default)]
pub struct Log {
    lines: Vec<LogLine>,
    /// Lines dropped from the front so far (keeps scroll positions stable).
    dropped: usize,
}

impl Log {
    pub fn push(&mut self, level: Level, text: impl Into<String>) {
        self.lines.push(LogLine {
            level,
            text: text.into(),
        });
        if self.lines.len() > MAX_LINES {
            let excess = self.lines.len() - MAX_LINES;
            self.lines.drain(..excess);
            self.dropped += excess;
        }
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.push(Level::Info, text);
    }

    pub fn warn(&mut self, text: impl Into<String>) {
        self.push(Level::Warning, text);
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.push(Level::Error, text);
    }

    pub fn lines(&self) -> &[LogLine] {
        &self.lines
    }

    /// Appends the log line of a Run event, if it has one.
    pub fn record(&mut self, event: &RunEvent) {
        if let Some((level, text)) = describe(event) {
            self.push(level, text);
        }
    }
}

fn mode_name(mode: &RunMode) -> &'static str {
    match mode {
        RunMode::Upload => "Upload",
        RunMode::DryRun => "Dry Run",
        RunMode::Scan => "Scan",
        RunMode::Retry { .. } => "Retry",
    }
}

/// The log line of a Run event. Per-file progress stays in the file table;
/// only failures reach the log.
fn describe(event: &RunEvent) -> Option<(Level, String)> {
    Some(match event {
        RunEvent::Started { mode, .. } => (Level::Info, format!("{} started", mode_name(mode))),
        RunEvent::Phase {
            source: Some(source),
            phase,
        } => (Level::Info, format!("{source}: {phase:?}").to_lowercase()),
        // `Finished` has its own line with the totals.
        RunEvent::Phase {
            source: None,
            phase: Phase::Finished,
        } => return None,
        RunEvent::Phase {
            source: None,
            phase,
        } => (Level::Info, format!("{phase:?}").to_lowercase()),
        RunEvent::Scanned {
            source,
            files,
            bytes,
        } => (
            Level::Info,
            format!("{source}: scanned {files} files, {}", human_bytes(*bytes)),
        ),
        RunEvent::FileOutcome {
            source,
            path,
            outcome: FileOutcome::Failed,
            reason,
            ..
        } => (
            Level::Error,
            format!(
                "failed: {source}/{path}: {}",
                reason.as_deref().unwrap_or("")
            ),
        ),
        RunEvent::ToolFile {
            source,
            name,
            outcome: FileOutcome::Failed,
            reason,
        } => (
            Level::Error,
            format!(
                "failed: {source}/{name}: {}",
                reason.as_deref().unwrap_or("")
            ),
        ),
        RunEvent::ArchiveBuilt {
            source,
            path,
            members,
            bytes,
        } => (
            Level::Info,
            format!(
                "{source}: built {path} ({members} files, {})",
                human_bytes(*bytes)
            ),
        ),
        RunEvent::KexNegotiated {
            algorithm,
            post_quantum,
        } => (
            Level::Info,
            format!(
                "key exchange: {algorithm} ({})",
                if *post_quantum {
                    "post-quantum hybrid"
                } else {
                    "classical"
                }
            ),
        ),
        RunEvent::Warning {
            source: Some(source),
            message,
        } => (Level::Warning, format!("{source}: {message}")),
        RunEvent::Warning {
            source: None,
            message,
        } => (Level::Warning, message.clone()),
        RunEvent::Finished { result } => (
            if result.exit_code.code() == 0 {
                Level::Info
            } else {
                Level::Warning
            },
            format!(
                "finished: succeeded={} skipped={} failed={} exit={}",
                result.totals.succeeded,
                result.totals.skipped,
                result.totals.failed,
                result.exit_code.code()
            ),
        ),
        _ => return None,
    })
}

/// A byte count for people: `512 B`, `1.5 KiB`, `12.0 MiB`.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}
