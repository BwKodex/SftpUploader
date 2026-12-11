//! A one-line path field with Tab completion: the terminal UI's stand-in
//! for a native file picker (docs/spec/ui.md). Pages that show one report
//! [`super::pages::Page::captures_keys`] while it is open.

use std::path::{MAIN_SEPARATOR, Path};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// What a key did to the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputOutcome {
    /// Still editing.
    Editing,
    /// Enter: the text.
    Submitted(String),
    /// Esc.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathInput {
    text: Vec<char>,
    /// Insert position, in chars.
    cursor: usize,
}

impl PathInput {
    pub fn new(initial: &str) -> PathInput {
        let text: Vec<char> = initial.chars().collect();
        PathInput {
            cursor: text.len(),
            text,
        }
    }

    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    /// Editing keys: characters, Backspace, Delete, Left, Right, Home, End,
    /// Ctrl+U (clear), Tab (complete), Enter, Esc.
    pub fn handle_key(&mut self, key: KeyEvent) -> InputOutcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => return InputOutcome::Submitted(self.text()),
            KeyCode::Esc => return InputOutcome::Cancelled,
            KeyCode::Char('u' | 'U') if ctrl => {
                self.text.clear();
                self.cursor = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                self.text.insert(self.cursor, c);
                self.cursor += 1;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.text.remove(self.cursor);
            }
            KeyCode::Delete if self.cursor < self.text.len() => {
                self.text.remove(self.cursor);
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.text.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Tab => self.complete(),
            _ => {}
        }
        InputOutcome::Editing
    }

    /// Completes the last path segment from the folder's entries: the one
    /// match (a folder gets a separator), or the longest common prefix.
    fn complete(&mut self) {
        let text = self.text();
        // Separators are ASCII: one byte.
        let split = text.rfind(std::path::is_separator).map_or(0, |i| i + 1);
        let (dir, prefix) = text.split_at(split);
        let folder = if dir.is_empty() {
            Path::new(".")
        } else {
            Path::new(dir)
        };
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let mut matches: Vec<(String, bool)> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                name.starts_with(prefix).then_some((name, is_dir))
            })
            .collect();
        matches.sort();
        let completed = match matches.as_slice() {
            [] => return,
            [(name, true)] => format!("{name}{MAIN_SEPARATOR}"),
            [(name, false)] => name.clone(),
            [(first, _), rest @ ..] => rest.iter().fold(first.clone(), |common, (name, _)| {
                common
                    .chars()
                    .zip(name.chars())
                    .take_while(|(a, b)| a == b)
                    .map(|(a, _)| a)
                    .collect()
            }),
        };
        *self = PathInput::new(&format!("{dir}{completed}"));
    }

    /// The field as a line `width` columns wide: the text with the cursor
    /// shown in `cursor_style`, scrolled so the cursor stays visible.
    pub fn line(&self, width: usize, cursor_style: Style) -> Line<'static> {
        let start = self.cursor.saturating_sub(width.saturating_sub(1));
        let before: String = self.text[start..self.cursor].iter().collect();
        let at: String = self
            .text
            .get(self.cursor)
            .map_or_else(|| " ".to_owned(), char::to_string);
        let after: String = self
            .text
            .get(self.cursor + 1..)
            .map_or_else(String::new, |rest| rest.iter().collect());
        Line::from(vec![
            Span::raw(before),
            Span::styled(at, cursor_style),
            Span::raw(after),
        ])
    }
}
