//! The headless surface of the `sftpuploader` binary, as a library so tests
//! can drive it with fakes behind the engine seams.

use std::io::Write;
use std::path::Path;

use sftpuploader_core::config::{ConfigInputs, LoadedConfig, Severity, load};
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::{Engine, EngineDeps, FileOutcome, RunEvent, RunRequest, RunResult};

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
    run_headless_with(
        &ConfigInputs::from_process(Some(config_path.to_path_buf()), None),
        deps,
        stdout,
        stderr,
    )
}

/// [`run_headless`] with explicit configuration inputs (layers, environment,
/// flags). Configuration errors exit 2 before anything runs; warnings go to
/// `stderr`.
pub fn run_headless_with(
    inputs: &ConfigInputs,
    deps: EngineDeps,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let loaded = load(inputs);
    for problem in loaded.problems() {
        let _ = writeln!(stderr, "sftpuploader: config {problem}");
    }
    let config = match loaded.into_config() {
        Ok(config) => config,
        Err(_) => return ExitCode::ConfigError.code(),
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
    let result = runtime.block_on(async {
        let mut handle = Engine::new(deps).start(RunRequest::upload(config));
        let mut events = handle.events();
        while let Some(event) = events.recv().await {
            log_event(stderr, &event);
        }
        handle.join().await
    });

    let _ = writeln!(stdout, "{}", summary_line(&result, None));
    let _ = stdout.flush();
    result.exit_code.code()
}

/// Minimal stderr log until the logging ticket brings `tracing`.
fn log_event(stderr: &mut dyn Write, event: &RunEvent) {
    let line = match event {
        RunEvent::Warning { source, message } => match source {
            Some(source) => format!("warning: {source}: {message}"),
            None => format!("warning: {message}"),
        },
        RunEvent::FileOutcome {
            source,
            path,
            outcome: FileOutcome::Failed,
            reason,
            ..
        } => format!(
            "failed: {source}/{path}: {}",
            reason.as_deref().unwrap_or("")
        ),
        RunEvent::ToolFile {
            source,
            name,
            outcome: FileOutcome::Failed,
            reason,
        } => format!(
            "failed: {source}/{name}: {}",
            reason.as_deref().unwrap_or("")
        ),
        _ => return,
    };
    let _ = writeln!(stderr, "{line}");
}

/// `--validate-config`: prints every problem to `stdout` (errors first, then
/// warnings) and a count line. Returns 2 when there are errors, else 0.
pub fn validate_config(inputs: &ConfigInputs, stdout: &mut dyn Write) -> u8 {
    let loaded = load(inputs);
    let _ = write_validation(&loaded, stdout);
    let _ = stdout.flush();
    if loaded.has_errors() {
        ExitCode::ConfigError.code()
    } else {
        ExitCode::Ok.code()
    }
}

fn write_validation(loaded: &LoadedConfig, out: &mut dyn Write) -> std::io::Result<()> {
    for problem in loaded.problems() {
        writeln!(out, "{problem}")?;
    }
    let count = |severity| {
        loaded
            .problems()
            .iter()
            .filter(|p| p.severity == severity)
            .count()
    };
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    let where_ = loaded
        .machine_config_path()
        .map_or_else(|| "defaults".to_owned(), |p| p.display().to_string());
    writeln!(
        out,
        "config {where_}: {}, {}",
        plural(count(Severity::Error), "error"),
        plural(count(Severity::Warning), "warning"),
    )
}
