//! The real [`Remote`]: SSH and SFTP over `russh` + `russh-sftp`
//! (docs/spec/sftp-and-security.md).
//!
//! - Host keys are pinned by `sftp.host_key_fingerprint` (`SHA256:<base64>`)
//!   and checked during key exchange, before any credential is sent. Without
//!   a pin the connection is refused and the error names the fingerprint the
//!   server presented.
//! - Key exchange follows `sftp.key_exchange`: `prefer` offers the hybrid
//!   post-quantum exchanges first with classical fallbacks, `require` offers
//!   only hybrids (and also refuses a classical result in the key-exchange
//!   hook, at the first exchange and at every rekey), `classical` offers no
//!   hybrid. The negotiated algorithm is reported through
//!   [`RemoteSession::key_exchange`].
//! - Password authentication, the password coming from the
//!   [`SecretProvider`] under [`names::SFTP_PASSWORD`].
//! - Uploads pipeline writes through `RawSftpSession::write_nowait` with at
//!   most [`IN_FLIGHT_WRITES`] unacknowledged requests. Bytes are reported
//!   to [`AckedBytes`] only once the server acknowledged them, in order, so
//!   the count is monotonic and ends at the object size.
//! - The upload path issues OPEN, WRITE, CLOSE and (for `.part` files)
//!   `posix-rename@openssh.com`; no STAT, READDIR or READ.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use russh::keys::{HashAlg, PublicKeyOrCertificate};
use russh::{AlgorithmKind, Preferred, client};
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::Limits;
use russh_sftp::extensions;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use sftpuploader_core::config::{KeyExchange, SftpConfig};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::remote::{
    AckedBytes, Remote, RemoteError, RemoteErrorKind, RemoteFileInfo, RemoteSession,
    is_post_quantum_kex,
};
use crate::secrets::{SecretProvider, names};

/// Bytes per SFTP WRITE request (OpenSSH's own client uses the same 32 KiB);
/// smaller when the server's `limits@openssh.com` says so.
pub const WRITE_CHUNK: usize = 32 * 1024;
/// Write requests sent but not yet acknowledged, at most.
pub const IN_FLIGHT_WRITES: usize = 16;
/// The most bytes an upload has read from its source beyond what the server
/// acknowledged, whenever it asks the source for more.
pub const MAX_UNACKED_BYTES: u64 = (WRITE_CHUNK * IN_FLIGHT_WRITES) as u64;

/// Time allowed per SFTP reply. The library default (10 s) is too short for a
/// full write window on a slow link (upstream russh-sftp issue 118).
const REQUEST_TIMEOUT_SECS: u64 = 60;

/// Opens SSH sessions with the SFTP subsystem. Stateless and cheap; build it
/// once per surface.
#[derive(Debug, Clone, Copy, Default)]
pub struct SftpRemote;

impl SftpRemote {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Remote for SftpRemote {
    async fn connect(
        &self,
        destination: &SftpConfig,
        secrets: &dyn SecretProvider,
    ) -> Result<Box<dyn RemoteSession>, RemoteError> {
        let host = destination
            .host
            .as_deref()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| RemoteError::failed("sftp.host is not set"))?;
        let username = destination
            .username
            .as_deref()
            .filter(|u| !u.is_empty())
            .ok_or_else(|| RemoteError::failed("sftp.username is not set"))?;
        let pin = destination
            .host_key_fingerprint
            .as_deref()
            .map(Pin::parse)
            .transpose()?;
        let password = secrets.get(names::SFTP_PASSWORD).ok_or_else(|| {
            RemoteError::failed(format!(
                "no SFTP password: set {} or store it with --set-secret sftp_password",
                names::SFTP_PASSWORD
            ))
        })?;

