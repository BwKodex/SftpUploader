//! Private-key files as the SFTP adapter reads them (default tier).
//!
//! The fixtures under `tests/fixtures/keys` are synthetic test-only keys:
//! one RSA key written by OpenSSL 3 as legacy PEM (`-traditional`) with each
//! cipher, passphrase `fixture-passphrase`, and its public key.

use std::path::PathBuf;

use sftpuploader_engine::remote::RemoteErrorKind;
use sftpuploader_engine::secrets::names::SFTP_KEY_PASSPHRASE;
use sftpuploader_engine::sftp::decode_private_key;

const PASSPHRASE: &str = "fixture-passphrase";

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/keys")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

/// `ssh-rsa AAAA...` without the comment.
fn expected_public_key() -> String {
    let line = fixture("rsa-legacy.pub");
    let mut parts = line.split_whitespace();
    format!("{} {}", parts.next().unwrap(), parts.next().unwrap())
}

#[test]
fn legacy_pem_rsa_keys_decrypt_with_every_common_cipher() {
    for cipher in ["des3", "aes128", "aes192", "aes256"] {
        let pem = fixture(&format!("rsa-legacy-{cipher}.pem"));
        let key =
            decode_private_key(&pem, Some(PASSPHRASE)).unwrap_or_else(|e| panic!("{cipher}: {e}"));
        let public = key.public_key().to_openssh().unwrap();
        assert_eq!(public, expected_public_key(), "{cipher}");
    }
}

#[test]
fn a_wrong_passphrase_is_reported_as_such() {
    for cipher in ["des3", "aes256"] {
        let pem = fixture(&format!("rsa-legacy-{cipher}.pem"));
        let error = decode_private_key(&pem, Some("not-the-passphrase")).unwrap_err();
        assert_eq!(error.kind, RemoteErrorKind::Failed);
        assert!(
            error.message.contains("passphrase"),
            "{cipher}: {}",
            error.message
        );
    }
}

#[test]
fn an_encrypted_key_without_a_passphrase_names_the_secret_to_set() {
    let pem = fixture("rsa-legacy-aes256.pem");
    let error = decode_private_key(&pem, None).unwrap_err();
    assert!(
        error.message.contains(SFTP_KEY_PASSPHRASE),
        "{}",
        error.message
    );
}

#[test]
fn an_unknown_legacy_cipher_is_refused_with_a_conversion_hint() {
    let pem = fixture("rsa-legacy-aes256.pem").replace("AES-256-CBC", "CAMELLIA-256-CBC");
    let error = decode_private_key(&pem, Some(PASSPHRASE)).unwrap_err();
    assert!(
        error.message.contains("CAMELLIA-256-CBC"),
        "{}",
        error.message
    );
    assert!(error.message.contains("ssh-keygen -p"), "{}", error.message);
}

#[test]
fn text_that_is_no_key_is_refused() {
    let error = decode_private_key("hello", None).unwrap_err();
    assert_eq!(error.kind, RemoteErrorKind::Failed);
}
