//! Pure logic for SftpUploader: no network, no database.

/// The tool version (CalVer `YYYY.M.MICRO`), taken from the workspace
/// `Cargo.toml`. This is the value written as the Manifest `toolVersion` and
/// printed by `sftpuploader --version`.
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");