        // `sftp.connect_timeout_seconds` bounds connecting, key exchange and
        // authentication together; `sftp.keep_alive_seconds` = 0 turns
        // keep-alives off.
        let connect_timeout = Duration::from_secs(destination.connect_timeout_seconds);
        let keep_alive = (destination.keep_alive_seconds > 0)
            .then(|| Duration::from_secs(destination.keep_alive_seconds));
        let connect = open_session(
            host,
            destination.port,
            username,
            pin,
            password.expose(),
            keep_alive,
            destination.key_exchange,
        );
        match tokio::time::timeout(connect_timeout, connect).await {
            Ok(result) => result.map(|s| Box::new(s) as Box<dyn RemoteSession>),
            Err(_) => Err(RemoteError::failed(format!(
                "connecting to {host}:{} timed out after {} s",
                destination.port,
                connect_timeout.as_secs()
            ))),
        }
    }
}

async fn open_session(
    host: &str,
    port: u16,
    username: &str,
    pin: Option<Pin>,
    password: &str,
    keep_alive: Option<Duration>,
    policy: KeyExchange,
) -> Result<SftpSession, RemoteError> {
    let config = Arc::new(client::Config {
        keepalive_interval: keep_alive,
        nodelay: true,
        preferred: preferred(policy),
        ..Default::default()
    });
    let presented = Arc::new(Mutex::new(None));
    let negotiated = Arc::new(Mutex::new(None));
    let handler = HostKeyCheck {
        pin: pin.clone(),
        presented: presented.clone(),
        policy,
        negotiated: negotiated.clone(),
    };
    let mut ssh = match client::connect(config, (host, port), handler).await {
        Ok(ssh) => ssh,
        Err(russh::Error::UnknownKey) => {
            let presented = presented
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_else(|| "an unknown key".into());
            return Err(match pin {
                None => RemoteError::denied(format!(
                    "the host key of {host} is not pinned: the server presents {presented}; \
                     set sftp.host_key_fingerprint to accept it"
                )),
                Some(pin) => RemoteError::denied(format!(
                    "host key mismatch for {host}: expected {}, the server presents {presented}",
                    pin.0
                )),
            });
        }
        Err(russh::Error::NoCommonAlgo {
            kind: AlgorithmKind::Kex,
            theirs,
            ..
        }) if policy == KeyExchange::Require => {
            return Err(RemoteError::failed(no_hybrid_message(
                host,
                &theirs.join(","),
            )));
        }
        Err(russh::Error::Kex) if policy == KeyExchange::Require => {
            // The key-exchange hook refused a classical result.
            let algorithm = lock(&negotiated).clone().unwrap_or_default();
            return Err(RemoteError::failed(no_hybrid_message(host, &algorithm)));
        }
        Err(e) => {
            return Err(RemoteError::failed(format!(
                "cannot connect to {host}:{port}: {e}"
            )));
        }
    };
    let key_exchange = lock(&negotiated).clone();

    let auth = ssh
        .authenticate_password(username, password)
        .await
        .map_err(|e| RemoteError::failed(format!("authentication failed: {e}")))?;
    if !auth.success() {
        return Err(RemoteError::denied(format!(
            "authentication failed for user {username}"
        )));
    }

    let channel = ssh
        .channel_open_session()
        .await
        .map_err(|e| RemoteError::failed(format!("cannot open an SSH channel: {e}")))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| RemoteError::failed(format!("the server refuses SFTP: {e}")))?;
    let mut sftp = RawSftpSession::new(channel.into_stream());
    sftp.set_timeout(REQUEST_TIMEOUT_SECS);
    let version = sftp.init().await.map_err(map_err)?;
    let has = |name: &str, ver: &str| version.extensions.get(name).is_some_and(|v| v == ver);
    let posix_rename = has(extensions::POSIX_RENAME, "1");
    let mut chunk = WRITE_CHUNK;
    if has(extensions::LIMITS, "1") {
        let limits = Limits::from(sftp.limits().await.map_err(map_err)?);
        if let Some(write_len) = limits.write_len {
            chunk = chunk.min(usize::try_from(write_len).unwrap_or(usize::MAX));
        }
        sftp.set_limits(limits);
    }

    Ok(SftpSession {
        _ssh: ssh,
        sftp,
        posix_rename,
        chunk,
        key_exchange,
    })
}

