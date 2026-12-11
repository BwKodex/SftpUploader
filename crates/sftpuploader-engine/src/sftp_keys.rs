//! Private-key files for `sftp.auth_method = "private_key"`.
//!
//! `russh` reads OpenSSH, PKCS#8 (plain or encrypted), PuTTY and unencrypted
//! legacy PEM keys itself. Legacy encrypted PEM RSA keys (`Proc-Type:
//! 4,ENCRYPTED` with a `DEK-Info` header, as written by `openssl rsa
//! -traditional` and older `ssh-keygen -m PEM`) are decrypted here, because
//! `russh` only knows AES-128-CBC for them: this module adds AES-192/256-CBC
//! and DES-EDE3-CBC. The decrypted key is handed back to `russh` as an
//! unencrypted PEM.

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockModeDecrypt, KeyIvInit};
use data_encoding::{BASE64_MIME, HEXUPPER_PERMISSIVE};
use russh::keys::PrivateKey;
use zeroize::Zeroizing;

use crate::remote::RemoteError;
use crate::secrets::names;

const RSA_BEGIN: &str = "-----BEGIN RSA PRIVATE KEY-----";
const RSA_END: &str = "-----END RSA PRIVATE KEY-----";

/// Reads a private-key file's text, decrypting it with `passphrase` when it
/// is encrypted. Errors never contain key material.
pub fn decode_private_key(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, RemoteError> {
    if let Some(legacy) = LegacyPem::parse(text)? {
        let Some(passphrase) = passphrase else {
            return Err(encrypted_without_passphrase());
        };
        let der = legacy.decrypt(passphrase)?;
        let pem = Zeroizing::new(format!(
            "{RSA_BEGIN}\n{}{RSA_END}\n",
            BASE64_MIME.encode(&der)
        ));
        return russh::keys::decode_secret_key(&pem, None).map_err(|_| wrong_passphrase());
    }
    match russh::keys::decode_secret_key(text, passphrase) {
        Ok(key) => Ok(key),
        Err(russh::keys::Error::KeyIsEncrypted) => Err(encrypted_without_passphrase()),
        Err(e) if passphrase.is_some() => Err(RemoteError::failed(format!(
            "cannot read the private key (wrong passphrase, or an unsupported format): {e}"
        ))),
        Err(e) => Err(RemoteError::failed(format!(
            "cannot read the private key: {e}"
        ))),
    }
}

fn encrypted_without_passphrase() -> RemoteError {
    RemoteError::failed(format!(
        "the private key is encrypted: set its passphrase as {} or store it with \
         --set-secret sftp_key_passphrase",
        names::SFTP_KEY_PASSPHRASE
    ))
}

fn wrong_passphrase() -> RemoteError {
    RemoteError::failed("cannot decrypt the private key: wrong passphrase, or a damaged key file")
}

/// An encrypted legacy PEM RSA key.
struct LegacyPem {
    cipher: LegacyCipher,
    iv: Vec<u8>,
    body: Vec<u8>,
}

#[derive(Clone, Copy)]
enum LegacyCipher {
    Aes128,
    Aes192,
    Aes256,
    DesEde3,
}

impl LegacyCipher {
    fn key_len(self) -> usize {
        match self {
            Self::Aes128 => 16,
            Self::Aes192 | Self::DesEde3 => 24,
            Self::Aes256 => 32,
        }
    }

    fn iv_len(self) -> usize {
        match self {
            Self::DesEde3 => 8,
            _ => 16,
        }
    }
}

impl LegacyPem {
    /// `None` when `text` is not an encrypted legacy PEM key.
    fn parse(text: &str) -> Result<Option<Self>, RemoteError> {
        let mut lines = text.lines().map(str::trim).skip_while(|l| *l != RSA_BEGIN);
        if lines.next().is_none() {
            return Ok(None);
        }
        let mut encrypted = false;
        let mut dek_info = None;
        let mut body = String::new();
        for line in lines {
            if line == RSA_END {
                break;
            }
            if let Some(value) = line.strip_prefix("Proc-Type:") {
                encrypted = value.trim().eq_ignore_ascii_case("4,ENCRYPTED");
            } else if let Some(value) = line.strip_prefix("DEK-Info:") {
                dek_info = Some(value.trim().to_owned());
            } else {
                body.push_str(line);
            }
        }
        if !encrypted {
            return Ok(None);
        }
        let damaged = || RemoteError::failed("cannot read the private key: damaged PEM headers");
        let dek_info = dek_info.ok_or_else(damaged)?;
        let (name, iv_hex) = dek_info.split_once(',').ok_or_else(damaged)?;
        let cipher = match name.trim().to_ascii_uppercase().as_str() {
            "AES-128-CBC" => LegacyCipher::Aes128,
            "AES-192-CBC" => LegacyCipher::Aes192,
            "AES-256-CBC" => LegacyCipher::Aes256,
            "DES-EDE3-CBC" => LegacyCipher::DesEde3,
            other => {
                return Err(RemoteError::failed(format!(
                    "the private key is encrypted with {other}, which is not supported; \
                     convert it with `ssh-keygen -p -f <key>` (OpenSSH format)"
                )));
            }
        };
        let iv = HEXUPPER_PERMISSIVE
            .decode(iv_hex.trim().as_bytes())
            .map_err(|_| damaged())?;
        if iv.len() != cipher.iv_len() {
            return Err(damaged());
        }
        let body = BASE64_MIME
            .decode(body.as_bytes())
            .map_err(|_| RemoteError::failed("cannot read the private key: damaged PEM body"))?;
        Ok(Some(Self { cipher, iv, body }))
    }

    /// The PKCS#1 DER of the key.
    fn decrypt(&self, passphrase: &str) -> Result<Zeroizing<Vec<u8>>, RemoteError> {
        let key = evp_bytes_to_key(passphrase.as_bytes(), &self.iv[..8], self.cipher.key_len());
        let mut buf = Zeroizing::new(self.body.clone());
        let len = match self.cipher {
            LegacyCipher::Aes128 => cbc_decrypt::<aes::Aes128>(&key, &self.iv, &mut buf),
            LegacyCipher::Aes192 => cbc_decrypt::<aes::Aes192>(&key, &self.iv, &mut buf),
            LegacyCipher::Aes256 => cbc_decrypt::<aes::Aes256>(&key, &self.iv, &mut buf),
            LegacyCipher::DesEde3 => cbc_decrypt::<des::TdesEde3>(&key, &self.iv, &mut buf),
        }
        .ok_or_else(wrong_passphrase)?;
        buf.truncate(len);
        Ok(buf)
    }
}

fn cbc_decrypt<C>(key: &[u8], iv: &[u8], buf: &mut [u8]) -> Option<usize>
where
    C: aes::cipher::BlockCipherDecrypt,
    cbc::Decryptor<C>: KeyIvInit + BlockModeDecrypt,
{
    let decryptor = cbc::Decryptor::<C>::new_from_slices(key, iv).ok()?;
    decryptor.decrypt_padded::<Pkcs7>(buf).ok().map(<[u8]>::len)
}

/// OpenSSL's `EVP_BytesToKey` with MD5 and one round, as legacy PEM uses:
/// `D_i = MD5(D_{i-1} || passphrase || salt)`, concatenated to `len` bytes.
fn evp_bytes_to_key(passphrase: &[u8], salt: &[u8], len: usize) -> Zeroizing<Vec<u8>> {
    let mut key = Zeroizing::new(Vec::with_capacity(len + 16));
    let mut previous: Option<[u8; 16]> = None;
    while key.len() < len {
        let mut md5 = md5::Context::new();
        if let Some(previous) = previous {
            md5.consume(previous);
        }
        md5.consume(passphrase);
        md5.consume(salt);
        let digest = md5.finalize().0;
        key.extend_from_slice(&digest);
        previous = Some(digest);
    }
    key.truncate(len);
    key
}
