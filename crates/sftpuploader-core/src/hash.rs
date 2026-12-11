//! SHA-256 hashing (the only hash the Manifest uses).

use sha2::{Digest, Sha256};

/// An incremental SHA-256 that yields lower-case hex, as the Manifest wants.
#[derive(Debug, Clone, Default)]
pub struct Sha256Hasher {
    inner: Sha256,
    bytes: u64,
}

impl Sha256Hasher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
        self.bytes += data.len() as u64;
    }

    /// Bytes hashed so far.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Lower-case hex digest.
    pub fn finish_hex(self) -> String {
        hex::encode(self.inner.finalize())
    }
}

/// Lower-case hex SHA-256 of a byte slice.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finish_hex()
}
