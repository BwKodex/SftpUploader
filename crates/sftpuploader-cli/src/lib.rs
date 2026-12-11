//! The headless surface of the `sftpuploader` binary, as a library so tests
//! can drive it with fakes behind the engine seams.

pub mod args;
pub mod console;
pub mod diagnostics;
pub mod dry_run;
pub mod report;
pub mod restore;
pub mod scheduler_samples;
pub mod secrets;
pub mod tui;

mod guard;
pub use guard::run_guarded;

use std::io::Write;
use std::path::{Path, PathBuf};

use std::io::IsTerminal;
use std::time::Duration;

use sftpuploader_core::config::{Config, ConfigInputs, LoadedConfig, Problem, Severity, load};
use sftpuploader_core::profile::{self, ProfileStore};
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::data_dir::{self, LockError, RunLock};
use sftpuploader_engine::logging::{
    self, LogHandle, LogPane, LogSetup, Logging, Redactor, Surface, config_secret_names,
};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, Phase, RunId, RunMode, RunRequest, RunResult};

use crate::console::{Console, console_line, status_line_wanted};
use crate::report::{ReportCollector, default_report_path};

use crate::dry_run::{SourceArg, selection};
use time::format_description::well_known::Rfc3339;

/// The one line a Headless Run prints to stdout, without the newline.
/// `report` is the Report path, `-` when none was written.
pub fn summary_line(result: &RunResult, report: Option<&Path>) -> String {
    format!(
        "succeeded={} skipped={} failed={} exit={} report={}",
        result.totals.succeeded,
        result.totals.skipped,
        result.totals.failed,
        result.exit_code.code(),
        report.map_or_else(|| "-".to_owned(), |p| p.display().to_string()),
    )
}

/// Runs one Headless Run of the config at `config_path` and returns the
/// process exit code. stdout gets only the summary line; everything else
/// (warnings, failed files) goes to `stderr`.
pub fn run_headless(
    config_path: &Path,
    deps: EngineDeps,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    run_headless_in(config_path, deps, None, stdout, stderr)
}

/// [`run_headless`] keeping the Upload State in `data_dir` (no state when
/// `None`). A database the tool cannot use exits 2 before anything runs.
pub fn run_headless_in(
    config_path: &Path,
    deps: EngineDeps,
    data_dir: Option<&Path>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let inputs = ConfigInputs::from_process(
        Some(config_path.to_path_buf()),
        data_dir.map(Path::to_path_buf),
    );
    run_headless_with(&inputs, deps, data_dir, stdout, stderr)
}

/// [`run_headless_in`] with explicit configuration inputs (layers,
/// environment, flags). Configuration errors exit 2 before anything runs;
/// every problem, warnings included, goes to `stderr`.
pub fn run_headless_with(
    inputs: &ConfigInputs,
    deps: EngineDeps,
    data_dir: Option<&Path>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let target = match data_dir {
        Some(dir) => DataDir::Given(dir),
        None => DataDir::None,
    };
    headless_run(
        inputs,
        RunMode::Upload,
        &HeadlessOptions::default(),
        deps,
        target,
        stdout,
        stderr,
    )
}

/// The binary's Headless Run: the Data Directory comes from the
/// configuration (`--data-dir`, `state.path`, else the OS default) and must
/// exist; the Run holds its run lock (exit 4 when another Run does).
/// `sources` (`--source <name>`) narrows the Run to those Sources.
pub fn run_headless_shared(
    inputs: &ConfigInputs,
    sources: &[SourceArg],
    deps: EngineDeps,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    headless_run(
        inputs,
        RunMode::Upload,
        &HeadlessOptions::sources(sources),
        deps,
        DataDir::FromConfig,
        stdout,
        stderr,
    )
}

/// `--retry-failed <run-id>` with the Upload State in `data_dir`: a Headless
/// Run limited to the files that failed in `retry_of`, over its Sources. An
/// unknown Run, one without failed files, or no Upload State (`None`) exits
/// 2 before anything connects. `sources` (`--source <name>`) narrows the
/// retry to those of its Sources.
pub fn retry_failed_with(
    inputs: &ConfigInputs,
    retry_of: RunId,
    sources: &[SourceArg],
    deps: EngineDeps,
    data_dir: Option<&Path>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let target = match data_dir {
        Some(dir) => DataDir::Given(dir),
        None => DataDir::None,
    };
    headless_run(
        inputs,
        RunMode::Retry { retry_of },
        &HeadlessOptions::sources(sources),
        deps,
        target,
        stdout,
        stderr,
    )
}

