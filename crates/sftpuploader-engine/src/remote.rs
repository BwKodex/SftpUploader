//! The `Remote` seam: the SFTP server.
//!
//! One adapter talks SSH ([`crate::sftp::SftpRemote`]); another is the
//! in-memory [`crate::fakes::FakeRemote`]. Adapters return [`RemoteError`]s
//! instead of panicking; the engine decides what a failure means for the Run.

use std::sync::Mutex;

use async_trait::async_trait;
use sftpuploader_core::config::SftpConfig;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;

use crate::secrets::SecretProvider;

/// Opens sessions to a Destination. Constructed once by the surface (CLI,
/// GUI, terminal UI) and shared by every Run of that surface.
#[async_trait]
pub trait Remote: Send + Sync {
    /// Opens one session (one per upload worker). Authentication and host-key
    /// pinning happen here; any error ends the Run with exit code 3.
    async fn connect(
        &self,
        destination: &SftpConfig,
        secrets: &dyn SecretProvider,
    ) -> Result<Box<dyn RemoteSession>, RemoteError>;
}

/// One connected session. Paths are absolute POSIX paths on the server.
#[async_trait]
pub trait RemoteSession: Send {
    /// Creates the directory and any missing parents; Ok if it exists.
    async fn ensure_dir(&mut self, path: &str) -> Result<(), RemoteError>;

    /// Writes `content` to `path`, replacing any existing object, reading the
    /// content to its end exactly once. Report the cumulative bytes the
    /// server has *acknowledged* (not merely queued) through `acked`; the
    /// value must never decrease and ends at the object size.
    async fn upload(
        &mut self,
        path: &str,
        content: &mut (dyn AsyncRead + Send + Unpin),
        acked: &AckedBytes,
    ) -> Result<(), RemoteError>;

    /// Renames `from` to `to`. With `overwrite`, an existing `to` is replaced.
    async fn rename(&mut self, from: &str, to: &str, overwrite: bool) -> Result<(), RemoteError>;

    async fn delete(&mut self, path: &str) -> Result<(), RemoteError>;

    /// `Ok(None)` when the object does not exist.
    async fn stat(&mut self, path: &str) -> Result<Option<RemoteFileInfo>, RemoteError>;

    /// Streams the object's content into `sink` (read-back Verification).
    /// `Denied` on a write-only account.
    async fn read(
        &mut self,
        path: &str,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<(), RemoteError>;

    /// Runs a shell command on the server over SSH and collects its output
    /// (hash Verification through `upload.verify_command`). `Unsupported`
    /// or `Denied` when the server runs no commands for this account.
    async fn run_command(&mut self, command: &str) -> Result<CommandOutput, RemoteError>;

    /// The key exchange algorithm negotiated when the session was opened,
    /// for example `mlkem768x25519-sha256`. `None` when the adapter has no
    /// key exchange to report.
    fn key_exchange(&self) -> Option<String> {
        None
    }
}

/// Whether a key exchange algorithm is a hybrid post-quantum exchange (as
/// opposed to a classical one such as `curve25519-sha256`).
pub fn is_post_quantum_kex(algorithm: &str) -> bool {
    matches!(
        algorithm,
        "mlkem768x25519-sha256"
            | "mlkem768nistp256-sha256"
            | "mlkem1024nistp384-sha384"
            | "sntrup761x25519-sha512"
            | "sntrup761x25519-sha512@openssh.com"
    )
}

/// What a command run by [`RemoteSession::run_command`] produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    /// `None` when the server reported none (for example a killed command).
    pub exit_status: Option<u32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// What [`RemoteSession::stat`] knows about an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteFileInfo {
    pub size: u64,
}

/// Why a remote operation did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RemoteErrorKind {
    /// The account may not do this (for example a write-only account).
    Denied,
    NotFound,
    /// The server does not support the operation (for example posix-rename).
    Unsupported,
    Failed,
    /// `connect`: no `sftp.host_key_fingerprint` is configured and the
    /// server presented [`RemoteError::host_key`]. The engine may ask the
    /// user ([`crate::host_key::HostKeyPrompts`]) and connect again with it
    /// pinned.
    UnknownHostKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteError {
    pub kind: RemoteErrorKind,
    pub message: String,
    /// The host key the server presented, for [`RemoteErrorKind::UnknownHostKey`].
    pub host_key: Option<PresentedHostKey>,
}

/// A server's host key, in the two fingerprint forms a pin accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentedHostKey {
    /// `SHA256:<base64 without padding>`, as `ssh-keygen -l` prints it.
    pub sha256: String,
    /// `MD5:aa:bb:...` (lower-case hex), as `ssh-keygen -l -E md5` prints it.
    pub md5: String,
}

impl RemoteError {
    pub fn new(kind: RemoteErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            host_key: None,
        }
    }

    /// No pin is configured and the server presented `key`.
    pub fn unknown_host_key(message: impl Into<String>, key: PresentedHostKey) -> Self {
        Self {
            host_key: Some(key),
            ..Self::new(RemoteErrorKind::UnknownHostKey, message)
        }
    }

    pub fn denied(message: impl Into<String>) -> Self {
        Self::new(RemoteErrorKind::Denied, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(RemoteErrorKind::NotFound, message)
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(RemoteErrorKind::Failed, message)
    }
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RemoteError {}

/// The cumulative bytes the server has acknowledged for one upload, with the
/// (Tokio, so pausable) time of the latest acknowledgement. Written by the
/// adapter, sampled by the engine's progress meter about 4 times a second.
#[derive(Debug)]
pub struct AckedBytes {
    inner: Mutex<(u64, Instant)>,
}

impl Default for AckedBytes {
    fn default() -> Self {
        Self::new()
    }
}

impl AckedBytes {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new((0, Instant::now())),
        }
    }

    /// Records the cumulative acknowledged bytes. A smaller value than the
    /// last one is ignored, so the reported count stays monotonic.
    pub fn set(&self, cumulative: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if cumulative > inner.0 {
            *inner = (cumulative, Instant::now());
        }
    }

    /// The cumulative bytes and when the last of them was acknowledged.
    pub fn sample(&self) -> (u64, Instant) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> u64 {
        self.sample().0
    }
}
