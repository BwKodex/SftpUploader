//! The headless surface of the `sftpuploader` binary, as a library so tests
//! can drive it with fakes behind the engine seams.

use std::io::Write;
use std::path::Path;

use sftpuploader_core::config::Config;
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, FileOutcome, RunEvent, RunRequest, RunResult};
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
    let state = match data_dir.map(StateStore::open_in).transpose() {
        Ok(state) => state,
        Err(e) => {
            let _ = writeln!(stderr, "sftpuploader: {e}");
            return ExitCode::ConfigError.code();
        }
    };
    let config = match std::fs::read_to_string(config_path)
        .map_err(|e| e.to_string())
        .and_then(|text| Config::from_toml_str(&text).map_err(|e| e.to_string()))
    {
        Ok(config) => config,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "sftpuploader: config {}: {e}",
                config_path.display()
            );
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
    let result = runtime.block_on(async {
        let mut engine = Engine::new(deps);
        if let Some(state) = state {
            engine = engine.with_state(state);
        }
        let mut handle = engine.start(RunRequest::upload(config));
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

/// `--list-runs`: prints the Run History of the Data Directory, newest first,
/// as tab-separated lines under a header. Exits 2 when there is no Data
/// Directory or its database cannot be used.
pub fn list_runs(data_dir: &Path, stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    if !data_dir.is_dir() {
        let _ = writeln!(
            stderr,
            "sftpuploader: no Data Directory at {}",
            data_dir.display()
        );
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
    for run in runs {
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
