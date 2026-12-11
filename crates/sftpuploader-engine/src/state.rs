//! The Upload State: one SQLite database in WAL mode holding the latest known
//! state of every uploaded file and Archive, plus the Run History
//! (docs/spec/state-secrets-config.md).
//!
//! Every write goes through one writer thread fed by a channel. It commits a
//! batch at 200 rows or 250 ms, whichever comes first, and whenever a caller
//! asks with [`StateStore::flush`]. Reads use short-lived connections of their
//! own, so they see what has been committed, not what is still queued.
//!
//! Losing the database costs a re-upload, never correctness: a write that
//! fails is reported by the next flush and otherwise forgotten.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sftpuploader_core::hash::Sha256Hasher;
use sftpuploader_core::manifest::compare_paths;
use sftpuploader_core::run::FileOutcome;
use time::OffsetDateTime;
use tokio::sync::oneshot;

use crate::run::{RunId, Totals};

/// The database file inside the Data Directory.
pub const DATABASE_FILE: &str = "state.db";

/// A batch commits once it holds this many rows...
pub const BATCH_ROWS: usize = 200;
/// ...or once its first row has waited this long.
pub const BATCH_WAIT: Duration = Duration::from_millis(250);
/// Writes queued for the writer thread at most. When SQLite falls behind (a
/// very fast Destination), queuing waits instead of growing the heap.
const QUEUE_OPS: usize = 4_096;
const BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// Forward-only migrations; entry `i` takes the schema from version `i` to
/// `i + 1`. Never edit a released entry: append a new one.
const MIGRATIONS: &[&str] = &[
    // 1: files, runs, run_files.
    r#"
    CREATE TABLE files (
        destination   TEXT    NOT NULL,
        remote_path   TEXT    NOT NULL,
        source        TEXT    NOT NULL,
        relative_path TEXT    NOT NULL,
        kind          TEXT    NOT NULL,
        size          INTEGER NOT NULL,
        modified_ns   INTEGER,
        sha256        BLOB    NOT NULL,
        member_digest BLOB,
        direct_upload INTEGER NOT NULL,
        last_run_id   TEXT    NOT NULL,
        uploaded_ns   INTEGER NOT NULL,
        PRIMARY KEY (destination, remote_path, source, relative_path)
    ) WITHOUT ROWID;
    CREATE TABLE runs (
        run_id       TEXT    PRIMARY KEY,
        mode         TEXT    NOT NULL,
        retry_of     TEXT,
        started_by   TEXT    NOT NULL,
        machine      TEXT    NOT NULL,
        started_ns   INTEGER NOT NULL,
        heartbeat_ns INTEGER,
        finished_ns  INTEGER,
        status       TEXT    NOT NULL,
        exit_code    INTEGER,
        succeeded    INTEGER NOT NULL DEFAULT 0,
        skipped      INTEGER NOT NULL DEFAULT 0,
        failed       INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX runs_by_start ON runs (started_ns);
    CREATE TABLE run_files (
        run_id         TEXT    NOT NULL,
        source         TEXT    NOT NULL,
        relative_path  TEXT    NOT NULL,
        outcome        TEXT    NOT NULL,
        reason         TEXT,
        bytes_sent     INTEGER,
        upload_time_ms INTEGER,
        PRIMARY KEY (run_id, source, relative_path)
    ) WITHOUT ROWID;
    "#,
    // 2: in-flight files (for crash recovery) and cancel requests.
    r#"
    ALTER TABLE runs ADD COLUMN cancel_requested_ns INTEGER;
    CREATE TABLE in_flight (
        run_id        TEXT NOT NULL,
        source        TEXT NOT NULL,
        relative_path TEXT NOT NULL,
        destination   TEXT NOT NULL,
        partial_path  TEXT,
        PRIMARY KEY (run_id, source, relative_path)
    ) WITHOUT ROWID;
    "#,
    // 3: when a stored file was first found Missing from its Source.
    r#"
    ALTER TABLE files ADD COLUMN missing_since_ns INTEGER;
    "#,
    // 4: Moved Away files (Post-upload Move).
    r#"
    ALTER TABLE files ADD COLUMN moved_away INTEGER NOT NULL DEFAULT 0;
    "#,
];

/// Reason recorded for the in-flight files of an Abandoned Run.
pub const ABANDONED_REASON: &str = "Run abandoned";

/// Why the Upload State cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StateError {
    /// The database was written by a newer tool; it is never downgraded.
    TooNew { found: u32, supported: u32 },
    /// SQLite or file-system trouble.
    Database(String),
    /// The writer thread has stopped.
    WriterGone,
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateError::TooNew { found, supported } => write!(
                f,
                "the Upload State has schema version {found}, newer than this tool supports \
                 ({supported}); use a newer SftpUploader"
            ),
            StateError::Database(message) => write!(f, "Upload State: {message}"),
            StateError::WriterGone => write!(f, "the Upload State writer has stopped"),
        }
    }
}