/// The binary's `--retry-failed <run-id>`: [`retry_failed_with`] on the
/// Data Directory of [`run_headless_shared`], holding the run lock.
pub fn retry_failed_shared(
    inputs: &ConfigInputs,
    retry_of: RunId,
    sources: &[SourceArg],
    deps: EngineDeps,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    headless_run(
        inputs,
        RunMode::Retry { retry_of },
        &HeadlessOptions::sources(sources),
        deps,
        DataDir::FromConfig,
        stdout,
        stderr,
    )
}

/// Where a Headless Run keeps its Upload State, run lock and Reports.
pub enum DataDir<'a> {
    /// Nowhere: no state, no lock, no Report unless asked for (tests and
    /// embedders).
    None,
    Given(&'a Path),
    /// The binary: the configuration's Data Directory, which must exist.
    FromConfig,
}

/// What a Headless Run (or `--retry-failed`) is asked for besides its
/// configuration and mode.
#[derive(Debug, Clone, Default)]
pub struct HeadlessOptions {
    /// `--source <name>`: only these Sources.
    pub sources: Vec<SourceArg>,
    /// `--report <path>`: the Report goes here instead of
    /// `report.directory`.
    pub report: Option<PathBuf>,
}

impl HeadlessOptions {
    pub fn sources(sources: &[SourceArg]) -> Self {
        Self {
            sources: sources.to_vec(),
            report: None,
        }
    }
}

/// A Headless Run (or retry, by `mode`). stdout gets only the summary line;
/// everything else goes to `stderr`. With a Data Directory, or a
/// `--report` path, the Run's Report is written at the end (a Report that
/// cannot be written is a warning: `report=-`, the exit code stays).
pub fn headless_run(
    inputs: &ConfigInputs,
    mode: RunMode,
    options: &HeadlessOptions,
    deps: EngineDeps,
    data_dir: DataDir<'_>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let sources = options.sources.as_slice();
    let loaded = load(inputs);
    for problem in loaded.problems() {
        let _ = writeln!(stderr, "sftpuploader: config {problem}");
    }
    let Ok(config) = loaded.into_config() else {
        return ExitCode::ConfigError.code();
    };
    // `--source <name>=<path>` is for a Dry Run only (parity-and-cli.md).
    if let Some(arg) = sources.iter().find(|a| a.path.is_some()) {
        let _ = writeln!(
            stderr,
            "sftpuploader: --source {}=<path> overrides a Source path only for --dry-run",
            arg.name
        );
        return ExitCode::ConfigError.code();
    }
    let target = data_dir;
    let data_dir = match &target {
        DataDir::None => None,
        DataDir::Given(dir) => Some(dir.to_path_buf()),
        DataDir::FromConfig => Some(config.data_dir()),
    };
    // The lock comes first: the Upload State belongs to whoever holds it.
    let (lock, state) = match data_dir.as_deref().map(open_data_dir).transpose() {
        Ok(Some((lock, state))) => (Some(lock), Some(state)),
        Ok(None) => (None, None),
        Err((code, message)) => {
            let _ = writeln!(stderr, "sftpuploader: {message}");
            return code.code();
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
    let binary = matches!(target, DataDir::FromConfig);
    let logging = headless_logging(&config, &deps, binary, stderr);
    // The binary logs process-wide (engine tasks, panics on any thread);
    // library callers, which may run several Runs, on this thread only.
    let _scope = logging.as_ref().and_then(|(logging, _)| {
        if binary && logging.install_global().is_ok() {
            None
        } else {
            Some(logging.set_default())
        }
    });
    let pane = logging.as_ref().and_then(|(_, handle)| handle.pane());
    let status = binary
        && status_line_wanted(std::io::stderr().is_terminal(), &|name| {
            std::env::var(name).ok()
        });
    let mut console = if status {
        Console::with_status(stderr, terminal_width)
    } else {
        Console::plain(stderr)
    };
    let (report, result) = runtime.block_on(async {
        let mut engine = Engine::new(deps).with_profiles(ProfileStore::for_inputs(inputs));
        if let Some(state) = state {
            engine = engine.with_state(state);
        }
        let mut handle = engine.start(RunRequest {
            mode: mode.clone(),
            sources: selection(sources),
            ..RunRequest::upload(config.clone())
        });
        let cancel = handle.cancel_token();
        let signals = tokio::spawn(async move {
            if interrupted().await {
                cancel.cancel();
            }
        });
        let progress = handle.progress();
        let mut events = handle.events();
        let mut collector = ReportCollector::default();
        let mut status_tick = tokio::time::interval(STATUS_EVERY);
        let mut progress_tick =
            tokio::time::interval_at(tokio::time::Instant::now() + PROGRESS_EVERY, PROGRESS_EVERY);
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Some(event) => {
                        logging::log_run_event(&event);
                        collector.observe(&event);
                    }
                    None => break,
                },
                _ = status_tick.tick(), if console.has_status_line() => {
                    console.status(&logging::status_text(&progress.latest()));
                }
                _ = progress_tick.tick() => {
                    let snapshot = progress.latest();
                    if snapshot.phase == Phase::Uploading {
                        tracing::info!(
                            target: "sftpuploader::progress",
                            "{}",
                            logging::progress_line(&snapshot)
                        );
                    }
                }
            }
            drain(pane.as_ref(), &mut console);
        }
        drain(pane.as_ref(), &mut console);
        console.clear_status();
        signals.abort();
        let result = handle.join().await;
        (collector.finish(&mode, &result), result)
    });
    drop(lock);
    drop(console);

    let report_path = options.report.clone().or_else(|| {
        data_dir
            .as_deref()
            .map(|dir| default_report_path(&config, dir, result.run_id))
    });
    let written = report_path.and_then(|path| {
        match report::write_file(&path, &report.render(config.report.format)) {
            Ok(()) => Some(path),
            Err(e) => {
                let _ = writeln!(stderr, "sftpuploader: warning: the Report: {e}");
                None
            }
        }
    });
    let _ = writeln!(stdout, "{}", summary_line(&result, written.as_deref()));
    let _ = stdout.flush();
    result.exit_code.code()
}

