//! The History page (docs/spec/ui.md): the Run History of the Data
//! Directory, read from the shared Upload State, so it lists Runs of every
//! account and of the scheduler, not only this terminal UI's. Below the list
//! is the selected Run's per-file Report.
//!
//! Keys: `1` All, `2` Live (running), `3` Mine (this account), `F` failed
//! only, `R` retry the selected Run's failed files, `X` cancel (requests it
//! through the Upload State for another process's Run), `J`/`C` export the
//! Report as JSON/CSV, `F5` reload, Tab moves focus between list and files.
//! The list reloads by itself every few seconds and when a Run of this
//! terminal UI starts or ends.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use sftpuploader_core::config::ReportFormat;
use sftpuploader_engine::data_dir::account_name;
use sftpuploader_engine::state::{DATABASE_FILE, RunFileRecord, RunRecord, RunStatus, StateStore};
use sftpuploader_engine::{FileOutcome, RunEvent, RunId, RunMode, SourceSelection};
use time::macros::format_description;

use super::{Page, PageId, Tip};
use crate::report::export_report;
use crate::tui::Context;
use crate::tui::help;
use crate::tui::log::{Level, human_bytes};

/// How often the list reloads while shown.
const RELOAD_EVERY: Duration = Duration::from_secs(2);

/// The Run filters on keys `1` to `3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunFilter {
    All,
    /// Running now, anywhere.
    Live,
    /// Started by this account.
    Mine,
}

impl RunFilter {
    const ALL: [RunFilter; 3] = [RunFilter::All, RunFilter::Live, RunFilter::Mine];

    fn label(self) -> &'static str {
        match self {
            RunFilter::All => "All",
            RunFilter::Live => "Live",
            RunFilter::Mine => "Mine",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Runs,
    Files,
}

pub struct HistoryPage {
    /// The account running this terminal UI (the Mine filter).
    me: String,
    /// The Upload State the list was read from (kept open between reloads).
    store: Option<(PathBuf, StateStore)>,
    runs: Vec<RunRecord>,
    /// Why there is no list (no Data Directory, an unreadable state).
    problem: Option<String>,
    loaded_at: Option<Instant>,
    filter: RunFilter,
    failed_only: bool,
    focus: Focus,
    /// The selected Run (kept across reloads).
    selected: Option<RunId>,
    offset: usize,
    list_height: usize,
    files: Vec<RunFileRecord>,
    files_top: usize,
    files_height: usize,
}

impl HistoryPage {
    pub fn new() -> HistoryPage {
        HistoryPage {
            me: account_name(),
            store: None,
            runs: Vec::new(),
            problem: None,
            loaded_at: None,
            filter: RunFilter::All,
            failed_only: false,
            focus: Focus::Runs,
            selected: None,
            offset: 0,
            list_height: 1,
            files: Vec::new(),
            files_top: 0,
            files_height: 1,
        }
    }

    /// Reads the Run History again (and the selected Run's files).
    fn reload(&mut self, ctx: &Context) {
        self.loaded_at = Some(Instant::now());
        let Some(config) = ctx.runner.config() else {
            self.problem = Some("The configuration has errors; fix them in Settings.".into());
            self.runs.clear();
            return;
        };
        let data_dir = config.data_dir();
        match self.open(&data_dir) {
            Ok(Some(store)) => match store.list_runs() {
                Ok(runs) => {
                    self.runs = runs;
                    self.problem = None;
                }
                Err(e) => self.problem = Some(format!("Cannot read the Run History: {e}")),
            },
            Ok(None) => {
                self.runs.clear();
                self.problem = None;
            }
            Err(e) => {
                self.runs.clear();
                self.problem = Some(e);
            }
        }
        self.load_files();
    }

    /// The Upload State of `data_dir`, `None` while there is none yet (it
    /// is never created here).
    fn open(&mut self, data_dir: &Path) -> Result<Option<&StateStore>, String> {
        if self.store.as_ref().is_some_and(|(dir, _)| dir != data_dir) {
            self.store = None;
        }
        if self.store.is_none() {
            if !data_dir.join(DATABASE_FILE).is_file() {
                return Ok(None);
            }
            let store = StateStore::open_in(data_dir)
                .map_err(|e| format!("Cannot open the Upload State: {e}"))?;
            self.store = Some((data_dir.to_owned(), store));
        }
        Ok(self.store.as_ref().map(|(_, store)| store))
    }

