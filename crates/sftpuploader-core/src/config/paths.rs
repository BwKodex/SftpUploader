//! Default locations (docs/spec/delivery.md, state-secrets-config.md).
//!
//! Functions take an environment lookup so tests never depend on the real
//! account.

use std::path::PathBuf;

/// The Machine Config file name in the Data Directory.
pub const MACHINE_CONFIG_FILE: &str = "config.toml";
/// The User Overrides file name in the per-account folder.
pub const USER_OVERRIDES_FILE: &str = "overrides.toml";

/// The OS default Data Directory: `/var/lib/sftpuploader` (Linux),
/// `/Users/Shared/SftpUploader` (macOS), `%ProgramData%\SftpUploader` (Windows).
pub fn default_data_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(env("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()))
            .join("SftpUploader")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Users/Shared/SftpUploader")
    } else {
        PathBuf::from("/var/lib/sftpuploader")
    }
}

/// The per-account folder (Secret Store, its key file, User Overrides, the
/// user's own profiles): `~/.config/sftpuploader` (or
/// `$XDG_CONFIG_HOME/sftpuploader`) on Linux,
/// `~/Library/Application Support/SftpUploader` on macOS,
/// `%APPDATA%\SftpUploader` on Windows. None when the home folder is unknown.
pub fn account_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if cfg!(windows) {
        env("APPDATA").map(|d| PathBuf::from(d).join("SftpUploader"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/SftpUploader"))
    } else {
        env("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("sftpuploader"))
    }
}

/// The per-account log folder (docs/spec/delivery.md):
/// `$XDG_STATE_HOME/sftpuploader/logs` (else `~/.local/state/sftpuploader/logs`)
/// on Linux, `~/Library/Logs/SftpUploader` on macOS,
/// `%LOCALAPPDATA%\SftpUploader\logs` on Windows. None when the home folder
/// is unknown.
pub fn default_log_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if cfg!(windows) {
        env("LOCALAPPDATA").map(|d| PathBuf::from(d).join("SftpUploader").join("logs"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| PathBuf::from(h).join("Library/Logs/SftpUploader"))
    } else {
        env("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .map(|d| d.join("sftpuploader").join("logs"))
    }
}
