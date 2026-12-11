//! `--init-data-dir`: a Data Directory a group of accounts shares.

#[cfg(unix)]
use sftpuploader_engine::data_dir::InitError;
use sftpuploader_engine::data_dir::init_data_dir;
#[cfg(unix)]
use sftpuploader_engine::state::StateStore;

/// A group this account belongs to, so the test needs no administrator.
#[cfg(unix)]
fn own_group() -> String {
    let gid = nix::unistd::getegid();
    nix::unistd::Group::from_gid(gid)
        .unwrap()
        .expect("primary group has a name")
        .name
}

#[cfg(unix)]
#[test]
fn init_creates_a_group_owned_group_writable_setgid_directory() {
    use std::os::unix::fs::MetadataExt;
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("shared").join("data");
    let group = own_group();

    init_data_dir(&dir, Some(&group)).expect("init");

    let meta = std::fs::metadata(&dir).unwrap();
    assert!(meta.is_dir());
    assert_eq!(meta.mode() & 0o7777, 0o2770, "mode {:o}", meta.mode());
    let gid = nix::unistd::Group::from_name(&group).unwrap().unwrap().gid;
    assert_eq!(meta.gid(), gid.as_raw());
}

#[cfg(unix)]
#[test]
fn files_the_tool_creates_in_a_shared_directory_are_group_read_write() {
    use std::os::unix::fs::MetadataExt;
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("data");
    init_data_dir(&dir, Some(&own_group())).unwrap();

    let store = StateStore::open_in(&dir).unwrap();
    store.flush_blocking().unwrap();
    let _lock = sftpuploader_engine::data_dir::RunLock::acquire(&dir).unwrap();

    for file in ["state.db", "state.db-wal", "state.db-shm", "run.lock"] {
        let mode = std::fs::metadata(dir.join(file)).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o660, "{file} mode {mode:o}");
    }
}

#[cfg(unix)]
#[test]
fn files_in_a_private_directory_stay_private() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();

    let store = StateStore::open_in(dir.path()).unwrap();
    store.flush_blocking().unwrap();

    let mode = std::fs::metadata(dir.path().join("state.db"))
        .unwrap()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "mode {mode:o}");
}

#[cfg(unix)]
#[test]
fn init_twice_is_harmless() {
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("data");
    init_data_dir(&dir, Some(&own_group())).unwrap();
    std::fs::write(dir.join("keep.txt"), b"x").unwrap();
    init_data_dir(&dir, Some(&own_group())).unwrap();
    assert!(dir.join("keep.txt").exists());
}

#[cfg(unix)]
#[test]
fn an_unknown_group_is_refused() {
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("data");
    let err = init_data_dir(&dir, Some("no-such-group-sftpuploader-test")).unwrap_err();
    assert!(matches!(err, InitError::UnknownGroup(_)), "{err}");
}

#[cfg(windows)]
#[test]
fn init_creates_the_directory_on_windows() {
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("data");
    init_data_dir(&dir, None).expect("init");
    assert!(dir.is_dir());
}
