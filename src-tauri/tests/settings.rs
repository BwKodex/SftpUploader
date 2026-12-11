//! The Settings screen's backend: one validated save over the layered
//! configuration, profiles, write-only Secrets, the pattern check and the
//! Diagnostics Bundle preview (docs/spec/ui.md, Settings).

use std::path::{Path, PathBuf};

use serde_json::json;
use sftpuploader_app::settings::{
    ProfileDraft, ProfileFolder, SecretStateView, Settings, SettingsEdit, SettingsView,
};
use sftpuploader_app::view::{save_host_key, set_theme};
use sftpuploader_core::config::{ConfigInputs, Layer, RuleKind, Severity, Theme, load};
use sftpuploader_engine::logging::REDACTED;
use sftpuploader_engine::secrets::{LayeredSecrets, Secret, SecretStore, StoreIdentity};

const MACHINE: &str = "\
# Shared by every account.
schema_version = 1

[sftp]
host = \"sftp.example.invalid\" # the Destination
username = \"uploader\"
port = 2200

[[source]]
name = \"alpha\"
directory = \"SRC\"

[[source.rules]]
kind = \"ignore\"
pattern = '\\.tmp$'
";

struct World {
    dir: tempfile::TempDir,
    settings: Settings,
}

impl World {
    fn new() -> Self {
        Self::with_env(Vec::new())
    }

    fn with_env(env: Vec<(String, String)>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        for file in ["a/one.tmp", "a/two.dat", "b/three.dat", "b/four.dat"] {
            let path = src.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        let machine = MACHINE.replace("SRC", &src.to_string_lossy());
        std::fs::write(dir.path().join("config.toml"), machine).unwrap();
        let settings = settings_for(dir.path(), env);
        Self { dir, settings }
    }

    fn machine(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }

    fn user(&self) -> PathBuf {
        self.dir.path().join("account").join("overrides.toml")
    }

    fn read_only_machine(&self) {
        let mut perms = std::fs::metadata(self.machine()).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(self.machine(), perms).unwrap();
    }

    fn view(&self) -> SettingsView {
        self.settings.view()
    }
}

fn inputs(dir: &Path, env: Vec<(String, String)>) -> ConfigInputs {
    ConfigInputs {
        machine_config: Some(dir.join("config.toml")),
        machine_config_required: true,
        user_overrides: Some(dir.join("account").join("overrides.toml")),
        env,
        flags: Vec::new(),
    }
}

fn settings_for(dir: &Path, env: Vec<(String, String)>) -> Settings {
    let store = SecretStore::open(
        dir.join("account"),
        StoreIdentity::new("machine-one", "account-one"),
    );
    let secrets = LayeredSecrets::new(env.clone(), Some(store));
    Settings::new(inputs(dir, env), secrets, None, Some(dir.join("logs")))
}

fn set(key: &str, value: serde_json::Value) -> SettingsEdit {
    SettingsEdit::Set {
        key: key.into(),
        value,
    }
}

fn setting<'a>(view: &'a SettingsView, key: &str) -> &'a sftpuploader_app::settings::SettingView {
    view.settings
        .iter()
        .chain(view.sources.iter().flat_map(|s| s.fields.iter()))
        .find(|s| s.key == key)
        .unwrap_or_else(|| panic!("no setting {key}"))
}

#[test]
fn the_view_shows_each_setting_with_its_layer_and_lock() {
    let world = World::with_env(vec![(
        "SFTPUPLOADER_UPLOAD__MAX_PARALLEL_UPLOADS".into(),
        "3".into(),
    )]);
    let view = world.view();
    assert!(view.machine_config_writable);
    let port = setting(&view, "sftp.port");
    assert_eq!(port.value, json!(2200));
    assert_eq!(port.layer, Layer::Machine);
    assert!(!port.locked);
    let parallel = setting(&view, "upload.max_parallel_uploads");
    assert!(parallel.locked);
    assert_eq!(
        parallel.locked_by.as_deref(),
        Some("SFTPUPLOADER_UPLOAD__MAX_PARALLEL_UPLOADS")
    );
    let rules = setting(&view, "source[alpha].rules");
    let items = rules.items.as_ref().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].layer, Layer::Machine);
    assert_eq!(view.sources[0].name, "alpha");
    assert!(!view.sources[0].own);
}

