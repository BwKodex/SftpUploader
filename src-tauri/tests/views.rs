//! The shell's configuration views and the theme setting.

use std::path::Path;

use sftpuploader_app::view::{app_info, set_theme, upload_view};
use sftpuploader_core::config::{ConfigInputs, PackagingPolicy, RuleKind, Theme};

fn inputs(config: &Path, overrides: &Path) -> ConfigInputs {
    ConfigInputs {
        machine_config: Some(config.to_path_buf()),
        machine_config_required: true,
        user_overrides: Some(overrides.to_path_buf()),
        env: Vec::new(),
        flags: Vec::new(),
    }
}

fn write_config(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("config.toml");
    let data = toml::Value::String(dir.join("data").to_string_lossy().into_owned());
    let src = toml::Value::String(dir.join("src").to_string_lossy().into_owned());
    std::fs::write(
        &path,
        format!(
            "schema_version = 1\n\
             [sftp]\nhost = \"sftp.example.invalid\"\nusername = \"u\"\nremote_root = \"/upload\"\n\
             [state]\npath = {data}\n\
             [[source]]\nname = \"scans\"\ndirectory = {src}\npackaging_policy = \"archive\"\n\
             [[source.rules]]\nkind = \"keep\"\npattern = '\\.xml$'\n\
             [[source]]\nname = \"exports\"\ndirectory = {src}\nenabled = false\nremote_path = \"/elsewhere\"\n"
        ),
    )
    .unwrap();
    path
}

#[test]
fn the_upload_view_lists_every_source_with_its_policy_rules_and_remote_path() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path());

    let view = upload_view(&inputs(&config, &dir.path().join("user.toml")));

    let names: Vec<_> = view.sources.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["scans", "exports"]);
    let scans = &view.sources[0];
    assert_eq!(scans.policy, PackagingPolicy::Archive);
    assert_eq!(scans.remote_path, "/upload/scans");
    assert_eq!(scans.rules.len(), 1);
    assert_eq!(scans.rules[0].kind, RuleKind::Keep);
    assert!(!view.sources[1].enabled);
    assert_eq!(view.sources[1].remote_path, "/elsewhere");
    assert_eq!(view.destination.as_deref(), Some("sftp.example.invalid:22"));
    assert!(!view.data_dir_ready, "no Data Directory yet");
}

#[test]
fn the_theme_is_dark_by_default_and_a_saved_choice_persists_as_a_user_override() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path());
    let overrides = dir.path().join("account").join("user.toml");
    std::fs::create_dir_all(overrides.parent().unwrap()).unwrap();
    std::fs::write(&overrides, "[logging]\nlevel = \"debug\"\n").unwrap();
    let inputs = inputs(&config, &overrides);
    assert_eq!(app_info(&inputs).theme, Theme::Dark);

    set_theme(&inputs, Theme::Light).unwrap();

    assert_eq!(app_info(&inputs).theme, Theme::Light);
    let text = std::fs::read_to_string(&overrides).unwrap();
    assert!(
        text.contains("level = \"debug\""),
        "other overrides kept: {text}"
    );
}

#[test]
fn help_gets_the_version_and_the_releases_page() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(dir.path());
    let info = app_info(&inputs(&config, &dir.path().join("user.toml")));

    assert_eq!(info.version, sftpuploader_engine::TOOL_VERSION);
    assert_eq!(
        info.releases_url,
        "https://github.com/BwKodex/SftpUploader/releases"
    );
}
