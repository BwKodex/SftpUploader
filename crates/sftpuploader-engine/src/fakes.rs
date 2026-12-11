//! In-memory fakes for the four seams, for tests in every crate (and, until
//! the SFTP adapter lands, the CLI's stand-in remote).
//!
//! Every fake is a cheap `Clone` sharing its state, so a test keeps one clone
//! to arrange and inspect while the engine owns another.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Cursor;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use sftpuploader_core::config::{SftpConfig, SourceConfig};
use time::OffsetDateTime;
use time::macros::datetime;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::clock::Clock;
use crate::remote::{
    AckedBytes, CommandOutput, PresentedHostKey, Remote, RemoteError, RemoteFileInfo, RemoteSession,
};
use crate::secrets::{Secret, SecretProvider};
use crate::source::{MoveTarget, Source, SourceError, SourceFactory, SourceFile};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn parent_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(i) => &path[..i],
        None => "",
    }
}

// ---------------------------------------------------------------- Remote

#[derive(Debug)]
struct RemoteState {
    objects: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    fail_uploads: HashMap<String, String>,
    flaky_uploads: HashMap<String, (usize, String)>,
    upload_attempts: HashMap<String, usize>,
    corrupt_uploads: HashMap<String, Vec<u8>>,
    write_only: bool,
    read_attempts: usize,
    verified: Vec<String>,
    refuse: Option<String>,
    chunk: usize,
    delay: Duration,
    connections: usize,
    destinations: Vec<SftpConfig>,
    kex: Option<String>,
    host_key: Option<PresentedHostKey>,
}

/// An in-memory SFTP server.
///
/// Behaves like a strict server: an upload into a directory that does not
/// exist fails with `NotFound`, so callers must `ensure_dir` first. Bytes are
/// acknowledged in chunks (32 KiB by default, see [`FakeRemote::ack_slowly`]).
#[derive(Debug, Clone)]
pub struct FakeRemote {
    state: Arc<Mutex<RemoteState>>,
}

impl Default for FakeRemote {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeRemote {
    pub fn new() -> Self {
        let mut dirs = BTreeSet::new();
        dirs.insert("/".to_string());
        Self {
            state: Arc::new(Mutex::new(RemoteState {
                objects: BTreeMap::new(),
                dirs,
                fail_uploads: HashMap::new(),
                flaky_uploads: HashMap::new(),
                upload_attempts: HashMap::new(),
                corrupt_uploads: HashMap::new(),
                write_only: false,
                read_attempts: 0,
                verified: Vec::new(),
                refuse: None,
                chunk: 32 * 1024,
                delay: Duration::ZERO,
                connections: 0,
                destinations: Vec::new(),
                kex: None,
                host_key: None,
            })),
        }
    }

    /// Uploads whose final object would be `path` (directly or through
    /// `path.part`) fail with `Denied(reason)`.
    pub fn fail_uploads_to(&self, path: &str, reason: &str) {
        lock(&self.state)
            .fail_uploads
            .insert(path.to_string(), reason.to_string());
    }

    /// The next `times` uploads whose final object would be `path` fail
    /// with a transient `Failed(reason)` (a dropped connection, say).
    pub fn fail_uploads_transiently(&self, path: &str, times: usize, reason: &str) {
        lock(&self.state)
            .flaky_uploads
            .insert(path.to_string(), (times, reason.to_string()));
    }

    /// How many uploads were attempted whose final object would be `path`.
    pub fn upload_attempts(&self, path: &str) -> usize {
        lock(&self.state)
            .upload_attempts
            .get(path)
            .copied()
            .unwrap_or(0)
    }

    /// Uploads whose final object would be `path` (directly or through
    /// `path.part`) store `bytes` instead of what was sent, while
    /// acknowledging every byte sent: a server that damages data.
    pub fn corrupt_uploads_to(&self, path: &str, bytes: &[u8]) {
        lock(&self.state)
            .corrupt_uploads
            .insert(path.to_string(), bytes.to_vec());
    }

    /// A write-only account: STAT, READ and commands are refused with
    /// `Denied` (uploads, directories and renames still work).
    pub fn write_only(&self) {
        lock(&self.state).write_only = true;
    }

