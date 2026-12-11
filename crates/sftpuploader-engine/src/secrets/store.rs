//! The per-account Secret Store (docs/spec/state-secrets-config.md).
//!
//! Two files in the per-account folder:
//! - [`KEY_FILE`]: a random 256-bit master key from the OS RNG, owner-only.
//! - [`STORE_FILE`]: JSON recording its algorithm identifiers (`cipher`,
//!   `kdf`), a random salt and one entry per Secret (nonce, ciphertext).
//!
//! Each Secret is sealed with AES-256-GCM, its name as associated data, under
//! a key derived with HKDF-SHA-512 from the master key, the salt, the machine
//! ID, the account name and the Secret's name. A copied store therefore does
//! not open on another machine or for another account, and any change to an
//! entry is detected. A value that cannot be decrypted reads as unreadable,
//! which callers treat as unset.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha512;
use zeroize::Zeroizing;

use super::{Secret, machine};

/// The encrypted Secrets, in the per-account folder.
pub const STORE_FILE: &str = "secrets.json";
/// The master key, beside [`STORE_FILE`], owner-only.
pub const KEY_FILE: &str = "secrets.key";

const FORMAT: &str = "sftpuploader-secret-store";
const FORMAT_VERSION: u32 = 1;
const CIPHER: &str = "AES-256-GCM";
const KDF: &str = "HKDF-SHA-512";
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const SALT_LEN: usize = 32;
const KDF_LABEL: &[u8] = b"sftpuploader secret store v1";

/// What binds a store to one machine and one account.
#[derive(Clone, PartialEq, Eq)]
pub struct StoreIdentity {
    machine_id: String,
    account: String,
}

impl StoreIdentity {
    pub fn new(machine_id: impl Into<String>, account: impl Into<String>) -> Self {
        Self {
            machine_id: machine_id.into(),
            account: account.into(),
        }
    }

    /// This machine's ID and the current account's user name. Fails on a
    /// machine with no stable ID: there is no fallback key.
    pub fn current() -> Result<Self, SecretStoreError> {
        let machine_id = machine::machine_id().map_err(SecretStoreError::NoMachineId)?;
        let account = whoami::username().map_err(|e| SecretStoreError::NoAccount(e.to_string()))?;
        Ok(Self::new(machine_id, account))
    }
}

impl std::fmt::Debug for StoreIdentity {
    // The machine ID is confidential (machine-id(5)); show the account only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreIdentity")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

/// The state of one Secret, as `--list-secrets` and the UIs show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SecretState {
    Set,
    Unset,
    /// Stored, but it cannot be decrypted (other machine or account, lost
    /// key file, tampering). Counts as not set.
    Unreadable,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum SecretStoreError {
    /// The machine has no stable ID.
    NoMachineId(String),
    /// The account name is unknown.
    NoAccount(String),
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// The store or key file cannot be parsed, or uses algorithms this
    /// version does not know.
    Damaged {
        path: PathBuf,
        reason: String,
    },
    /// The Secret is stored but cannot be decrypted.
    Unreadable {
        name: String,
    },
    /// The OS random number generator failed.
    Random(String),
}

impl std::fmt::Display for SecretStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoMachineId(reason) => write!(
                f,
                "this machine has no stable ID, so the Secret Store cannot be used ({reason}); \
                 supply Secrets through environment variables"
            ),
            Self::NoAccount(reason) => write!(f, "cannot tell the account name: {reason}"),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Damaged { path, reason } => write!(f, "{}: {reason}", path.display()),
            Self::Unreadable { name } => write!(
                f,
                "{name} is stored but cannot be decrypted on this machine and account"
            ),
            Self::Random(reason) => write!(f, "the OS random number generator failed: {reason}"),
        }
    }
}

impl std::error::Error for SecretStoreError {}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreFile {
    format: String,
    version: u32,
    cipher: String,
    kdf: String,
    salt: String,
    secrets: BTreeMap<String, Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    nonce: String,
    ciphertext: String,
}

/// One account's Secret Store in `dir` (normally the per-account folder,
/// `sftpuploader_core::config::paths::account_dir`). Nothing is read or
/// created until used; every call reads the files afresh.
#[derive(Debug, Clone)]
pub struct SecretStore {
    dir: PathBuf,
    identity: StoreIdentity,
}

