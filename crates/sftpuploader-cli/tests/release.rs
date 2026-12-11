//! Release packaging (docs/spec/delivery.md, Build and release): the scripts
//! the release workflow runs, exercised as a user of the scripts would. Unix
//! only: the scripts are bash and the workflow runs them under bash.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root exists")
}

fn workspace_version() -> String {
    let manifest: toml::Table = std::fs::read_to_string(workspace_root().join("Cargo.toml"))
        .expect("Cargo.toml readable")
        .parse()
        .expect("Cargo.toml parses");
    manifest["workspace"]["package"]["version"]
        .as_str()
        .expect("version string")
        .to_owned()
}

fn script(name: &str, args: &[&str]) -> Output {
    Command::new("bash")
        .arg(workspace_root().join("scripts").join(name))
        .args(args)
        .current_dir(workspace_root())
        .output()
        .expect("bash runs")
}

#[test]
fn the_release_tag_must_name_the_workspace_version() {
    let good = format!("v{}", workspace_version());
    let ok = script("check-release-version.sh", &[&good]);
    assert!(
        ok.status.success(),
        "{good} rejected: {}",
        String::from_utf8_lossy(&ok.stderr)
    );

    for bad in ["v2000.1.0", &workspace_version(), "refs/tags/vnope"] {
        let out = script("check-release-version.sh", &[bad]);
        assert!(!out.status.success(), "{bad} accepted");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(&workspace_version()),
            "the error names the expected version"
        );
    }
}

/// The repository paths listed in `docs/cli-archive.txt`.
fn archive_list() -> Vec<String> {
    std::fs::read_to_string(workspace_root().join("docs/cli-archive.txt"))
        .expect("archive list readable")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// Runs package-cli.sh on a stand-in binary; returns the archive path.
fn package(target: &str, binary_name: &str, out: &Path) -> PathBuf {
    let input = tempfile::tempdir().unwrap();
    let binary = input.path().join(binary_name);
    std::fs::write(&binary, b"stand-in binary").unwrap();
    let licences = input.path().join("THIRD-PARTY-LICENSES.html");
    std::fs::write(&licences, b"<html></html>").unwrap();

    let result = script(
        "package-cli.sh",
        &[
            binary.to_str().unwrap(),
            target,
            out.to_str().unwrap(),
            licences.to_str().unwrap(),
        ],
    );
    assert!(
        result.status.success(),
        "package-cli.sh failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let printed = String::from_utf8(result.stdout).unwrap();
    PathBuf::from(printed.lines().last().expect("prints the archive path"))
}

fn run_listing(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output().expect("lists");
    assert!(out.status.success(), "{program} {args:?} failed");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_unix_cli_archive_carries_the_binary_the_docs_and_the_licences() {
    let out = tempfile::tempdir().unwrap();
    let archive = package("linux-x64", "sftpuploader", out.path());

    let stem = format!("sftpuploader-{}-linux-x64", workspace_version());
    assert_eq!(archive, out.path().join(format!("{stem}.tar.gz")));

    let listing = run_listing("tar", &["-tzf", archive.to_str().unwrap()]);
    let entries: Vec<&str> = listing.lines().collect();
    let mut expected: Vec<String> = archive_list();
    expected.push("sftpuploader".into());
    expected.push("THIRD-PARTY-LICENSES.html".into());
    for path in expected {
        let entry = format!("{stem}/{path}");
        assert!(
            entries.contains(&entry.as_str()),
            "{entry} not in {entries:?}"
        );
    }

    // The binary keeps its executable bit inside the archive.
    let verbose = run_listing("tar", &["-tvzf", archive.to_str().unwrap()]);
    let line = verbose
        .lines()
        .find(|l| l.ends_with(&format!("{stem}/sftpuploader")))
        .expect("binary listed");
    assert!(line.starts_with("-rwx"), "not executable: {line}");
}

#[test]
fn a_windows_cli_archive_is_a_zip_with_the_exe() {
    let out = tempfile::tempdir().unwrap();
    let archive = package("windows-x64", "sftpuploader.exe", out.path());

    let stem = format!("sftpuploader-{}-windows-x64", workspace_version());
    assert_eq!(archive, out.path().join(format!("{stem}.zip")));

    let listing = run_listing("unzip", &["-Z1", archive.to_str().unwrap()]);
    for path in ["sftpuploader.exe", "LICENSE", "THIRD-PARTY-LICENSES.html"] {
        let entry = format!("{stem}/{path}");
        assert!(
            listing.lines().any(|l| l == entry),
            "{entry} not in {listing}"
        );
    }
}

#[test]
fn packaging_refuses_an_unknown_target() {
    let input = tempfile::tempdir().unwrap();
    let binary = input.path().join("sftpuploader");
    std::fs::write(&binary, b"x").unwrap();
    let out = script(
        "package-cli.sh",
        &[
            binary.to_str().unwrap(),
            "plan9-x64",
            input.path().to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
}

#[test]
fn a_full_tag_ref_is_accepted() {
    let good = format!("refs/tags/v{}", workspace_version());
    assert!(
        script("check-release-version.sh", &[&good])
            .status
            .success()
    );
}