impl std::error::Error for StateError {}

impl From<rusqlite::Error> for StateError {
    fn from(e: rusqlite::Error) -> Self {
        StateError::Database(e.to_string())
    }
}

/// The identity of a file or Archive in the Upload State.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileKey {
    /// `host:port` of the SFTP server.
    pub destination: String,
    /// The Source's Remote Path on that server.
    pub remote_path: String,
    /// The Source name.
    pub source: String,
    /// Source-relative path, forward slashes.
    pub relative_path: String,
}

/// What was stored for one file or Archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredKind {
    File,
    Archive,
}

/// The latest known delivered state of one file or Archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileState {
    pub kind: StoredKind,
    /// Uploaded size in bytes.
    pub size: u64,
    /// The Source's modified time when it was delivered (`None` for Archives
    /// or when it could not be stored).
    pub modified: Option<OffsetDateTime>,
    /// SHA-256 of the uploaded bytes, lower-case hex.
    pub sha256: String,
    /// For Archives: [`archive_member_digest`] of the member list.
    pub member_digest: Option<String>,
    pub direct_upload: bool,
    /// The Run that delivered it.
    pub run_id: RunId,
    pub uploaded_at: OffsetDateTime,
    /// Moved Away: it left its Source through a Post-upload Move (it stays
    /// in the Manifest and is never Missing).
    pub moved_away: bool,
}

/// Where a Run is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Running,
    Finished,
    /// Set by the recovery of crashed Runs (stale heartbeat).
    Abandoned,
}

impl RunStatus {
    fn as_str(self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::Finished => "finished",
            RunStatus::Abandoned => "abandoned",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "finished" => RunStatus::Finished,
            "abandoned" => RunStatus::Abandoned,
            _ => RunStatus::Running,
        }
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One Run in the Run History.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub run_id: RunId,
    /// `upload`, `dryRun`, `scan` or `retry`.
    pub mode: String,
    pub retry_of: Option<RunId>,
    /// The account that started it.
    pub started_by: String,
    pub machine: String,
    pub started_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
    pub status: RunStatus,
    pub exit_code: Option<u8>,
    pub totals: Totals,
}

/// One file's outcome in one Run. Skipped files are counted in the Run's
/// totals but get no row of their own (it would grow the history by every
/// unchanged file on every Run).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFileRecord {
    pub source: String,
    pub relative_path: String,
    pub outcome: FileOutcome,
    pub reason: Option<String>,
    pub bytes_sent: Option<u64>,
    pub upload_time: Option<Duration>,
}

/// A file a Run has started to upload and not yet delivered. Kept until it
/// succeeds, so the recovery of a crashed or cancelled Run can retry it and
/// remove its leftover partial file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlight {
    /// `host:port` of the SFTP server.
    pub destination: String,
    pub source: String,
    pub relative_path: String,
    /// The `.part` file on the server (`None` for direct uploads, whose
    /// target is never deleted).
    pub partial_path: Option<String>,
}

/// What [`StateStore::recover_abandoned`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recovery {
    /// Runs just marked Abandoned.
    pub abandoned: Vec<RunId>,
    /// In-flight files of ended Runs (abandoned, cancelled or failed), now
    /// forgotten: their partial files should be removed, best effort.
    pub leftovers: Vec<(RunId, InFlight)>,
}

/// Counters for the scale targets (fewer than one commit per ten files).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StateStats {
    /// Committed write transactions.
    pub commits: u64,
    /// Rows written by those transactions.
    pub rows: u64,
}

/// The Upload State of one Data Directory. Cheap to clone; the writer thread
/// stops (after a final commit) when the last clone is dropped.
#[derive(Clone)]
pub struct StateStore {
    inner: Arc<Inner>,
}

struct Inner {
    path: PathBuf,
    tx: Mutex<Option<mpsc::SyncSender<Op>>>,
    counters: Arc<Counters>,
    writer: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct Counters {
    commits: AtomicU64,
    rows: AtomicU64,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Ok(mut tx) = self.tx.lock() {
            tx.take();
        }
        if let Some(handle) = self.writer.lock().ok().and_then(|mut w| w.take()) {
            let _ = handle.join();
        }
    }
}

impl StateStore {
    /// The schema version this tool writes.
    pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

    /// Opens (creating and migrating if needed) `state.db` in `data_dir`.
    pub fn open_in(data_dir: &Path) -> Result<Self, StateError> {
        Self::open(&data_dir.join(DATABASE_FILE))
    }

