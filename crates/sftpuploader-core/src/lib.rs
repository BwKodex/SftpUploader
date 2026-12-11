//! Pure logic for SftpUploader: no network, no database.

pub mod archive;
pub mod config;
pub mod hash;
pub mod manifest;
pub mod mask;
pub mod packaging;
pub mod plan_summary;
pub mod profile;
pub mod restore;
pub mod run;
pub mod zip;

/// The tool version (CalVer `YYYY.M.MICRO`), taken from the workspace
/// `Cargo.toml`. This is the value written as the Manifest `toolVersion` and
/// printed by `sftpuploader --version`.
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");
