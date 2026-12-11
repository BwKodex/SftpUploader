//! Checking the Destination without a Run: `--check-connection`, the GUI's
//! Test connection and the terminal UI's F5 share this one check.

use sftpuploader_core::config::Config;
use sftpuploader_engine::connection::check_connection;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};

fn config(extra: &str) -> Config {
    Config::from_toml_str(&format!(
        "[sftp]\nhost = \"sftp.example.invalid\"\nport = 2222\n{extra}\n"
    ))
    .unwrap()
}

#[tokio::test]
async fn a_reachable_destination_reports_its_key_exchange() {
    let remote = FakeRemote::new();
    remote.negotiate_kex("mlkem768x25519-sha256");

    let check = check_connection(&remote, &config("").sftp, &FakeSecrets::new())
        .await
        .unwrap();

    assert_eq!(check.target, "sftp.example.invalid:2222");
    assert_eq!(check.key_exchange.as_deref(), Some("mlkem768x25519-sha256"));
    assert!(check.post_quantum);
    assert_eq!(
        check.to_string(),
        "connected to sftp.example.invalid:2222 (key exchange mlkem768x25519-sha256, \
         post-quantum hybrid)"
    );
    assert_eq!(remote.connections(), 1);
}

#[tokio::test]
async fn a_refused_connection_names_the_destination_and_the_reason() {
    let remote = FakeRemote::new();
    remote.refuse_connections("authentication failed");

    let error = check_connection(&remote, &config("").sftp, &FakeSecrets::new())
        .await
        .unwrap_err();

    assert_eq!(
        error.to_string(),
        "cannot connect to sftp.example.invalid:2222: authentication failed"
    );
}

#[tokio::test]
async fn an_unpinned_host_key_is_reported_with_its_fingerprint() {
    let remote = FakeRemote::new();
    remote.present_host_key("SHA256:abc", "MD5:aa:bb");

    let error = check_connection(&remote, &config("").sftp, &FakeSecrets::new())
        .await
        .unwrap_err();

    assert!(error.to_string().contains("SHA256:abc"), "{error}");
    assert_eq!(error.presented_host_key.unwrap().sha256, "SHA256:abc");
}

#[tokio::test]
async fn no_host_is_an_error_without_connecting() {
    let remote = FakeRemote::new();

    let error = check_connection(&remote, &Config::default().sftp, &FakeSecrets::new())
        .await
        .unwrap_err();

    assert!(error.to_string().contains("sftp.host"), "{error}");
    assert_eq!(remote.connections(), 0);
}
