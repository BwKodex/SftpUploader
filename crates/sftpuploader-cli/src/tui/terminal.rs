//! When the terminal UI may start (docs/spec/ui.md): stdin and stdout are an
//! interactive terminal whose size can be read and is at least 80x24.

use std::fmt;

/// The smallest terminal the terminal UI draws in.
pub const MIN_WIDTH: u16 = 80;
pub const MIN_HEIGHT: u16 = 24;

/// Why the terminal UI will not start. Each one exits 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// stdin or stdout is redirected (a pipe, a file, `/dev/null`).
    NotInteractive {
        stdin: bool,
        stdout: bool,
    },
    /// The terminal size cannot be read.
    SizeUnknown(String),
    TooSmall {
        width: u16,
        height: u16,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NotInteractive { stdin, stdout } => {
                let what = match (stdin, stdout) {
                    (false, false) => "stdin and stdout are",
                    (false, true) => "stdin is",
                    _ => "stdout is",
                };
                write!(
                    f,
                    "the terminal UI needs an interactive terminal, but {what} redirected; \
                     use --headless for unattended Runs"
                )
            }
            Refusal::SizeUnknown(reason) => write!(
                f,
                "the terminal UI cannot read the terminal size ({reason}); \
                 use --headless for unattended Runs"
            ),
            Refusal::TooSmall { width, height } => write!(
                f,
                "the terminal is {width}x{height}; the terminal UI needs at least \
                 {MIN_WIDTH}x{MIN_HEIGHT}"
            ),
        }
    }
}

/// True when a `width` x `height` terminal is big enough to draw in.
pub fn fits(width: u16, height: u16) -> bool {
    width >= MIN_WIDTH && height >= MIN_HEIGHT
}

/// Decides whether the terminal UI may start, from what the process sees.
pub fn check_terminal(
    stdin_is_terminal: bool,
    stdout_is_terminal: bool,
    size: std::io::Result<(u16, u16)>,
) -> Result<(u16, u16), Refusal> {
    if !stdin_is_terminal || !stdout_is_terminal {
        return Err(Refusal::NotInteractive {
            stdin: stdin_is_terminal,
            stdout: stdout_is_terminal,
        });
    }
    let (width, height) = size.map_err(|e| Refusal::SizeUnknown(e.to_string()))?;
    // Some platforms report 0x0 instead of an error when they do not know.
    if width == 0 || height == 0 {
        return Err(Refusal::SizeUnknown("the terminal reports 0x0".into()));
    }
    if !fits(width, height) {
        return Err(Refusal::TooSmall { width, height });
    }
    Ok((width, height))
}
