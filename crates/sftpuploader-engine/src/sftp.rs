//! The real [`Remote`]: SSH and SFTP over `russh` + `russh-sftp`
//! (docs/spec/sftp-and-security.md).
//!
//! - Host keys are pinned by `sftp.host_key_fingerprint` (`SHA256:<base64>`
//!   or the legacy `MD5:aa:bb:...`) and checked during key exchange, before
//!   any credential is sent. Without a pin the connection is refused with
//!   [`RemoteErrorKind::UnknownHostKey`] carrying the presented key (the
//!   engine may ask the user and connect again with it pinned).
//! - Key exchange follows `sftp.key_exchange`: `prefer` offers the hybrid
//!   post-quantum exchanges first with classical fallbacks, `require` offers
//!   only hybrids (and also refuses a classical result in the key-exchange
//!   hook, at the first exchange and at every rekey), `classical` offers no
//!   hybrid. The negotiated algorithm is reported through
//!   [`RemoteSession::key_exchange`].
//! - Password authentication ([`names::SFTP_PASSWORD`]) or a private key
//!   (`sftp.private_key_path`, passphrase [`names::SFTP_KEY_PASSPHRASE`];
//!   see [`decode_private_key`] for the formats).
//! - Without `posix-rename@openssh.com` a replacing rename falls back to
//!   RENAME, then REMOVE + RENAME (not atomic).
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
use russh::keys::ssh_key::public::KeyData;
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{AlgorithmKind, ChannelMsg, Preferred, client};
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::Limits;
use russh_sftp::extensions;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use sftpuploader_core::config::{AuthMethod, KeyExchange, SftpConfig};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

