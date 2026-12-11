//! Caught panics (docs/spec/delivery.md, parity-and-cli.md exit code 70).

use std::panic::UnwindSafe;

use sftpuploader_core::run::ExitCode;

/// Runs `body` and returns its exit code, or 70 when it panics. The panic
/// itself is logged by the hook `sftpuploader_engine::logging::install_panic_hook`
/// installs.
pub fn run_guarded(body: impl FnOnce() -> u8 + UnwindSafe) -> u8 {
    std::panic::catch_unwind(body).unwrap_or(ExitCode::Internal.code())
}