#[test]
fn one_save_writes_the_whole_batch_and_keeps_comments() {
    let world = World::new();
    let outcome = world
        .settings
        .save(vec![
            set("sftp.port", json!(2222)),
            set("logging.level", json!("debug")),
        ])
        .unwrap();
    assert!(outcome.saved, "{:?}", outcome.problems);
    assert_eq!(outcome.written_to, vec![Layer::Machine]);
    let text = std::fs::read_to_string(world.machine()).unwrap();
    assert!(
        text.contains("# the Destination") && text.contains("port = 2222"),
        "{text}"
    );
    let loaded = load(world.settings.inputs());
    assert_eq!(loaded.config().unwrap().sftp.port, 2222);
}

#[test]
fn a_source_card_saves_ignore_scan_and_post_upload_move_settings() {
    let world = World::new();
    let done = world.dir.path().join("done");
    let outcome = world
        .settings
        .save(vec![
            SettingsEdit::SetItems {
                key: "source[alpha].ignore.files".to_owned(),
                layer: Layer::Machine,
                items: vec![json!("Thumbs.db")],
            },
            set("source[alpha].scan.min_file_age_seconds", json!(600)),
            set(
                "source[alpha].after_upload.on_success",
                json!({ "action": "move", "path": done.to_string_lossy() }),
            ),
        ])
        .unwrap();
    assert!(outcome.saved, "{:?}", outcome.problems);
    let loaded = load(world.settings.inputs());
    let source = &loaded.config().unwrap().source[0];
    assert_eq!(source.ignore.files, ["Thumbs.db"]);
    assert_eq!(source.scan.min_file_age_seconds, Some(600));
    assert_eq!(
        source.after_upload.on_success.path.as_deref(),
        Some(done.to_string_lossy().as_ref())
    );

    // A move target inside the Source is refused with the key path.
    let inside = world.dir.path().join("src").join("done");
    let refused = world
        .settings
        .save(vec![set(
            "source[alpha].after_upload.on_failure",
            json!({ "action": "move", "path": inside.to_string_lossy() }),
        )])
        .unwrap();
    assert!(!refused.saved);
    assert!(
        refused
            .problems
            .iter()
            .any(|p| p.key_path == "source[alpha].after_upload.on_failure.path"),
        "{:?}",
        refused.problems
    );
}

#[test]
fn an_invalid_batch_saves_nothing_and_reports_the_problems() {
    let world = World::new();
    let before = std::fs::read_to_string(world.machine()).unwrap();
    let outcome = world
        .settings
        .save(vec![
            set("sftp.username", json!("someone")),
            set("sftp.port", json!(0)),
        ])
        .unwrap();
    assert!(!outcome.saved);
    assert!(
        outcome
            .problems
            .iter()
            .any(|p| p.severity == Severity::Error && p.key_path == "sftp.port"),
        "{:?}",
        outcome.problems
    );
    assert_eq!(std::fs::read_to_string(world.machine()).unwrap(), before);

    let problems = world
        .settings
        .validate(vec![set("sftp.port", json!(0))])
        .unwrap();
    assert!(problems.iter().any(|p| p.key_path == "sftp.port"));
}

#[cfg(unix)]
#[test]
fn with_a_read_only_machine_config_edits_become_revertible_overrides() {
    let world = World::new();
    world.read_only_machine();
    let outcome = world
        .settings
        .save(vec![set("sftp.port", json!(2222))])
        .unwrap();
    assert_eq!(outcome.written_to, vec![Layer::User]);

    let view = world.view();
    assert!(!view.machine_config_writable);
    let port = setting(&view, "sftp.port");
    assert_eq!(port.value, json!(2222));
    assert!(port.overridden);
    assert_eq!(port.machine_value, Some(json!(2200)));

    world
        .settings
        .save(vec![SettingsEdit::Revert {
            key: "sftp.port".into(),
        }])
        .unwrap();
    let port = setting(&world.view(), "sftp.port").clone();
    assert_eq!(port.value, json!(2200));
    assert!(!port.overridden);
}

