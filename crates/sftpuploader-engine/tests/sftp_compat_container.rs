//! SFTP compatibility against the container server: private keys, MD5 host
//! keys, servers without posix-rename, write-only accounts and Verification
//! (container tier: `cargo test --features container-tests`).

#![cfg(feature = "container-tests")]

#[path = "support/sftp_server.rs"]
mod sftp_server;

use std::path::{Path, PathBuf};

use sftp_server::{PASSWORD, SftpServer};
use sftpuploader_core::config::{AuthMethod, Config, SftpConfig};
use sftpuploader_engine::fakes::FakeSecrets;
use sftpuploader_engine::remote::{AckedBytes, Remote, RemoteErrorKind, RemoteSession};
use sftpuploader_engine::secrets::names::{SFTP_KEY_PASSPHRASE, SFTP_PASSWORD};
use sftpuploader_engine::sftp::SftpRemote;

const KEY_PASSPHRASE: &str = "fixture-passphrase";

fn destination(server: &SftpServer) -> SftpConfig {
    Config::from_toml_str(&server.sftp_toml("/upload"))
        .unwrap()
        .sftp
}

/// `destination` set up for key authentication with `key_text` written to
/// a file in `dir`.
fn key_destination(server: &SftpServer, dir: &Path, key_text: &str) -> SftpConfig {
    let path = dir.join("id_test");
    std::fs::write(&path, key_text).unwrap();
    let mut sftp = destination(server);
    sftp.auth_method = AuthMethod::PrivateKey;
    sftp.private_key_path = Some(path);
    sftp
}

async fn connect(
    sftp: &SftpConfig,
    secrets: &FakeSecrets,
) -> Result<Box<dyn RemoteSession>, sftpuploader_engine::remote::RemoteError> {
    SftpRemote::new().connect(sftp, secrets).await
}

/// Connects and uploads a small file, proving the session works.
async fn upload_hello(sftp: &SftpConfig, secrets: &FakeSecrets, server: &SftpServer, name: &str) {
    let mut session = connect(sftp, secrets)
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let path = format!("/upload/{name}.txt");
    session
        .upload(&path, &mut &b"hello"[..], &AckedBytes::new())
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(server.read(&path), b"hello", "{name}");
}