    /// How many STAT, READ and command requests were made, refused or not.
    pub fn read_attempts(&self) -> usize {
        lock(&self.state).read_attempts
    }

    /// The paths a STAT, READ or `sha256sum` command looked at successfully,
    /// in order.
    pub fn verified_paths(&self) -> Vec<String> {
        lock(&self.state).verified.clone()
    }

    /// Undoes [`fail_uploads_to`](Self::fail_uploads_to) for `path`.
    pub fn stop_failing_uploads_to(&self, path: &str) {
        lock(&self.state).fail_uploads.remove(path);
    }

    /// Every `connect` fails with `reason`.
    pub fn refuse_connections(&self, reason: &str) {
        lock(&self.state).refuse = Some(reason.to_string());
    }

    /// The server presents this host key (by default it presents none and
    /// every connection is accepted). `connect` then refuses an unpinned
    /// Destination with
    /// [`UnknownHostKey`](crate::remote::RemoteErrorKind::UnknownHostKey) and a pin that
    /// matches neither form with `Denied`, like the real adapter.
    pub fn present_host_key(&self, sha256: &str, md5: &str) {
        lock(&self.state).host_key = Some(PresentedHostKey {
            sha256: sha256.to_owned(),
            md5: md5.to_owned(),
        });
    }

    /// Sessions report `algorithm` as their negotiated key exchange (by
    /// default they report none).
    pub fn negotiate_kex(&self, algorithm: &str) {
        lock(&self.state).kex = Some(algorithm.to_string());
    }

    /// Acknowledge `chunk` bytes at a time, waiting `delay` (Tokio time)
    /// before each acknowledgement.
    pub fn ack_slowly(&self, chunk: usize, delay: Duration) {
        let mut state = lock(&self.state);
        state.chunk = chunk.max(1);
        state.delay = delay;
    }

    /// Puts an object on the server directly (creating its directories).
    pub fn put(&self, path: &str, bytes: &[u8]) {
        let mut state = lock(&self.state);
        add_dirs(&mut state.dirs, parent_of(path));
        state.objects.insert(path.to_string(), bytes.to_vec());
    }

    /// The bytes of the object at `path`, if any.
    pub fn object(&self, path: &str) -> Option<Vec<u8>> {
        lock(&self.state).objects.get(path).cloned()
    }

    /// Every object path, sorted.
    pub fn paths(&self) -> Vec<String> {
        lock(&self.state).objects.keys().cloned().collect()
    }

    /// Every directory, sorted (always includes `/`).
    pub fn directories(&self) -> Vec<String> {
        lock(&self.state).dirs.iter().cloned().collect()
    }

    /// How many sessions were opened.
    pub fn connections(&self) -> usize {
        lock(&self.state).connections
    }

    /// The Destination settings each `connect` was given.
    pub fn destinations(&self) -> Vec<SftpConfig> {
        lock(&self.state).destinations.clone()
    }
}

fn add_dirs(dirs: &mut BTreeSet<String>, path: &str) {
    let mut current = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        current.push('/');
        current.push_str(part);
        dirs.insert(current.clone());
    }
}

#[async_trait]
impl Remote for FakeRemote {
    async fn connect(
        &self,
        destination: &SftpConfig,
        _secrets: &dyn SecretProvider,
    ) -> Result<Box<dyn RemoteSession>, RemoteError> {
        let mut state = lock(&self.state);
        state.destinations.push(destination.clone());
        if let Some(reason) = &state.refuse {
            return Err(RemoteError::failed(reason.clone()));
        }
        if let Some(key) = &state.host_key {
            match destination.host_key_fingerprint.as_deref() {
                None => {
                    return Err(RemoteError::unknown_host_key(
                        format!(
                            "the host key is not pinned: the server presents {}",
                            key.sha256
                        ),
                        key.clone(),
                    ));
                }
                Some(pin) if pin != key.sha256 && pin != key.md5 => {
                    return Err(RemoteError::denied(format!(
                        "host key mismatch: expected {pin}, the server presents {}",
                        key.sha256
                    )));
                }
                Some(_) => {}
            }
        }
        state.connections += 1;
        Ok(Box::new(FakeSession {
            state: self.state.clone(),
        }))
    }
}

