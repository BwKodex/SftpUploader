//! The terminal UI shell: tab bar, the shown page, key hints, the quit
//! question and the too-small overlay. It draws into any ratatui backend and
//! takes terminal events as values, so tests drive it with a `TestBackend`.

use ratatui::Frame;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use sftpuploader_core::config::ConfigInputs;
use sftpuploader_engine::secrets::LayeredSecrets;
use sftpuploader_engine::{EngineDeps, RunEvent};

use super::Context;
use super::log::Log;
use super::pages::{self, Page, PageId, Tip};
use super::runner::Runner;
use super::terminal::{MIN_HEIGHT, MIN_WIDTH, fits};
use super::theme::Theme;

/// Everything the terminal UI needs to start.
pub struct TuiSetup {
    /// Where the configuration comes from (`--config`, `--data-dir`, ...).
    pub inputs: ConfigInputs,
    pub deps: EngineDeps,
    /// The Secrets the Settings page lists, sets and clears.
    pub secrets: LayeredSecrets,
    /// The log redactor to refresh after a Secret is set.
    pub redactor: Option<sftpuploader_engine::logging::Redactor>,
    /// The runtime Runs execute on. The terminal UI itself stays on its
    /// own (non-async) thread.
    pub runtime: tokio::runtime::Handle,
    pub theme: Theme,
    /// `--tui` opens Upload, `--configure` Settings.
    pub start_page: PageId,
    /// The terminal size at start.
    pub size: (u16, u16),
}

/// What Ctrl+Q is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quit {
    No,
    /// Asking whether to quit; the reason is shown.
    Asking(QuitReason),
    /// Quitting once the cancelled Run has ended.
    AfterRun,
    Now,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuitReason {
    RunActive,
    UnsavedSettings,
}

/// The terminal UI. Feed it events with [`Tui::handle_event`], call
/// [`Tui::tick`] often (it reads Run events) and draw with [`Tui::render`].
pub struct Tui {
    ctx: Context,
    pages: Vec<Box<dyn Page>>,
    current: PageId,
    size: (u16, u16),
    quit: Quit,
    /// The `?` help text being shown; any key closes it.
    tip: Option<Tip>,
}

impl Tui {
    pub fn new(setup: TuiSetup) -> Tui {
        let mut log = Log::default();
        let runner = Runner::new(setup.runtime, setup.deps, setup.inputs, &mut log);
        let ctx = Context {
            theme: setup.theme,
            runner,
            log,
            secrets: setup.secrets,
            redactor: setup.redactor,
        };
        let pages = pages::build(&ctx);
        Tui {
            ctx,
            pages,
            current: setup.start_page,
            size: setup.size,
            quit: Quit::No,
            tip: None,
        }
    }

    pub fn context(&self) -> &Context {
        &self.ctx
    }

    pub fn current_page(&self) -> PageId {
        self.current
    }

    /// The `?` help text on screen, if any.
    pub fn tip(&self) -> Option<&Tip> {
        self.tip.as_ref()
    }

    fn page(&self) -> Option<&dyn Page> {
        self.pages
            .iter()
            .find(|p| p.id() == self.current)
            .map(|p| &**p)
    }

    /// True once the terminal UI should close.
    pub fn should_quit(&self) -> bool {
        self.quit == Quit::Now
    }

    /// True while the terminal is under 80x24: the overlay is shown and
    /// input is paused.
    pub fn too_small(&self) -> bool {
        !fits(self.size.0, self.size.1)
    }

    /// A terminal event: a key press or a resize. Key releases and repeats
    /// are ignored (Windows reports them).
    pub fn handle_event(&mut self, event: &Event) {
        match event {
            Event::Resize(width, height) => self.size = (*width, *height),
            Event::Key(key) if key.kind != KeyEventKind::Release => self.handle_key(*key),
            _ => {}
        }
    }

