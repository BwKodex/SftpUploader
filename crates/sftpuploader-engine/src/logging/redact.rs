//! Exact-value redaction of known Secrets.

use std::sync::{Arc, RwLock};

use sftpuploader_core::config::Config;
use zeroize::Zeroizing;

use crate::secrets::{LayeredSecrets, SecretProvider, names};

/// What a known Secret value becomes.
pub const REDACTED: &str = "***";

/// Replaces the exact known Secret values with `***` (no pattern
/// guessing). Cheap to clone; clones share the values, so a surface can
/// refresh them after the user saves a Secret.
#[derive(Clone, Default)]
pub struct Redactor {
    /// Longest first, so a value containing another is replaced whole.
    values: Arc<RwLock<Vec<Zeroizing<String>>>>,
}

impl std::fmt::Debug for Redactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Redactor({} values)", self.read().len())
    }
}

impl Redactor {
    /// Knows no value yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The values of `names` that `provider` supplies.
    pub fn from_provider(
        provider: &dyn SecretProvider,
        names: impl IntoIterator<Item = String>,
    ) -> Self {
        let redactor = Self::new();
        redactor.refresh(provider, names);
        redactor
    }

    /// Every Secret the process can know: both SFTP Secrets, the S3 keys of
    /// `config`'s S3 Sources, any Secret named in the environment and every
    /// stored one.
    pub fn for_secrets(secrets: &LayeredSecrets, config: Option<&Config>) -> Self {
        Self::from_provider(secrets, known_secret_names(secrets, config))
    }

    /// Replaces the known values by those of `names` from `provider`.
    pub fn refresh(&self, provider: &dyn SecretProvider, names: impl IntoIterator<Item = String>) {
        let values: Vec<Zeroizing<String>> = names
            .into_iter()
            .filter_map(|name| provider.get(&name))
            .map(|secret| Zeroizing::new(secret.expose().to_owned()))
            .collect();
        self.store(values);
    }

    /// Replaces the known values (tests, or values a surface holds).
    pub fn set_values<S: AsRef<str>>(&self, values: impl IntoIterator<Item = S>) {
        self.store(
            values
                .into_iter()
                .map(|v| Zeroizing::new(v.as_ref().to_owned()))
                .collect(),
        );
    }

    fn store(&self, mut values: Vec<Zeroizing<String>>) {
        values.retain(|v| !v.is_empty());
        values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        values.dedup();
        *self.values.write().unwrap_or_else(|e| e.into_inner()) = values;
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Vec<Zeroizing<String>>> {
        self.values.read().unwrap_or_else(|e| e.into_inner())
    }

    /// `text` with every known value replaced by `***`.
    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for value in self.read().iter() {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), REDACTED);
            }
        }
        out
    }

    /// Whether `text` still holds a known value.
    pub fn leaks(&self, text: &str) -> bool {
        self.read().iter().any(|v| text.contains(v.as_str()))
    }
}

/// The Secrets a Run of `config` can read: both SFTP Secrets and the keys
/// of every Source (only S3 Sources have them; asking for others is
/// harmless).
pub fn config_secret_names(config: Option<&Config>) -> Vec<String> {
    let mut list = vec![
        names::SFTP_PASSWORD.to_owned(),
        names::SFTP_KEY_PASSPHRASE.to_owned(),
    ];
    for source in config.map(|c| c.source.as_slice()).unwrap_or_default() {
        list.push(names::s3_access_key(&source.name));
        list.push(names::s3_secret_key(&source.name));
    }
    list
}

/// The Secret names [`Redactor::for_secrets`] reads:
/// [`config_secret_names`], any Secret named in the environment and every
/// stored one.
pub fn known_secret_names(secrets: &LayeredSecrets, config: Option<&Config>) -> Vec<String> {
    let mut list = config_secret_names(config);
    list.extend(secrets.env_secret_names());
    if let Some(store) = secrets.store() {
        list.extend(store.names().unwrap_or_default());
    }
    list.sort();
    list.dedup();
    list
}
