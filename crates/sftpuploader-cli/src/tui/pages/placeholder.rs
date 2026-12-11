//! A page that is not built yet: its tab exists so the tab bar and keys are
//! complete. Replaced by the Settings page.

use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::widgets::Paragraph;

use super::{Page, PageId, Tip};
use crate::tui::Context;
use crate::tui::help;

pub struct Placeholder(pub PageId);

impl Page for Placeholder {
    fn id(&self) -> PageId {
        self.0
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let text = format!("The {} page is not available yet.", self.0.title());
        let block = ctx
            .theme
            .block()
            .title(format!(" {} ", self.0.title()))
            .title_style(ctx.theme.accent());
        frame.render_widget(Paragraph::new(text).block(block), area);
    }

    fn handle_key(&mut self, _key: KeyEvent, _ctx: &mut Context) -> bool {
        false
    }

    fn tip(&self, _ctx: &Context) -> Tip {
        help::tip(help::TIP_SETTINGS)
    }
}
