//! Restore, seen from outside: a folder of downloaded objects plus the
//! Manifest goes in, the Source's files come out (docs/spec/packaging.md).

use std::fs;
use std::path::{Path, PathBuf};

use sftpuploader_core::hash::sha256_hex;
use sftpuploader_core::manifest::{
    ArchiveMember, ManifestHeader, ManifestNode, NodeKind, RunKind, write_manifest,
};
use sftpuploader_core::restore::{RestoreEvent, RestoreRequest, RestoreStatus, restore};
use sftpuploader_core::run::ExitCode;
use sftpuploader_core::zip::{ZipEntry, write_archive};
use time::OffsetDateTime;
use time::macros::datetime;

/// A downloaded Source: objects under `from`, restored into `to`.
struct Fixture {
    _dir: tempfile::TempDir,
    from: PathBuf,
    to: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("download");
        let to = dir.path().join("restored");
        fs::create_dir_all(&from).unwrap();
        Self {
            _dir: dir,
            from,
            to,
        }
    }

    /// Writes a downloaded object and returns its Manifest node.
    fn object(&self, path: &str, bytes: &[u8]) -> ManifestNode {
        write_file(&self.from.join(path), bytes);
        ManifestNode::file(path, bytes.len() as u64, sha256_hex(bytes))
    }

    /// Writes a downloaded Archive holding `members` (full Source paths,
    /// entry names relative to `entry_base` when given) and returns its node.
    fn archive(
        &self,
        path: &str,
        entry_base: Option<&str>,
        members: &[(&str, &[u8])],
    ) -> ManifestNode {
        self.packed(path, entry_base, members, false)
    }

    /// Like [`Self::archive`], every member deflated.
    fn deflated_archive(&self, path: &str, members: &[(&str, &[u8])]) -> ManifestNode {
        self.packed(path, None, members, true)
    }

    fn packed(
        &self,
        path: &str,
        entry_base: Option<&str>,
        members: &[(&str, &[u8])],
        deflate: bool,
    ) -> ManifestNode {
        let entries = members
            .iter()
            .map(|(member, bytes)| {
                let name = match entry_base {
                    Some(base) => member.strip_prefix(&format!("{base}/")).unwrap(),
                    None => member,
                };
                let entry = ZipEntry::new(name, bytes.len() as u64, *bytes);
                if deflate { entry.deflated() } else { entry }
            })
            .collect();
        let mut zip = Vec::new();
        write_archive(&mut zip, entries).unwrap();
        write_file(&self.from.join(path), &zip);
        let members = members
            .iter()
            .map(|(member, bytes)| ArchiveMember {
                path: (*member).into(),
                size: bytes.len() as u64,
                sha256: sha256_hex(bytes),
                modified: None,
                deflated: deflate,
            })
            .collect();
        let node = ManifestNode::archive(path, zip.len() as u64, sha256_hex(&zip), members);
        match entry_base {
            Some(base) => node.with_entry_base(base),
            None => node,
        }
    }

    fn manifest(&self, name: &str, generated_at: OffsetDateTime, mut nodes: Vec<ManifestNode>) {
        nodes.sort_by(|a, b| sftpuploader_core::manifest::compare_paths(&a.path, &b.path));
        let header = ManifestHeader {
            source: "alpha".into(),
            complete: true,
            run_id: uuid::Uuid::new_v4(),
            started_at: generated_at,
            completed_at: generated_at,
            mode: RunKind::Run,
            tool_version: sftpuploader_core::TOOL_VERSION.into(),
            machine_name: "host-1".into(),
            supersedes: vec![],
            packaging: None,
        };
        let mut out = Vec::new();
        write_manifest(&mut out, &header, &[], &[], || nodes.iter()).unwrap();
        fs::write(self.from.join(name), out).unwrap();
    }

    fn run(&self, dry_run: bool) -> (sftpuploader_core::restore::RestoreReport, Vec<RestoreEvent>) {
        let mut events = Vec::new();
        let report = restore(
            &RestoreRequest {
                from: self.from.clone(),
                to: self.to.clone(),
                dry_run,
            },
            &mut |event: &RestoreEvent| events.push(event.clone()),
        );
        (report, events)
    }

    fn restored(&self, path: &str) -> Option<Vec<u8>> {
        fs::read(self.to.join(path)).ok()
    }
}

