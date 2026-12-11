//! The user docs have one source, `docs/`: the CLI archive carries the files
//! listed in `docs/cli-archive.txt` and the GUI embeds the same files as Help
//! topics (docs/spec/delivery.md, Build and release).

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root exists")
}

fn read(path: &str) -> String {
    std::fs::read_to_string(workspace_root().join(path))
        .unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

/// The paths in the archive list: one per line, `#` comments and blanks skipped.
fn archive_list() -> Vec<String> {
    read("docs/cli-archive.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_cli_archive_carries_the_licence_and_the_user_docs() {
    let list = archive_list();
    for required in [
        "README.md",
        "LICENSE",
        "docs/scheduling.md",
        "docs/first-launch.md",
    ] {
        assert!(
            list.iter().any(|p| p == required),
            "{required} missing from {list:?}"
        );
    }
}

#[test]
fn every_file_in_the_cli_archive_list_exists() {
    for path in archive_list() {
        assert!(
            workspace_root().join(&path).is_file(),
            "{path} does not exist"
        );
    }
}

#[test]
fn the_scheduling_guide_covers_every_sample_kind() {
    let guide = read("docs/scheduling.md");
    for kind in sftpuploader_cli::scheduler_samples::KINDS {
        assert!(
            guide.contains(&format!("print-scheduler-sample {kind}")),
            "the guide does not show `print-scheduler-sample {kind}`"
        );
    }
}

#[test]
fn the_first_launch_notes_cover_macos_and_windows() {
    let notes = read("docs/first-launch.md");
    for needle in [
        "Open Anyway",
        "xattr -d com.apple.quarantine",
        "More info",
        "Run anyway",
    ] {
        assert!(notes.contains(needle), "first-launch notes lack {needle:?}");
    }
}

/// The manual per-OS release checklist (docs/spec/delivery.md, Release
/// blockers and manual checklist): every item of the spec's list appears.
#[test]
fn the_release_checklist_covers_the_spec_items() {
    let checklist = read("docs/release-checklist.md");
    for needle in [
        // Blockers.
        "cargo deny",
        "scale",
        "4 GiB",
        // macOS first launch on a real Mac, Sequoia or later and an older one.
        "Sequoia",
        "macOS 14",
        "Open Anyway",
        "xattr -d com.apple.quarantine",
        // Windows.
        "SmartScreen",
        "per user",
        "per machine",
        "uninstall",
        // Linux.
        "AppImage",
        ".deb",
        // Versions agree.
        "--version",
        "toolVersion",
        // Scheduler samples.
        "systemd-analyze verify",
        "crontab",
        "plutil -lint",
        "launchctl bootstrap",
        "schtasks",
        "sftpuploader-run.ps1",
        // Secrets, data directory, keys, S3.
        "machine ID",
        "second account",
        "ed25519",
        "S3-compatible",
        // Checksums and attestations.
        "SHA256SUMS",
        "gh attestation verify",
    ] {
        assert!(
            checklist.contains(needle),
            "release checklist lacks {needle:?}"
        );
    }
}

#[test]
fn the_readme_points_at_the_user_docs() {
    let readme = read("README.md");
    for link in [
        "docs/first-launch.md",
        "docs/scheduling.md",
        "docs/release-checklist.md",
    ] {
        assert!(readme.contains(link), "README does not link {link}");
    }
    assert!(!readme.to_lowercase().contains("mires"));
}

#[test]
fn the_user_docs_carry_the_new_product_name_only() {
    // Markdown only: the Manifest schema keeps its .NET `$id` on purpose
    // (docs/spec/packaging.md).
    for path in archive_list().iter().filter(|p| p.ends_with(".md")) {
        assert!(!read(path).to_lowercase().contains("mires"), "{path}");
    }
}
