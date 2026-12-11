//! The production SecretProvider: environment, `_FILE` variants, then the
//! Secret Store (docs/spec/state-secrets-config.md).

use sftpuploader_engine::secrets::{
    LayeredSecrets, Secret, SecretProvider, SecretState, SecretStatus, SecretStore, StoreIdentity,
    names::{self, SFTP_KEY_PASSPHRASE, SFTP_PASSWORD},
};

fn store(dir: &tempfile::TempDir) -> SecretStore {
    SecretStore::open(
        dir.path().join("account"),
        StoreIdentity::new("machine-a", "alice"),
    )
}

fn env(pairs: &[(&str, String)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn value(secrets: &LayeredSecrets, name: &str) -> Option<String> {
    secrets.get(name).map(|s| s.expose().to_string())
}

#[test]
fn the_store_supplies_a_secret_the_environment_does_not_set() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store
        .set(SFTP_PASSWORD, &Secret::new("from-store"))
        .unwrap();

    let secrets = LayeredSecrets::new(Vec::new(), Some(store));
    assert_eq!(
        value(&secrets, SFTP_PASSWORD).as_deref(),
        Some("from-store")
    );
    assert_eq!(
        secrets.status(SFTP_PASSWORD),
        SecretStatus {
            state: SecretState::Set,
            via_env: false
        }
    );
}

#[test]
fn the_environment_wins_over_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store
        .set(SFTP_PASSWORD, &Secret::new("from-store"))
        .unwrap();

    let secrets = LayeredSecrets::new(env(&[(SFTP_PASSWORD, "from-env".into())]), Some(store));
    assert_eq!(value(&secrets, SFTP_PASSWORD).as_deref(), Some("from-env"));
    assert!(secrets.status(SFTP_PASSWORD).via_env);
}

#[test]
fn a_file_variable_supplies_the_file_contents_without_the_final_newline() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("password.txt");
    std::fs::write(&file, "from-file\n").unwrap();

    let secrets = LayeredSecrets::new(
        env(&[(&format!("{SFTP_PASSWORD}_FILE"), file.display().to_string())]),
        Some(store(&dir)),
    );
    assert_eq!(value(&secrets, SFTP_PASSWORD).as_deref(), Some("from-file"));
    assert!(secrets.status(SFTP_PASSWORD).via_env);
}

#[test]
fn the_plain_variable_wins_over_its_file_variant() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("password.txt");
    std::fs::write(&file, "from-file").unwrap();

    let secrets = LayeredSecrets::new(
        env(&[
            (SFTP_PASSWORD, "from-env".into()),
            (&format!("{SFTP_PASSWORD}_FILE"), file.display().to_string()),
        ]),
        None,
    );
    assert_eq!(value(&secrets, SFTP_PASSWORD).as_deref(), Some("from-env"));
}

#[test]
fn a_file_variable_naming_a_missing_file_reads_as_unreadable_not_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store
        .set(SFTP_PASSWORD, &Secret::new("from-store"))
        .unwrap();

    let secrets = LayeredSecrets::new(
        env(&[(
            &format!("{SFTP_PASSWORD}_FILE"),
            dir.path().join("missing").display().to_string(),
        )]),
        Some(store),
    );
    assert_eq!(value(&secrets, SFTP_PASSWORD), None);
    assert_eq!(
        secrets.status(SFTP_PASSWORD),
        SecretStatus {
            state: SecretState::Unreadable,
            via_env: true
        }
    );
}

#[test]
fn an_unreadable_stored_value_reads_as_unset() {
    let dir = tempfile::tempdir().unwrap();
    store(&dir)
        .set(SFTP_PASSWORD, &Secret::new("from-store"))
        .unwrap();
    let elsewhere = SecretStore::open(
        dir.path().join("account"),
        StoreIdentity::new("machine-b", "alice"),
    );

    let secrets = LayeredSecrets::new(Vec::new(), Some(elsewhere));
    assert_eq!(value(&secrets, SFTP_PASSWORD), None);
    assert_eq!(secrets.status(SFTP_PASSWORD).state, SecretState::Unreadable);
}

#[test]
fn without_a_store_only_the_environment_counts() {
    let secrets = LayeredSecrets::new(Vec::new(), None);
    assert_eq!(value(&secrets, SFTP_KEY_PASSPHRASE), None);
    assert_eq!(
        secrets.status(SFTP_KEY_PASSPHRASE).state,
        SecretState::Unset
    );
}

#[test]
fn debug_output_never_shows_environment_values() {
    let secrets = LayeredSecrets::new(env(&[(SFTP_PASSWORD, "pa55word".into())]), None);
    assert!(!format!("{secrets:?}").contains("pa55word"));
}

#[test]
fn secret_names_are_accepted_long_short_and_in_any_case() {
    assert_eq!(
        names::canonical("SFTPUPLOADER_SFTP_PASSWORD").as_deref(),
        Some(SFTP_PASSWORD)
    );
    assert_eq!(
        names::canonical("sftp_password").as_deref(),
        Some(SFTP_PASSWORD)
    );
    assert_eq!(
        names::canonical("s3_archive_secret_key").as_deref(),
        Some("SFTPUPLOADER_S3_ARCHIVE_SECRET_KEY")
    );
    assert_eq!(
        names::canonical("SFTPUPLOADER_S3_MY_BUCKET_ACCESS_KEY").as_deref(),
        Some("SFTPUPLOADER_S3_MY_BUCKET_ACCESS_KEY")
    );
    for not_a_secret in [
        "",
        "SFTPUPLOADER_SFTP__HOST",
        "PATH",
        "S3__ACCESS_KEY",
        "sftp_password_file",
        "s3 x_secret_key",
    ] {
        assert_eq!(names::canonical(not_a_secret), None, "{not_a_secret:?}");
    }
}
