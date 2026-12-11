//! The pages behind the tab bar. Each page is one module implementing
//! [`Page`]; [`super::app::Tui::new`] builds the list from [`build`], so a
//! page can be replaced (History, Settings, Help are placeholders until
//! their tickets) without touching the shell or the other pages.

mod placeholder;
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

/// One page of the terminal UI.
pub trait Page {
    fn id(&self) -> PageId;

    /// Draws the page into `area` (the screen minus tab bar and key hints).
    fn render(&mut self, frame: &mut Frame, area: Rect, ctx: &Context);

    /// A key press while the page is shown. Returns true when the page used
    /// it; unused keys fall through to the shell (tabs, Ctrl+Q).
    fn handle_key(&mut self, key: KeyEvent, ctx: &mut Context) -> bool;

    /// Every Run event reaches every page, shown or not.
    fn on_run_event(&mut self, _event: &RunEvent, _ctx: &Context) {}

    /// The key hints shown in the bottom line while the page is shown.
    fn key_hints(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// True while the page holds edits that would be lost on quit (Ctrl+Q
    /// then asks first).
    fn has_unsaved_changes(&self) -> bool {
        false
    }
}

/// The pages of the terminal UI, in tab order.
pub fn build(ctx: &Context) -> Vec<Box<dyn Page>> {
    vec![
        Box::new(upload::UploadPage::new(ctx)),
        Box::new(placeholder::Placeholder(PageId::History)),
        Box::new(placeholder::Placeholder(PageId::Settings)),
        Box::new(placeholder::Placeholder(PageId::Help)),
    ]
}
