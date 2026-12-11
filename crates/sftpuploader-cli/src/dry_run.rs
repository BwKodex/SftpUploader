//! `--dry-run` (docs/spec/packaging.md, "Dry Run and Plan Summary") and the
//! `--source <name>[=<path>]` values it shares with Headless Runs.
//!
//! stdout carries the Plan Summary (pretty JSON, so two of them compare with
//! plain `diff`); stderr carries warnings and one closing line
//! `dry-run: sources=N warnings=N exit=N report=<path|->`. The per-file
//! Report, with real paths, is written only where `--report <path>` says.
//! Offline: no Data Directory, run lock, connection or Secret is needed.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use sftpuploader_core::config::{Config, ConfigInputs, SourceType, load};
use sftpuploader_core::plan_summary::{PlanWarning, PlannedFile};
use sftpuploader_core::profile::ProfileStore;
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunMode, RunRequest, SourceSelection};

/// One `--source` value: a Source name, optionally with `=<path>` (Dry Run
/// only) to plan a copy of its data elsewhere instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceArg {
    pub name: String,
    pub path: Option<PathBuf>,
}

impl SourceArg {
    /// Splits `name=path` at the first `=`.
    pub fn parse(value: &str) -> Self {
        match value.split_once('=') {
            Some((name, path)) => Self {
                name: name.to_owned(),
                path: Some(PathBuf::from(path)),
            },
            None => Self {
                name: value.to_owned(),
                path: None,
            },
        }
    }
}

/// The Sources a Run covers: every enabled one when no `--source` is given.
pub fn selection(sources: &[SourceArg]) -> SourceSelection {
    if sources.is_empty() {
        SourceSelection::All
    } else {
        let mut names: Vec<String> = Vec::new();
        for arg in sources {
            if !names.contains(&arg.name) {
                names.push(arg.name.clone());
            }
        }
        SourceSelection::Only(names)
    }
}

/// Applies `--source <name>=<path>`: the Source becomes a directory Source
/// at `path` for this Run. An unknown name is an error message.
pub fn apply_overrides(config: &mut Config, sources: &[SourceArg]) -> Result<(), String> {
    for arg in sources {
        let Some(source) = config.source.iter_mut().find(|s| s.name == arg.name) else {
            return Err(format!("no Source named '{}'", arg.name));
        };
        if let Some(path) = &arg.path {
            source.source_type = SourceType::Directory;
            source.directory = Some(path.clone());
        }
    }
    Ok(())
}

/// What `--dry-run` was given besides the configuration.
#[derive(Debug, Clone, Default)]
pub struct DryRunOptions {
    pub sources: Vec<SourceArg>,
    /// `--strict`: any plan warning exits 1.
    pub strict: bool,
    /// `--report <path>`: where the local per-file Report goes.
    pub report: Option<PathBuf>,
}

/// The per-file Report file of a Dry Run.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReportFile<'a> {
    sources: Vec<ReportSource<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReportSource<'a> {
    source: &'a str,
    files: &'a [PlannedFile],
}

/// Runs `--dry-run` and returns the process exit code.
pub fn dry_run(
    inputs: &ConfigInputs,
    options: &DryRunOptions,
    deps: EngineDeps,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let loaded = load(inputs);
    for problem in loaded.problems() {
        let _ = writeln!(stderr, "sftpuploader: config {problem}");
    }
    let Ok(mut config) = loaded.into_config() else {
        return ExitCode::ConfigError.code();
    };
    if let Err(message) = apply_overrides(&mut config, &options.sources) {
        let _ = writeln!(stderr, "sftpuploader: {message}");
        return ExitCode::ConfigError.code();
    }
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
    let engine = Engine::new(deps).with_profiles(ProfileStore::for_inputs(inputs));
    let request = RunRequest {
        config,
        mode: RunMode::DryRun,
        sources: selection(&options.sources),
    };
    let (result, summary, report) = runtime.block_on(async {
        let mut handle = engine.start(request);
        let mut events = handle.events();
        let mut summary = None;
        let mut report: Vec<(String, Vec<PlannedFile>)> = Vec::new();
        while let Some(event) = events.recv().await {
            match event {
                RunEvent::Warning { source, message } => {
                    let _ = match source {
                        Some(source) => writeln!(stderr, "warning: {source}: {message}"),
                        None => writeln!(stderr, "warning: {message}"),
                    };
                }
                RunEvent::SourcePlanned { source, files } => report.push((source, files)),
                RunEvent::PlanSummary { summary: s } => summary = Some(s),
                _ => {}
            }
        }
        (handle.join().await, summary, report)
    });

    let mut exit = result.exit_code;
    let mut warnings = 0;
    let mut written: Option<&Path> = None;
    if let Some(summary) = &summary {
        for warning in &summary.warnings {
            let _ = writeln!(stderr, "warning: {}", describe(warning));
        }
        warnings = summary.warnings.len();
        let _ = stdout.write_all(summary.to_json().as_bytes());
        let _ = stdout.flush();
        if options.strict && summary.has_warnings() && exit == ExitCode::Ok {
            exit = ExitCode::SomeFailed;
        }
        if let Some(path) = &options.report {
            match write_report(path, &report) {
                Ok(()) => written = Some(path),
                Err(e) => {
                    let _ = writeln!(
                        stderr,
                        "sftpuploader: cannot write the Report {}: {e}",
                        path.display()
                    );
                    if exit == ExitCode::Ok {
                        exit = ExitCode::ConfigError;
                    }
                }
            }
        }
    }
    let _ = writeln!(
        stderr,
        "dry-run: sources={} warnings={warnings} exit={} report={}",
        summary.as_ref().map_or(0, |s| s.sources.len()),
        exit.code(),
        written.map_or_else(|| "-".to_owned(), |p| p.display().to_string()),
    );
    exit.code()
}

fn write_report(path: &Path, report: &[(String, Vec<PlannedFile>)]) -> std::io::Result<()> {
    let file = ReportFile {
        sources: report
            .iter()
            .map(|(source, files)| ReportSource { source, files })
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&file).map_err(std::io::Error::other)?;
    text.push('\n');
    std::fs::write(path, text)
}

/// One stderr line per plan warning (masked, like the summary).
fn describe(warning: &PlanWarning) -> String {
    match warning {
        PlanWarning::LargeFiles {
            source,
            threshold_mib,
            files,
            largest_bytes,
            ..
        } => format!(
            "{source}: {files} file(s) above {threshold_mib} MiB planned into Archives \
             (largest {largest_bytes} bytes)"
        ),
        PlanWarning::NameCollision {
            source,
            shape,
            archives,
        } => format!("{source}: {archives} Archives would collide as {shape} (NameCollision)"),
    }
}