fn write_file(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

const AT: OffsetDateTime = datetime!(2026-12-11 10:00:00 UTC);

#[test]
fn kept_files_are_copied_into_the_target_tree() {
    let f = Fixture::new();
    let nodes = vec![
        f.object("a.txt", b"hello"),
        f.object("deep/dir/b.bin", b"\x00\x01\x02"),
    ];
    f.manifest("manifest.json", AT, nodes);

    let (report, _) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::Ok, "{report:?}");
    assert_eq!(report.restored, 2);
    assert_eq!(f.restored("a.txt").as_deref(), Some(&b"hello"[..]));
    assert_eq!(
        f.restored("deep/dir/b.bin").as_deref(),
        Some(&b"\x00\x01\x02"[..])
    );
}

#[test]
fn archive_members_are_extracted_to_their_source_paths() {
    let f = Fixture::new();
    let nodes = vec![
        f.object("keep/index.idx", b"index"),
        f.archive(
            "run-1/g1.zip",
            None,
            &[("run-1/g1/x.dat", b"x data"), ("run-1/g1/y.dat", b"")],
        ),
        // A legacy per_directory Archive: entry names relative to entryBase.
        f.archive(
            "logs/day/logs.zip",
            Some("logs/day"),
            &[("logs/day/a.log", b"log a")],
        ),
    ];
    f.manifest("manifest.json", AT, nodes);

    let (report, _) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::Ok, "{report:?}");
    assert_eq!(report.restored, 4);
    assert_eq!(f.restored("keep/index.idx").as_deref(), Some(&b"index"[..]));
    assert_eq!(
        f.restored("run-1/g1/x.dat").as_deref(),
        Some(&b"x data"[..])
    );
    assert_eq!(f.restored("run-1/g1/y.dat").as_deref(), Some(&b""[..]));
    assert_eq!(f.restored("logs/day/a.log").as_deref(), Some(&b"log a"[..]));
    assert_eq!(
        f.restored("run-1/g1.zip"),
        None,
        "the Archive itself is not restored"
    );
}

#[test]
fn a_corrupt_object_fails_with_exit_1_and_is_not_written() {
    let f = Fixture::new();
    let nodes = vec![
        f.object("good.txt", b"good"),
        f.object("bad.txt", b"original"),
    ];
    f.manifest("manifest.json", AT, nodes);
    fs::write(f.from.join("bad.txt"), b"tampered").unwrap();

    let (report, events) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::SomeFailed);
    assert_eq!((report.restored, report.failed), (1, 1));
    assert_eq!(f.restored("bad.txt"), None);
    let failed = failed_items(&events);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].0, "bad.txt");
    assert!(failed[0].1.contains("SHA-256"), "{failed:?}");
    // No temporary files are left behind.
    let names: Vec<_> = fs::read_dir(&f.to)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("good.txt")]);
}

#[test]
fn a_member_that_does_not_match_the_manifest_fails_alone() {
    let f = Fixture::new();
    let mut node = f.archive("a.zip", None, &[("m1.txt", b"one"), ("m2.txt", b"two")]);
    if let NodeKind::Archive { members, .. } = &mut node.kind {
        members[1].sha256 = sha256_hex(b"TWO");
    }
    f.manifest("manifest.json", AT, vec![node]);

    let (report, events) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::SomeFailed);
    assert_eq!((report.restored, report.failed), (1, 1));
    assert_eq!(f.restored("m1.txt").as_deref(), Some(&b"one"[..]));
    assert_eq!(f.restored("m2.txt"), None);
    assert_eq!(failed_items(&events)[0].0, "m2.txt");
}

#[test]
fn a_missing_archive_fails_every_member() {
    let f = Fixture::new();
    let node = f.archive("a.zip", None, &[("m1.txt", b"one"), ("m2.txt", b"two")]);
    f.manifest("manifest.json", AT, vec![node]);
    fs::remove_file(f.from.join("a.zip")).unwrap();

    let (report, events) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::SomeFailed);
    let failed: Vec<String> = failed_items(&events).into_iter().map(|(p, _)| p).collect();
    assert_eq!(failed, vec!["a.zip", "m1.txt", "m2.txt"]);
}

#[test]
fn a_differing_file_at_the_target_is_never_overwritten() {
    let f = Fixture::new();
    let nodes = vec![
        f.object("same.txt", b"same"),
        f.object("mine.txt", b"from server"),
    ];
    f.manifest("manifest.json", AT, nodes);
    write_file(&f.to.join("same.txt"), b"same");
    write_file(&f.to.join("mine.txt"), b"local edits");

    let (report, events) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::SomeFailed);
    assert_eq!((report.already_present, report.failed), (1, 1));
    assert_eq!(f.restored("mine.txt").as_deref(), Some(&b"local edits"[..]));
    let failed = failed_items(&events);
    assert_eq!(failed[0].0, "mine.txt");
    assert!(failed[0].1.contains("not overwritten"), "{failed:?}");
}