fn fixture_key(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/keys")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

// ------------------------------------------------------------ private keys

#[tokio::test(flavor = "multi_thread")]
async fn ed25519_and_rsa_keys_authenticate_with_and_without_a_passphrase() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&str, &[&str], Option<&str>); 6] = [
        ("ed25519-plain", &["-t", "ed25519", "-N", ""], None),
        (
            "ed25519-passphrase",
            &["-t", "ed25519", "-N", KEY_PASSPHRASE],
            Some(KEY_PASSPHRASE),
        ),
        ("rsa-plain", &["-t", "rsa", "-b", "3072", "-N", ""], None),
        (
            "rsa-passphrase",
            &["-t", "rsa", "-b", "3072", "-N", KEY_PASSPHRASE],
            Some(KEY_PASSPHRASE),
        ),
        // ssh-keygen's legacy PEM output: unencrypted, and AES-128-CBC.
        (
            "rsa-pem-plain",
            &["-t", "rsa", "-b", "2048", "-m", "PEM", "-N", ""],
            None,
        ),
        (
            "rsa-pem-passphrase",
            &["-t", "rsa", "-b", "2048", "-m", "PEM", "-N", KEY_PASSPHRASE],
            Some(KEY_PASSPHRASE),
        ),
    ];
    for (name, args, passphrase) in cases {
        let (private, public) = server.keygen(args);
        server.authorize_key(&public);
        let sftp = key_destination(&server, dir.path(), &private);
        let mut secrets = FakeSecrets::new();
        if let Some(passphrase) = passphrase {
            secrets = secrets.with(SFTP_KEY_PASSPHRASE, passphrase);
        }
        upload_hello(&sftp, &secrets, &server, name).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_pem_rsa_keys_with_other_ciphers_authenticate() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    server.authorize_key(&fixture_key("rsa-legacy.pub"));
    let dir = tempfile::tempdir().unwrap();
    let secrets = FakeSecrets::new().with(SFTP_KEY_PASSPHRASE, KEY_PASSPHRASE);
    for cipher in ["des3", "aes128", "aes192", "aes256"] {
        let sftp = key_destination(
            &server,
            dir.path(),
            &fixture_key(&format!("rsa-legacy-{cipher}.pem")),
        );
        upload_hello(&sftp, &secrets, &server, cipher).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_the_server_does_not_know_is_denied() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (private, _not_authorised) = server.keygen(&["-t", "ed25519", "-N", ""]);
    let sftp = key_destination(&server, dir.path(), &private);

    let error = connect(&sftp, &FakeSecrets::new()).await.err().unwrap();

    assert_eq!(error.kind, RemoteErrorKind::Denied, "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_encrypted_key_without_its_passphrase_fails_naming_the_secret() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (private, public) = server.keygen(&["-t", "ed25519", "-N", KEY_PASSPHRASE]);
    server.authorize_key(&public);
    let sftp = key_destination(&server, dir.path(), &private);

    let error = connect(&sftp, &FakeSecrets::new()).await.err().unwrap();

    assert!(error.message.contains(SFTP_KEY_PASSPHRASE), "{error}");
}

// ------------------------------------------------------------ host keys

#[tokio::test(flavor = "multi_thread")]
async fn an_md5_host_key_pin_is_accepted() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let secrets = FakeSecrets::new().with(SFTP_PASSWORD, PASSWORD);
    let md5 = server.md5_fingerprint();
    // As `ssh-keygen -E md5` prints it, upper-case, and without the prefix.
    for pin in [
        md5.clone(),
        md5.to_uppercase(),
        md5["MD5:".len()..].to_owned(),
    ] {
        let mut sftp = destination(&server);
        sftp.host_key_fingerprint = Some(pin.clone());
        upload_hello(&sftp, &secrets, &server, "md5").await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mismatched_md5_pin_is_refused_naming_the_md5_the_server_presents() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let secrets = FakeSecrets::new().with(SFTP_PASSWORD, PASSWORD);
    let mut sftp = destination(&server);
    sftp.host_key_fingerprint = Some("MD5:00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff".into());

    let error = connect(&sftp, &secrets).await.err().unwrap();

    assert_eq!(error.kind, RemoteErrorKind::Denied);
    assert!(error.message.contains(&server.md5_fingerprint()), "{error}");
}

// ------------------------------------------------------------ rename, mkdir

async fn password_session(server: &SftpServer) -> Box<dyn RemoteSession> {
    let secrets = FakeSecrets::new().with(SFTP_PASSWORD, PASSWORD);
    connect(&destination(server), &secrets)
        .await
        .expect("connects")
}

async fn put(session: &mut Box<dyn RemoteSession>, path: &str, bytes: &[u8]) {
    session
        .upload(path, &mut &bytes[..], &AckedBytes::new())
        .await
        .unwrap_or_else(|e| panic!("{path}: {e}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn nested_directories_are_created_and_existing_ones_accepted() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let mut session = password_session(&server).await;

    session.ensure_dir("/upload/a/b/c").await.unwrap();
    session.ensure_dir("/upload/a/b/c").await.unwrap();
    session.ensure_dir("/upload/a/d").await.unwrap();
    put(&mut session, "/upload/a/b/c/file.txt", b"x").await;
    put(&mut session, "/upload/a/d/file.txt", b"y").await;

    assert_eq!(
        server.files_under("/upload"),
        ["/upload/a/b/c/file.txt", "/upload/a/d/file.txt"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_posix_rename_a_rename_still_replaces_the_target() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    // `-P` also stops the server advertising the extension.
    server.set_sftp_flags("-P posix-rename");
    let mut session = password_session(&server).await;
    session.ensure_dir("/upload/r").await.unwrap();

    // Onto a new name, then over an existing object.
    put(&mut session, "/upload/r/f.txt.part", b"first").await;
    session
        .rename("/upload/r/f.txt.part", "/upload/r/f.txt", true)
        .await
        .unwrap();
    put(&mut session, "/upload/r/f.txt.part", b"second").await;
    session
        .rename("/upload/r/f.txt.part", "/upload/r/f.txt", true)
        .await
        .unwrap();

    assert_eq!(server.files_under("/upload/r"), ["/upload/r/f.txt"]);
    assert_eq!(server.read("/upload/r/f.txt"), b"second");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rename_without_overwrite_refuses_an_existing_target() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let mut session = password_session(&server).await;
    put(&mut session, "/upload/f.txt", b"kept").await;
    put(&mut session, "/upload/g.txt", b"other").await;

    let refused = session
        .rename("/upload/g.txt", "/upload/f.txt", false)
        .await;

    assert!(refused.is_err());
    assert_eq!(server.read("/upload/f.txt"), b"kept");
}