impl SecretStore {
    pub fn open(dir: impl Into<PathBuf>, identity: StoreIdentity) -> Self {
        Self {
            dir: dir.into(),
            identity,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The value of `name`: `Ok(None)` when not stored, an error when stored
    /// but unreadable or when the store itself is damaged.
    pub fn get(&self, name: &str) -> Result<Option<Secret>, SecretStoreError> {
        let Some(file) = self.load()? else {
            return Ok(None);
        };
        let Some(entry) = file.secrets.get(name) else {
            return Ok(None);
        };
        let unreadable = || SecretStoreError::Unreadable { name: name.into() };
        let key = self.read_key()?.ok_or_else(unreadable)?;
        let salt = hex::decode(&file.salt).map_err(|_| self.damaged("the salt is not hex"))?;
        let nonce = hex::decode(&entry.nonce).map_err(|_| unreadable())?;
        let ciphertext = hex::decode(&entry.ciphertext).map_err(|_| unreadable())?;
        if nonce.len() != NONCE_LEN {
            return Err(unreadable());
        }
        let cipher = self.cipher(&key, &salt, name);
        let plain = cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &ciphertext,
                    aad: name.as_bytes(),
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| unreadable())?;
        let text = std::str::from_utf8(&plain).map_err(|_| unreadable())?;
        Ok(Some(Secret::new(text)))
    }

    /// Set, Unset or Unreadable (a damaged store makes every name unreadable).
    pub fn state(&self, name: &str) -> SecretState {
        match self.get(name) {
            Ok(Some(_)) => SecretState::Set,
            Ok(None) => SecretState::Unset,
            Err(_) => SecretState::Unreadable,
        }
    }

    /// The stored names, sorted, whether readable or not.
    pub fn names(&self) -> Result<Vec<String>, SecretStoreError> {
        Ok(self
            .load()?
            .map(|file| file.secrets.into_keys().collect())
            .unwrap_or_default())
    }

    /// Stores `value` under `name`, replacing any earlier value. Creates the
    /// folder, the master key and the store on first use. Refuses to touch a
    /// damaged store.
    pub fn set(&self, name: &str, value: &Secret) -> Result<(), SecretStoreError> {
        let mut file = match self.load()? {
            Some(file) => file,
            None => StoreFile {
                format: FORMAT.into(),
                version: FORMAT_VERSION,
                cipher: CIPHER.into(),
                kdf: KDF.into(),
                salt: hex::encode(random::<SALT_LEN>()?),
                secrets: BTreeMap::new(),
            },
        };
        self.create_dir()?;
        let key = match self.read_key()? {
            Some(key) => key,
            None => self.create_key()?,
        };
        let salt = hex::decode(&file.salt).map_err(|_| self.damaged("the salt is not hex"))?;
        let nonce = random::<NONCE_LEN>()?;
        let ciphertext = self
            .cipher(&key, &salt, name)
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: value.expose().as_bytes(),
                    aad: name.as_bytes(),
                },
            )
            .map_err(|_| SecretStoreError::Random("encryption failed".into()))?;
        file.secrets.insert(
            name.into(),
            Entry {
                nonce: hex::encode(nonce),
                ciphertext: hex::encode(ciphertext),
            },
        );
        self.save(&file)
    }

    /// Removes `name`; `Ok(false)` when it was not stored. Works for an
    /// unreadable entry too.
    pub fn clear(&self, name: &str) -> Result<bool, SecretStoreError> {
        let Some(mut file) = self.load()? else {
            return Ok(false);
        };
        if file.secrets.remove(name).is_none() {
            return Ok(false);
        }
        self.save(&file)?;
        Ok(true)
    }

    fn store_path(&self) -> PathBuf {
        self.dir.join(STORE_FILE)
    }

    fn key_path(&self) -> PathBuf {
        self.dir.join(KEY_FILE)
    }

    fn damaged(&self, reason: &str) -> SecretStoreError {
        SecretStoreError::Damaged {
            path: self.store_path(),
            reason: reason.into(),
        }
    }

    fn io(path: PathBuf) -> impl FnOnce(io::Error) -> SecretStoreError {
        move |source| SecretStoreError::Io { path, source }
    }

    /// The store file, None when there is none yet.
    fn load(&self) -> Result<Option<StoreFile>, SecretStoreError> {
        let path = self.store_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Self::io(path)(e)),
        };
        let file: StoreFile = serde_json::from_str(&text)
            .map_err(|e| self.damaged(&format!("not a Secret Store file: {e}")))?;
        if file.format != FORMAT {
            return Err(self.damaged(&format!("unknown format {:?}", file.format)));
        }
        if file.version != FORMAT_VERSION {
            return Err(self.damaged(&format!(
                "format version {} is not supported (this version reads {FORMAT_VERSION})",
                file.version
            )));
        }
        if file.cipher != CIPHER || file.kdf != KDF {
            return Err(self.damaged(&format!(
                "unsupported algorithms (cipher {:?}, kdf {:?})",
                file.cipher, file.kdf
            )));
        }
        Ok(Some(file))
    }

    fn save(&self, file: &StoreFile) -> Result<(), SecretStoreError> {
        let json = serde_json::to_vec_pretty(file).expect("the store serialises");
        let path = self.store_path();
        write_private(&path, &json).map_err(Self::io(path))
    }

    fn create_dir(&self) -> Result<(), SecretStoreError> {
        fs::create_dir_all(&self.dir).map_err(Self::io(self.dir.clone()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))
                .map_err(Self::io(self.dir.clone()))?;
        }
        Ok(())
    }

    fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>, SecretStoreError> {
        let path = self.key_path();
        let key = match fs::read(&path) {
            Ok(key) => Zeroizing::new(key),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Self::io(path)(e)),
        };
        if key.len() != KEY_LEN {
            return Err(SecretStoreError::Damaged {
                path,
                reason: format!("the master key must be {KEY_LEN} bytes"),
            });
        }
        Ok(Some(key))
    }

    /// Generates the master key into a new owner-only file. If another
    /// process created it first, uses that one.
    fn create_key(&self) -> Result<Zeroizing<Vec<u8>>, SecretStoreError> {
        let path = self.key_path();
        let key = Zeroizing::new(random::<KEY_LEN>()?.to_vec());
        match create_private(&path, &key) {
            Ok(()) => Ok(key),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => self
                .read_key()?
                .ok_or_else(|| Self::io(path)(io::ErrorKind::NotFound.into())),
            Err(e) => Err(Self::io(path)(e)),
        }
    }

    /// The AES-256-GCM cipher for one Secret.
    fn cipher(&self, master: &[u8], salt: &[u8], name: &str) -> Aes256Gcm {
        let mut info = KDF_LABEL.to_vec();
        for part in [&self.identity.machine_id, &self.identity.account, name] {
            info.extend_from_slice(&(part.len() as u32).to_be_bytes());
            info.extend_from_slice(part.as_bytes());
        }
        let mut okm = Zeroizing::new([0u8; KEY_LEN]);
        Hkdf::<Sha512>::new(Some(salt), master)
            .expand(&info, okm.as_mut())
            .expect("32 bytes is a valid HKDF-SHA-512 length");
        Aes256Gcm::new_from_slice(okm.as_ref()).expect("32-byte key")
    }
}

fn random<const N: usize>() -> Result<[u8; N], SecretStoreError> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| SecretStoreError::Random(e.to_string()))?;
    Ok(bytes)
}

/// Creates `path` (it must not exist) readable by the owner only.
fn create_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written.and_then(|()| restrict_to_owner(path)) {
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

/// Replaces `path` atomically (temp file then rename) with an owner-only file.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    create_private(&tmp, bytes)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Unix: the file was created `0600`. Windows: replace the inherited ACL
/// with one granting the current user only (via the built-in `icacls`; the
/// workspace forbids `unsafe`, which the Win32 security API would need).
#[cfg(not(windows))]
fn restrict_to_owner(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn restrict_to_owner(path: &Path) -> io::Result<()> {
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(domain), Ok(user)) => format!("{domain}\\{user}"),
        _ => whoami::username().map_err(io::Error::other)?,
    };
    let status = std::process::Command::new("icacls")
        .arg(path)
        .args(["/inheritance:r", "/grant:r"])
        .arg(format!("{user}:F"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "icacls could not make {} owner-only ({status})",
            path.display()
        )))
    }
}
