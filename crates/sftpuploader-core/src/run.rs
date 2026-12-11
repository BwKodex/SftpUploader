//! Run vocabulary shared by the engine and every surface.

use serde::{Deserialize, Serialize};

/// The process exit codes (docs/spec/parity-and-cli.md). Every surface maps a
/// Run to one of these; scheduler samples depend on the numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ExitCode {
    /// 0: everything delivered.
    Ok,
    /// 1: some files or Archives failed (also Dry Run warnings under `--strict`).
    SomeFailed,
    /// 2: configuration or environment error.
    ConfigError,
    /// 3: connect or authentication failed.
    ConnectFailed,
    /// 4: run lock held by another Run.
    LockHeld,
    /// 70: internal error (a caught panic).
    Internal,
    /// 130: cancelled.
    Cancelled,
}

impl ExitCode {
    /// The numeric process exit code.
    pub fn code(self) -> u8 {
        match self {
            ExitCode::Ok => 0,
            ExitCode::SomeFailed => 1,
            ExitCode::ConfigError => 2,
            ExitCode::ConnectFailed => 3,
            ExitCode::LockHeld => 4,
            ExitCode::Internal => 70,
            ExitCode::Cancelled => 130,
        }
    }
}

/// The status of one file in a Run (GLOSSARY "File Outcome").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum FileOutcome {
    Pending,
    Hashing,
    Uploading,
    Verifying,
    Succeeded,
    Failed,
    Skipped,
    Ignored,
}

impl FileOutcome {
    /// Final outcomes end a file's part in the Run.
    pub fn is_final(self) -> bool {
        matches!(
            self,
            FileOutcome::Succeeded
                | FileOutcome::Failed
                | FileOutcome::Skipped
                | FileOutcome::Ignored
        )
    }
}