    fn load_files(&mut self) {
        let visible = self.visible();
        let selected = match self
            .selected
            .and_then(|id| visible.iter().position(|r| r.run_id == id))
        {
            Some(at) => Some(visible[at].run_id),
            None => visible.first().map(|r| r.run_id),
        };
        if selected != self.selected {
            self.files_top = 0;
        }
        self.selected = selected;
        self.files = match (&self.store, selected) {
            (Some((_, store)), Some(id)) => store.run_files(id).unwrap_or_default(),
            _ => Vec::new(),
        };
    }

    fn shows(&self, run: &RunRecord) -> bool {
        let by_filter = match self.filter {
            RunFilter::All => true,
            RunFilter::Live => run.status == RunStatus::Running,
            RunFilter::Mine => run.started_by == self.me,
        };
        by_filter && (!self.failed_only || has_failures(run))
    }

    fn visible(&self) -> Vec<&RunRecord> {
        self.runs.iter().filter(|r| self.shows(r)).collect()
    }

    fn cursor(&self) -> usize {
        self.selected
            .and_then(|id| self.visible().iter().position(|r| r.run_id == id))
            .unwrap_or(0)
    }

    fn selected_run(&self) -> Option<&RunRecord> {
        let id = self.selected?;
        self.runs.iter().find(|r| r.run_id == id && self.shows(r))
    }

    fn move_cursor(&mut self, by: isize) {
        let visible = self.visible();
        if visible.is_empty() {
            return;
        }
        let at = self
            .cursor()
            .saturating_add_signed(by)
            .min(visible.len() - 1);
        self.selected = Some(visible[at].run_id);
        self.load_files();
    }

    fn scroll_files(&mut self, by: isize) {
        let last = self.files.len().saturating_sub(self.files_height);
        self.files_top = self.files_top.saturating_add_signed(by).min(last);
    }

    fn retry(&mut self, ctx: &mut Context) {
        let Some(run) = self.selected_run() else {
            ctx.log.info("no Run selected");
            return;
        };
        let id = run.run_id;
        if run.status == RunStatus::Running {
            ctx.log.warn(format!("Run {} is still running", short(id)));
        } else if !matches!(run.mode.as_str(), "upload" | "retry") || run.totals.failed == 0 {
            ctx.log
                .info(format!("Run {} has no failed files to retry", short(id)));
        } else {
            ctx.runner.start(
                RunMode::Retry { retry_of: id },
                SourceSelection::All,
                &mut ctx.log,
            );
        }
    }

    fn cancel(&mut self, ctx: &mut Context) {
        let Some(run) = self.selected_run() else {
            return;
        };
        let id = run.run_id;
        if run.status != RunStatus::Running {
            ctx.log.info(format!("Run {} is not running", short(id)));
            return;
        }
        let Some((_, store)) = &self.store else {
            return;
        };
        ctx.runner.request_cancel(store, id, &mut ctx.log);
        self.loaded_at = None;
    }

    fn export(&mut self, format: ReportFormat, ctx: &mut Context) {
        let (Some(id), Some((_, store)), Some(config)) =
            (self.selected, &self.store, ctx.runner.config())
        else {
            ctx.log.info("no Run selected");
            return;
        };
        match export_report(config, store, id, format) {
            Ok(path) => ctx.log.info(format!("Report written: {}", path.display())),
            Err(e) => ctx.log.error(format!("cannot export the Report: {e}")),
        }
    }

