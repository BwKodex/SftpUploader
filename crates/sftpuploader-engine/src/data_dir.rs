//! The Data Directory (docs/spec/state-secrets-config.md): the machine-wide
//! folder holding the Upload State, Staging Areas and the run lock.
//!
//! - [`RunLock`]: one Run at a time per Data Directory, an OS-level exclusive
//!   lock on [`LOCK_FILE`] that the OS releases when the process ends, so it
//!   is never stale. The file holds the holder (pid, user, since) as text.
//! - [`init_data_dir`]: the administrator step (`--init-data-dir`) creating a
//!   directory a group of accounts shares.
//! - [`staging_area`]: where a Run builds its Archives.

use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::run::RunId;

/// The lock file inside the Data Directory.
pub const LOCK_FILE: &str = "run.lock";
/// The folder of Staging Areas inside the Data Directory.
pub const STAGING_DIR: &str = "staging";

/// The Staging Area of one Run: `<data dir>/staging/<run id>`. Removed when
/// the Run ends, or by the recovery of an Abandoned Run.
pub fn staging_area(data_dir: &Path, run_id: RunId) -> PathBuf {
    data_dir.join(STAGING_DIR).join(run_id.to_string())
}

/// Who holds the run lock, as written in the lock file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockHolder {
    pub pid: u32,
    pub user: String,
    pub since: OffsetDateTime,
}

impl fmt::Display for LockHolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let since = self
            .since
            .format(&Rfc3339)
            .unwrap_or_else(|_| "?".to_owned());
        write!(f, "pid {}, user {}, since {since}", self.pid, self.user)
    }
}

impl LockHolder {
    fn to_text(&self) -> String {
        let since = self.since.format(&Rfc3339).unwrap_or_default();
        format!("pid={}\nuser={}\nsince={since}\n", self.pid, self.user)
    }

    fn parse(text: &str) -> Option<Self> {
        let field = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                .map(str::trim)
        };
        Some(Self {
            pid: field("pid")?.parse().ok()?,
            user: field("user")?.to_owned(),
            since: OffsetDateTime::parse(field("since")?, &Rfc3339).ok()?,
        })
    }
}

/// Why the run lock could not be taken.
#[derive(Debug)]
#[non_exhaustive]
pub enum LockError {
    /// Another Run holds it (exit code 4). `holder` is `None` when the lock
    /// file cannot be read (always on Windows, where the lock blocks reads).
    Held { holder: Option<LockHolder> },
    /// The lock file cannot be opened (missing Data Directory, permissions).
    Io(String),
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LockError::Held { holder: Some(h) } => {
                write!(f, "another Run holds the run lock ({h})")
            }
            LockError::Held { holder: None } => f.write_str("another Run holds the run lock"),
            LockError::Io(message) => write!(f, "cannot open the run lock: {message}"),
        }
    }
}

impl std::error::Error for LockError {}

/// The held run lock. Released when dropped (or when the process ends).
#[derive(Debug)]
pub struct RunLock {
    file: File,
    path: PathBuf,
}

impl RunLock {
    /// Takes the run lock of `data_dir` without waiting. The directory must
    /// exist; it is never created here.
    pub fn acquire(data_dir: &Path) -> Result<Self, LockError> {
        let path = data_dir.join(LOCK_FILE);
        let mut file =
            open_lock_file(&path).map_err(|e| LockError::Io(format!("{}: {e}", path.display())))?;
        share_file(&path);
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(LockError::Held {
                    holder: read_holder(&mut file),
                });
            }
            Err(TryLockError::Error(e)) => {
                return Err(LockError::Io(format!("{}: {e}", path.display())));
            }
        }
        let holder = LockHolder {
            pid: std::process::id(),
            user: account_name(),
            since: OffsetDateTime::now_utc(),
        };
        // Diagnostics only: a lock whose holder cannot be written still holds.
        let _ = file
            .set_len(0)
            .and_then(|()| file.rewind())
            .and_then(|()| file.write_all(holder.to_text().as_bytes()))
            .and_then(|()| file.flush());
        Ok(Self { file, path })
    }

    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        // Clear the holder before the OS releases the lock.
        let _ = self.file.set_len(0);
        let _ = self.file.unlock();
    }
}

