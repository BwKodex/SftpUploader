//! Daily log files: `sftpuploader.YYYY-MM-DD.log` (local date), appended to
//! by every process of the account, old ones deleted on each new day.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use time::Date;

const PREFIX: &str = "sftpuploader.";
const SUFFIX: &str = ".log";

/// The file name of the log of `date`.
pub fn log_file_name(date: Date) -> String {
    format!("{PREFIX}{date}{SUFFIX}")
}

/// The date of a log file name; None for any other file.
pub fn log_file_date(name: &str) -> Option<Date> {
    let date = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let format = time::macros::format_description!("[year]-[month]-[day]");
    Date::parse(date, &format).ok()
}

/// Deletes the log files in `dir` older than `retain_days` days before
/// `today` (today counts as one). Other files are left alone. Returns the
/// deleted paths.
pub fn prune_logs(dir: &Path, today: Date, retain_days: u32) -> io::Result<Vec<PathBuf>> {
    let mut deleted = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(date) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(log_file_date)
        else {
            continue;
        };
        if (today - date).whole_days() >= i64::from(retain_days)
            && std::fs::remove_file(&path).is_ok()
        {
            deleted.push(path);
        }
    }
    Ok(deleted)
}

pub(crate) struct DailyFile {
    dir: PathBuf,
    retain_days: u32,
    current: Option<(Date, File)>,
}

impl DailyFile {
    /// Creates the folder (owner-only on Unix) if needed.
    pub(crate) fn new(dir: &Path, retain_days: u32) -> io::Result<Self> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            retain_days,
            current: None,
        })
    }

    /// Appends `line` to the file of `date`, opening it (and pruning old
    /// files) when the date changes.
    pub(crate) fn write(&mut self, date: Date, line: &[u8]) -> io::Result<()> {
        if self.current.as_ref().is_none_or(|(d, _)| *d != date) {
            self.current = None;
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.dir.join(log_file_name(date)))?;
            let _ = prune_logs(&self.dir, date, self.retain_days);
            self.current = Some((date, file));
        }
        let (_, file) = self.current.as_mut().expect("opened above");
        file.write_all(line)
    }
}
