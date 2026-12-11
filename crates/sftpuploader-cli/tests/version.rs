//! Version consistency: the workspace `Cargo.toml` is the one source of the
//! CalVer version. `sftpuploader --version`, the Manifest `toolVersion` and
//! the Tauri app version must all equal it. CI runs this as its version check.

use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root exists")
}

fn read_toml(path: &Path) -> toml::Table {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    text.parse()
        .unwrap_or_else(|e| panic!("cannot parse {}: {e}", path.display()))
}

fn workspace_manifest() -> toml::Table {
    read_toml(&workspace_root().join("Cargo.toml"))
}

fn workspace_version() -> String {
    workspace_manifest()["workspace"]["package"]["version"]
        .as_str()
        .expect("[workspace.package] version is a string")
        .to_owned()
}

#[test]
fn version_flag_prints_the_workspace_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_sftpuploader"))
        .arg("--version")
        .output()
        .expect("binary runs");

    assert!(output.status.success(), "exit status {}", output.status);
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert_eq!(stdout.trim_end(), workspace_version());
}

#[test]
fn workspace_version_is_calver_with_unpadded_month() {
    assert!(is_calver("2026.12.0"));
    assert!(is_calver("2027.1.3"));
    assert!(!is_calver("2027.01.0"), "padded month");
    assert!(!is_calver("2027.13.0"), "month out of range");
    assert!(!is_calver("27.1.0"), "two-digit year");
    assert!(!is_calver("2027.1"), "missing MICRO");
    assert!(!is_calver("2027.1.0-beta"), "pre-release suffix");

    let version = workspace_version();
    assert!(is_calver(&version), "{version} is not YYYY.M.MICRO");
}

fn is_calver(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    let [year, month, micro] = parts.as_slice() else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let no_leading_zero = |s: &str| s == "0" || !s.starts_with('0');
    digits(year)
        && year.len() == 4
        && digits(month)
        && no_leading_zero(month)
        && (1..=12).contains(&month.parse::<u32>().unwrap_or(0))
        && digits(micro)
        && no_leading_zero(micro)
}

#[test]
fn every_member_takes_its_version_from_the_workspace() {
    let root = workspace_root();
    let members = workspace_manifest()["workspace"]["members"]
        .as_array()
        .expect("members list")
        .clone();
    assert!(!members.is_empty());

    for member in members {
        let dir = member.as_str().expect("member path");
        let manifest = read_toml(&root.join(dir).join("Cargo.toml"));
        let version = &manifest["package"]["version"];
        let inherits = version
            .as_table()
            .and_then(|t| t.get("workspace"))
            .and_then(toml::Value::as_bool)
            == Some(true);
        assert!(
            inherits,
            "{dir}/Cargo.toml must use `version.workspace = true`, found {version}"
        );
    }
}

#[test]
fn tauri_app_version_matches_the_workspace_version() {
    let path = workspace_root().join("src-tauri/tauri.conf.json");
    let text = std::fs::read_to_string(&path).expect("tauri.conf.json exists");
    let conf: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");

    // Absent means Tauri uses the Cargo package version, which is inherited.
    if let Some(version) = conf.get("version") {
        assert_eq!(
            version.as_str(),
            Some(workspace_version().as_str()),
            "tauri.conf.json version disagrees with the workspace version"
        );
    }
}

#[test]
fn manifest_tool_version_matches_the_workspace_version() {
    assert_eq!(sftpuploader_core::TOOL_VERSION, workspace_version());
}
