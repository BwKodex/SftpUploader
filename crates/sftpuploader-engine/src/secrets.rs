//! The `SecretProvider` seam: where Secrets come from.
//!
//! [`LayeredSecrets`] is the production provider: environment variables
//! first (and their `<NAME>_FILE` variants), then the per-account
//! [`SecretStore`]. [`crate::fakes::FakeSecrets`] is for tests.

use std::collections::HashMap;
use std::path::PathBuf;

use zeroize::Zeroizing;

mod machine;
mod store;

pub use store::{KEY_FILE, STORE_FILE, SecretState, SecretStore, SecretStoreError, StoreIdentity};

/// Secret names, spelled as their environment variables
/// (docs/spec/parity-and-cli.md). S3 names are per Source: see [`s3_access_key`].
pub mod names {
    pub const SFTP_PASSWORD: &str = "SFTPUPLOADER_SFTP_PASSWORD";
    pub const SFTP_KEY_PASSPHRASE: &str = "SFTPUPLOADER_SFTP_KEY_PASSPHRASE";

    const PREFIX: &str = "SFTPUPLOADER_";

    /// `SFTPUPLOADER_S3_<SOURCE>_ACCESS_KEY`.
    pub fn s3_access_key(source: &str) -> String {
        format!("SFTPUPLOADER_S3_{}_ACCESS_KEY", env_part(source))
    }

    /// `SFTPUPLOADER_S3_<SOURCE>_SECRET_KEY`.
    pub fn s3_secret_key(source: &str) -> String {
        format!("SFTPUPLOADER_S3_{}_SECRET_KEY", env_part(source))
    }

    /// The full Secret name for user input such as `sftp_password` or
    /// `SFTPUPLOADER_S3_ARCHIVE_SECRET_KEY` (prefix optional, any case).
    /// None when it names no Secret.
    pub fn canonical(input: &str) -> Option<String> {
        let upper = input.to_ascii_uppercase();
        let full = if upper.starts_with(PREFIX) {
            upper
        } else {
            format!("{PREFIX}{upper}")
        };
        is_secret_name(&full).then_some(full)
    }

    /// Whether `name` is a full Secret name.
    pub fn is_secret_name(name: &str) -> bool {
        if name == SFTP_PASSWORD || name == SFTP_KEY_PASSPHRASE {
            return true;
        }
        let Some(rest) = name.strip_prefix("SFTPUPLOADER_S3_") else {
            return false;
        };
        let source = rest
            .strip_suffix("_ACCESS_KEY")
            .or_else(|| rest.strip_suffix("_SECRET_KEY"));
        source.is_some_and(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        })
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

/// Where a Secret stands, for `--list-secrets` and the UIs. Never the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretStatus {
    pub state: SecretState,
    /// Supplied by an environment variable (or its `_FILE` variant), which
    /// wins over the store.
    pub via_env: bool,
}

/// The production [`SecretProvider`]: `<NAME>` from the environment, else
/// the file named by `<NAME>_FILE` (one final newline removed), else the
/// Secret Store. A `_FILE` variable naming an unreadable file makes the
/// Secret unreadable; the store is not consulted then.
#[derive(Clone)]
pub struct LayeredSecrets {
    env: HashMap<String, String>,
    store: Option<SecretStore>,
}

impl std::fmt::Debug for LayeredSecrets {
    // The environment snapshot holds Secret values: never print it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayeredSecrets")
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

impl LayeredSecrets {
    /// `env` is a snapshot of the environment; `store` is None where the
    /// Secret Store cannot be used (no machine ID, no home folder).
    pub fn new(
        env: impl IntoIterator<Item = (String, String)>,
        store: Option<SecretStore>,
    ) -> Self {
        Self {
            env: env.into_iter().collect(),
            store,
        }
    }

    /// The process environment and this account's Secret Store, or the
    /// reason the store cannot be used (Secrets then come from the
    /// environment only).
    pub fn from_process() -> (Self, Option<SecretStoreError>) {
        let env: Vec<(String, String)> = std::env::vars().collect();
        let store = account_store(&env);
        let (store, problem) = match store {
            Ok(store) => (Some(store), None),
            Err(e) => (None, Some(e)),
        };
        (Self::new(env, store), problem)
    }

    pub fn store(&self) -> Option<&SecretStore> {
        self.store.as_ref()
    }

    /// The Secret names the environment supplies (`<NAME>` or
    /// `<NAME>_FILE`), never their values.
    pub fn env_secret_names(&self) -> Vec<String> {
        let mut found: Vec<String> = self
            .env
            .keys()
            .map(|k| k.strip_suffix("_FILE").unwrap_or(k))
            .filter(|k| names::is_secret_name(k))
            .map(str::to_owned)
            .collect();
        found.sort();
        found.dedup();
        found
    }

    pub fn status(&self, name: &str) -> SecretStatus {
        match self.env_value(name) {
            Some(Some(_)) => SecretStatus {
                state: SecretState::Set,
                via_env: true,
            },
            Some(None) => SecretStatus {
                state: SecretState::Unreadable,
                via_env: true,
            },
            None => SecretStatus {
                state: self
                    .store
                    .as_ref()
                    .map_or(SecretState::Unset, |s| s.state(name)),
                via_env: false,
            },
        }
    }

    /// None: the environment does not supply `name`. Some(None): a `_FILE`
    /// variable names a file that cannot be read.
    fn env_value(&self, name: &str) -> Option<Option<Secret>> {
        if let Some(value) = self.env.get(name) {
            return Some(Some(Secret::new(value.as_str())));
        }
        let path = self.env.get(&format!("{name}_FILE"))?;
        let Ok(bytes) = std::fs::read(path).map(Zeroizing::new) else {
            return Some(None);
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Some(None);
        };
        let text = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(text);
        Some(Some(Secret::new(text)))
    }
}

impl SecretProvider for LayeredSecrets {
    fn get(&self, name: &str) -> Option<Secret> {
        match self.env_value(name) {
            Some(value) => value,
            None => self.store.as_ref()?.get(name).ok().flatten(),
        }
    }
}

/// This account's Secret Store in the per-account folder
/// (`sftpuploader_core::config::paths::account_dir`).
pub fn account_store(env: &[(String, String)]) -> Result<SecretStore, SecretStoreError> {
    let lookup = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let dir: PathBuf = sftpuploader_core::config::paths::account_dir(&lookup).ok_or_else(|| {
        SecretStoreError::NoAccount("the home folder is unknown (HOME or APPDATA unset)".into())
    })?;
    Ok(SecretStore::open(dir, StoreIdentity::current()?))
}