struct FakeSession {
    state: Arc<Mutex<RemoteState>>,
}

#[async_trait]
impl RemoteSession for FakeSession {
    async fn ensure_dir(&mut self, path: &str) -> Result<(), RemoteError> {
        let mut state = lock(&self.state);
        if state.objects.contains_key(path) {
            return Err(RemoteError::failed(format!("{path} is a file")));
        }
        add_dirs(&mut state.dirs, path);
        Ok(())
    }

    async fn upload(
        &mut self,
        path: &str,
        content: &mut (dyn AsyncRead + Send + Unpin),
        acked: &AckedBytes,
    ) -> Result<(), RemoteError> {
        let (chunk, delay) = {
            let mut state = lock(&self.state);
            let target = path.strip_suffix(".part").unwrap_or(path).to_string();
            *state.upload_attempts.entry(target.clone()).or_default() += 1;
            if let Some(reason) = state.fail_uploads.get(&target) {
                return Err(RemoteError::denied(reason.clone()));
            }
            if let Some((times, reason)) = state.flaky_uploads.get_mut(&target)
                && *times > 0
            {
                *times -= 1;
                return Err(RemoteError::failed(reason.clone()));
            }
            if !state.dirs.contains(parent_of(path)) {
                return Err(RemoteError::not_found(format!(
                    "no such directory: {}",
                    parent_of(path)
                )));
            }
            (state.chunk, state.delay)
        };
        let mut bytes = Vec::new();
        let mut buffer = vec![0u8; chunk];
        loop {
            let read = content
                .read(&mut buffer)
                .await
                .map_err(|e| RemoteError::failed(format!("reading the content: {e}")))?;
            if read == 0 {
                break;
            }
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            bytes.extend_from_slice(&buffer[..read]);
            acked.set(bytes.len() as u64);
        }
        let mut state = lock(&self.state);
        let target = path.strip_suffix(".part").unwrap_or(path);
        let bytes = state.corrupt_uploads.get(target).cloned().unwrap_or(bytes);
        state.objects.insert(path.to_string(), bytes);
        Ok(())
    }

    async fn rename(&mut self, from: &str, to: &str, overwrite: bool) -> Result<(), RemoteError> {
        let mut state = lock(&self.state);
        if !overwrite && state.objects.contains_key(to) {
            return Err(RemoteError::failed(format!("{to} exists")));
        }
        let bytes = state
            .objects
            .remove(from)
            .ok_or_else(|| RemoteError::not_found(format!("no such file: {from}")))?;
        state.objects.insert(to.to_string(), bytes);
        Ok(())
    }

    async fn delete(&mut self, path: &str) -> Result<(), RemoteError> {
        lock(&self.state)
            .objects
            .remove(path)
            .map(|_| ())
            .ok_or_else(|| RemoteError::not_found(format!("no such file: {path}")))
    }

    fn key_exchange(&self) -> Option<String> {
        lock(&self.state).kex.clone()
    }

    async fn stat(&mut self, path: &str) -> Result<Option<RemoteFileInfo>, RemoteError> {
        let size = read_object(&self.state, path)?.map(|b| b.len() as u64);
        Ok(size.map(|size| RemoteFileInfo { size }))
    }