/// The algorithm preferences for a `sftp.key_exchange` policy.
fn preferred(policy: KeyExchange) -> Preferred {
    match policy {
        KeyExchange::Prefer => Preferred::DEFAULT,
        KeyExchange::Require => Preferred::POST_QUANTUM,
        // The default order without the hybrids; the extension markers
        // (ext-info, strict kex) stay.
        KeyExchange::Classical => Preferred {
            kex: Preferred::DEFAULT
                .kex
                .iter()
                .filter(|name| !is_post_quantum_kex(name.as_ref()))
                .cloned()
                .collect(),
            ..Preferred::DEFAULT
        },
    }
}

fn no_hybrid_message(host: &str, offered: &str) -> String {
    format!(
        "{host} offers no hybrid post-quantum key exchange (it offers {offered}), and \
         sftp.key_exchange = \"require\" refuses a classical one"
    )
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A configured host-key pin: the base64 part of a `SHA256:` fingerprint.
#[derive(Debug, Clone)]
struct Pin(String);

impl Pin {
    fn parse(text: &str) -> Result<Self, RemoteError> {
        let text = text.trim();
        match text.split_once(':') {
            Some((alg, b64)) if alg.eq_ignore_ascii_case("SHA256") && !b64.is_empty() => {
                Ok(Self(format!("SHA256:{}", b64.trim_end_matches('='))))
            }
            Some((alg, _)) if alg.eq_ignore_ascii_case("MD5") => Err(RemoteError::new(
                RemoteErrorKind::Unsupported,
                "MD5 host-key fingerprints are not supported yet; use the SHA256 form",
            )),
            _ => Err(RemoteError::failed(format!(
                "sftp.host_key_fingerprint '{text}' is not of the form SHA256:<base64>"
            ))),
        }
    }
}

/// Checks the server's host key during key exchange, before authentication,
/// and records (under `require`: enforces) the negotiated key exchange.
struct HostKeyCheck {
    pin: Option<Pin>,
    presented: Arc<Mutex<Option<String>>>,
    policy: KeyExchange,
    /// The algorithm of the first key exchange (rekeys are checked, not
    /// recorded).
    negotiated: Arc<Mutex<Option<String>>>,
}

impl client::Handler for HostKeyCheck {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.key_data(),
            PublicKeyOrCertificate::Certificate(cert) => cert.public_key(),
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let accepted = self.pin.as_ref().is_some_and(|pin| pin.0 == fingerprint);
        *self.presented.lock().unwrap_or_else(|e| e.into_inner()) = Some(fingerprint);
        Ok(accepted)
    }

    /// Runs after the first key exchange (before authentication: an error
    /// here ends the connection) and after every rekey.
    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let algorithm = names.kex.as_ref();
        lock(&self.negotiated).get_or_insert_with(|| algorithm.to_owned());
        if self.policy == KeyExchange::Require && !is_post_quantum_kex(algorithm) {
            return Err(russh::Error::Kex);
        }
        Ok(())
    }
}

struct SftpSession {
    /// Keeps the SSH connection open for as long as the session lives.
    _ssh: client::Handle<HostKeyCheck>,
    sftp: RawSftpSession,
    posix_rename: bool,
    chunk: usize,
    key_exchange: Option<String>,
}

#[async_trait]
impl RemoteSession for SftpSession {
    async fn ensure_dir(&mut self, path: &str) -> Result<(), RemoteError> {
        let mut prefix = String::new();
        let mut last = Ok(());
        for part in path.split('/').filter(|p| !p.is_empty()) {
            prefix.push('/');
            prefix.push_str(part);
            // An existing directory fails MKDIR with a generic status, the
            // same as a refusal, so only the last step's outcome is checked.
            last = self
                .sftp
                .mkdir(prefix.as_str(), FileAttributes::empty())
                .await
                .map(|_| ());
        }
        let Err(mkdir_error) = last else {
            return Ok(());
        };
        match self.sftp.stat(path).await {
            Ok(attrs) if attrs.attrs.is_dir() => Ok(()),
            Ok(_) => Err(RemoteError::failed(format!("{path} is not a directory"))),
            // A write-only account may not STAT; the next upload reports
            // the real problem, if any.
            Err(SftpError::Status(s)) if s.status_code == StatusCode::PermissionDenied => Ok(()),
            Err(_) => Err(map_err(mkdir_error)),
        }
    }

