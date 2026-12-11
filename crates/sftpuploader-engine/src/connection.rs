//! Checking the Destination without a Run: one connection with the
//! configured authentication, host-key pin and key exchange policy, then
//! closed. Shared by `--check-connection`, the GUI's Test connection and
//! the terminal UI's F5.

use std::time::Duration;

use serde::Serialize;
use sftpuploader_core::config::SftpConfig;

use crate::remote::{PresentedHostKey, Remote, RemoteError, is_post_quantum_kex};
use crate::secrets::SecretProvider;

/// A connection that worked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ConnectionCheck {
    /// `host:port`.
    pub target: String,
    /// The negotiated key exchange, when the adapter reports one.
    pub key_exchange: Option<String>,
    pub post_quantum: bool,
}

impl std::fmt::Display for ConnectionCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "connected to {}", self.target)?;
        if let Some(kex) = &self.key_exchange {
            let kind = if self.post_quantum {
                "post-quantum hybrid"
            } else {
                "classical"
            };
            write!(f, " (key exchange {kex}, {kind})")?;
        }
        Ok(())
    }
}

/// Why the check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionError {
    pub target: String,
    pub message: String,
    /// The server's host key when none is pinned: what to pin
    /// (`sftp.host_key_fingerprint`) after checking it out of band.
    pub presented_host_key: Option<PresentedHostKey>,
}

impl std::fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cannot connect to {}: {}", self.target, self.message)
    }
}

impl std::error::Error for ConnectionError {}

/// Connects once to the Destination `sftp` describes, within
/// `sftp.connect_timeout_seconds` (plus a little), and reports how.
pub async fn check_connection(
    remote: &dyn Remote,
    sftp: &SftpConfig,
    secrets: &dyn SecretProvider,
) -> Result<ConnectionCheck, ConnectionError> {
    let target = format!(
        "{}:{}",
        sftp.host.as_deref().unwrap_or("(no host)"),
        sftp.port
    );
    let fail = |error: RemoteError| ConnectionError {
        target: target.clone(),
        message: error.message,
        presented_host_key: error.host_key,
    };
    if sftp.host.as_deref().is_none_or(str::is_empty) {
        return Err(fail(RemoteError::failed("sftp.host is not set")));
    }
    let timeout = Duration::from_secs(sftp.connect_timeout_seconds.max(1) + 5);
    let session = match tokio::time::timeout(timeout, remote.connect(sftp, secrets)).await {
        Ok(Ok(session)) => session,
        Ok(Err(e)) => return Err(fail(e)),
        Err(_) => return Err(fail(RemoteError::failed("timed out"))),
    };
    let key_exchange = session.key_exchange();
    Ok(ConnectionCheck {
        post_quantum: key_exchange.as_deref().is_some_and(is_post_quantum_kex),
        target,
        key_exchange,
    })
}
