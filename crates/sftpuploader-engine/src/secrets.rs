//! The `SecretProvider` seam: where Secrets come from.
//!
//! The production provider (ticket #30) layers the environment (and `_FILE`
//! variants) over the per-account Secret Store. [`EnvSecrets`] is the
//! environment-only stand-in until then; [`crate::fakes::FakeSecrets`] is for
//! tests.

use zeroize::Zeroizing;

/// Secret names, spelled as their environment variables
/// (docs/spec/parity-and-cli.md). S3 names are per Source: see [`s3_access_key`].
pub mod names {
    pub const SFTP_PASSWORD: &str = "SFTPUPLOADER_SFTP_PASSWORD";
    pub const SFTP_KEY_PASSPHRASE: &str = "SFTPUPLOADER_SFTP_KEY_PASSPHRASE";

    /// `SFTPUPLOADER_S3_<SOURCE>_ACCESS_KEY`.
    pub fn s3_access_key(source: &str) -> String {
        format!("SFTPUPLOADER_S3_{}_ACCESS_KEY", env_part(source))
    }

    /// `SFTPUPLOADER_S3_<SOURCE>_SECRET_KEY`.
    pub fn s3_secret_key(source: &str) -> String {
        format!("SFTPUPLOADER_S3_{}_SECRET_KEY", env_part(source))
    }

    /// The Source name uppercased, any other character than `A-Z0-9` as `_`.
    fn env_part(source: &str) -> String {
        source
            .chars()
            .map(|c| {
                let c = c.to_ascii_uppercase();
                if c.is_ascii_alphanumeric() { c } else { '_' }
            })
            .collect()
    }
}

pub use names::{s3_access_key, s3_secret_key};

/// A Secret value: zeroed on drop, never shown by `Debug` or `Display`.
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The value. Never log it; pass it straight to the adapter.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Supplies Secrets by name (see [`names`]). `None` means not set (or no
/// longer readable).
pub trait SecretProvider: Send + Sync {
    fn get(&self, name: &str) -> Option<Secret>;
}

/// Reads Secrets from the environment only (no store yet): the variable
/// `NAME` itself, else `NAME_FILE` naming a file that holds the value. One
/// trailing line break of the file is dropped. An unreadable file reads as
/// unset.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnvSecrets;

impl SecretProvider for EnvSecrets {
    fn get(&self, name: &str) -> Option<Secret> {
        if let Ok(value) = std::env::var(name) {
            return Some(Secret::new(value));
        }
        let path = std::env::var_os(format!("{name}_FILE"))?;
        let mut value = Zeroizing::new(std::fs::read_to_string(path).ok()?);
        if value.ends_with('\n') {
            value.pop();
            if value.ends_with('\r') {
                value.pop();
            }
        }
        Some(Secret(value))
    }
}