    fn render_runs(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let mut title = vec![Span::styled(" Runs ", self.title_style(Focus::Runs, ctx))];
        for (n, filter) in RunFilter::ALL.iter().enumerate() {
            let style = if *filter == self.filter {
                theme.selected()
            } else {
                theme.dim()
            };
            title.push(Span::styled(format!("{} {}", n + 1, filter.label()), style));
            title.push(Span::raw(" "));
        }
        title.push(Span::styled(
            "F failed only",
            if self.failed_only {
                theme.selected()
            } else {
                theme.dim()
            },
        ));
        title.push(Span::raw(" "));
        let block = theme
            .block()
            .border_style(self.border_style(Focus::Runs, ctx))
            .title(Line::from(title));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let height = usize::from(inner.height).max(1);
        let cursor = self.cursor();
        if cursor < self.offset {
            self.offset = cursor;
        } else if cursor >= self.offset + height {
            self.offset = cursor + 1 - height;
        }
        self.list_height = height;
        let visible = self.visible();
        if visible.is_empty() {
            let text = match &self.problem {
                Some(problem) => Line::styled(problem.clone(), theme.error()),
                None if self.runs.is_empty() => {
                    Line::styled("No Runs in the Run History yet.", theme.dim())
                }
                None => Line::styled("No Runs match the filter.", theme.dim()),
            };
            frame.render_widget(Paragraph::new(text), inner);
            return;
        }
        let active = ctx.runner.active_run_id();
        let lines: Vec<Line> = visible
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(height)
            .map(|(n, run)| {
                let line = run_line(run, active == Some(run.run_id), ctx);
                if n == cursor && self.focus == Focus::Runs {
                    line.patch_style(theme.selected())
                } else {
                    line
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
    }

    fn render_files(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let title = match self.selected_run() {
            Some(run) => format!(" Report {} ", short(run.run_id)),
            None => " Report ".to_owned(),
        };
        let block = theme
            .block()
            .border_style(self.border_style(Focus::Files, ctx))
            .title(Span::styled(title, self.title_style(Focus::Files, ctx)));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        self.files_height = usize::from(inner.height).max(1);
        if self.selected_run().is_none() {
            return;
        }
        if self.files.is_empty() {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    "No file outcomes recorded (skipped files are only counted).",
                    theme.dim(),
                )),
                inner,
            );
            return;
        }
        let lines: Vec<Line> = self
            .files
            .iter()
            .skip(self.files_top)
            .take(self.files_height)
            .map(|file| file_line(file, ctx))
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
    }

    fn render_status(&self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let line = match ctx.log.lines().last() {
            Some(last) => match last.level {
                Level::Info => Line::raw(last.text.clone()),
                Level::Warning => Line::from(vec![
                    Span::styled("warning: ", theme.warning()),
                    Span::raw(last.text.clone()),
                ]),
                Level::Error => Line::from(vec![
                    Span::styled("error: ", theme.error()),
                    Span::raw(last.text.clone()),
                ]),
            },
            None => Line::raw(""),
        };
        frame.render_widget(Paragraph::new(line), area);
    }

    fn title_style(&self, pane: Focus, ctx: &Context) -> Style {
        if self.focus == pane {
            ctx.theme.accent()
        } else {
            Style::new()
        }
    }

    fn border_style(&self, pane: Focus, ctx: &Context) -> Style {
        if self.focus == pane {
            ctx.theme.accent()
        } else {
            ctx.theme.dim()
        }
    }
}

impl Default for HistoryPage {
    fn default() -> Self {
        Self::new()
    }
}

fn has_failures(run: &RunRecord) -> bool {
    run.totals.failed > 0
        || run.status == RunStatus::Abandoned
        || run.exit_code.is_some_and(|c| c != 0)
}

/// The first block of a Run id, enough to tell Runs apart on screen.
fn short(id: RunId) -> String {
    id.to_string().chars().take(8).collect()
}

fn run_line(run: &RunRecord, ours: bool, ctx: &Context) -> Line<'static> {
    let theme = &ctx.theme;
    let (outcome, status) = match (run.status, run.exit_code) {
        (RunStatus::Running, _) => (FileOutcome::Uploading, "running".to_owned()),
        (RunStatus::Abandoned, _) => (FileOutcome::Failed, "abandoned".to_owned()),
        (RunStatus::Finished, Some(0)) => (FileOutcome::Succeeded, "exit 0".to_owned()),
        (RunStatus::Finished, Some(130)) => (FileOutcome::Skipped, "cancelled".to_owned()),
        (RunStatus::Finished, code) => (
            FileOutcome::Failed,
            format!(
                "exit {}",
                code.map_or_else(|| "-".to_owned(), |c| c.to_string())
            ),
        ),
    };
    let started = run
        .started_at
        .to_offset(time::UtcOffset::UTC)
        .format(format_description!("[year]-[month]-[day] [hour]:[minute]"))
        .unwrap_or_default();
    let count =
        |o: FileOutcome, n: u64| Span::styled(format!("{} {n}", theme.symbol(o)), theme.outcome(o));
    let mut spans = vec![
        Span::styled(theme.symbol(outcome), theme.outcome(outcome)),
        Span::raw(format!(" {started}  {:<6} ", run.mode)),
        Span::styled(format!("{status:<9}"), theme.outcome(outcome)),
        count(FileOutcome::Succeeded, run.totals.succeeded),
        Span::raw(" "),
        count(FileOutcome::Skipped, run.totals.skipped),
        Span::raw(" "),
        count(FileOutcome::Failed, run.totals.failed),
        Span::raw(format!("  {}@{}", run.started_by, run.machine)),
    ];
    if ours {
        spans.push(Span::styled(" (this TUI)", theme.dim()));
    }
    Line::from(spans)
}