/// Takes the run lock of an existing Data Directory and opens its Upload
/// State.
pub(crate) fn open_data_dir(dir: &Path) -> Result<(RunLock, StateStore), (ExitCode, String)> {
    if !dir.is_dir() {
        return Err((ExitCode::ConfigError, missing_data_dir(dir)));
    }
    let lock = RunLock::acquire(dir).map_err(|e| match e {
        LockError::Held { .. } => (ExitCode::LockHeld, e.to_string()),
        _ => (ExitCode::ConfigError, e.to_string()),
    })?;
    let state = StateStore::open_in(dir).map_err(|e| (ExitCode::ConfigError, e.to_string()))?;
    Ok((lock, state))
}

fn missing_data_dir(dir: &Path) -> String {
    format!(
        "no Data Directory at {dir}; an administrator creates it once with \
         `sftpuploader --init-data-dir`, or use `--data-dir <path>` with a directory \
         this account owns",
        dir = dir.display()
    )
}

/// Resolves when the process is asked to stop: Ctrl+C, or SIGTERM on Unix
/// (what schedulers send). Never resolves if no handler can be installed.
async fn interrupted() -> bool {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let Ok(mut term) = signal(SignalKind::terminate()) else {
            return tokio::signal::ctrl_c().await.is_ok();
        };
        tokio::select! {
            ctrl_c = tokio::signal::ctrl_c() => ctrl_c.is_ok(),
            _ = term.recv() => true,
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await.is_ok()
    }
}

/// `--init-data-dir`: the administrator step creating the shared Data
/// Directory (`--data-dir`/`state.path`, else the OS default) for
/// `state.access_group` (else the OS default group). Exits 2 on failure.
pub fn init_data_dir(inputs: &ConfigInputs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    let loaded = load(inputs);
    for problem in loaded.errors() {
        let _ = writeln!(stderr, "sftpuploader: config {problem}");
    }
    let Ok(config) = loaded.into_config() else {
        return ExitCode::ConfigError.code();
    };
    let dir = config.data_dir();
    let group = config
        .state
        .access_group
        .as_deref()
        .unwrap_or(data_dir::default_access_group());
    match data_dir::init_data_dir(&dir, Some(group)) {
        Ok(()) => {
            let _ = writeln!(
                stdout,
                "Data Directory ready: {} (shared with group {group})",
                dir.display()
            );
            ExitCode::Ok.code()
        }
        Err(e) => {
            let _ = writeln!(stderr, "sftpuploader: {e}");
            ExitCode::ConfigError.code()
        }
    }
}