    /// Opens (creating and migrating if needed) the database at `path`.
    /// A database from a newer tool is refused with [`StateError::TooNew`].
    pub fn open(path: &Path) -> Result<Self, StateError> {
        let mut db = Connection::open(path)?;
        // Before the -wal and -shm files exist: SQLite gives them this mode.
        crate::data_dir::share_file(path);
        db.busy_timeout(BUSY_TIMEOUT)?;
        check_version(&db)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        migrate(&mut db)?;

        let (tx, rx) = mpsc::sync_channel(QUEUE_OPS);
        let counters = Arc::new(Counters::default());
        let writer = {
            let counters = counters.clone();
            std::thread::Builder::new()
                .name("upload-state-writer".to_owned())
                .spawn(move || Writer::new(db, counters).run(rx))
                .map_err(|e| StateError::Database(format!("cannot start the writer: {e}")))?
        };
        Ok(Self {
            inner: Arc::new(Inner {
                path: path.to_owned(),
                tx: Mutex::new(Some(tx)),
                counters,
                writer: Mutex::new(Some(writer)),
            }),
        })
    }

    /// The database file.
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    pub fn stats(&self) -> StateStats {
        StateStats {
            commits: self.inner.counters.commits.load(Ordering::Relaxed),
            rows: self.inner.counters.rows.load(Ordering::Relaxed),
        }
    }

    // ----- writes (queued; committed in batches) -----

    /// Records the start of a Run (status Running).
    pub fn record_run_started(&self, run: &RunRecord) {
        self.send(Op::Row(Row::RunStarted(run.clone())));
    }

    /// Records how a Run ended (status Finished).
    pub fn record_run_finished(
        &self,
        run_id: RunId,
        finished_at: OffsetDateTime,
        exit_code: u8,
        totals: Totals,
    ) {
        self.send(Op::Row(Row::RunFinished {
            run_id,
            finished_at,
            exit_code,
            totals,
        }));
    }

    /// Records that `key` now holds `state` on the server.
    pub fn record_file(&self, key: &FileKey, state: &FileState) {
        self.send(Op::Row(Row::File(key.clone(), state.clone())));
    }

    /// Records what one Source holds now (`present`: relative paths of its
    /// files and Archives). Every other stored entry of it is Missing from
    /// `at` on (unless it already was), an entry present again is no longer
    /// Missing, and entries Missing since before `forget_before` are
    /// forgotten (so they upload again if they come back).
    pub fn record_listing(
        &self,
        destination: &str,
        remote_path: &str,
        source: &str,
        present: Arc<HashSet<String>>,
        at: OffsetDateTime,
        forget_before: OffsetDateTime,
    ) {
        self.send(Op::Row(Row::Listing {
            destination: destination.to_owned(),
            remote_path: remote_path.to_owned(),
            source: source.to_owned(),
            present,
            at_ns: nanos(at).unwrap_or(0),
            forget_before_ns: nanos(forget_before).unwrap_or(i64::MIN),
        }));
    }

    /// Records that `key` left its Source through a Post-upload Move (it is
    /// Moved Away until it shows up in the Source again).
    pub fn record_moved_away(&self, key: &FileKey) {
        self.send(Op::Row(Row::MovedAway(key.clone())));
    }

    /// Records one file's outcome in a Run.
    pub fn record_run_file(&self, run_id: RunId, file: &RunFileRecord) {
        self.send(Op::Row(Row::RunFile(run_id, file.clone())));
    }

    /// Records that a running Run is alive at `at` (see
    /// [`recover_abandoned`](Self::recover_abandoned)).
    pub fn record_heartbeat(&self, run_id: RunId, at: OffsetDateTime) {
        self.send(Op::Row(Row::Heartbeat(run_id, at)));
    }

    /// Records that `run_id` has started uploading a file.
    pub fn record_in_flight(&self, run_id: RunId, file: &InFlight) {
        self.send(Op::Row(Row::InFlight(run_id, file.clone())));
    }

    /// Records that a file is no longer in flight (it was delivered).
    pub fn clear_in_flight(&self, run_id: RunId, source: &str, relative_path: &str) {
        self.send(Op::Row(Row::ClearInFlight(
            run_id,
            source.to_owned(),
            relative_path.to_owned(),
        )));
    }

    /// Crash recovery; call only while holding the run lock. Marks every
    /// other Running Run whose last heartbeat (or start) is older than
    /// `stale_after` before `now` Abandoned: its in-flight files become
    /// Failed ("Run abandoned") and its totals are counted from its file
    /// outcomes. Returns those Runs and the in-flight files of every ended
    /// Run, which are forgotten here so they are cleaned up once.
    pub async fn recover_abandoned(
        &self,
        now: OffsetDateTime,
        stale_after: Duration,
        current: RunId,
    ) -> Result<Recovery, StateError> {
        let stale = i64::try_from(stale_after.as_nanos()).unwrap_or(i64::MAX);
        let (reply, done) = oneshot::channel();
        self.send(Op::Recover {
            cutoff_ns: nanos(now).unwrap_or(i64::MAX).saturating_sub(stale),
            current,
            reply,
        });
        done.await.unwrap_or(Err(StateError::WriterGone))
    }