    /// Convenience for a key press.
    pub fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.handle_event(&Event::Key(KeyEvent::new(code, modifiers)));
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if self.too_small() {
            return;
        }
        if self.ctx.runner.host_key_question().is_some() {
            match key.code {
                KeyCode::Char('y' | 'Y') => {
                    self.ctx.runner.answer_host_key(true, &mut self.ctx.log)
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                    self.ctx.runner.answer_host_key(false, &mut self.ctx.log);
                }
                _ if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('q' | 'Q')) =>
                {
                    self.request_quit();
                }
                _ => {}
            }
            return;
        }
        if let Quit::Asking(_) = self.quit {
            match key.code {
                KeyCode::Char('y' | 'Y') => self.confirm_quit(),
                KeyCode::Char('n' | 'N') | KeyCode::Esc => self.quit = Quit::No,
                _ => {}
            }
            return;
        }
        if self.tip.take().is_some() {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('q' | 'Q'))
        {
            self.request_quit();
            return;
        }
        let editing = self.page().is_some_and(|p| p.captures_keys());
        if !editing {
            if key.code == KeyCode::Char('?') {
                self.tip = self.page().map(|p| p.tip(&self.ctx));
                return;
            }
            if let Some(page) = PageId::ALL.into_iter().find(|p| p.key() == key.code) {
                self.current = page;
                return;
            }
        }
        let current = self.current;
        if let Some(page) = self.pages.iter_mut().find(|p| p.id() == current) {
            page.handle_key(key, &mut self.ctx);
        }
    }

    fn request_quit(&mut self) {
        self.quit = if self.ctx.runner.is_running() {
            Quit::Asking(QuitReason::RunActive)
        } else if self.pages.iter().any(|p| p.has_unsaved_changes()) {
            Quit::Asking(QuitReason::UnsavedSettings)
        } else {
            Quit::Now
        };
    }

    fn confirm_quit(&mut self) {
        self.quit = if self.ctx.runner.cancel() {
            self.ctx.log.info("cancelling the Run before quitting");
            Quit::AfterRun
        } else {
            Quit::Now
        };
    }

    /// Reads what the active Run reported and hands it to every page.
    pub fn tick(&mut self) {
        let was_running = self.ctx.runner.is_running();
        let events = self.ctx.runner.drain();
        for event in &events {
            // The file log (installed by the binary); the pane is `ctx.log`.
            sftpuploader_engine::logging::log_run_event(event);
            self.ctx.log.record(event);
            for page in &mut self.pages {
                page.on_run_event(event, &self.ctx);
            }
        }
        let ended = was_running && !self.ctx.runner.is_running();
        if ended
            && !events
                .iter()
                .any(|e| matches!(e, RunEvent::Finished { .. }))
        {
            let code = self
                .ctx
                .runner
                .last_run()
                .map_or(70, |last| last.result.exit_code.code());
            self.ctx
                .log
                .error(format!("the Run ended unexpectedly (exit {code})"));
        }
        if self.quit == Quit::AfterRun && !self.ctx.runner.is_running() {
            self.quit = Quit::Now;
        }
    }

    pub fn render(&mut self, frame: &mut Frame) {
        let area = frame.area();
        self.size = (area.width, area.height);
        if self.too_small() {
            self.render_too_small(frame, area);
            return;
        }
        let [tabs, body, hints] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(area);
        self.render_tabs(frame, tabs);
        let current = self.current;
        if let Some(page) = self.pages.iter_mut().find(|p| p.id() == current) {
            page.render(frame, body, &self.ctx);
        }
        self.render_hints(frame, hints);
        if let Some(tip) = &self.tip {
            self.render_tip(frame, body, tip);
        }
        if let Some(question) = self.ctx.runner.host_key_question() {
            self.render_host_key(frame, area, &question);
        }
        if let Quit::Asking(reason) = self.quit {
            self.render_question(frame, area, reason);
        }
    }

    /// The first-connection host-key prompt (any page; a Run waits on it).
    fn render_host_key(
        &self,
        frame: &mut Frame,
        area: Rect,
        question: &sftpuploader_engine::host_key::HostKeyQuestion,
    ) {
        let theme = &self.ctx.theme;
        let text = vec![
            Line::raw(format!(
                "{}:{} presents a host key no pin covers.",
                question.host, question.port
            )),
            Line::raw(""),
            Line::raw(question.sha256.clone()),
            Line::styled(question.md5.clone(), theme.dim()),
            Line::raw(""),
            Line::raw("Compare it with the server's fingerprint. Trust it and"),
            Line::raw("save it for your account? (y trust / n reject)"),
        ];
        let height = u16::try_from(text.len() + 2).unwrap_or(u16::MAX);
        let box_area = centered(area, area.width.saturating_sub(4).min(72), height);
        let block = theme
            .block()
            .title(" Unknown host key ")
            .title_style(theme.warning())
            .border_style(theme.warning());
        frame.render_widget(Clear, box_area);
        frame.render_widget(
            Paragraph::new(text).wrap(Wrap { trim: false }).block(block),
            box_area,
        );
    }

    fn render_tip(&self, frame: &mut Frame, area: Rect, tip: &Tip) {
        let theme = &self.ctx.theme;
        let width = area.width.saturating_sub(8).min(70);
        let inner_width = usize::from(width.saturating_sub(2).max(1));
        // Wrapped rows (an estimate by width) plus the closing hint.
        let rows = tip.text.chars().count().div_ceil(inner_width) + 2;
        let height = u16::try_from(rows + 2).unwrap_or(u16::MAX).min(area.height);
        let box_area = centered(area, width, height);
        let block = theme
            .block()
            .title(format!(" {} ", tip.title))
            .title_style(theme.accent())
            .border_style(theme.accent());
        let text = vec![
            Line::raw(tip.text.clone()),
            Line::raw(""),
            Line::styled("Any key closes this.", theme.dim()),
        ];
        frame.render_widget(Clear, box_area);
        frame.render_widget(
            Paragraph::new(text).wrap(Wrap { trim: true }).block(block),
            box_area,
        );
    }

    fn render_tabs(&self, frame: &mut Frame, area: Rect) {
        let theme = &self.ctx.theme;
        let mut spans = Vec::new();
        for page in PageId::ALL {
            let KeyCode::F(n) = page.key() else {
                continue;
            };
            let label = format!(" F{n} {} ", page.title());
            spans.push(if page == self.current {
                Span::styled(label, theme.accent().add_modifier(Modifier::REVERSED))
            } else {
                Span::raw(label)
            });
            spans.push(Span::raw(" "));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        let name = Line::styled("SftpUploader ", theme.dim()).right_aligned();
        frame.render_widget(Paragraph::new(name), area);
    }

    fn render_hints(&self, frame: &mut Frame, area: Rect) {
        let theme = &self.ctx.theme;
        let page_hints = self
            .pages
            .iter()
            .find(|p| p.id() == self.current)
            .map_or(&[][..], |p| p.key_hints());
        let mut spans = Vec::new();
        // Quit first: a narrow terminal cuts the end of the line.
        for (key, what) in [("^Q", "quit"), ("?", "help")].iter().chain(page_hints) {
            spans.push(Span::styled(
                *key,
                Style::new().add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(format!(" {what}  "), theme.dim()));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn render_question(&self, frame: &mut Frame, area: Rect, reason: QuitReason) {
        let text = match reason {
            QuitReason::RunActive => "A Run is in progress. Cancel it and quit? (y/n)",
            QuitReason::UnsavedSettings => "Settings has unsaved changes. Quit anyway? (y/n)",
        };
        let box_area = centered(area, 54, 5);
        let block = self
            .ctx
            .theme
            .block()
            .title(" Quit ")
            .title_style(self.ctx.theme.accent())
            .border_style(self.ctx.theme.accent());
        frame.render_widget(Clear, box_area);
        frame.render_widget(
            Paragraph::new(text).wrap(Wrap { trim: true }).block(block),
            box_area,
        );
    }

    fn render_too_small(&self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Clear, area);
        let text = vec![
            Line::styled("Terminal too small", self.ctx.theme.error()),
            Line::raw(format!("{}x{}", area.width, area.height)),
            Line::raw(format!("needs {MIN_WIDTH}x{MIN_HEIGHT}")),
            Line::raw("Input paused"),
        ];
        let height = u16::try_from(text.len()).unwrap_or(u16::MAX);
        let [middle] = Layout::vertical([Constraint::Length(height)])
            .flex(Flex::Center)
            .areas(area);
        frame.render_widget(Paragraph::new(text).centered(), middle);
    }
}

/// A `width` x `height` rectangle in the middle of `area`.
fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [row] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    let [rect] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(row);
    rect
}