/// `--list-runs [--limit <n>]` for the Data Directory the configuration
/// selects: the newest `limit` Runs, or all.
pub fn list_runs_with(
    inputs: &ConfigInputs,
    limit: Option<usize>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let loaded = load(inputs);
    for problem in loaded.errors() {
        let _ = writeln!(stderr, "sftpuploader: config {problem}");
    }
    match loaded.into_config() {
        Ok(config) => list_runs_limited(&config.data_dir(), limit, stdout, stderr),
        Err(_) => ExitCode::ConfigError.code(),
    }
}

/// `--list-runs`: prints the Run History of the Data Directory, newest first,
/// as tab-separated lines under a header. Exits 2 when there is no Data
/// Directory or its database cannot be used.
pub fn list_runs(data_dir: &Path, stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    list_runs_limited(data_dir, None, stdout, stderr)
}

/// [`list_runs`], the newest `limit` Runs only.
pub fn list_runs_limited(
    data_dir: &Path,
    limit: Option<usize>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    if !data_dir.is_dir() {
        let _ = writeln!(stderr, "sftpuploader: {}", missing_data_dir(data_dir));
        return ExitCode::ConfigError.code();
    }
    let runs = match StateStore::open_in(data_dir).and_then(|store| store.list_runs()) {
        Ok(runs) => runs,
        Err(e) => {
            let _ = writeln!(stderr, "sftpuploader: {e}");
            return ExitCode::ConfigError.code();
        }
    };
    let _ = writeln!(
        stdout,
        "run_id\tstarted_at\tmode\tstatus\texit\tsucceeded\tskipped\tfailed\tstarted_by"
    );
    for run in runs.into_iter().take(limit.unwrap_or(usize::MAX)) {
        let started = run
            .started_at
            .format(&Rfc3339)
            .unwrap_or_else(|_| "-".to_owned());
        let exit = run
            .exit_code
            .map_or_else(|| "-".to_owned(), |c| c.to_string());
        let _ = writeln!(
            stdout,
            "{}\t{started}\t{}\t{}\t{exit}\t{}\t{}\t{}\t{}",
            run.run_id,
            run.mode,
            run.status,
            run.totals.succeeded,
            run.totals.skipped,
            run.totals.failed,
            run.started_by,
        );
    }
    let _ = stdout.flush();
    ExitCode::Ok.code()
}

/// `--export-run <run-id>`: writes the Report of a past Run (read from the
/// Run History of the configured Data Directory) to `report`, else into
/// `report.directory` under `report.file_name_pattern`, in `report.format`,
/// and prints its path. An unknown or malformed id, or no Data Directory,
/// exits 2.
pub fn export_run(
    inputs: &ConfigInputs,
    run_id: &str,
    report: Option<&Path>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let fail = |stderr: &mut dyn Write, message: String| {
        let _ = writeln!(stderr, "sftpuploader: {message}");
        ExitCode::ConfigError.code()
    };
    let Ok(run_id) = RunId::parse_str(run_id) else {
        return fail(
            stderr,
            format!("{run_id} is not a run id (see --list-runs)"),
        );
    };
    let loaded = load(inputs);
    for problem in loaded.errors() {
        let _ = writeln!(stderr, "sftpuploader: config {problem}");
    }
    let Ok(config) = loaded.into_config() else {
        return ExitCode::ConfigError.code();
    };
    let data_dir = config.data_dir();
    if !data_dir.is_dir() {
        return fail(stderr, missing_data_dir(&data_dir));
    }
    let state = match StateStore::open_in(&data_dir) {
        Ok(state) => state,
        Err(e) => return fail(stderr, e.to_string()),
    };
    let built = match report::Report::from_history(&state, run_id) {
        Ok(built) => built,
        Err(e) => return fail(stderr, e.to_string()),
    };
    let path = report.map_or_else(
        || default_report_path(&config, &data_dir, run_id),
        Path::to_path_buf,
    );
    if let Err(e) = report::write_file(&path, &built.render(config.report.format)) {
        return fail(stderr, e);
    }
    let _ = writeln!(stdout, "{}", path.display());
    ExitCode::Ok.code()
}