    /// Asks a Running Run, possibly in another process, to cancel; it sees
    /// the request within `state.cancel_poll_seconds`. Returns false when no
    /// such Run is running.
    pub async fn request_cancel(
        &self,
        run_id: RunId,
        at: OffsetDateTime,
    ) -> Result<bool, StateError> {
        let (reply, done) = oneshot::channel();
        self.send(Op::RequestCancel {
            run_id,
            at_ns: nanos(at).unwrap_or(0),
            reply,
        });
        done.await.unwrap_or(Err(StateError::WriterGone))
    }

    /// Commits everything queued so far. Returns the first write error since
    /// the previous flush, if any.
    pub async fn flush(&self) -> Result<(), StateError> {
        let (reply, done) = oneshot::channel();
        self.send(Op::Flush(reply));
        done.await.unwrap_or(Err(StateError::WriterGone))
    }

    /// [`flush`](Self::flush) for synchronous callers (not inside a Tokio
    /// runtime).
    pub fn flush_blocking(&self) -> Result<(), StateError> {
        let (reply, done) = oneshot::channel();
        self.send(Op::Flush(reply));
        done.blocking_recv().unwrap_or(Err(StateError::WriterGone))
    }

    /// Deletes finished Runs (and their file outcomes) that finished before
    /// `before`. Per-file state is pruned by
    /// [`record_listing`](Self::record_listing) only. Returns the Runs deleted.
    pub async fn prune_history(&self, before: OffsetDateTime) -> Result<u64, StateError> {
        let (reply, done) = oneshot::channel();
        self.send(Op::Prune {
            before_ns: nanos(before).unwrap_or(i64::MIN),
            reply,
        });
        done.await.unwrap_or(Err(StateError::WriterGone))
    }

    fn send(&self, op: Op) {
        // A stopped writer means the state is lost for this Run; the next
        // flush reports it.
        if let Ok(tx) = self.inner.tx.lock()
            && let Some(tx) = tx.as_ref()
        {
            let _ = tx.send(op);
        }
    }

    // ----- reads (committed data only) -----

