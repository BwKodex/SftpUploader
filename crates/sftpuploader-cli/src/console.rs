//! The headless console: log lines on stderr and, in an interactive
//! terminal, a one-line live status that never stays in front of a log line
//! (docs/spec/parity-and-cli.md, "Output").

use std::io::Write;

use sftpuploader_core::config::LogLevel;
use sftpuploader_engine::logging::LogRecord;

/// Clears the current terminal line and returns the cursor to its start.
const CLEAR_LINE: &str = "\r\x1b[2K";

/// Whether stderr gets the live status line: stderr is a terminal (not
/// redirected), `TERM` is set and not `dumb`, and `CI` is unset.
pub fn status_line_wanted(stderr_is_terminal: bool, env: &dyn Fn(&str) -> Option<String>) -> bool {
    stderr_is_terminal
        && env("TERM").is_some_and(|t| !t.is_empty() && t != "dumb")
        && env("CI").is_none()
}

/// How a pane record reads on stderr: `error: ...`, `warning: ...`, or the
/// bare message at info and below.
pub fn console_line(record: &LogRecord) -> String {
    match record.level {
        LogLevel::Error => format!("error: {}", record.message),
        LogLevel::Warn => format!("warning: {}", record.message),
        _ => record.message.clone(),
    }
}

/// Log lines and the optional live status line on one writer.
pub struct Console<'a> {
    out: &'a mut dyn Write,
    /// The terminal width, when the status line is on.
    width: Option<Box<dyn Fn() -> usize + 'a>>,
    status: Option<String>,
}

impl<'a> Console<'a> {
    /// Log lines only.
    pub fn plain(out: &'a mut dyn Write) -> Self {
        Self {
            out,
            width: None,
            status: None,
        }
    }

    /// Log lines plus a status line cut to `width()` columns.
    pub fn with_status(out: &'a mut dyn Write, width: impl Fn() -> usize + 'a) -> Self {
        Self {
            out,
            width: Some(Box::new(width)),
            status: None,
        }
    }

    pub fn has_status_line(&self) -> bool {
        self.width.is_some()
    }

    /// Writes a log line; a shown status line is cleared first and drawn
    /// again below it.
    pub fn line(&mut self, text: &str) {
        if self.status.is_some() {
            let _ = self.out.write_all(CLEAR_LINE.as_bytes());
        }
        let _ = writeln!(self.out, "{text}");
        if let Some(status) = self.status.clone() {
            self.draw(&status);
        }
        let _ = self.out.flush();
    }

    /// Shows `text` as the status line (ignored without one).
    pub fn status(&mut self, text: &str) {
        let Some(width) = &self.width else { return };
        // One column short of the width, so the terminal never wraps.
        let cut: String = text.chars().take(width().saturating_sub(1)).collect();
        if self.status.as_deref() == Some(cut.as_str()) {
            return;
        }
        self.draw(&cut);
        self.status = Some(cut);
        let _ = self.out.flush();
    }

    /// Removes the status line (before the Run's last output).
    pub fn clear_status(&mut self) {
        if self.status.take().is_some() {
            let _ = self.out.write_all(CLEAR_LINE.as_bytes());
            let _ = self.out.flush();
        }
    }

    fn draw(&mut self, text: &str) {
        let _ = write!(self.out, "{CLEAR_LINE}{text}");
    }
}
