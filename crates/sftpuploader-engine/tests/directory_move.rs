//! The Directory Source's Post-upload Move: the file keeps its relative
//! path below the target, never overwrites, and leaves the Source only once
//! the target holds it.

use sftpuploader_engine::source::{DirectorySource, MoveTarget, Source};

struct Dirs {
    _root: tempfile::TempDir,
    source: std::path::PathBuf,
    target: std::path::PathBuf,
}

fn dirs() -> Dirs {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("data");
    let target = root.path().join("done");
    std::fs::create_dir_all(source.join("sub")).unwrap();
    std::fs::write(source.join("sub/a.txt"), b"alpha").unwrap();
    Dirs {
        _root: root,
        source,
        target,
    }
}

#[tokio::test]
async fn a_file_moves_below_the_target_keeping_its_relative_path() {
    let dirs = dirs();
    let source = DirectorySource::new(&dirs.source);

    source
        .move_to("sub/a.txt", &MoveTarget::Directory(dirs.target.clone()))
        .await
        .unwrap();

    assert_eq!(
        std::fs::read(dirs.target.join("sub/a.txt")).unwrap(),
        b"alpha"
    );
    assert!(!dirs.source.join("sub/a.txt").exists());
    assert!(source.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_existing_target_is_never_overwritten() {
    let dirs = dirs();
    std::fs::create_dir_all(dirs.target.join("sub")).unwrap();
    std::fs::write(dirs.target.join("sub/a.txt"), b"older").unwrap();
    let source = DirectorySource::new(&dirs.source);

    let error = source
        .move_to("sub/a.txt", &MoveTarget::Directory(dirs.target.clone()))
        .await
        .unwrap_err();

    assert!(error.message.contains("exists"), "{error}");
    assert_eq!(
        std::fs::read(dirs.target.join("sub/a.txt")).unwrap(),
        b"older"
    );
    assert_eq!(
        std::fs::read(dirs.source.join("sub/a.txt")).unwrap(),
        b"alpha"
    );
}

#[tokio::test]
async fn a_bucket_target_is_refused() {
    let dirs = dirs();
    let source = DirectorySource::new(&dirs.source);
    let target = MoveTarget::Bucket {
        bucket: None,
        prefix: "done/".to_owned(),
    };
    assert!(source.move_to("sub/a.txt", &target).await.is_err());
    assert!(dirs.source.join("sub/a.txt").exists());
}
