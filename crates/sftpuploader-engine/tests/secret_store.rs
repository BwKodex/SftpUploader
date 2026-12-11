//! The per-account Secret Store (docs/spec/state-secrets-config.md).

use sftpuploader_engine::secrets::{
    KEY_FILE, STORE_FILE, Secret, SecretState, SecretStore, StoreIdentity,
    names::{SFTP_KEY_PASSPHRASE, SFTP_PASSWORD},
};

fn identity() -> StoreIdentity {
    StoreIdentity::new("machine-a", "alice")
}

fn store_in(dir: &std::path::Path) -> SecretStore {
    SecretStore::open(dir.join("account"), identity())
}

#[test]
fn a_saved_secret_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    store.set(SFTP_PASSWORD, &Secret::new("pa55word")).unwrap();

    let reopened = store_in(dir.path());
    let value = reopened.get(SFTP_PASSWORD).unwrap().expect("set");
    assert_eq!(value.expose(), "pa55word");
    assert_eq!(reopened.state(SFTP_PASSWORD), SecretState::Set);
}

#[test]
fn nothing_stored_reads_as_unset() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    assert!(store.get(SFTP_PASSWORD).unwrap().is_none());
    assert_eq!(store.state(SFTP_PASSWORD), SecretState::Unset);
    assert!(store.names().unwrap().is_empty());
}

#[test]
fn a_store_copied_to_another_machine_is_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    store_in(dir.path())
        .set(SFTP_PASSWORD, &Secret::new("pa55word"))
        .unwrap();

    let elsewhere = SecretStore::open(
        dir.path().join("account"),
        StoreIdentity::new("machine-b", "alice"),
    );
    assert!(elsewhere.get(SFTP_PASSWORD).is_err());
    assert_eq!(elsewhere.state(SFTP_PASSWORD), SecretState::Unreadable);
    // Still listed by name, so it can be cleared or set again.
    assert_eq!(elsewhere.names().unwrap(), vec![SFTP_PASSWORD.to_string()]);
}

#[test]
fn another_account_cannot_read_the_store() {
    let dir = tempfile::tempdir().unwrap();
    store_in(dir.path())
        .set(SFTP_PASSWORD, &Secret::new("pa55word"))
        .unwrap();

    let other = SecretStore::open(
        dir.path().join("account"),
        StoreIdentity::new("machine-a", "bob"),
    );
    assert_eq!(other.state(SFTP_PASSWORD), SecretState::Unreadable);
}

#[test]
fn a_lost_master_key_makes_values_unreadable_and_a_new_value_can_be_set() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    store.set(SFTP_PASSWORD, &Secret::new("old")).unwrap();
    std::fs::remove_file(store.dir().join(KEY_FILE)).unwrap();

    assert_eq!(store.state(SFTP_PASSWORD), SecretState::Unreadable);
    store.set(SFTP_PASSWORD, &Secret::new("new")).unwrap();
    assert_eq!(store.get(SFTP_PASSWORD).unwrap().unwrap().expose(), "new");
}

fn store_json(store: &SecretStore) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(store.dir().join(STORE_FILE)).unwrap()).unwrap()
}

fn write_store_json(store: &SecretStore, json: &serde_json::Value) {
    std::fs::write(
        store.dir().join(STORE_FILE),
        serde_json::to_vec(json).unwrap(),
    )
    .unwrap();
}

#[test]
fn the_store_file_records_its_algorithms_and_holds_no_plain_value() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    store.set(SFTP_PASSWORD, &Secret::new("pa55word")).unwrap();

    let json = store_json(&store);
    assert_eq!(json["cipher"], "AES-256-GCM");
    assert_eq!(json["kdf"], "HKDF-SHA-512");
    let raw = std::fs::read_to_string(store.dir().join(STORE_FILE)).unwrap();
    assert!(!raw.contains("pa55word"));
    assert!(!raw.contains("machine-a"));
    let key = std::fs::read(store.dir().join(KEY_FILE)).unwrap();
    assert_eq!(key.len(), 32);
}

#[test]
fn a_changed_ciphertext_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    store.set(SFTP_PASSWORD, &Secret::new("pa55word")).unwrap();

    let mut json = store_json(&store);
    let ciphertext = json["secrets"][SFTP_PASSWORD]["ciphertext"]
        .as_str()
        .unwrap()
        .to_string();
    let flipped = if ciphertext.starts_with('0') {
        "1"
    } else {
        "0"
    };
    json["secrets"][SFTP_PASSWORD]["ciphertext"] = format!("{flipped}{}", &ciphertext[1..]).into();
    write_store_json(&store, &json);

    assert_eq!(store.state(SFTP_PASSWORD), SecretState::Unreadable);
}

#[test]
fn an_entry_moved_to_another_name_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    store.set(SFTP_PASSWORD, &Secret::new("pa55word")).unwrap();

    let mut json = store_json(&store);
    let entry = json["secrets"][SFTP_PASSWORD].clone();
    json["secrets"][SFTP_KEY_PASSPHRASE] = entry;
    write_store_json(&store, &json);

    assert_eq!(store.state(SFTP_KEY_PASSPHRASE), SecretState::Unreadable);
    assert_eq!(store.state(SFTP_PASSWORD), SecretState::Set);
}

#[test]
fn unknown_algorithms_are_refused_not_guessed() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    store.set(SFTP_PASSWORD, &Secret::new("pa55word")).unwrap();

    let mut json = store_json(&store);
    json["cipher"] = "ChaCha20-Poly1305".into();
    write_store_json(&store, &json);

    assert_eq!(store.state(SFTP_PASSWORD), SecretState::Unreadable);
    assert!(
        store.set(SFTP_PASSWORD, &Secret::new("x")).is_err(),
        "a store this version cannot read is never overwritten"
    );
}

#[test]
fn clearing_removes_only_that_secret() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    store.set(SFTP_PASSWORD, &Secret::new("one")).unwrap();
    store.set(SFTP_KEY_PASSPHRASE, &Secret::new("two")).unwrap();

    assert!(store.clear(SFTP_PASSWORD).unwrap());
    assert!(!store.clear(SFTP_PASSWORD).unwrap(), "already gone");
    assert_eq!(store.state(SFTP_PASSWORD), SecretState::Unset);
    assert_eq!(
        store.get(SFTP_KEY_PASSPHRASE).unwrap().unwrap().expose(),
        "two"
    );
    assert_eq!(
        store.names().unwrap(),
        vec![SFTP_KEY_PASSPHRASE.to_string()]
    );
}

#[cfg(unix)]
#[test]
fn the_folder_and_both_files_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    store.set(SFTP_PASSWORD, &Secret::new("pa55word")).unwrap();

    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(store.dir()), 0o700);
    assert_eq!(mode(&store.dir().join(KEY_FILE)), 0o600);
    assert_eq!(mode(&store.dir().join(STORE_FILE)), 0o600);
}

#[test]
fn this_machine_has_an_identity() {
    // CI runners and developer machines all have a stable machine ID.
    let identity = StoreIdentity::current().expect("machine ID and account");
    let dir = tempfile::tempdir().unwrap();
    let store = SecretStore::open(dir.path().join("account"), identity);
    store.set(SFTP_PASSWORD, &Secret::new("v")).unwrap();
    assert_eq!(store.get(SFTP_PASSWORD).unwrap().unwrap().expose(), "v");
}

#[test]
fn a_secret_never_shows_in_debug_output() {
    let secret = Secret::new("pa55word");
    assert!(!format!("{secret:?}").contains("pa55word"));
}
