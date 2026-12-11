//! Async orchestration and real adapters for SftpUploader.
//!
//! Surfaces use [`Engine::start`] and the returned [`RunHandle`]. The engine
//! reaches the outside world only through the four seams: [`remote::Remote`],
//! [`source::Source`] (built by a [`source::SourceFactory`]), [`clock::Clock`]
//! and [`secrets::SecretProvider`]. `fakes` (feature `test-support`) has an in-memory adapter for each.

mod archives;
pub mod clock;
pub mod connection;
pub mod data_dir;
pub mod diagnostics;
#[cfg(feature = "test-support")]
pub mod fakes;
mod hashing;
pub mod host_key;
pub mod logging;
mod meter;
mod orchestrator;
pub mod remote;
mod run;
pub mod s3;
pub mod secrets;
pub mod sftp;
mod sftp_keys;
pub mod source;
pub mod state;
mod verify;

pub use run::{
    ActiveTransfer, Engine, EngineDeps, HistoryError, Phase, ProgressSnapshot, ProgressWatch,
    RunEvent, RunEvents, RunHandle, RunId, RunMode, RunRequest, RunResult, SourceSelection, Totals,
};
pub use sftpuploader_core::TOOL_VERSION;
pub use sftpuploader_core::run::{ExitCode, FileOutcome};