#[test]
fn a_second_restore_finds_everything_already_present() {
    let f = Fixture::new();
    let nodes = vec![
        f.object("a.txt", b"a"),
        f.archive("p.zip", None, &[("b.txt", b"b")]),
    ];
    f.manifest("manifest.json", AT, nodes);
    assert_eq!(f.run(false).0.restored, 2);

    let (report, _) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::Ok);
    assert_eq!((report.restored, report.already_present), (0, 2));
}

#[test]
fn dry_run_verifies_without_writing_anything() {
    let f = Fixture::new();
    let nodes = vec![
        f.object("a.txt", b"a"),
        f.object("b.txt", b"b"),
        f.archive("p.zip", None, &[("c.txt", b"c")]),
    ];
    f.manifest("manifest.json", AT, nodes);
    fs::write(f.from.join("b.txt"), b"B").unwrap();

    let (report, events) = f.run(true);

    assert_eq!(report.exit_code, ExitCode::SomeFailed);
    assert_eq!((report.verified, report.restored, report.failed), (2, 0, 1));
    assert_eq!(failed_items(&events)[0].0, "b.txt");
    assert!(!f.to.exists(), "a Dry Run creates nothing");
}

#[test]
fn the_latest_manifest_by_generation_time_wins() {
    let f = Fixture::new();
    let old = vec![f.object("old.txt", b"old")];
    let new = vec![f.object("new.txt", b"new")];
    // Names sort the other way round, so only generatedAt can pick.
    f.manifest("manifest-b.json", datetime!(2026-12-01 00:00:00 UTC), old);
    f.manifest("manifest-a.json", datetime!(2026-12-02 00:00:00 UTC), new);
    // A data file that happens to be JSON is not a Manifest.
    fs::write(f.from.join("settings.json"), br#"{"theme":"dark"}"#).unwrap();

    let (report, events) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::Ok, "{report:?}");
    assert_eq!(report.manifest, Some(f.from.join("manifest-a.json")));
    assert!(matches!(
        &events[0],
        RestoreEvent::ManifestChosen { source, .. } if source == "alpha"
    ));
    assert_eq!(f.restored("new.txt").as_deref(), Some(&b"new"[..]));
    assert_eq!(f.restored("old.txt"), None);
}

#[test]
fn no_manifest_is_an_environment_error() {
    let f = Fixture::new();
    f.object("a.txt", b"a");

    let (report, events) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::ConfigError);
    assert!(report.error.unwrap().contains("no Manifest"));
    assert!(events.is_empty());
}

#[test]
fn a_manifest_path_that_leaves_the_target_is_refused() {
    let f = Fixture::new();
    let mut node = f.archive("p.zip", None, &[("ok.txt", b"ok")]);
    if let NodeKind::Archive { members, .. } = &mut node.kind {
        members.push(ArchiveMember {
            path: "../escape.txt".into(),
            size: 1,
            sha256: sha256_hex(b"x"),
            modified: None,
            deflated: false,
        });
    }
    f.manifest("manifest.json", AT, vec![node]);

    let (report, events) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::SomeFailed);
    assert_eq!(report.restored, 1);
    let failed = failed_items(&events);
    assert_eq!(failed[0].0, "../escape.txt");
    assert!(failed[0].1.contains("unsafe path"), "{failed:?}");
    assert!(!f.to.parent().unwrap().join("escape.txt").exists());
}

fn failed_items(events: &[RestoreEvent]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            RestoreEvent::Item(item) if item.status == RestoreStatus::Failed => {
                Some((item.path.clone(), item.reason.clone().unwrap_or_default()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn deflated_members_are_restored_and_verified() {
    let f = Fixture::new();
    let text: Vec<u8> = b"compressible line\n".repeat(500);
    let node = f.deflated_archive(
        "logs.zip",
        &[("logs/a.txt", &text), ("logs/empty.txt", b"")],
    );
    f.manifest("manifest.json", AT, vec![node]);

    let (report, _) = f.run(false);

    assert_eq!(report.exit_code, ExitCode::Ok);
    assert_eq!(report.restored, 2);
    assert_eq!(f.restored("logs/a.txt"), Some(text));
    assert_eq!(f.restored("logs/empty.txt"), Some(Vec::new()));
}
