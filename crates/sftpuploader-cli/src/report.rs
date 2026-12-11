//! The Report of a past Run (GLOSSARY "Report"): its summary and the file
//! outcomes the Run History recorded, as JSON or CSV. It stays local: real
//! paths, never uploaded. The terminal UI's History exports it with `J`
//! (JSON) and `C` (CSV).
//!
//! The Run History keeps no Tool file outcomes and no rows for skipped
//! files (they are only counted in `totals`), so a Report rebuilt from it
//! has an empty `toolFiles` and lists recorded files only.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::Serialize;
use sftpuploader_core::config::{Config, ReportFormat};
use sftpuploader_engine::state::{RunFileRecord, RunRecord, StateStore};
use sftpuploader_engine::{FileOutcome, HistoryError, RunId, Totals};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// The version of the Report layout.
pub const REPORT_VERSION: u32 = 1;

/// One Run's Report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub run: RunRecord,
    pub files: Vec<RunFileRecord>,
}

impl Report {
    /// Reads Run `run_id` and its file outcomes from the Run History.
    pub fn from_history(state: &StateStore, run_id: RunId) -> Result<Report, HistoryError> {
        let run = state.run(run_id)?.ok_or(HistoryError::UnknownRun(run_id))?;
        let files = state.run_files(run_id)?;
        Ok(Report { run, files })
    }

    /// Pretty JSON with a trailing newline.
    pub fn to_json(&self) -> String {
        let run = &self.run;
        let json = JsonReport {
            report_version: REPORT_VERSION,
            run: JsonRun {
                run_id: run.run_id.to_string(),
                mode: &run.mode,
                retry_of: run.retry_of.map(|id| id.to_string()),
                started_by: &run.started_by,
                machine: &run.machine,
                started_at: rfc3339(run.started_at),
                finished_at: run.finished_at.map(rfc3339),
                status: run.status.to_string(),
                exit_code: run.exit_code,
                totals: run.totals,
            },
            files: self
                .files
                .iter()
                .map(|f| JsonFile {
                    source: &f.source,
                    path: &f.relative_path,
                    outcome: f.outcome,
                    reason: f.reason.as_deref(),
                    bytes_sent: f.bytes_sent,
                    upload_time_ms: f.upload_time.map(|d| d.as_millis()),
                })
                .collect(),
            tool_files: Vec::new(),
        };
        let mut text = serde_json::to_string_pretty(&json).expect("a Report serializes");
        text.push('\n');
        text
    }

    /// RFC 4180 CSV (CRLF line ends), one row per file; `Kind` is `File`
    /// (`Tool` rows would carry Tool files, which the Run History lacks).
    pub fn to_csv(&self) -> String {
        let mut out = String::from("Kind,Source,Path,Outcome,Reason,BytesSent,UploadTimeMs\r\n");
        for file in &self.files {
            let outcome = outcome_name(file.outcome);
            let _ = write!(
                out,
                "File,{},{},{},{},{},{}\r\n",
                csv_field(&file.source),
                csv_field(&file.relative_path),
                outcome,
                csv_field(file.reason.as_deref().unwrap_or("")),
                file.bytes_sent.map(|b| b.to_string()).unwrap_or_default(),
                file.upload_time
                    .map(|d| d.as_millis().to_string())
                    .unwrap_or_default(),
            );
        }
        out
    }

    /// The Report in `format`.
    pub fn render(&self, format: ReportFormat) -> String {
        match format {
            ReportFormat::Json => self.to_json(),
            ReportFormat::Csv => self.to_csv(),
        }
    }
}

/// `report.file_name_pattern` with `{runId}` and `{format}` filled in.
pub fn report_file_name(pattern: &str, run_id: RunId, format: ReportFormat) -> String {
    pattern
        .replace("{runId}", &run_id.to_string())
        .replace("{format}", format_extension(format))
}

/// `report.directory`, or `reports` in the Data Directory when unset
/// ("auto": the Data Directory holds the Reports).
pub fn report_directory(config: &Config) -> PathBuf {
    config
        .report
        .directory
        .clone()
        .unwrap_or_else(|| config.data_dir().join("reports"))
}

/// Writes the Report of `run_id` into [`report_directory`] under
/// `report.file_name_pattern` and returns its path.
pub fn export_report(
    config: &Config,
    state: &StateStore,
    run_id: RunId,
    format: ReportFormat,
) -> Result<PathBuf, String> {
    let report = Report::from_history(state, run_id).map_err(|e| e.to_string())?;
    let dir = report_directory(config);
    let path = dir.join(report_file_name(
        &config.report.file_name_pattern,
        run_id,
        format,
    ));
    write_file(&path, &report.render(format))?;
    Ok(path)
}

/// Writes `text` to `path`, creating the folder; the error names the path.
pub fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn format_extension(format: ReportFormat) -> &'static str {
    match format {
        ReportFormat::Json => "json",
        ReportFormat::Csv => "csv",
    }
}

fn rfc3339(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap_or_default()
}

fn outcome_name(outcome: FileOutcome) -> String {
    serde_json::to_value(outcome)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonReport<'a> {
    report_version: u32,
    run: JsonRun<'a>,
    files: Vec<JsonFile<'a>>,
    tool_files: Vec<()>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonRun<'a> {
    run_id: String,
    mode: &'a str,
    retry_of: Option<String>,
    started_by: &'a str,
    machine: &'a str,
    started_at: String,
    finished_at: Option<String>,
    status: String,
    exit_code: Option<u8>,
    totals: Totals,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonFile<'a> {
    source: &'a str,
    path: &'a str,
    outcome: FileOutcome,
    reason: Option<&'a str>,
    bytes_sent: Option<u64>,
    upload_time_ms: Option<u128>,
}