/// Opens the lock file for writing, creating it; falls back to read-only (an
/// account that can read but not write the file can still lock it).
fn open_lock_file(path: &Path) -> std::io::Result<File> {
    match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
    {
        Ok(file) => Ok(file),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && path.exists() => {
            File::open(path)
        }
        Err(e) => Err(e),
    }
}

fn read_holder(file: &mut File) -> Option<LockHolder> {
    let mut text = String::new();
    file.rewind().ok()?;
    file.read_to_string(&mut text).ok()?;
    LockHolder::parse(&text)
}

/// The account running this process, for the lock file and Run History.
pub(crate) fn account_name() -> String {
    ["USER", "USERNAME", "LOGNAME"]
        .iter()
        .find_map(|var| std::env::var(var).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Gives a file created in the Data Directory the directory's group access:
/// `0660` when the directory is group-writable (an initialised, shared Data
/// Directory), else `0600`. Best effort; only the owner can change it.
/// SQLite gives the `-wal` and `-shm` files the database file's mode.
pub(crate) fn share_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let Some(dir) = path.parent() else { return };
        let (Ok(dir_meta), Ok(meta)) = (std::fs::metadata(dir), std::fs::metadata(path)) else {
            return;
        };
        let mode = if dir_meta.mode() & 0o070 == 0o070 {
            0o660
        } else {
            0o600
        };
        if meta.mode() & 0o777 != mode {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// The group (Unix) or account group (Windows) a Data Directory is shared
/// with when `state.access_group` is unset: `staff` on macOS (every local
/// account), `users` on Linux, the built-in Users group on Windows.
pub fn default_access_group() -> &'static str {
    if cfg!(windows) {
        // BUILTIN\Users by SID, independent of the display language.
        "*S-1-5-32-545"
    } else if cfg!(target_os = "macos") {
        "staff"
    } else {
        "users"
    }
}

/// Why `--init-data-dir` failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum InitError {
    /// The access group does not exist on this machine.
    UnknownGroup(String),
    /// Creating the directory or setting its owner, mode or ACL failed
    /// (usually: not run as an administrator).
    Io(String),
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InitError::UnknownGroup(group) => write!(
                f,
                "no group named '{group}' on this machine; set state.access_group"
            ),
            InitError::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for InitError {}

/// The administrator step: creates `dir` (and its parents) shared with
/// `group` (default [`default_access_group`]) so every account in it can run
/// and share the Upload State, including SQLite's `-wal` and `-shm` files.
///
/// - Linux and macOS: owned by the group, mode `2770` (group read, write
///   and enter; setgid so new files get the group; nothing for others).
/// - Windows: an inheritable Modify ACL entry for the group.
///
/// Running it again on an existing directory reapplies the access.
pub fn init_data_dir(dir: &Path, group: Option<&str>) -> Result<(), InitError> {
    let group = group.unwrap_or(default_access_group());
    #[cfg(unix)]
    let gid = nix::unistd::Group::from_name(group)
        .map_err(|e| InitError::Io(format!("cannot look up group '{group}': {e}")))?
        .ok_or_else(|| InitError::UnknownGroup(group.to_owned()))?
        .gid;
    std::fs::create_dir_all(dir)
        .map_err(|e| InitError::Io(format!("cannot create {}: {e}", dir.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::os::unix::fs::chown(dir, None, Some(gid.as_raw())).map_err(|e| {
            InitError::Io(format!(
                "cannot give {} to group '{group}': {e}",
                dir.display()
            ))
        })?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o2770))
            .map_err(|e| InitError::Io(format!("cannot set the mode of {}: {e}", dir.display())))?;
    }
    #[cfg(windows)]
    {
        let output = std::process::Command::new("icacls")
            .arg(dir)
            .arg("/grant")
            .arg(format!("{group}:(OI)(CI)M"))
            .output()
            .map_err(|e| InitError::Io(format!("cannot run icacls: {e}")))?;
        if !output.status.success() {
            let text = format!(
                "{} {}",
                String::from_utf8_lossy(&output.stdout).trim(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
            return Err(InitError::Io(format!(
                "cannot grant '{group}' access to {}: {}",
                dir.display(),
                text.trim()
            )));
        }
    }
    Ok(())
}