use crate::remote::{
    AckedBytes, CommandOutput, PresentedHostKey, Remote, RemoteError, RemoteErrorKind,
    RemoteFileInfo, RemoteSession, is_post_quantum_kex,
};
use crate::secrets::{Secret, SecretProvider, names};
pub use crate::sftp_keys::decode_private_key;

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
        let credentials = Credentials::load(destination, secrets)?;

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
            &credentials,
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
    credentials: &Credentials,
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
            let key = lock(&presented).clone();
            return Err(match (pin, key) {
                (None, Some(key)) => RemoteError::unknown_host_key(
                    format!(
                        "the host key of {host} is not pinned: the server presents {}; \
                         set sftp.host_key_fingerprint to accept it",
                        key.sha256
                    ),
                    key,
                ),
                (None, None) => RemoteError::denied(format!(
                    "the host key of {host} is not pinned; set sftp.host_key_fingerprint"
                )),
                (Some(pin), key) => {
                    let shown = key.map_or_else(
                        || "an unknown key".to_owned(),
                        |k| match pin {
                            Pin::Sha256(_) => k.sha256,
                            Pin::Md5(_) => k.md5,
                        },
                    );
                    RemoteError::denied(format!(
                        "host key mismatch for {host}: expected {pin}, the server presents {shown}"
                    ))
                }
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

    let auth = match credentials {
        Credentials::Password(password) => {
            ssh.authenticate_password(username, password.expose()).await
        }
        Credentials::Key(key) => {
            // RSA keys sign with the best hash the server accepts (SHA-512 or
            // SHA-256): servers refuse SHA-1 `ssh-rsa` nowadays.
            let hash = ssh
                .best_supported_rsa_hash()
                .await
                .map_err(|e| RemoteError::failed(format!("authentication failed: {e}")))?
                .flatten();
            ssh.authenticate_publickey(username, PrivateKeyWithHashAlg::new(key.clone(), hash))
                .await
        }
    }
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
    let mut read_chunk = WRITE_CHUNK as u32;
    if has(extensions::LIMITS, "1") {
        let limits = Limits::from(sftp.limits().await.map_err(map_err)?);
        if let Some(write_len) = limits.write_len {
            chunk = chunk.min(usize::try_from(write_len).unwrap_or(usize::MAX));
        }
        if let Some(read_len) = limits.read_len {
            read_chunk = read_chunk.min(u32::try_from(read_len).unwrap_or(u32::MAX));
        }
        sftp.set_limits(limits);
    }

    Ok(SftpSession {
        ssh,
        sftp,
        posix_rename,
        chunk,
        read_chunk,
        key_exchange,
    })
}

/// How the session authenticates (`sftp.auth_method`).
enum Credentials {
    Password(Secret),
    Key(Arc<PrivateKey>),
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

impl Credentials {
    fn load(destination: &SftpConfig, secrets: &dyn SecretProvider) -> Result<Self, RemoteError> {
        match destination.auth_method {
            AuthMethod::Password => secrets
                .get(names::SFTP_PASSWORD)
                .map(Self::Password)
                .ok_or_else(|| {
                    RemoteError::failed(format!(
                        "no SFTP password: set {} or store it with --set-secret sftp_password",
                        names::SFTP_PASSWORD
                    ))
                }),
            AuthMethod::PrivateKey => {
                let path = destination
                    .private_key_path
                    .as_deref()
                    .ok_or_else(|| RemoteError::failed("sftp.private_key_path is not set"))?;
                let text = Zeroizing::new(std::fs::read_to_string(path).map_err(|e| {
                    RemoteError::failed(format!(
                        "cannot read the private key {}: {e}",
                        path.display()
                    ))
                })?);
                let passphrase = secrets.get(names::SFTP_KEY_PASSPHRASE);
                let key = decode_private_key(&text, passphrase.as_ref().map(Secret::expose))
                    .map_err(|e| {
                        RemoteError::new(e.kind, format!("{}: {}", path.display(), e.message))
                    })?;
                Ok(Self::Key(Arc::new(key)))
            }
        }
    }
}

/// A configured host-key pin (`sftp.host_key_fingerprint`), normalised to
/// the form `ssh-keygen -l` prints.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pin {
    /// `SHA256:<base64 without padding>`.
    Sha256(String),
    /// `MD5:<lower-case hex pairs joined by colons>`.
    Md5(String),
}

impl Pin {
    /// Accepts `SHA256:<base64>` (padding optional), `MD5:aa:bb:...` and the
    /// bare legacy `aa:bb:...` form; prefixes and hex digits in any case.
    fn parse(text: &str) -> Result<Self, RemoteError> {
        let text = text.trim();
        let (alg, rest) = text.split_once(':').unwrap_or(("", text));
        if alg.eq_ignore_ascii_case("SHA256") && !rest.is_empty() {
            return Ok(Self::Sha256(format!(
                "SHA256:{}",
                rest.trim_end_matches('=')
            )));
        }
        let md5 = if alg.eq_ignore_ascii_case("MD5") {
            rest
        } else {
            text
        };
        parse_md5(md5).map(Self::Md5).ok_or_else(|| {
            RemoteError::failed(format!(
                "sftp.host_key_fingerprint '{text}' is not of the form SHA256:<base64> \
                 or MD5:<16 hex pairs>"
            ))
        })
    }

    fn matches(&self, fingerprint: &str) -> bool {
        match self {
            Self::Sha256(pin) | Self::Md5(pin) => pin == fingerprint,
        }
    }
}

impl std::fmt::Display for Pin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sha256(pin) | Self::Md5(pin) => f.write_str(pin),
        }
    }
}

/// `MD5:` and 16 lower-case hex pairs, from `aa:bb:...` in any case.
fn parse_md5(text: &str) -> Option<String> {
    let pairs: Vec<&str> = text.split(':').collect();
    let valid = pairs.len() == 16
        && pairs
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    valid.then(|| format!("MD5:{}", pairs.join(":").to_ascii_lowercase()))
}

/// The legacy fingerprint, as `ssh-keygen -l -E md5` prints it: MD5 over
/// the key's SSH wire encoding.
fn md5_fingerprint(key: &KeyData) -> String {
    let blob = PublicKey::from(key.clone()).to_bytes().unwrap_or_default();
    let hex: Vec<String> = md5::compute(blob)
        .0
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("MD5:{}", hex.join(":"))
}