#[cfg(unix)]
#[test]
fn a_user_adds_their_own_source_with_rules_and_removes_it() {
    let world = World::new();
    world.read_only_machine();
    let outcome = world
        .settings
        .save(vec![
            SettingsEdit::AddSource {
                name: "beta".into(),
                fields: json!({ "directory": "/home/me/beta", "remote_path": "beta" }),
            },
            SettingsEdit::SetItems {
                key: "source[alpha].rules".into(),
                layer: Layer::User,
                items: vec![json!({ "kind": "archive", "pattern": "\\.dat$", "name": "dat" })],
            },
        ])
        .unwrap();
    assert!(outcome.saved, "{:?}", outcome.problems);

    let view = world.view();
    let beta = view.sources.iter().find(|s| s.name == "beta").unwrap();
    assert!(beta.own && beta.removable);
    assert!(!view.sources[0].removable, "a machine Source stays");
    let loaded = load(world.settings.inputs());
    let config = loaded.config().unwrap();
    let kinds: Vec<RuleKind> = config.source[0].rules.iter().map(|r| r.kind).collect();
    assert_eq!(kinds, vec![RuleKind::Ignore, RuleKind::Archive]);

    // A machine Source cannot be removed from a read-only Machine Config.
    let refused = world
        .settings
        .save(vec![SettingsEdit::RemoveSource {
            name: "alpha".into(),
        }])
        .unwrap();
    assert!(!refused.saved);
    let outcome = world
        .settings
        .save(vec![SettingsEdit::RemoveSource {
            name: "beta".into(),
        }])
        .unwrap();
    assert!(outcome.saved);
    assert_eq!(world.view().sources.len(), 1);
}

fn draft(name: &str) -> ProfileDraft {
    ProfileDraft {
        name: name.into(),
        group_pattern: Some("^(?<group>[^/]+)/".into()),
        run_pattern: None,
        compress_patterns: vec!["\\.txt$".into()],
        large_file_warn_mib: Some(50),
        rules: Vec::new(),
        mask_patterns: Vec::new(),
    }
}

#[test]
fn a_profile_and_the_source_naming_it_are_saved_in_one_batch() {
    let world = World::new();
    // Naming a missing profile is an error.
    let refused = world
        .settings
        .save(vec![set("source[alpha].profile", json!("cams"))])
        .unwrap();
    assert!(!refused.saved);
    assert!(
        refused
            .problems
            .iter()
            .any(|p| p.key_path == "source[alpha].profile")
    );

    let outcome = world
        .settings
        .save(vec![
            set("source[alpha].profile", json!("cams")),
            SettingsEdit::SaveProfile {
                profile: draft("cams"),
                folder: ProfileFolder::Machine,
            },
        ])
        .unwrap();
    assert!(outcome.saved, "{:?}", outcome.problems);
    assert_eq!(outcome.profiles_saved, vec!["cams".to_string()]);

    let profiles = world.settings.list_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    let cams = &profiles[0];
    assert_eq!(cams.version, Some(1));
    assert_eq!(cams.used_by, vec!["alpha".to_string()]);
    assert!(cams.sha256.is_some());
    assert_eq!(cams.profile.as_ref().unwrap().large_file_warn_mib, Some(50));

    // Saving again bumps the version.
    world
        .settings
        .save(vec![SettingsEdit::SaveProfile {
            profile: draft("cams"),
            folder: ProfileFolder::Machine,
        }])
        .unwrap();
    assert_eq!(world.settings.list_profiles().unwrap()[0].version, Some(2));

    // In use: cannot be deleted.
    assert!(
        world
            .settings
            .delete_profile("cams", ProfileFolder::Machine)
            .is_err()
    );
}

#[test]
fn an_invalid_profile_blocks_the_whole_save() {
    let world = World::new();
    let mut bad = draft("cams");
    bad.group_pattern = Some("(no capture)".into());
    let outcome = world
        .settings
        .save(vec![
            set("sftp.port", json!(2222)),
            SettingsEdit::SaveProfile {
                profile: bad,
                folder: ProfileFolder::User,
            },
        ])
        .unwrap();
    assert!(!outcome.saved);
    assert!(
        outcome
            .problems
            .iter()
            .any(|p| p.key_path == "profile[cams]")
    );
    assert!(world.settings.list_profiles().unwrap().is_empty());
    let loaded = load(world.settings.inputs());
    assert_eq!(loaded.config().unwrap().sftp.port, 2200);
}

#[test]
fn profiles_are_duplicated_exported_imported_and_deleted() {
    let world = World::new();
    world
        .settings
        .save(vec![SettingsEdit::SaveProfile {
            profile: draft("cams"),
            folder: ProfileFolder::Machine,
        }])
        .unwrap();
    world.settings.duplicate_profile("cams", "mine").unwrap();
    let profiles = world.settings.list_profiles().unwrap();
    let mine = profiles.iter().find(|p| p.name == "mine").unwrap();
    assert_eq!(mine.folder, ProfileFolder::User);
    assert!(mine.editable);

    let exported = world.dir.path().join("mine-export.toml");
    world
        .settings
        .export_profile("mine", ProfileFolder::User, &exported)
        .unwrap();
    assert!(
        std::fs::read_to_string(&exported)
            .unwrap()
            .contains("name = \"mine\"")
    );

    world
        .settings
        .delete_profile("mine", ProfileFolder::User)
        .unwrap();
    assert_eq!(
        world.settings.import_profile(&exported, false).unwrap(),
        "mine"
    );
    assert!(
        world.settings.import_profile(&exported, false).is_err(),
        "exists"
    );

    let broken = world.dir.path().join("broken.toml");
    std::fs::write(&broken, "name = \"x\"\nprofile_version = 1\nrules = 3\n").unwrap();
    let error = world.settings.import_profile(&broken, false).unwrap_err();
    assert!(error.message.contains("invalid"), "{}", error.message);
}