    async fn read(
        &mut self,
        path: &str,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<(), RemoteError> {
        let bytes = read_object(&self.state, path)?
            .ok_or_else(|| RemoteError::not_found(format!("no such file: {path}")))?;
        sink.write_all(&bytes)
            .await
            .map_err(|e| RemoteError::failed(format!("writing the content: {e}")))
    }

    /// Knows one command: `sha256sum -- <path>`, the path as one shell word.
    async fn run_command(&mut self, command: &str) -> Result<CommandOutput, RemoteError> {
        let Some(word) = command.strip_prefix("sha256sum -- ") else {
            lock(&self.state).read_attempts += 1;
            return Ok(CommandOutput {
                exit_status: Some(127),
                stderr: b"command not found".to_vec(),
                ..CommandOutput::default()
            });
        };
        let path = shell_unquote(word);
        let Some(bytes) = read_object(&self.state, &path)? else {
            return Ok(CommandOutput {
                exit_status: Some(1),
                stderr: format!("sha256sum: {path}: No such file or directory").into_bytes(),
                ..CommandOutput::default()
            });
        };
        let hex = sftpuploader_core::hash::sha256_hex(&bytes);
        Ok(CommandOutput {
            exit_status: Some(0),
            stdout: format!("{hex}  {path}\n").into_bytes(),
            stderr: Vec::new(),
        })
    }
}

/// One read request: counted, refused on a write-only account, and noted in
/// the verified paths when the object exists.
fn read_object(state: &Mutex<RemoteState>, path: &str) -> Result<Option<Vec<u8>>, RemoteError> {
    let mut state = lock(state);
    state.read_attempts += 1;
    if state.write_only {
        return Err(RemoteError::denied(
            "permission denied (write-only account)",
        ));
    }
    let bytes = state.objects.get(path).cloned();
    if bytes.is_some() {
        state.verified.push(path.to_string());
    }
    Ok(bytes)
}

/// Undoes POSIX shell single quoting (`'a'\''b'`) of one word; other words
/// are returned as they are.
fn shell_unquote(word: &str) -> String {
    if !word.starts_with('\'') {
        return word.to_string();
    }
    word.split("'\\''")
        .map(|part| part.trim_matches('\''))
        .collect::<Vec<_>>()
        .join("'")
}

// ---------------------------------------------------------------- Source

/// The modification time [`FakeSource::file`] gives a file.
pub const FAKE_MODIFIED: OffsetDateTime = datetime!(2026-01-01 00:00:00 UTC);

#[derive(Debug, Default)]
struct SourceState {
    files: BTreeMap<String, (Vec<u8>, OffsetDateTime)>,
    unreadable: HashMap<String, String>,
    changes_on_read: HashMap<String, Vec<u8>>,
    list_error: Option<String>,
    moved: Vec<(String, MoveTarget)>,
    failing_moves: HashMap<String, String>,
}

/// An in-memory Source. Paths are Source-relative with forward slashes.
#[derive(Debug, Clone, Default)]
pub struct FakeSource {
    state: Arc<Mutex<SourceState>>,
}

impl FakeSource {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or replaces) a file modified at [`FAKE_MODIFIED`].
    pub fn file(self, path: &str, bytes: &[u8]) -> Self {
        self.file_modified(path, bytes, FAKE_MODIFIED)
    }

    pub fn file_modified(self, path: &str, bytes: &[u8], modified: OffsetDateTime) -> Self {
        self.set_file(path, bytes, modified);
        self
    }

    /// Adds or replaces a file in place (for changing a Source between Runs).
    pub fn set_file(&self, path: &str, bytes: &[u8], modified: OffsetDateTime) {
        lock(&self.state)
            .files
            .insert(path.to_string(), (bytes.to_vec(), modified));
    }

    pub fn remove_file(&self, path: &str) {
        lock(&self.state).files.remove(path);
    }

    /// Opening `path` fails with `reason` (it is still listed).
    pub fn unreadable(self, path: &str, reason: &str) -> Self {
        lock(&self.state)
            .unreadable
            .insert(path.to_string(), reason.to_string());
        self
    }

    /// The file changes to `bytes` the moment it is opened (after it was
    /// listed), as if written to while the Run reads it.
    pub fn changes_on_read(self, path: &str, bytes: &[u8]) -> Self {
        lock(&self.state)
            .changes_on_read
            .insert(path.to_string(), bytes.to_vec());
        self
    }

    /// Listing fails with `reason`.
    pub fn failing_list(self, reason: &str) -> Self {
        lock(&self.state).list_error = Some(reason.to_string());
        self
    }

    /// Moving `path` fails with `reason` (the file stays).
    pub fn fail_moves(&self, path: &str, reason: &str) {
        lock(&self.state)
            .failing_moves
            .insert(path.to_string(), reason.to_string());
    }

    /// Every Post-upload Move so far, in order: the path and its target.
    pub fn moved(&self) -> Vec<(String, MoveTarget)> {
        lock(&self.state).moved.clone()
    }
}