/// Checks the server's host key during key exchange, before authentication,
/// and records (under `require`: enforces) the negotiated key exchange.
struct HostKeyCheck {
    pin: Option<Pin>,
    presented: Arc<Mutex<Option<PresentedHostKey>>>,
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
        let presented = PresentedHostKey {
            sha256: key.fingerprint(HashAlg::Sha256).to_string(),
            md5: md5_fingerprint(key),
        };
        let accepted = self.pin.as_ref().is_some_and(|pin| {
            pin.matches(match pin {
                Pin::Sha256(_) => &presented.sha256,
                Pin::Md5(_) => &presented.md5,
            })
        });
        *lock(&self.presented) = Some(presented);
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
    /// The SSH connection: open for as long as the session lives, and used
    /// for commands (hash Verification).
    ssh: client::Handle<HostKeyCheck>,
    sftp: RawSftpSession,
    posix_rename: bool,
    /// Bytes per WRITE request.
    chunk: usize,
    /// Bytes per READ request.
    read_chunk: u32,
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
        if self.posix_rename {
            match self.sftp.posix_rename(from, to).await {
                Err(SftpError::Status(s)) if s.status_code == StatusCode::OpUnsupported => {
                    self.posix_rename = false;
                }
                other => return other.map(|_| ()).map_err(map_err),
            }
        }
        self.replace_without_posix_rename(from, to).await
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

    async fn read(
        &mut self,
        path: &str,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<(), RemoteError> {
        let handle = self
            .sftp
            .open(path, OpenFlags::READ, FileAttributes::empty())
            .await
            .map_err(map_err)?
            .handle;
        let read = self.read_all(&handle, sink).await;
        let closed = self.sftp.close(handle).await.map_err(map_err);
        read?;
        closed.map(|_| ())
    }

    async fn run_command(&mut self, command: &str) -> Result<CommandOutput, RemoteError> {
        let mut channel = self
            .ssh
            .channel_open_session()
            .await
            .map_err(|e| RemoteError::failed(format!("cannot open an SSH channel: {e}")))?;
        channel.exec(true, command).await.map_err(|e| {
            RemoteError::new(
                RemoteErrorKind::Unsupported,
                format!("the server runs no commands: {e}"),
            )
        })?;
        // No input: a server that forces an SFTP-only shell then ends the
        // command instead of waiting for SFTP packets.
        let _ = channel.eof().await;
        let mut output = CommandOutput::default();
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => output.stdout.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, .. } => output.stderr.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => output.exit_status = Some(exit_status),
                ChannelMsg::Failure => {
                    return Err(RemoteError::new(
                        RemoteErrorKind::Unsupported,
                        "the server refuses to run commands",
                    ));
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        Ok(output)
    }
}

impl SftpSession {
    /// Reads the open handle to its end into `sink`, one request at a time.
    async fn read_all(
        &self,
        handle: &russh_sftp::protocol::SftpHandle,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<(), RemoteError> {
        let mut offset = 0u64;
        loop {
            let data = match self.sftp.read(handle, offset, self.read_chunk).await {
                Ok(data) => data.data,
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break,
                Err(e) => return Err(map_err(e)),
            };
            if data.is_empty() {
                break;
            }
            sink.write_all(&data)
                .await
                .map_err(|e| RemoteError::failed(format!("cannot take the content read: {e}")))?;
            offset += data.len() as u64;
        }
        Ok(())
    }

    /// The fallback when the server has no `posix-rename@openssh.com`: a
    /// plain SFTP RENAME, which fails if `to` exists; then REMOVE `to` and
    /// RENAME again. Not atomic: between the two steps `to` is briefly
    /// missing (never partial).
    async fn replace_without_posix_rename(
        &mut self,
        from: &str,
        to: &str,
    ) -> Result<(), RemoteError> {
        let Err(first) = self.sftp.rename(from, to).await else {
            return Ok(());
        };
        match self.sftp.remove(to).await {
            Ok(_) => self
                .sftp
                .rename(from, to)
                .await
                .map(|_| ())
                .map_err(map_err),
            // Nothing to replace: the first refusal had another reason.
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => {
                Err(map_err(first))
            }
            Err(remove) => {
                let mut error = map_err(remove);
                error.message = format!(
                    "the server has no posix-rename and {to} cannot be removed to replace it: {}",
                    error.message
                );
                Err(error)
            }
        }
    }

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
