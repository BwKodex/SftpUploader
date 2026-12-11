//! The Help page: a topic list and the chosen topic's text. Topics replace
//! the GUI's tooltips and embedded docs (docs/spec/ui.md); "Keys" lists
//! every key binding from the pages' own key tables.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use super::{Page, PageId, Tip};
use crate::tui::Context;
use crate::tui::help::{self, Topic};

/// The Help key hints (also the Help part of the "Keys" topic).
pub const KEYS: &[(&str, &str)] = &[("Up/Down", "topic"), ("PgUp/PgDn", "scroll")];

/// Width of the topic list.
const LIST_WIDTH: u16 = 22;

pub struct HelpPage {
    topics: Vec<Topic>,
    current: usize,
    scroll: u16,
    text_height: u16,
}

impl HelpPage {
    /// `keys` are the key tables of the other pages, in tab order.
    pub fn new(keys: &[(PageId, &'static [(&'static str, &'static str)])]) -> HelpPage {
        let mut keys = keys.to_vec();
        keys.push((PageId::Help, KEYS));
        HelpPage {
            topics: help::topics(&keys),
            current: 0,
            scroll: 0,
            text_height: 1,
        }
    }

    fn select(&mut self, by: isize) {
        self.current = self
            .current
            .saturating_add_signed(by)
            .min(self.topics.len() - 1);
        self.scroll = 0;
    }
}

impl Page for HelpPage {
    fn id(&self) -> PageId {
        PageId::Help
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let [list, text] =
            Layout::horizontal([Constraint::Length(LIST_WIDTH), Constraint::Min(10)]).areas(area);
        let block = theme
            .block()
            .border_style(theme.dim())
            .title(Span::styled(" Topics ", theme.accent()));
        let lines: Vec<Line> = self
            .topics
            .iter()
            .enumerate()
            .map(|(n, topic)| {
                if n == self.current {
                    Line::styled(topic.title, theme.selected())
                } else {
                    Line::raw(topic.title)
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(lines).block(block), list);

        let topic = &self.topics[self.current];
        let block = theme
            .block()
            .border_style(theme.accent())
            .title(Span::styled(format!(" {} ", topic.title), theme.accent()));
        let inner = block.inner(text);
        self.text_height = inner.height.max(1);
        // Rows the wrapped text takes (an estimate by width), to stop
        // scrolling past its end.
        let width = usize::from(inner.width.max(1));
        let rows: usize = topic
            .text
            .lines()
            .map(|l| l.chars().count().div_ceil(width).max(1))
            .sum();
        let last = rows.saturating_sub(usize::from(self.text_height));
        self.scroll = self.scroll.min(u16::try_from(last).unwrap_or(u16::MAX));
        let lines: Vec<Line> = topic
            .text
            .lines()
            .map(|line| {
                if line.starts_with('#') {
                    Line::styled(
                        line.trim_start_matches('#').trim().to_owned(),
                        Style::new().add_modifier(Modifier::BOLD),
                    )
                } else {
                    Line::raw(line.to_owned())
                }
            })
            .collect();
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0))
                .block(block),
            text,
        );
    }

    fn handle_key(&mut self, key: KeyEvent, _ctx: &mut Context) -> bool {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        let page = self.text_height.saturating_sub(1).max(1);
        match key.code {
            KeyCode::Up => self.select(-1),
            KeyCode::Down => self.select(1),
            KeyCode::PageDown | KeyCode::Char(' ') => {
                self.scroll = self.scroll.saturating_add(page);
            }
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(page),
            KeyCode::Home => self.scroll = 0,
            _ => return false,
        }
        true
    }

    fn key_hints(&self) -> &'static [(&'static str, &'static str)] {
        KEYS
    }

    fn tip(&self, _ctx: &Context) -> Tip {
        help::tip(help::TIP_HELP)
    }
}