    fn reader(&self) -> Result<Connection, StateError> {
        let db = Connection::open_with_flags(
            &self.inner.path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(BUSY_TIMEOUT)?;
        Ok(db)
    }

    /// The stored state of one file or Archive.
    pub fn file_state(&self, key: &FileKey) -> Result<Option<FileState>, StateError> {
        let db = self.reader()?;
        let mut stmt = db.prepare(&format!(
            "SELECT {FILE_COLUMNS} FROM files \
             WHERE destination = ?1 AND remote_path = ?2 AND source = ?3 AND relative_path = ?4"
        ))?;
        Ok(stmt
            .query_row(
                params![
                    key.destination,
                    key.remote_path,
                    key.source,
                    key.relative_path
                ],
                |row| file_state_from(row, 0),
            )
            .optional()?)
    }

    /// Every stored file and Archive of one Source at one Destination and
    /// Remote Path, by relative path.
    pub fn source_files(
        &self,
        destination: &str,
        remote_path: &str,
        source: &str,
    ) -> Result<HashMap<String, FileState>, StateError> {
        let db = self.reader()?;
        let mut stmt = db.prepare(&format!(
            "SELECT relative_path, {FILE_COLUMNS} FROM files \
             WHERE destination = ?1 AND remote_path = ?2 AND source = ?3"
        ))?;
        let rows = stmt.query_map(params![destination, remote_path, source], |row| {
            Ok((row.get::<_, String>(0)?, file_state_from(row, 1)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The Run History, newest first.
    pub fn list_runs(&self) -> Result<Vec<RunRecord>, StateError> {
        let db = self.reader()?;
        let mut stmt = db.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM runs ORDER BY started_ns DESC, run_id"
        ))?;
        let rows = stmt.query_map([], run_record_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// One Run of the Run History, if it is there.
    pub fn run(&self, run_id: RunId) -> Result<Option<RunRecord>, StateError> {
        let db = self.reader()?;
        Ok(db
            .query_row(
                &format!("SELECT {RUN_COLUMNS} FROM runs WHERE run_id = ?1"),
                params![run_id.to_string()],
                run_record_from,
            )
            .optional()?)
    }

    /// Whether someone asked `run_id` to cancel ([`request_cancel`](Self::request_cancel)).
    pub fn cancel_requested(&self, run_id: RunId) -> Result<bool, StateError> {
        let db = self.reader()?;
        Ok(db
            .query_row(
                "SELECT cancel_requested_ns IS NOT NULL FROM runs WHERE run_id = ?1",
                params![run_id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// The files `run_id` is uploading now (committed in-flight records),
    /// by Source then path.
    pub fn in_flight(&self, run_id: RunId) -> Result<Vec<InFlight>, StateError> {
        let db = self.reader()?;
        let mut stmt = db.prepare(
            "SELECT destination, source, relative_path, partial_path FROM in_flight \
             WHERE run_id = ?1",
        )?;
        let rows = stmt.query_map(params![run_id.to_string()], |row| {
            Ok(InFlight {
                destination: row.get(0)?,
                source: row.get(1)?,
                relative_path: row.get(2)?,
                partial_path: row.get(3)?,
            })
        })?;
        let mut files: Vec<InFlight> = rows.collect::<Result<_, _>>()?;
        files.sort_by(|a, b| {
            a.source
                .cmp(&b.source)
                .then_with(|| compare_paths(&a.relative_path, &b.relative_path))
        });
        Ok(files)
    }

    /// The recorded file outcomes of one Run, by Source then path.
    pub fn run_files(&self, run_id: RunId) -> Result<Vec<RunFileRecord>, StateError> {
        let db = self.reader()?;
        let mut stmt = db.prepare(
            "SELECT source, relative_path, outcome, reason, bytes_sent, upload_time_ms \
             FROM run_files WHERE run_id = ?1",
        )?;
        let rows = stmt.query_map(params![run_id.to_string()], |row| {
            Ok(RunFileRecord {
                source: row.get(0)?,
                relative_path: row.get(1)?,
                outcome: outcome_from(&row.get::<_, String>(2)?),
                reason: row.get(3)?,
                bytes_sent: row.get(4)?,
                upload_time: row.get::<_, Option<u64>>(5)?.map(Duration::from_millis),
            })
        })?;
        let mut files: Vec<RunFileRecord> = rows.collect::<Result<_, _>>()?;
        files.sort_by(|a, b| {
            a.source
                .cmp(&b.source)
                .then_with(|| compare_paths(&a.relative_path, &b.relative_path))
        });
        Ok(files)
    }
}

const RUN_COLUMNS: &str = "run_id, mode, retry_of, started_by, machine, started_ns, \
                           finished_ns, status, exit_code, succeeded, skipped, failed";

fn run_record_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRecord> {
    Ok(RunRecord {
        run_id: uuid_from(row, 0)?,
        mode: row.get(1)?,
        retry_of: row
            .get::<_, Option<String>>(2)?
            .and_then(|s| RunId::parse_str(&s).ok()),
        started_by: row.get(3)?,
        machine: row.get(4)?,
        started_at: time_from(row.get(5)?),
        finished_at: row.get::<_, Option<i64>>(6)?.map(time_from),
        status: RunStatus::parse(&row.get::<_, String>(7)?),
        exit_code: row.get(8)?,
        totals: Totals {
            succeeded: row.get(9)?,
            skipped: row.get(10)?,
            failed: row.get(11)?,
        },
    })
}

/// A digest of an Archive's member list (paths, sizes, hashes), independent
/// of the order given. A changed, added or removed member changes it, so the
/// Archive is uploaded again.
pub fn archive_member_digest<'a>(
    members: impl IntoIterator<Item = (&'a str, u64, &'a str)>,
) -> String {
    let mut members: Vec<_> = members.into_iter().collect();
    members.sort_by(|a, b| compare_paths(a.0, b.0));
    let mut hasher = Sha256Hasher::new();
    for (path, size, sha256) in members {
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update(size.to_string().as_bytes());
        hasher.update(b"\0");
        hasher.update(sha256.to_ascii_lowercase().as_bytes());
        hasher.update(b"\n");
    }
    hasher.finish_hex()
}

// ----- schema -----

fn user_version(db: &Connection) -> Result<u32, StateError> {
    Ok(db.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

fn check_version(db: &Connection) -> Result<u32, StateError> {
    let found = user_version(db)?;
    if found > StateStore::SCHEMA_VERSION {
        return Err(StateError::TooNew {
            found,
            supported: StateStore::SCHEMA_VERSION,
        });
    }
    Ok(found)
}

fn migrate(db: &mut Connection) -> Result<(), StateError> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Re-read under the write lock: another process may have migrated.
    let from = check_version(&tx)?;
    for (version, sql) in MIGRATIONS.iter().enumerate().skip(from as usize) {
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version as u32 + 1)?;
    }
    tx.commit()?;
    Ok(())
}

const FILE_COLUMNS: &str = "kind, size, modified_ns, sha256, member_digest, direct_upload, \
                            last_run_id, uploaded_ns, moved_away";

/// Reads the [`FILE_COLUMNS`] starting at column `at`.
fn file_state_from(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<FileState> {
    Ok(FileState {
        kind: match row.get::<_, String>(at)?.as_str() {
            "archive" => StoredKind::Archive,
            _ => StoredKind::File,
        },
        size: row.get(at + 1)?,
        modified: row.get::<_, Option<i64>>(at + 2)?.map(time_from),
        sha256: hex::encode(row.get::<_, Vec<u8>>(at + 3)?),
        member_digest: row.get::<_, Option<Vec<u8>>>(at + 4)?.map(hex::encode),
        direct_upload: row.get(at + 5)?,
        run_id: uuid_from(row, at + 6)?,
        uploaded_at: time_from(row.get(at + 7)?),
        moved_away: row.get(at + 8)?,
    })
}

fn uuid_from(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<RunId> {
    let text: String = row.get(at)?;
    RunId::parse_str(&text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(at, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn nanos(t: OffsetDateTime) -> Option<i64> {
    i64::try_from(t.unix_timestamp_nanos()).ok()
}

fn time_from(ns: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ns)).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

fn outcome_name(outcome: FileOutcome) -> &'static str {
    match outcome {
        FileOutcome::Pending => "pending",
        FileOutcome::Hashing => "hashing",
        FileOutcome::Uploading => "uploading",
        FileOutcome::Verifying => "verifying",
        FileOutcome::Succeeded => "succeeded",
        FileOutcome::Failed => "failed",
        FileOutcome::Skipped => "skipped",
        FileOutcome::Ignored => "ignored",
    }
}

fn outcome_from(text: &str) -> FileOutcome {
    match text {
        "pending" => FileOutcome::Pending,
        "hashing" => FileOutcome::Hashing,
        "uploading" => FileOutcome::Uploading,
        "verifying" => FileOutcome::Verifying,
        "succeeded" => FileOutcome::Succeeded,
        "skipped" => FileOutcome::Skipped,
        "ignored" => FileOutcome::Ignored,
        _ => FileOutcome::Failed,
    }
}

// ----- the writer thread -----

enum Op {
    Row(Row),
    Flush(oneshot::Sender<Result<(), StateError>>),
    Prune {
        before_ns: i64,
        reply: oneshot::Sender<Result<u64, StateError>>,
    },
    Recover {
        cutoff_ns: i64,
        current: RunId,
        reply: oneshot::Sender<Result<Recovery, StateError>>,
    },
    RequestCancel {
        run_id: RunId,
        at_ns: i64,
        reply: oneshot::Sender<Result<bool, StateError>>,
    },
}

enum Row {
    RunStarted(RunRecord),
    RunFinished {
        run_id: RunId,
        finished_at: OffsetDateTime,
        exit_code: u8,
        totals: Totals,
    },
    File(FileKey, FileState),
    RunFile(RunId, RunFileRecord),
    Heartbeat(RunId, OffsetDateTime),
    InFlight(RunId, InFlight),
    ClearInFlight(RunId, String, String),
    MovedAway(FileKey),
    Listing {
        destination: String,
        remote_path: String,
        source: String,
        present: Arc<HashSet<String>>,
        at_ns: i64,
        forget_before_ns: i64,
    },
}

struct Writer {
    db: Connection,
    counters: Arc<Counters>,
    pending: Vec<Row>,
    oldest: Option<Instant>,
    /// The first failure since the last flush.
    error: Option<StateError>,
}

impl Writer {
    fn new(db: Connection, counters: Arc<Counters>) -> Self {
        Self {
            db,
            counters,
            pending: Vec::with_capacity(BATCH_ROWS),
            oldest: None,
            error: None,
        }
    }

    fn run(mut self, rx: mpsc::Receiver<Op>) {
        loop {
            let op = match self.oldest {
                None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                Some(oldest) => {
                    rx.recv_timeout((oldest + BATCH_WAIT).saturating_duration_since(Instant::now()))
                }
            };
            match op {
                Ok(Op::Row(row)) => {
                    self.pending.push(row);
                    self.oldest.get_or_insert_with(Instant::now);
                    if self.pending.len() >= BATCH_ROWS {
                        self.commit();
                    }
                }
                Ok(Op::Flush(reply)) => {
                    self.commit();
                    let _ = reply.send(self.error.take().map_or(Ok(()), Err));
                }
                Ok(Op::Prune { before_ns, reply }) => {
                    self.commit();
                    let _ = reply.send(self.prune(before_ns));
                }
                Ok(Op::Recover {
                    cutoff_ns,
                    current,
                    reply,
                }) => {
                    self.commit();
                    let _ = reply.send(recover(&mut self.db, cutoff_ns, current));
                }
                Ok(Op::RequestCancel {
                    run_id,
                    at_ns,
                    reply,
                }) => {
                    self.commit();
                    let result = self
                        .db
                        .execute(
                            "UPDATE runs SET cancel_requested_ns = COALESCE(cancel_requested_ns, ?2) \
                             WHERE run_id = ?1 AND status = 'running'",
                            params![run_id.to_string(), at_ns],
                        )
                        .map(|n| n > 0)
                        .map_err(StateError::from);
                    let _ = reply.send(result);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => self.commit(),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.commit();
                    return;
                }
            }
        }
    }

    fn commit(&mut self) {
        self.oldest = None;
        if self.pending.is_empty() {
            return;
        }
        let rows = std::mem::take(&mut self.pending);
        let count = rows.len() as u64;
        match write_batch(&mut self.db, rows) {
            Ok(()) => {
                self.counters.commits.fetch_add(1, Ordering::Relaxed);
                self.counters.rows.fetch_add(count, Ordering::Relaxed);
            }
            Err(e) => {
                self.error.get_or_insert(e);
            }
        }
        self.pending.reserve(BATCH_ROWS);
    }

    fn prune(&mut self, before_ns: i64) -> Result<u64, StateError> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM run_files WHERE run_id IN \
             (SELECT run_id FROM runs WHERE finished_ns IS NOT NULL AND finished_ns < ?1)",
            params![before_ns],
        )?;
        let runs = tx.execute(
            "DELETE FROM runs WHERE finished_ns IS NOT NULL AND finished_ns < ?1",
            params![before_ns],
        )?;
        tx.commit()?;
        Ok(runs as u64)
    }
}

fn write_batch(db: &mut Connection, rows: Vec<Row>) -> Result<(), StateError> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for row in rows {
        match row {
            Row::RunStarted(run) => {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO runs (run_id, mode, retry_of, started_by, machine, \
                     started_ns, heartbeat_ns, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)",
                )?
                .execute(params![
                    run.run_id.to_string(),
                    run.mode,
                    run.retry_of.map(|id| id.to_string()),
                    run.started_by,
                    run.machine,
                    nanos(run.started_at).unwrap_or(0),
                    run.status.as_str(),
                ])?;
            }
            Row::RunFinished {
                run_id,
                finished_at,
                exit_code,
                totals,
            } => {
                tx.prepare_cached(
                    "UPDATE runs SET finished_ns = ?2, status = 'finished', exit_code = ?3, \
                     succeeded = ?4, skipped = ?5, failed = ?6 WHERE run_id = ?1",
                )?
                .execute(params![
                    run_id.to_string(),
                    nanos(finished_at).unwrap_or(0),
                    exit_code,
                    totals.succeeded,
                    totals.skipped,
                    totals.failed,
                ])?;
            }
            Row::File(key, state) => {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO files (destination, remote_path, source, \
                     relative_path, kind, size, modified_ns, sha256, member_digest, \
                     direct_upload, last_run_id, uploaded_ns) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                )?
                .execute(params![
                    key.destination,
                    key.remote_path,
                    key.source,
                    key.relative_path,
                    match state.kind {
                        StoredKind::File => "file",
                        StoredKind::Archive => "archive",
                    },
                    state.size,
                    state.modified.and_then(nanos),
                    hex::decode(&state.sha256).unwrap_or_default(),
                    state
                        .member_digest
                        .as_deref()
                        .map(|d| hex::decode(d).unwrap_or_default()),
                    state.direct_upload,
                    state.run_id.to_string(),
                    nanos(state.uploaded_at).unwrap_or(0),
                ])?;
            }
            Row::RunFile(run_id, file) => {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO run_files (run_id, source, relative_path, outcome, \
                     reason, bytes_sent, upload_time_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?
                .execute(params![
                    run_id.to_string(),
                    file.source,
                    file.relative_path,
                    outcome_name(file.outcome),
                    file.reason,
                    file.bytes_sent,
                    file.upload_time
                        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
                ])?;
            }
            Row::Heartbeat(run_id, at) => {
                tx.prepare_cached(
                    "UPDATE runs SET heartbeat_ns = ?2 WHERE run_id = ?1 AND status = 'running'",
                )?
                .execute(params![run_id.to_string(), nanos(at).unwrap_or(0)])?;
            }
            Row::InFlight(run_id, file) => {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO in_flight (run_id, source, relative_path, \
                     destination, partial_path) VALUES (?1, ?2, ?3, ?4, ?5)",
                )?
                .execute(params![
                    run_id.to_string(),
                    file.source,
                    file.relative_path,
                    file.destination,
                    file.partial_path,
                ])?;
            }
            Row::ClearInFlight(run_id, source, relative_path) => {
                tx.prepare_cached(
                    "DELETE FROM in_flight WHERE run_id = ?1 AND source = ?2 \
                     AND relative_path = ?3",
                )?
                .execute(params![run_id.to_string(), source, relative_path])?;
            }
            Row::MovedAway(key) => {
                tx.prepare_cached(
                    "UPDATE files SET moved_away = 1, missing_since_ns = NULL \
                     WHERE destination = ?1 AND remote_path = ?2 AND source = ?3 \
                     AND relative_path = ?4",
                )?
                .execute(params![
                    key.destination,
                    key.remote_path,
                    key.source,
                    key.relative_path
                ])?;
            }
            Row::Listing {
                destination,
                remote_path,
                source,
                present,
                at_ns,
                forget_before_ns,
            } => {
                // Only the entries that change are held: present again
                // (neither Missing nor Moved Away from now on) or newly
                // absent (Missing from now on, unless Moved Away).
                let mut changes: Vec<(String, Option<i64>)> = Vec::new();
                let mut select = tx.prepare_cached(
                    "SELECT relative_path, missing_since_ns IS NOT NULL OR moved_away <> 0 \
                     FROM files WHERE destination = ?1 AND remote_path = ?2 AND source = ?3",
                )?;
                let mut rows = select.query(params![destination, remote_path, source])?;
                while let Some(row) = rows.next()? {
                    let path: String = row.get(0)?;
                    let flagged: bool = row.get(1)?;
                    match (present.contains(&path), flagged) {
                        (true, true) => changes.push((path, None)),
                        (false, false) => changes.push((path, Some(at_ns))),
                        _ => {}
                    }
                }
                drop(rows);
                let mut mark = tx.prepare_cached(
                    "UPDATE files SET missing_since_ns = ?5, moved_away = 0 WHERE \
                     destination = ?1 AND remote_path = ?2 AND source = ?3 AND relative_path = ?4",
                )?;
                for (path, since) in changes {
                    mark.execute(params![destination, remote_path, source, path, since])?;
                }
                tx.prepare_cached(
                    "DELETE FROM files WHERE destination = ?1 AND remote_path = ?2 \
                     AND source = ?3 AND missing_since_ns < ?4",
                )?
                .execute(params![
                    destination,
                    remote_path,
                    source,
                    forget_before_ns
                ])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

fn recover(db: &mut Connection, cutoff_ns: i64, current: RunId) -> Result<Recovery, StateError> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = current.to_string();
    let stale: Vec<String> = tx
        .prepare(
            "SELECT run_id FROM runs WHERE status = 'running' AND run_id <> ?1 \
             AND COALESCE(heartbeat_ns, started_ns) < ?2 ORDER BY started_ns, run_id",
        )?
        .query_map(params![current, cutoff_ns], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for run_id in &stale {
        tx.execute(
            "INSERT OR REPLACE INTO run_files (run_id, source, relative_path, outcome, reason) \
             SELECT run_id, source, relative_path, 'failed', ?2 FROM in_flight WHERE run_id = ?1",
            params![run_id, ABANDONED_REASON],
        )?;
        tx.execute(
            "UPDATE runs SET status = 'abandoned', \
                 finished_ns = COALESCE(heartbeat_ns, started_ns), \
                 succeeded = (SELECT COUNT(*) FROM run_files \
                              WHERE run_id = ?1 AND outcome = 'succeeded'), \
                 failed = (SELECT COUNT(*) FROM run_files \
                           WHERE run_id = ?1 AND outcome = 'failed') \
             WHERE run_id = ?1",
            params![run_id],
        )?;
    }
    // In-flight files of every ended (or vanished) Run.
    const ENDED: &str = "run_id <> ?1 AND run_id NOT IN \
                         (SELECT run_id FROM runs WHERE status = 'running')";
    let leftovers = tx
        .prepare(&format!(
            "SELECT run_id, destination, source, relative_path, partial_path FROM in_flight \
             WHERE {ENDED} ORDER BY run_id, source, relative_path"
        ))?
        .query_map(params![current], |row| {
            Ok((
                uuid_from(row, 0)?,
                InFlight {
                    destination: row.get(1)?,
                    source: row.get(2)?,
                    relative_path: row.get(3)?,
                    partial_path: row.get(4)?,
                },
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    tx.execute(
        &format!("DELETE FROM in_flight WHERE {ENDED}"),
        params![current],
    )?;
    tx.commit()?;
    Ok(Recovery {
        abandoned: stale
            .iter()
            .filter_map(|id| RunId::parse_str(id).ok())
            .collect(),
        leftovers,
    })
}
