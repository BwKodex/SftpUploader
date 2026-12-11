//! One Run at a time per Data Directory: the run lock.

use sftpuploader_engine::data_dir::{LockError, RunLock};

#[test]
fn a_second_lock_on_the_same_data_directory_is_refused_until_the_first_is_released() {
    let dir = tempfile::tempdir().unwrap();
    let first = RunLock::acquire(dir.path()).expect("first lock");

    match RunLock::acquire(dir.path()) {
        Err(LockError::Held { .. }) => {}
        other => panic!("expected Held, got {:?}", other.map(|_| ())),
    }

    drop(first);
    RunLock::acquire(dir.path()).expect("lock again after release");
}

#[test]
fn locks_on_different_data_directories_are_independent() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let _a = RunLock::acquire(a.path()).unwrap();
    RunLock::acquire(b.path()).expect("another Data Directory is free");
}

/// Windows keeps a locked file unreadable to other handles, so the holder is
/// only shown where the file can be read.
#[cfg(unix)]
#[test]
fn a_refused_lock_names_the_holder() {
    let dir = tempfile::tempdir().unwrap();
    let _held = RunLock::acquire(dir.path()).unwrap();

    let Err(LockError::Held {
        holder: Some(holder),
    }) = RunLock::acquire(dir.path())
    else {
        panic!("expected a readable holder");
    };
    assert_eq!(holder.pid, std::process::id());
    assert!(!holder.user.is_empty());
    let age = time::OffsetDateTime::now_utc() - holder.since;
    assert!(age.whole_seconds().abs() < 60, "since = {}", holder.since);
    let shown = holder.to_string();
    assert!(shown.contains(&std::process::id().to_string()), "{shown}");
}

#[test]
fn a_missing_data_directory_is_an_error_not_a_lock() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope");
    assert!(matches!(RunLock::acquire(&missing), Err(LockError::Io(_))));
    assert!(
        !missing.exists(),
        "the lock never creates the Data Directory"
    );
}