#[test]
fn secrets_are_write_only_and_redacted_once_saved() {
    let world = World::new();
    let secrets = world.settings.list_secrets();
    let password = secrets
        .iter()
        .find(|s| s.name == "SFTPUPLOADER_SFTP_PASSWORD")
        .unwrap();
    assert_eq!(password.state, SecretStateView::Unset);

    world
        .settings
        .set_secret("sftp_password", Secret::new("hunter2-very-secret"))
        .unwrap();
    let secrets = world.settings.list_secrets();
    let password = secrets
        .iter()
        .find(|s| s.name == "SFTPUPLOADER_SFTP_PASSWORD")
        .unwrap();
    assert_eq!(password.state, SecretStateView::Set);
    assert!(!password.via_env);
    assert_eq!(
        world
            .settings
            .redactor()
            .redact("login hunter2-very-secret ok"),
        format!("login {REDACTED} ok")
    );

    world.settings.clear_secret("sftp_password").unwrap();
    let state = world
        .settings
        .list_secrets()
        .into_iter()
        .find(|s| s.name == "SFTPUPLOADER_SFTP_PASSWORD")
        .unwrap()
        .state;
    assert_eq!(state, SecretStateView::Unset);
    assert!(
        world
            .settings
            .set_secret("not_a_secret", Secret::new("x"))
            .is_err()
    );
}

#[test]
fn the_pattern_check_reports_counts_and_dialect_errors() {
    let world = World::new();
    let check = world
        .settings
        .test_pattern(Some("alpha"), Some("source[alpha].rules"), "\\.dat$");
    assert!(check.ok);
    assert_eq!((check.files, check.matched), (4, 3));

    let group = world.settings.test_pattern(
        Some("alpha"),
        Some("source[alpha].group_pattern"),
        "^(?<group>[^/]+)/",
    );
    assert_eq!(group.captures, Some(2));
    let missing = world.settings.test_pattern(
        Some("alpha"),
        Some("source[alpha].group_pattern"),
        "^[^/]+/",
    );
    assert!(!missing.ok);

    let lookaround = world.settings.test_pattern(Some("alpha"), None, "a(?=b)");
    assert!(!lookaround.ok);
    assert!(lookaround.error.unwrap().contains("lookaround"));
}

#[test]
fn diagnostics_are_previewed_then_saved_as_shown() {
    let world = World::new();
    let target = world.dir.path().join("bundle.json");
    assert!(
        world.settings.export_diagnostics(&target).is_err(),
        "preview first"
    );

    let preview = world.settings.diagnostics_preview();
    let ids: Vec<&str> = preview.parts.iter().map(|p| p.id.as_str()).collect();
    assert!(ids.contains(&"about"), "{ids:?}");
    assert!(ids.contains(&"config"), "{ids:?}");
    let config = preview.parts.iter().find(|p| p.id == "config").unwrap();
    assert!(
        !config.content.contains("sftp.example.invalid"),
        "host masked"
    );

    world.settings.export_diagnostics(&target).unwrap();
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(
        written["parts"].as_array().unwrap().len(),
        preview.parts.len()
    );
}

#[test]
fn theme_and_host_key_go_to_the_user_overrides_keeping_comments() {
    let world = World::new();
    std::fs::create_dir_all(world.user().parent().unwrap()).unwrap();
    std::fs::write(world.user(), "# my own settings\nschema_version = 1\n").unwrap();
    set_theme(world.settings.inputs(), Theme::Light).unwrap();
    save_host_key(world.settings.inputs(), "SHA256:abcdef").unwrap();

    let user = std::fs::read_to_string(world.user()).unwrap();
    assert!(user.contains("# my own settings"), "{user}");
    assert!(user.contains("theme = \"light\""), "{user}");
    assert!(
        user.contains("host_key_fingerprint = \"SHA256:abcdef\""),
        "{user}"
    );
    assert!(
        !std::fs::read_to_string(world.machine())
            .unwrap()
            .contains("light")
    );
}