fn file_line(file: &RunFileRecord, ctx: &Context) -> Line<'static> {
    let theme = &ctx.theme;
    let mut spans = vec![
        Span::styled(theme.symbol(file.outcome), theme.outcome(file.outcome)),
        Span::raw(format!(" {}/{}", file.source, file.relative_path)),
    ];
    if let Some(bytes) = file.bytes_sent {
        spans.push(Span::styled(
            format!("  {}", human_bytes(bytes)),
            theme.dim(),
        ));
    }
    if let Some(reason) = &file.reason {
        let style = if file.outcome == FileOutcome::Failed {
            theme.error()
        } else {
            theme.dim()
        };
        spans.push(Span::styled(format!("  {reason}"), style));
    }
    Line::from(spans)
}

/// The History key hints (also the History part of the Help "Keys" topic).
pub const KEYS: &[(&str, &str)] = &[
    ("1-3", "all/live/mine"),
    ("F", "failed only"),
    ("R", "retry failed"),
    ("X", "cancel"),
    ("J/C", "export report"),
    ("F5", "reload"),
    ("Tab", "files"),
];

impl Page for HistoryPage {
    fn id(&self) -> PageId {
        PageId::History
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        if self.loaded_at.is_none_or(|at| at.elapsed() >= RELOAD_EVERY) {
            self.reload(ctx);
        }
        let [runs, files, status] = Layout::vertical([
            Constraint::Percentage(50),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .areas(area);
        self.render_runs(frame, runs, ctx);
        self.render_files(frame, files, ctx);
        self.render_status(frame, status, ctx);
    }

    fn handle_key(&mut self, key: KeyEvent, ctx: &mut Context) -> bool {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        if self.loaded_at.is_none() {
            self.reload(ctx);
        }
        let list_page = isize::try_from(self.list_height.max(1)).unwrap_or(1);
        let files_page = isize::try_from(self.files_height.max(1)).unwrap_or(1);
        match key.code {
            KeyCode::Char(c @ '1'..='3') => {
                self.filter = RunFilter::ALL[usize::from(c as u8 - b'1')];
                self.load_files();
            }
            KeyCode::Char('f' | 'F') => {
                self.failed_only = !self.failed_only;
                self.load_files();
            }
            KeyCode::Char('r' | 'R') => self.retry(ctx),
            KeyCode::Char('x' | 'X') => self.cancel(ctx),
            KeyCode::Char('j' | 'J') => self.export(ReportFormat::Json, ctx),
            KeyCode::Char('c' | 'C') => self.export(ReportFormat::Csv, ctx),
            KeyCode::F(5) => self.reload(ctx),
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Runs => Focus::Files,
                    Focus::Files => Focus::Runs,
                };
            }
            code => {
                let by = match code {
                    KeyCode::Up => -1,
                    KeyCode::Down => 1,
                    KeyCode::PageUp if self.focus == Focus::Runs => -list_page,
                    KeyCode::PageDown if self.focus == Focus::Runs => list_page,
                    KeyCode::PageUp => -files_page,
                    KeyCode::PageDown => files_page,
                    KeyCode::Home => isize::MIN / 2,
                    KeyCode::End => isize::MAX / 2,
                    _ => return false,
                };
                match self.focus {
                    Focus::Runs => self.move_cursor(by),
                    Focus::Files => self.scroll_files(by),
                }
            }
        }
        true
    }

    fn on_run_event(&mut self, event: &RunEvent, _ctx: &Context) {
        if matches!(event, RunEvent::Started { .. } | RunEvent::Finished { .. }) {
            self.loaded_at = None;
        }
    }

    fn key_hints(&self) -> &'static [(&'static str, &'static str)] {
        KEYS
    }

    fn tip(&self, _ctx: &Context) -> Tip {
        help::tip(help::TIP_HISTORY)
    }
}