/// `--check-connection`: connects once to the configured Destination
/// (authentication, host-key pin, key exchange policy) and prints how.
/// Exit 0 when it worked, 3 when it did not, 2 for configuration errors.
pub fn check_connection(
    inputs: &ConfigInputs,
    deps: EngineDeps,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let loaded = load(inputs);
    for problem in loaded.problems() {
        let _ = writeln!(stderr, "sftpuploader: config {problem}");
    }
    let Ok(config) = loaded.into_config() else {
        return ExitCode::ConfigError.code();
    };
    if config.sftp.host.as_deref().is_none_or(str::is_empty) {
        let _ = writeln!(stderr, "sftpuploader: sftp.host is not set");
        return ExitCode::ConfigError.code();
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = writeln!(stderr, "sftpuploader: cannot start the runtime: {e}");
            return ExitCode::Internal.code();
        }
    };
    let checked = runtime.block_on(sftpuploader_engine::connection::check_connection(
        &*deps.remote,
        &config.sftp,
        &*deps.secrets,
    ));
    match checked {
        Ok(check) => {
            let _ = writeln!(stdout, "{check}");
            ExitCode::Ok.code()
        }
        Err(e) => {
            let _ = writeln!(stderr, "sftpuploader: {e}");
            if let Some(key) = &e.presented_host_key {
                let _ = writeln!(
                    stderr,
                    "sftpuploader: after checking it with the server's administrator, pin it: \
                     sftp.host_key_fingerprint = \"{}\"",
                    key.sha256
                );
            }
            ExitCode::ConnectFailed.code()
        }
    }
}

/// How often the live status line is redrawn.
const STATUS_EVERY: Duration = Duration::from_millis(500);
/// How often the log file gets a `progress:` line while uploading.
const PROGRESS_EVERY: Duration = Duration::from_secs(10);

/// The Headless Run's logging: the file (for the binary, or wherever
/// `logging.directory` says) plus the console queue at `logging.level`
/// (none with `logging.console = never`), redacting the Secrets the Run can
/// read. A log folder that cannot be used is reported and the Run goes on
/// without a file.
fn headless_logging(
    config: &Config,
    deps: &EngineDeps,
    binary: bool,
    stderr: &mut dyn Write,
) -> Option<(Logging, LogHandle)> {
    let env = |name: &str| std::env::var(name).ok();
    let setup = || {
        let redactor = Redactor::from_provider(&*deps.secrets, config_secret_names(Some(config)));
        LogSetup::from_config(Surface::Headless, config, &env).redactor(redactor)
    };
    let mut first = setup();
    if !binary && config.logging.directory.is_none() {
        first = first.no_file();
    }
    let logging = match first.build() {
        Ok(logging) => logging,
        Err(e) => {
            let _ = writeln!(stderr, "sftpuploader: {e}; logging to stderr only");
            setup().no_file().directives(None).build().ok()?
        }
    };
    let handle = logging.handle();
    Some((logging, handle))
}

/// Prints what the pane queue holds.
fn drain(pane: Option<&LogPane>, console: &mut Console<'_>) {
    for record in pane.map(LogPane::drain).unwrap_or_default() {
        console.line(&console_line(&record));
    }
}

fn terminal_width() -> usize {
    ratatui::crossterm::terminal::size().map_or(80, |(w, _)| usize::from(w))
}

/// `--validate-config`: prints every problem to `stdout` (errors first, then
/// warnings) and a count line. Returns 2 when there are errors, else 0.
pub fn validate_config(inputs: &ConfigInputs, stdout: &mut dyn Write) -> u8 {
    let loaded = load(inputs);
    // The profiles the Sources name, once the configuration itself parses.
    let profile_problems = loaded
        .config()
        .map(|config| profile::check_sources(config, &ProfileStore::for_inputs(inputs)))
        .unwrap_or_default();
    let _ = write_validation(&loaded, &profile_problems, stdout);
    let _ = stdout.flush();
    if loaded.has_errors() || !profile_problems.is_empty() {
        ExitCode::ConfigError.code()
    } else {
        ExitCode::Ok.code()
    }
}

fn write_validation(
    loaded: &LoadedConfig,
    extra: &[Problem],
    out: &mut dyn Write,
) -> std::io::Result<()> {
    // Errors first, then warnings.
    let mut problems: Vec<&Problem> = loaded.problems().iter().chain(extra).collect();
    problems.sort_by_key(|p| p.severity != Severity::Error);
    for problem in &problems {
        writeln!(out, "{problem}")?;
    }
    let count = |severity| problems.iter().filter(|p| p.severity == severity).count();
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    let source = loaded
        .machine_config_path()
        .map_or_else(|| "defaults".to_owned(), |p| p.display().to_string());
    writeln!(
        out,
        "config {source}: {}, {}",
        plural(count(Severity::Error), "error"),
        plural(count(Severity::Warning), "warning"),
    )
}
