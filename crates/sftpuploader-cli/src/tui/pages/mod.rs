//! The pages behind the tab bar. Each page is one module; [`Page`] is the
//! closed set of them and dispatches to each page's own methods.
//! [`super::app::Tui::new`] builds the list from [`build`].

pub mod help;
pub mod history;
pub mod settings;
pub mod upload;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use sftpuploader_engine::RunEvent;

use super::Context;

/// The four pages, in tab order (docs/spec/ui.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageId {
    Upload,
    History,
    Settings,
    Help,
}

impl PageId {
    pub const ALL: [PageId; 4] = [
        PageId::Upload,
        PageId::History,
        PageId::Settings,
        PageId::Help,
    ];

    pub fn title(self) -> &'static str {
        match self {
            PageId::Upload => "Upload",
            PageId::History => "History",
            PageId::Settings => "Settings",
            PageId::Help => "Help",
        }
    }

    /// The function key that opens the page: F9 to F12, as in .NET.
    pub fn key(self) -> KeyCode {
        KeyCode::F(match self {
            PageId::Upload => 9,
            PageId::History => 10,
            PageId::Settings => 11,
            PageId::Help => 12,
        })
    }
}

/// One page of the terminal UI. A closed set: the shell dispatches to the
/// page's own methods.
pub enum Page {
    Upload(upload::UploadPage),
    History(history::HistoryPage),
    // Boxed: by far the largest page.
    Settings(Box<settings::SettingsPage>),
    Help(help::HelpPage),
}

impl Page {
    pub fn id(&self) -> PageId {
        match self {
            Page::Upload(_) => PageId::Upload,
            Page::History(_) => PageId::History,
            Page::Settings(_) => PageId::Settings,
            Page::Help(_) => PageId::Help,
        }
    }

    /// Draws the page into `area` (the screen minus tab bar and key hints).
    pub fn render(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        match self {
            Page::Upload(p) => p.render(frame, area, ctx),
            Page::History(p) => p.render(frame, area, ctx),
            Page::Settings(p) => p.render(frame, area, ctx),
            Page::Help(p) => p.render(frame, area, ctx),
        }
    }

    /// A key press while the page is shown. Returns true when the page used
    /// it; unused keys fall through to the shell (tabs, Ctrl+Q).
    pub fn handle_key(&mut self, key: KeyEvent, ctx: &mut Context) -> bool {
        match self {
            Page::Upload(p) => p.handle_key(key, ctx),
            Page::History(p) => p.handle_key(key, ctx),
            Page::Settings(p) => p.handle_key(key, ctx),
            Page::Help(p) => p.handle_key(key, ctx),
        }
    }

    /// Every Run event reaches every page, shown or not.
    pub fn on_run_event(&mut self, event: &RunEvent, ctx: &Context) {
        match self {
            Page::Upload(p) => p.on_run_event(event, ctx),
            Page::History(p) => p.on_run_event(event, ctx),
            Page::Settings(_) | Page::Help(_) => {}
        }
    }

    /// The key hints shown in the bottom line while the page is shown.
    pub fn key_hints(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Page::Upload(p) => p.key_hints(),
            Page::History(p) => p.key_hints(),
            Page::Settings(p) => p.key_hints(),
            Page::Help(p) => p.key_hints(),
        }
    }

    /// What `?` shows for the page or its selected row: the help text a
    /// GUI tooltip would show.
    pub fn tip(&self, ctx: &Context) -> Tip {
        match self {
            Page::Upload(p) => p.tip(ctx),
            Page::History(p) => p.tip(ctx),
            Page::Settings(p) => p.tip(ctx),
            Page::Help(p) => p.tip(ctx),
        }
    }

    /// True while the page edits text (a path field): every key then goes
    /// to the page, `?` and the page keys included.
    pub fn captures_keys(&self) -> bool {
        match self {
            Page::Upload(p) => p.captures_keys(),
            Page::Settings(p) => p.captures_keys(),
            Page::History(_) | Page::Help(_) => false,
        }
    }

    /// True while the page holds edits that would be lost on quit (Ctrl+Q
    /// then asks first).
    pub fn has_unsaved_changes(&self) -> bool {
        match self {
            Page::Settings(p) => p.has_unsaved_changes(),
            Page::Upload(_) | Page::History(_) | Page::Help(_) => false,
        }
    }
}

/// A `?` help text, shown over the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tip {
    pub title: String,
    pub text: String,
}

/// The pages of the terminal UI, in tab order. Help is built last, from the
/// other pages' key tables.
pub fn build(ctx: &Context) -> Vec<Page> {
    let mut pages = vec![
        Page::Upload(upload::UploadPage::new(ctx)),
        Page::History(history::HistoryPage::new()),
        Page::Settings(Box::new(settings::SettingsPage::new(ctx))),
    ];
    let keys: Vec<_> = pages.iter().map(|p| (p.id(), p.key_hints())).collect();
    pages.push(Page::Help(help::HelpPage::new(&keys)));
    pages
}
