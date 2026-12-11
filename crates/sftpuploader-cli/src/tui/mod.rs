//! The terminal UI (`--tui`, docs/spec/ui.md): a ratatui shell with four
//! pages behind a tab bar. It owns the terminal while it runs and never
//! writes to stdout or stderr itself; only a refusal to start is reported on
//! stderr, before the terminal is taken.
//!
//! Layout: [`app::Tui`] is the shell (tabs, keys, overlays), [`pages`] holds
//! one module per page behind the [`pages::Page`] trait, [`runner::Runner`]
//! starts Runs and [`Context`] is what every page shares.

pub mod app;
pub mod help;
pub mod input;
pub mod log;
pub mod pages;
pub mod runner;
pub mod terminal;
pub mod theme;

use std::io::IsTerminal;
use std::time::Duration;

use ratatui::crossterm::event;
use sftpuploader_core::config::ConfigInputs;
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::EngineDeps;
use sftpuploader_engine::logging::Redactor;
use sftpuploader_engine::secrets::LayeredSecrets;

pub use app::{Tui, TuiSetup};
pub use pages::PageId;
pub use theme::Theme;

/// What every page shares: the theme, the Run controls, the log and the
/// Secrets (names and states for Settings; values never leave the store).
pub struct Context {
    pub theme: Theme,
    pub runner: runner::Runner,
    pub log: log::Log,
    pub secrets: LayeredSecrets,
    /// The log redactor, refreshed after a Secret is set.
    pub redactor: Option<Redactor>,
}

/// How often the screen is redrawn while nothing happens (progress arrives
/// about 4 times a second).
const FRAME: Duration = Duration::from_millis(100);

/// Runs the terminal UI on the process terminal until the user quits and
/// returns the exit code: 0, or 2 when it refuses to start (the reason goes
/// to `stderr`, nothing to stdout).
pub fn run_tui(
    inputs: ConfigInputs,
    deps: EngineDeps,
    secrets: LayeredSecrets,
    redactor: Option<Redactor>,
    start_page: PageId,
    stderr: &mut dyn std::io::Write,
) -> u8 {
    let size = match terminal::check_terminal(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
        ratatui::crossterm::terminal::size(),
    ) {
        Ok(size) => size,
        Err(refusal) => {
            let _ = writeln!(stderr, "sftpuploader: {refusal}");
            return ExitCode::ConfigError.code();
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = writeln!(stderr, "sftpuploader: cannot start the runtime: {e}");
            return ExitCode::Internal.code();
        }
    };
    let mut tui = Tui::new(TuiSetup {
        inputs,
        deps,
        secrets,
        redactor,
        runtime: runtime.handle().clone(),
        theme: Theme::from_process(),
        start_page,
        size,
    });
    // Raw mode and the alternate screen; ratatui restores them on panic too.
    let mut terminal = match ratatui::try_init() {
        Ok(terminal) => terminal,
        Err(e) => {
            let _ = writeln!(stderr, "sftpuploader: cannot open the terminal: {e}");
            return ExitCode::ConfigError.code();
        }
    };
    let result = event_loop(&mut terminal, &mut tui);
    ratatui::restore();
    match result {
        Ok(()) => ExitCode::Ok.code(),
        Err(e) => {
            let _ = writeln!(stderr, "sftpuploader: terminal error: {e}");
            ExitCode::Internal.code()
        }
    }
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, tui: &mut Tui) -> std::io::Result<()> {
    while !tui.should_quit() {
        terminal.draw(|frame| tui.render(frame))?;
        if event::poll(FRAME)? {
            tui.handle_event(&event::read()?);
            // Take every queued event before drawing again.
            while event::poll(Duration::ZERO)? {
                tui.handle_event(&event::read()?);
            }
        }
        tui.tick();
    }
    Ok(())
}
