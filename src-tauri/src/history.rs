//! The History screen's views of the shared Run History: every Run started
//! on this Data Directory (by any account, the GUI, the terminal UI or the
//! scheduler) and the local per-file Report of one Run.

use serde::{Deserialize, Serialize};
use sftpuploader_engine::state::{RunFileRecord, RunRecord, RunStatus};
use sftpuploader_engine::{ExitCode, FileOutcome, RunId, Totals};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// One Run in the History list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: RunId,
    /// `upload`, `retry`, `scan` (Dry Runs are not recorded).
    pub mode: String,
    pub retry_of: Option<RunId>,
    /// The account that started it.
    pub started_by: String,
    pub machine: String,
    /// RFC 3339.
    pub started_at: String,
    pub finished_at: Option<String>,
    pub state: RunState,
    /// `None` while running or when the Run was abandoned.
    pub exit_code: Option<ExitCode>,
    pub totals: Totals,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum RunState {
    Running,
    Finished,
    /// Its process stopped without finishing (crash, power loss).
    Abandoned,
}

/// One file's outcome in one Run: a line of the local Report (real paths;
/// never exported). Skipped files have no line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RunFileRow {
    pub source: String,
    /// Source-relative path of the file or Archive.
    pub path: String,
    pub outcome: FileOutcome,
    pub reason: Option<String>,
    pub bytes_sent: Option<u64>,
}

fn rfc3339(at: OffsetDateTime) -> String {
    at.format(&Rfc3339).unwrap_or_default()
}

fn exit_code(code: u8) -> Option<ExitCode> {
    [
        ExitCode::Ok,
        ExitCode::SomeFailed,
        ExitCode::ConfigError,
        ExitCode::ConnectFailed,
        ExitCode::LockHeld,
        ExitCode::Internal,
        ExitCode::Cancelled,
    ]
    .into_iter()
    .find(|c| c.code() == code)
}

impl From<RunRecord> for RunSummary {
    fn from(run: RunRecord) -> Self {
        Self {
            run_id: run.run_id,
            mode: run.mode,
            retry_of: run.retry_of,
            started_by: run.started_by,
            machine: run.machine,
            started_at: rfc3339(run.started_at),
            finished_at: run.finished_at.map(rfc3339),
            state: match run.status {
                RunStatus::Running => RunState::Running,
                RunStatus::Finished => RunState::Finished,
                RunStatus::Abandoned => RunState::Abandoned,
            },
            exit_code: run.exit_code.and_then(exit_code),
            totals: run.totals,
        }
    }
}

impl From<RunFileRecord> for RunFileRow {
    fn from(file: RunFileRecord) -> Self {
        Self {
            source: file.source,
            path: file.relative_path,
            outcome: file.outcome,
            reason: file.reason,
            bytes_sent: file.bytes_sent,
        }
    }
}
