//! Symbols and colours (docs/spec/ui.md): every outcome has a symbol and a
//! colour, colour is never the only carrier of meaning, `NO_COLOR` turns
//! colour off and a terminal that is not UTF-8 gets ASCII symbols.

use ratatui::style::{Color, Modifier, Style};
use sftpuploader_core::run::FileOutcome;

/// How the terminal UI draws. Build it once from the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// False under `NO_COLOR`: only modifiers (bold, reversed, dim).
    pub color: bool,
    /// False on a terminal that is not UTF-8: ASCII symbols only.
    pub unicode: bool,
}

impl Theme {
    /// Colour and UTF-8 symbols.
    pub const FULL: Theme = Theme {
        color: true,
        unicode: true,
    };

    /// From environment variables: `NO_COLOR` set to anything non-empty
    /// turns colour off (no-color.org); the locale (`LC_ALL`, then
    /// `LC_CTYPE`, then `LANG`, the first one set) decides UTF-8. Windows
    /// consoles the tool supports are UTF-8 capable, so Windows ignores the
    /// locale variables.
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Theme {
        let set = |name: &str| lookup(name).filter(|v| !v.is_empty());
        let color = set("NO_COLOR").is_none();
        let unicode = cfg!(windows)
            || ["LC_ALL", "LC_CTYPE", "LANG"]
                .iter()
                .find_map(|name| set(name))
                .is_some_and(|locale| {
                    let locale = locale.to_ascii_lowercase();
                    locale.contains("utf-8") || locale.contains("utf8")
                });
        Theme { color, unicode }
    }

    /// The process environment.
    pub fn from_process() -> Theme {
        Theme::from_env(|name| std::env::var(name).ok())
    }

    /// The symbol of an outcome: distinct for each outcome in both sets.
    pub fn symbol(&self, outcome: FileOutcome) -> &'static str {
        let (unicode, ascii) = match outcome {
            FileOutcome::Pending => ("…", "."),
            FileOutcome::Hashing => ("≡", "#"),
            FileOutcome::Uploading => ("↑", "^"),
            FileOutcome::Verifying => ("≈", "~"),
            FileOutcome::Succeeded => ("✓", "+"),
            FileOutcome::Failed => ("✗", "x"),
            FileOutcome::Skipped => ("⊘", "-"),
            FileOutcome::Ignored => ("○", "o"),
        };
        if self.unicode { unicode } else { ascii }
    }

    /// The colour of an outcome (none under `NO_COLOR`; failures stay bold).
    pub fn outcome(&self, outcome: FileOutcome) -> Style {
        let color = match outcome {
            FileOutcome::Succeeded => Color::Green,
            FileOutcome::Failed => Color::Red,
            FileOutcome::Skipped | FileOutcome::Ignored => Color::DarkGray,
            FileOutcome::Uploading | FileOutcome::Hashing | FileOutcome::Verifying => Color::Cyan,
            FileOutcome::Pending => Color::Gray,
        };
        let style = self.fg(color);
        if outcome == FileOutcome::Failed {
            style.add_modifier(Modifier::BOLD)
        } else {
            style
        }
    }

    /// A foreground colour, or nothing under `NO_COLOR`.
    pub fn fg(&self, color: Color) -> Style {
        if self.color {
            Style::new().fg(color)
        } else {
            Style::new()
        }
    }

    /// The amber accent of the tool (titles, the active tab).
    pub fn accent(&self) -> Style {
        self.fg(Color::Rgb(0xf5, 0xa0, 0x2a))
            .add_modifier(Modifier::BOLD)
    }

    pub fn warning(&self) -> Style {
        self.fg(Color::Yellow)
    }

    pub fn error(&self) -> Style {
        self.fg(Color::Red).add_modifier(Modifier::BOLD)
    }

    /// Secondary text (key hints, sizes).
    pub fn dim(&self) -> Style {
        if self.color {
            self.fg(Color::DarkGray)
        } else {
            Style::new().add_modifier(Modifier::DIM)
        }
    }

    /// The row under the cursor: reversed, so it shows without colour.
    pub fn selected(&self) -> Style {
        Style::new().add_modifier(Modifier::REVERSED)
    }

    /// Box borders: line drawing, or `+`, `-` and `|` in ASCII.
    pub fn borders(&self) -> ratatui::symbols::border::Set<'static> {
        if self.unicode {
            ratatui::symbols::border::PLAIN
        } else {
            ratatui::symbols::border::Set {
                top_left: "+",
                top_right: "+",
                bottom_left: "+",
                bottom_right: "+",
                vertical_left: "|",
                vertical_right: "|",
                horizontal_top: "-",
                horizontal_bottom: "-",
            }
        }
    }

    /// A bordered block drawn with [`Theme::borders`].
    pub fn block(&self) -> ratatui::widgets::Block<'static> {
        ratatui::widgets::Block::new()
            .borders(ratatui::widgets::Borders::ALL)
            .border_set(self.borders())
    }

    /// The expand marker of a collapsible row.
    pub fn expander(&self, expanded: bool) -> &'static str {
        match (self.unicode, expanded) {
            (true, true) => "▾",
            (true, false) => "▸",
            (false, true) => "v",
            (false, false) => ">",
        }
    }
}
