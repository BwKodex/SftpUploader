//! The Upload page (docs/spec/ui.md): run controls, Source include/exclude,
//! the per-file table (one row per Source, expandable to its files and
//! Archives) and the log pane.
//!
//! Keys: `R` run, `D` dry run, `S` scan, `X` cancel, `T` retry failed,
//! `1`-`4` file filters, Space include/exclude a Source, Enter or arrows
//! expand and collapse, `L` moves focus between table and log, End follows
//! the log. `P` swaps the table for the Plan Summary of the last Dry Run,
//! `E` exports it to a path typed in a field (Tab completes).

use std::collections::HashMap;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use sftpuploader_core::config::{Config, PackagingPolicy};
use sftpuploader_core::plan_summary::{PlanSummary, PlanWarning, RoutedTo};
use sftpuploader_engine::{FileOutcome, ProgressSnapshot, RunEvent, RunMode, SourceSelection};

use super::{Page, PageId, Tip};
use crate::tui::Context;
use crate::tui::help;
use crate::tui::input::{InputOutcome, PathInput};
use crate::tui::log::{Level, human_bytes};

/// The Upload key hints (also the Upload part of the Help "Keys" topic).
pub const KEYS: &[(&str, &str)] = &[
    ("R", "run"),
    ("D", "dry run"),
    ("S", "scan"),
    ("X", "cancel"),
    ("T", "retry"),
    ("P", "plan"),
    ("E", "export plan"),
    ("1-4", "filter"),
    ("Space", "source"),
    ("L", "log"),
    ("Enter", "expand/collapse"),
    ("End", "follow log"),
];

/// Lines of log text the log pane shows (plus its border).
const LOG_LINES: u16 = 5;

/// The file filters on keys `1` to `4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Every file, including ignored ones.
    All,
    /// Waiting, hashing, uploading or verifying.
    Active,
    Failed,
    /// Succeeded or skipped.
    Done,
}

impl Filter {
    const ALL: [Filter; 4] = [Filter::All, Filter::Active, Filter::Failed, Filter::Done];

    fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Active => "Active",
            Filter::Failed => "Failed",
            Filter::Done => "Done",
        }
    }

    fn shows(self, outcome: FileOutcome) -> bool {
        match self {
            Filter::All => true,
            Filter::Active => !outcome.is_final(),
            Filter::Failed => outcome == FileOutcome::Failed,
            Filter::Done => matches!(outcome, FileOutcome::Succeeded | FileOutcome::Skipped),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Files,
    Log,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ItemKind {
    File,
    Archive {
        members: u64,
    },
    /// A Tool file (the Manifest).
    Tool,
}

#[derive(Debug, Clone)]
struct Item {
    path: String,
    kind: ItemKind,
    outcome: FileOutcome,
    reason: Option<String>,
    bytes: Option<u64>,
}

#[derive(Debug, Clone)]
struct SourceRow {
    name: String,
    /// Part of the next Run (Space toggles it).
    included: bool,
    enabled: bool,
    /// Still in the configuration (rows of removed Sources stay while they
    /// show files of the last Run).
    configured: bool,
    expanded: bool,
    items: Vec<Item>,
    index: HashMap<String, usize>,
}

impl SourceRow {
    fn new(name: &str, enabled: bool) -> SourceRow {
        SourceRow {
            name: name.to_owned(),
            included: enabled,
            enabled,
            configured: true,
            expanded: true,
            items: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn item_mut(&mut self, path: &str, kind: ItemKind) -> &mut Item {
        let at = *self.index.entry(path.to_owned()).or_insert_with(|| {
            self.items.push(Item {
                path: path.to_owned(),
                kind: kind.clone(),
                outcome: FileOutcome::Pending,
                reason: None,
                bytes: None,
            });
            self.items.len() - 1
        });
        &mut self.items[at]
    }

    /// Files and Archives (never Tool files), as in the Run's totals.
    fn counted(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|i| i.kind != ItemKind::Tool)
    }

    fn count(&self, outcome: FileOutcome) -> usize {
        self.counted().filter(|i| i.outcome == outcome).count()
    }
}

/// A visible row of the file table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Source(usize),
    Item(usize, usize),
}

pub struct UploadPage {
    sources: Vec<SourceRow>,
    filter: Filter,
    focus: Focus,
    /// Index into the visible rows.
    cursor: usize,
    /// First visible row of the table.
    offset: usize,
    /// Rows the table showed at the last draw (for PgUp/PgDn).
    table_height: usize,
    /// None follows the newest log line; Some is the first line shown.
    log_top: Option<usize>,
    /// The Plan Summary of the last Dry Run.
    plan: Option<PlanSummary>,
    /// `P`: the plan view replaces the file table.
    show_plan: bool,
    plan_top: usize,
    /// `E`: the export path being typed.
    export: Option<PathInput>,
}

impl UploadPage {
    pub fn new(ctx: &Context) -> UploadPage {
        let mut page = UploadPage {
            sources: Vec::new(),
            filter: Filter::All,
            focus: Focus::Files,
            cursor: 0,
            offset: 0,
            table_height: 1,
            log_top: None,
            plan: None,
            show_plan: false,
            plan_top: 0,
            export: None,
        };
        page.sync_sources(ctx.runner.config());
        page
    }

    /// Adds rows for new Sources and marks removed ones, keeping the
    /// include choice and the files of the last Run.
    fn sync_sources(&mut self, config: Option<&Config>) {
        let Some(config) = config else { return };
        for row in &mut self.sources {
            row.configured = false;
        }
        for source in &config.source {
            match self.sources.iter_mut().find(|r| r.name == source.name) {
                Some(row) => {
                    row.configured = true;
                    row.enabled = source.enabled;
                }
                None => self
                    .sources
                    .push(SourceRow::new(&source.name, source.enabled)),
            }
        }
        self.sources.retain(|r| r.configured || !r.items.is_empty());
    }

    fn source_mut(&mut self, name: &str) -> &mut SourceRow {
        let at = match self.sources.iter().position(|r| r.name == name) {
            Some(at) => at,
            None => {
                let mut row = SourceRow::new(name, true);
                row.configured = false;
                self.sources.push(row);
                self.sources.len() - 1
            }
        };
        &mut self.sources[at]
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (s, source) in self.sources.iter().enumerate() {
            rows.push(Row::Source(s));
            if source.expanded {
                rows.extend(
                    source
                        .items
                        .iter()
                        .enumerate()
                        .filter(|(_, item)| self.filter.shows(item.outcome))
                        .map(|(i, _)| Row::Item(s, i)),
                );
            }
        }
        rows
    }

    fn selected_names(&self) -> Vec<String> {
        self.sources
            .iter()
            .filter(|r| r.included && r.configured)
            .map(|r| r.name.clone())
            .collect()
    }

    fn start(&mut self, mode: RunMode, ctx: &mut Context) {
        let names = self.selected_names();
        let sources = match mode {
            // A retry covers the Sources of the Run it retries.
            RunMode::Retry { .. } => SourceSelection::All,
            _ if names.is_empty() => {
                ctx.log
                    .warn("no Source selected; press Space on a Source to include it");
                return;
            }
            _ => SourceSelection::Only(names),
        };
        ctx.runner.start(mode, sources, &mut ctx.log);
    }

    fn retry(&mut self, ctx: &mut Context) {
        let retry_of = ctx.runner.last_run().and_then(|last| {
            let uploads = matches!(last.mode, RunMode::Upload | RunMode::Retry { .. });
            (uploads && last.result.totals.failed > 0).then_some(last.result.run_id)
        });
        match retry_of {
            Some(retry_of) => self.start(RunMode::Retry { retry_of }, ctx),
            None => ctx.log.info("no failed files to retry"),
        }
    }

    fn has_plan(&self, ctx: &mut Context) -> bool {
        if self.plan.is_none() {
            ctx.log
                .info("no Plan Summary yet; D makes a Dry Run of the selected Sources");
        }
        self.plan.is_some()
    }

    fn toggle_plan(&mut self, ctx: &mut Context) {
        if self.show_plan {
            self.show_plan = false;
        } else if self.has_plan(ctx) {
            self.show_plan = true;
            self.plan_top = 0;
        }
    }

    /// Opens the export field with a default path in the current folder.
    fn start_export(&mut self, ctx: &mut Context) {
        let Some(plan) = &self.plan else {
            self.has_plan(ctx);
            return;
        };
        let stamp = plan
            .generated_at
            .format(time::macros::format_description!(
                "[year][month][day]-[hour][minute][second]"
            ))
            .unwrap_or_default();
        let name = format!("plan-summary-{stamp}.json");
        let path = std::env::current_dir()
            .map(|dir| dir.join(&name))
            .unwrap_or_else(|_| name.into());
        self.export = Some(PathInput::new(&path.to_string_lossy()));
    }

    fn export_key(&mut self, key: KeyEvent, ctx: &mut Context) {
        let Some(input) = &mut self.export else {
            return;
        };
        match input.handle_key(key) {
            InputOutcome::Editing => {}
            InputOutcome::Cancelled => self.export = None,
            InputOutcome::Submitted(path) => {
                let path = path.trim();
                if path.is_empty() {
                    return;
                }
                let Some(plan) = &self.plan else { return };
                match crate::report::write_file(std::path::Path::new(path), &plan.to_json()) {
                    Ok(()) => ctx.log.info(format!("Plan Summary written: {path}")),
                    Err(e) => ctx
                        .log
                        .error(format!("cannot export the Plan Summary: {e}")),
                }
                self.export = None;
            }
        }
    }

    fn render_plan(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let block = ctx
            .theme
            .block()
            .border_style(self.border_style(Focus::Files, ctx))
            .title(Line::from(vec![
                Span::styled(" Plan Summary ", self.title_style(Focus::Files, ctx)),
                Span::styled("P files  E export ", ctx.theme.dim()),
            ]));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let lines = match &self.plan {
            Some(plan) => plan_lines(plan, ctx),
            None => Vec::new(),
        };
        self.table_height = usize::from(inner.height).max(1);
        self.plan_top = self
            .plan_top
            .min(lines.len().saturating_sub(self.table_height));
        let shown: Vec<Line> = lines.into_iter().skip(self.plan_top).collect();
        frame.render_widget(Paragraph::new(shown), inner);
    }

    fn render_export(&self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let Some(input) = &self.export else { return };
        let block = ctx
            .theme
            .block()
            .border_style(ctx.theme.accent())
            .title(Span::styled(
                " Export Plan Summary to: Enter saves, Esc cancels, Tab completes ",
                ctx.theme.accent(),
            ));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new(input.line(usize::from(inner.width), ctx.theme.selected())),
            inner,
        );
    }

    fn plan_key(&mut self, key: KeyEvent) -> bool {
        let page = self.table_height.max(1);
        match key.code {
            KeyCode::Up => self.plan_top = self.plan_top.saturating_sub(1),
            KeyCode::Down => self.plan_top += 1,
            KeyCode::PageUp => self.plan_top = self.plan_top.saturating_sub(page),
            KeyCode::PageDown => self.plan_top += page,
            KeyCode::Home => self.plan_top = 0,
            _ => return false,
        }
        true
    }

    fn move_cursor(&mut self, by: isize) {
        let rows = self.rows().len();
        if rows == 0 {
            return;
        }
        self.cursor = self.cursor.saturating_add_signed(by).min(rows - 1);
    }

    fn set_expanded(&mut self, expanded: Option<bool>) {
        let rows = self.rows();
        let Some(&row) = rows.get(self.cursor) else {
            return;
        };
        match row {
            Row::Source(s) => {
                let source = &mut self.sources[s];
                source.expanded = expanded.unwrap_or(!source.expanded);
            }
            // Left on a file goes to its Source.
            Row::Item(s, _) if expanded == Some(false) => {
                self.cursor = rows.iter().position(|r| *r == Row::Source(s)).unwrap_or(0);
            }
            Row::Item(..) => {}
        }
    }

    fn toggle_source(&mut self) {
        let rows = self.rows();
        let s = match rows.get(self.cursor) {
            Some(Row::Source(s) | Row::Item(s, _)) => *s,
            None => return,
        };
        let source = &mut self.sources[s];
        if source.configured {
            source.included = !source.included;
        }
    }

    fn scroll_log(&mut self, by: isize, ctx: &Context) {
        let total = ctx.log.lines().len();
        let last_top = total.saturating_sub(usize::from(LOG_LINES));
        let top = self.log_top.unwrap_or(last_top);
        let top = top.saturating_add_signed(by).min(last_top);
        self.log_top = (top < last_top).then_some(top);
    }

    fn files_key(&mut self, key: KeyEvent) -> bool {
        let page = isize::try_from(self.table_height.max(1)).unwrap_or(1);
        match key.code {
            KeyCode::Up => self.move_cursor(-1),
            KeyCode::Down => self.move_cursor(1),
            KeyCode::PageUp => self.move_cursor(-page),
            KeyCode::PageDown => self.move_cursor(page),
            KeyCode::Home => self.cursor = 0,
            KeyCode::Enter => self.set_expanded(None),
            KeyCode::Right => self.set_expanded(Some(true)),
            KeyCode::Left => self.set_expanded(Some(false)),
            _ => return false,
        }
        true
    }

    fn log_key(&mut self, key: KeyEvent, ctx: &Context) -> bool {
        let page = isize::from(LOG_LINES as u8);
        match key.code {
            KeyCode::Up => self.scroll_log(-1, ctx),
            KeyCode::Down => self.scroll_log(1, ctx),
            KeyCode::PageUp => self.scroll_log(-page, ctx),
            KeyCode::PageDown => self.scroll_log(page, ctx),
            KeyCode::Home => self.log_top = Some(0),
            _ => return false,
        }
        true
    }

    fn render_status(&self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let mut lines = Vec::new();
        match (ctx.runner.active_mode(), ctx.runner.progress()) {
            (Some(mode), Some(progress)) => {
                lines.push(Line::from(vec![
                    Span::styled(format!("{} ", mode_title(mode)), theme.accent()),
                    Span::raw(progress_text(&progress)),
                ]));
                lines.push(match progress.active.first() {
                    Some(active) => {
                        let percent = (active.bytes_acked * 100)
                            .checked_div(active.bytes_total)
                            .unwrap_or(100);
                        Line::from(vec![
                            Span::styled(
                                theme.symbol(FileOutcome::Uploading),
                                theme.outcome(FileOutcome::Uploading),
                            ),
                            Span::raw(format!(" {}/{}  {percent}%", active.source, active.path)),
                        ])
                    }
                    None => Line::raw(""),
                });
            }
            _ => {
                let selected = self.selected_names().len();
                let configured = self.sources.iter().filter(|r| r.configured).count();
                lines.push(Line::from(vec![
                    Span::styled("Idle ", theme.accent()),
                    Span::raw(format!("{selected} of {configured} Sources selected")),
                ]));
                lines.push(match ctx.runner.last_run() {
                    Some(last) => {
                        let totals = last.result.totals;
                        let exit = last.result.exit_code.code();
                        Line::from(vec![
                            Span::raw(format!("Last {}: ", mode_title(&last.mode))),
                            Span::styled(
                                format!("exit {exit}"),
                                if exit == 0 {
                                    Style::new()
                                } else {
                                    theme.error()
                                },
                            ),
                            Span::raw("  "),
                            count_span(ctx, FileOutcome::Succeeded, totals.succeeded),
                            Span::raw(" succeeded  "),
                            count_span(ctx, FileOutcome::Skipped, totals.skipped),
                            Span::raw(" skipped  "),
                            count_span(ctx, FileOutcome::Failed, totals.failed),
                            Span::raw(" failed"),
                        ])
                    }
                    None => Line::styled(
                        "R uploads the selected Sources, D is a Dry Run, S a Scan",
                        theme.dim(),
                    ),
                });
            }
        }
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn render_files(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let mut title = vec![Span::styled(" Files ", self.title_style(Focus::Files, ctx))];
        for (n, filter) in Filter::ALL.iter().enumerate() {
            let style = if *filter == self.filter {
                theme.selected()
            } else {
                theme.dim()
            };
            title.push(Span::styled(format!("{} {}", n + 1, filter.label()), style));
            title.push(Span::raw(" "));
        }
        let block = ctx
            .theme
            .block()
            .border_style(self.border_style(Focus::Files, ctx))
            .title(Line::from(title));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let rows = self.rows();
        self.table_height = usize::from(inner.height).max(1);
        self.cursor = self.cursor.min(rows.len().saturating_sub(1));
        if self.cursor < self.offset {
            self.offset = self.cursor;
        } else if self.cursor >= self.offset + self.table_height {
            self.offset = self.cursor + 1 - self.table_height;
        }
        self.offset = self.offset.min(rows.len().saturating_sub(1));

        let progress = ctx.runner.progress();
        let lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(self.table_height)
            .map(|(n, row)| {
                let line = match *row {
                    Row::Source(s) => self.source_line(&self.sources[s], ctx),
                    Row::Item(s, i) => item_line(
                        &self.sources[s].name,
                        &self.sources[s].items[i],
                        progress.as_ref(),
                        ctx,
                    ),
                };
                if n == self.cursor && self.focus == Focus::Files {
                    line.patch_style(theme.selected())
                } else {
                    line
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
    }

    fn source_line(&self, source: &SourceRow, ctx: &Context) -> Line<'static> {
        let theme = &ctx.theme;
        let check = if source.included { "[x]" } else { "[ ]" };
        let expander = if source.items.is_empty() {
            " "
        } else {
            theme.expander(source.expanded)
        };
        let mut spans = vec![
            Span::raw(format!("{expander} {check} ")),
            Span::styled(
                source.name.clone(),
                Style::new().add_modifier(Modifier::BOLD),
            ),
        ];
        if !source.configured {
            spans.push(Span::styled(" (removed)", theme.dim()));
        } else if !source.enabled {
            spans.push(Span::styled(" (disabled)", theme.dim()));
        }
        if !source.items.is_empty() {
            let items = source.counted().count();
            spans.push(Span::raw(format!(
                "  {items} {} ",
                if items == 1 { "item" } else { "items" }
            )));
            for outcome in [
                FileOutcome::Succeeded,
                FileOutcome::Skipped,
                FileOutcome::Failed,
            ] {
                spans.push(Span::raw(" "));
                spans.push(count_span(ctx, outcome, source.count(outcome) as u64));
            }
        }
        Line::from(spans)
    }

    fn render_log(&self, frame: &mut Frame, area: Rect, ctx: &Context) {
        let theme = &ctx.theme;
        let following = self.log_top.is_none();
        let title = if following {
            " Log "
        } else {
            " Log (End follows) "
        };
        let block = ctx
            .theme
            .block()
            .border_style(self.border_style(Focus::Log, ctx))
            .title(Span::styled(title, self.title_style(Focus::Log, ctx)));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let lines = ctx.log.lines();
        let height = usize::from(inner.height);
        let top = self
            .log_top
            .unwrap_or_else(|| lines.len().saturating_sub(height));
        let shown: Vec<Line> = lines
            .iter()
            .skip(top)
            .take(height)
            .map(|line| match line.level {
                Level::Info => Line::raw(line.text.clone()),
                Level::Warning => Line::from(vec![
                    Span::styled("warning: ", theme.warning()),
                    Span::raw(line.text.clone()),
                ]),
                Level::Error => Line::from(vec![
                    Span::styled("error: ", theme.error()),
                    Span::raw(line.text.clone()),
                ]),
            })
            .collect();
        frame.render_widget(Paragraph::new(shown), inner);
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

fn mode_title(mode: &RunMode) -> &'static str {
    match mode {
        RunMode::Upload => "Upload",
        RunMode::DryRun => "Dry Run",
        RunMode::Scan => "Scan",
        RunMode::Retry { .. } => "Retry",
    }
}

fn progress_text(progress: &ProgressSnapshot) -> String {
    let mut text = format!("{:?}", progress.phase);
    if let Some(source) = &progress.source {
        text.push_str(&format!("  {source}"));
    }
    text.push_str(&format!(
        "  {}/{} files  {} of {}",
        progress.files_done,
        progress.files_total,
        human_bytes(progress.bytes_acked),
        human_bytes(progress.bytes_total)
    ));
    if let Some(speed) = progress.total_speed {
        text.push_str(&format!("  {}/s", human_bytes(speed as u64)));
    }
    text
}

/// `✓ 3` with the outcome's colour.
fn count_span(ctx: &Context, outcome: FileOutcome, count: u64) -> Span<'static> {
    Span::styled(
        format!("{} {count}", ctx.theme.symbol(outcome)),
        ctx.theme.outcome(outcome),
    )
}

fn policy_name(policy: PackagingPolicy) -> &'static str {
    match policy {
        PackagingPolicy::Upload => "upload as-is",
        PackagingPolicy::Archive => "archive",
    }
}

fn files_and_bytes(files: u64, bytes: u64) -> String {
    format!(
        "{files} {}, {}",
        if files == 1 { "file" } else { "files" },
        human_bytes(bytes)
    )
}

/// The Plan Summary as text: per Source its counts, rules, Archive sets and
/// default-routed files, then the warnings. Its only timestamp is left out.
fn plan_lines(plan: &PlanSummary, ctx: &Context) -> Vec<Line<'static>> {
    let theme = &ctx.theme;
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    for source in &plan.sources {
        let mut head = vec![
            Span::styled(source.source.clone(), bold),
            Span::raw(format!(
                "  {}  {}",
                policy_name(source.policy),
                files_and_bytes(source.files, source.bytes)
            )),
        ];
        if let Some(profile) = &source.profile {
            head.push(Span::styled(
                format!("  profile {} v{}", profile.name, profile.version),
                theme.dim(),
            ));
        }
        lines.push(Line::from(head));
        lines.push(Line::raw(format!(
            "  ignored {}  kept {}",
            source.ignored.files,
            files_and_bytes(source.kept.files, source.kept.bytes)
        )));
        for rule in &source.rules {
            lines.push(Line::raw(format!(
                "  rule {}: {} archives, {}",
                rule.rule,
                rule.archives,
                files_and_bytes(rule.files, rule.bytes)
            )));
        }
        for set in &source.archive_sets {
            lines.push(Line::raw(format!(
                "  archive set {}{}: {} archives, {}, largest {}",
                set.shape,
                set.rule
                    .as_ref()
                    .map_or_else(String::new, |rule| format!(" ({rule})")),
                set.archives,
                files_and_bytes(set.files, set.bytes),
                human_bytes(set.largest_archive_bytes)
            )));
        }
        let routed = &source.default_routed;
        if routed.files > 0 {
            lines.push(Line::raw(format!(
                "  default-routed {} -> {}",
                files_and_bytes(routed.files, routed.bytes),
                match routed.routed_to {
                    RoutedTo::AsIs => "as-is",
                    RoutedTo::Archive => "archive",
                }
            )));
            for shape in &routed.shapes {
                lines.push(Line::styled(
                    format!(
                        "    {}  {}",
                        shape.shape,
                        files_and_bytes(shape.files, shape.bytes)
                    ),
                    theme.dim(),
                ));
            }
        }
    }
    if plan.warnings.is_empty() {
        lines.push(Line::styled("No warnings.", theme.dim()));
    } else {
        lines.push(Line::styled("Warnings", theme.warning()));
    }
    for warning in &plan.warnings {
        let text = match warning {
            PlanWarning::LargeFiles {
                source,
                threshold_mib,
                files,
                largest_bytes,
                ..
            } => format!(
                "{source}: {files} files above {threshold_mib} MiB go into Archives (largest {})",
                human_bytes(*largest_bytes)
            ),
            PlanWarning::NameCollision {
                source,
                shape,
                archives,
            } => format!("{source}: {archives} Archives named like {shape} collide"),
        };
        lines.push(Line::from(vec![
            Span::styled("  ! ", theme.warning()),
            Span::raw(text),
        ]));
    }
    lines
}

fn item_line(
    source: &str,
    item: &Item,
    progress: Option<&ProgressSnapshot>,
    ctx: &Context,
) -> Line<'static> {
    let theme = &ctx.theme;
    let mut spans = vec![
        Span::raw("    "),
        Span::styled(theme.symbol(item.outcome), theme.outcome(item.outcome)),
        Span::raw(" "),
        Span::raw(item.path.clone()),
    ];
    match item.kind {
        ItemKind::Archive { members } => {
            spans.push(Span::styled(
                format!("  [archive, {members} files]"),
                theme.dim(),
            ));
        }
        ItemKind::Tool => spans.push(Span::styled("  [manifest]", theme.dim())),
        ItemKind::File => {}
    }
    let active = progress.and_then(|p| {
        p.active
            .iter()
            .find(|a| a.source == source && a.path == item.path)
    });
    if let Some(active) = active {
        let percent = (active.bytes_acked * 100)
            .checked_div(active.bytes_total)
            .unwrap_or(100);
        spans.push(Span::raw(format!("  {percent}%")));
    } else if let Some(bytes) = item.bytes {
        spans.push(Span::styled(
            format!("  {}", human_bytes(bytes)),
            theme.dim(),
        ));
    }
    if let Some(reason) = &item.reason {
        let style = if item.outcome == FileOutcome::Failed {
            theme.error()
        } else {
            theme.dim()
        };
        spans.push(Span::styled(format!("  {reason}"), style));
    }
    Line::from(spans)
}

impl Page for UploadPage {
    fn id(&self) -> PageId {
        PageId::Upload
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, ctx: &Context) {
        self.sync_sources(ctx.runner.config());
        let [status, files, log] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(LOG_LINES + 2),
        ])
        .areas(area);
        self.render_status(frame, status, ctx);
        if self.show_plan {
            self.render_plan(frame, files, ctx);
        } else {
            self.render_files(frame, files, ctx);
        }
        if self.export.is_some() {
            let [field, log] =
                Layout::vertical([Constraint::Length(3), Constraint::Min(2)]).areas(log);
            self.render_export(frame, field, ctx);
            self.render_log(frame, log, ctx);
        } else {
            self.render_log(frame, log, ctx);
        }
    }

    fn handle_key(&mut self, key: KeyEvent, ctx: &mut Context) -> bool {
        if self.export.is_some() {
            self.export_key(key, ctx);
            return true;
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        self.sync_sources(ctx.runner.config());
        match key.code {
            KeyCode::Char('p' | 'P') => self.toggle_plan(ctx),
            KeyCode::Char('e' | 'E') => self.start_export(ctx),
            KeyCode::Char('r' | 'R') => self.start(RunMode::Upload, ctx),
            KeyCode::Char('d' | 'D') => self.start(RunMode::DryRun, ctx),
            KeyCode::Char('s' | 'S') => self.start(RunMode::Scan, ctx),
            KeyCode::Char('t' | 'T') => self.retry(ctx),
            KeyCode::Char('x' | 'X') => {
                if ctx.runner.cancel() {
                    ctx.log.info("cancelling the Run");
                }
            }
            KeyCode::Char(c @ '1'..='4') => {
                self.filter = Filter::ALL[usize::from(c as u8 - b'1')];
                self.cursor = 0;
            }
            KeyCode::Char(' ') => self.toggle_source(),
            KeyCode::Char('l' | 'L') => {
                self.focus = match self.focus {
                    Focus::Files => Focus::Log,
                    Focus::Log => Focus::Files,
                };
            }
            KeyCode::End => self.log_top = None,
            _ => {
                return match self.focus {
                    Focus::Files if self.show_plan => self.plan_key(key),
                    Focus::Files => self.files_key(key),
                    Focus::Log => self.log_key(key, ctx),
                };
            }
        }
        true
    }

    fn on_run_event(&mut self, event: &RunEvent, _ctx: &Context) {
        match event {
            RunEvent::Started { .. } => {
                for source in &mut self.sources {
                    source.items.clear();
                    source.index.clear();
                }
                self.sources.retain(|r| r.configured);
                self.cursor = 0;
            }
            RunEvent::FileOutcome {
                source,
                path,
                outcome,
                reason,
                bytes_sent,
                ..
            } => {
                let item = self.source_mut(source).item_mut(path, ItemKind::File);
                item.outcome = *outcome;
                item.reason.clone_from(reason);
                if bytes_sent.is_some() {
                    item.bytes = *bytes_sent;
                }
            }
            RunEvent::ArchiveBuilt {
                source,
                path,
                members,
                bytes,
            } => {
                let item = self
                    .source_mut(source)
                    .item_mut(path, ItemKind::Archive { members: *members });
                item.kind = ItemKind::Archive { members: *members };
                item.bytes = Some(*bytes);
            }
            RunEvent::ToolFile {
                source,
                name,
                outcome,
                reason,
            } => {
                let item = self.source_mut(source).item_mut(name, ItemKind::Tool);
                item.outcome = *outcome;
                item.reason.clone_from(reason);
            }
            RunEvent::PlanSummary { summary } => self.plan = Some(summary.clone()),
            _ => {}
        }
    }

    fn key_hints(&self) -> &'static [(&'static str, &'static str)] {
        KEYS
    }

    fn captures_keys(&self) -> bool {
        self.export.is_some()
    }

    fn tip(&self, ctx: &Context) -> Tip {
        if self.show_plan {
            return help::tip(help::TIP_PLAN);
        }
        let source = match self.rows().get(self.cursor) {
            Some(Row::Source(s) | Row::Item(s, _)) if self.focus == Focus::Files => {
                Some(&self.sources[*s].name)
            }
            _ => None,
        };
        let configured = source.and_then(|name| {
            ctx.runner
                .config()
                .and_then(|c| c.source.iter().find(|s| &s.name == name))
        });
        match configured {
            Some(source) => help::policy_tip(&source.name, source.packaging_policy),
            None => help::tip(help::TIP_UPLOAD),
        }
    }
}