    async fn upload(
        &mut self,
        path: &str,
        content: &mut (dyn AsyncRead + Send + Unpin),
        acked: &AckedBytes,
    ) -> Result<(), RemoteError> {
        let flags = OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE;
        let handle = self
            .sftp
            .open(path, flags, FileAttributes::empty())
            .await
            .map_err(map_err)?
            .handle;
        let written = self.write_all(&handle, content, acked).await;
        let closed = self.sftp.close(handle).await.map_err(map_err);
        written?;
        closed.map(|_| ())
    }

    async fn rename(&mut self, from: &str, to: &str, overwrite: bool) -> Result<(), RemoteError> {
        if !overwrite {
            return self
                .sftp
                .rename(from, to)
                .await
                .map(|_| ())
                .map_err(map_err);
        }
        if !self.posix_rename {
            return Err(RemoteError::new(
                RemoteErrorKind::Unsupported,
                "the server does not support posix-rename@openssh.com",
            ));
        }
        self.sftp
            .posix_rename(from, to)
            .await
            .map(|_| ())
            .map_err(map_err)
    }

    fn key_exchange(&self) -> Option<String> {
        self.key_exchange.clone()
    }

    async fn delete(&mut self, path: &str) -> Result<(), RemoteError> {
        self.sftp.remove(path).await.map(|_| ()).map_err(map_err)
    }

    async fn stat(&mut self, path: &str) -> Result<Option<RemoteFileInfo>, RemoteError> {
        match self.sftp.stat(path).await {
            Ok(attrs) => Ok(Some(RemoteFileInfo {
                size: attrs.attrs.size.unwrap_or(0),
            })),
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(None),
            Err(e) => Err(map_err(e)),
        }
    }
}

impl SftpSession {
    /// Streams `content` to the open handle with a bounded window of
    /// unacknowledged writes, reporting acknowledged bytes in order.
    async fn write_all(
        &self,
        handle: &russh_sftp::protocol::SftpHandle,
        content: &mut (dyn AsyncRead + Send + Unpin),
        acked: &AckedBytes,
    ) -> Result<(), RemoteError> {
        let mut in_flight = VecDeque::with_capacity(IN_FLIGHT_WRITES);
        let mut buf = vec![0u8; self.chunk];
        let mut offset = 0u64;
        let mut acknowledged = 0u64;
        loop {
            let n = read_full(content, &mut buf).await.map_err(|e| {
                RemoteError::failed(format!("cannot read the content to upload: {e}"))
            })?;
            if n == 0 {
                break;
            }
            let pending = self
                .sftp
                .write_nowait(handle, offset, &buf[..n])
                .map_err(map_err)?;
            in_flight.push_back((pending, n as u64));
            offset += n as u64;
            if in_flight.len() >= IN_FLIGHT_WRITES {
                let (pending, len) = in_flight.pop_front().expect("window is not empty");
                pending.await.map_err(map_err)?;
                acknowledged += len;
                acked.set(acknowledged);
            }
        }
        while let Some((pending, len)) = in_flight.pop_front() {
            pending.await.map_err(map_err)?;
            acknowledged += len;
            acked.set(acknowledged);
        }
        Ok(())
    }
}

/// Reads until `buf` is full or the content ends; returns the bytes read.
async fn read_full(
    content: &mut (dyn AsyncRead + Send + Unpin),
    buf: &mut [u8],
) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = content.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

fn map_err(error: SftpError) -> RemoteError {
    match error {
        SftpError::Status(status) => {
            let kind = match status.status_code {
                StatusCode::NoSuchFile => RemoteErrorKind::NotFound,
                StatusCode::PermissionDenied => RemoteErrorKind::Denied,
                StatusCode::OpUnsupported => RemoteErrorKind::Unsupported,
                _ => RemoteErrorKind::Failed,
            };
            let message = if status.error_message.is_empty() {
                status.status_code.to_string()
            } else {
                format!("{}: {}", status.status_code, status.error_message)
            };
            RemoteError::new(kind, message)
        }
        other => RemoteError::failed(other.to_string()),
    }
}