fn fake_file(path: &str, bytes: &[u8], modified: OffsetDateTime) -> SourceFile {
    SourceFile {
        relative_path: path.to_string(),
        size: bytes.len() as u64,
        modified,
        etag: None,
    }
}

#[async_trait]
impl Source for FakeSource {
    async fn list(&self) -> Result<Vec<SourceFile>, SourceError> {
        let state = lock(&self.state);
        if let Some(reason) = &state.list_error {
            return Err(SourceError::new(reason.clone()));
        }
        Ok(state
            .files
            .iter()
            .map(|(path, (bytes, modified))| fake_file(path, bytes, *modified))
            .collect())
    }

    async fn stat(&self, relative_path: &str) -> Result<Option<SourceFile>, SourceError> {
        Ok(lock(&self.state)
            .files
            .get(relative_path)
            .map(|(bytes, modified)| fake_file(relative_path, bytes, *modified)))
    }

    async fn open_read(
        &self,
        relative_path: &str,
    ) -> Result<Box<dyn AsyncRead + Send + Unpin>, SourceError> {
        let mut state = lock(&self.state);
        if let Some(reason) = state.unreadable.get(relative_path) {
            return Err(SourceError::new(reason.clone()));
        }
        if let Some(bytes) = state.changes_on_read.remove(relative_path)
            && let Some(file) = state.files.get_mut(relative_path)
        {
            file.0 = bytes;
        }
        let (bytes, _) = state
            .files
            .get(relative_path)
            .ok_or_else(|| SourceError::new(format!("no such file: {relative_path}")))?;
        Ok(Box::new(Cursor::new(bytes.clone())))
    }

    async fn move_to(&self, relative_path: &str, target: &MoveTarget) -> Result<(), SourceError> {
        let mut state = lock(&self.state);
        if let Some(reason) = state.failing_moves.get(relative_path) {
            return Err(SourceError::new(reason.clone()));
        }
        if state.files.remove(relative_path).is_none() {
            return Err(SourceError::new(format!("no such file: {relative_path}")));
        }
        state
            .moved
            .push((relative_path.to_string(), target.clone()));
        Ok(())
    }
}

/// A [`SourceFactory`] that hands out [`FakeSource`]s by Source name.
/// A configured Source with no fake is a configuration error.
#[derive(Debug, Clone, Default)]
pub struct FakeSources {
    sources: HashMap<String, FakeSource>,
}

impl FakeSources {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, name: &str, source: FakeSource) -> Self {
        self.sources.insert(name.to_string(), source);
        self
    }
}

impl SourceFactory for FakeSources {
    fn open(
        &self,
        config: &SourceConfig,
        _secrets: &dyn SecretProvider,
    ) -> Result<Arc<dyn Source>, SourceError> {
        self.sources
            .get(&config.name)
            .map(|s| Arc::new(s.clone()) as Arc<dyn Source>)
            .ok_or_else(|| SourceError::new(format!("no fake for source '{}'", config.name)))
    }
}

// ---------------------------------------------------------------- Clock

/// A wall clock that only moves when told to.
#[derive(Debug, Clone)]
pub struct FakeClock {
    now: Arc<Mutex<OffsetDateTime>>,
}

impl FakeClock {
    pub fn at(now: OffsetDateTime) -> Self {
        Self {
            now: Arc::new(Mutex::new(now)),
        }
    }

    pub fn set(&self, now: OffsetDateTime) {
        *lock(&self.now) = now;
    }

    pub fn advance(&self, by: Duration) {
        *lock(&self.now) += by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> OffsetDateTime {
        *lock(&self.now)
    }
}

// ---------------------------------------------------------------- Secrets

/// Secrets from a map.
#[derive(Debug, Clone, Default)]
pub struct FakeSecrets {
    values: Arc<Mutex<HashMap<String, Secret>>>,
}

impl FakeSecrets {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(self, name: &str, value: &str) -> Self {
        lock(&self.values).insert(name.to_string(), Secret::new(value));
        self
    }
}

impl SecretProvider for FakeSecrets {
    fn get(&self, name: &str) -> Option<Secret> {
        lock(&self.values).get(name).cloned()
    }
}
