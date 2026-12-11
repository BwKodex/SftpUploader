//! Editing the layered configuration from a UI: one validated save for a
//! batch of edits, written comment-preserving to Machine Config when the
//! account can write it, else to the User Overrides (docs/spec/
//! state-secrets-config.md, "Configuration"; ui.md, Settings).

use std::path::PathBuf;

use sftpuploader_core::config::edit::{Edit, EditError, SaveError, SettingsEditor, Target};
use sftpuploader_core::config::{ConfigInputs, Layer, RuleKind, load};
use sftpuploader_core::profile::{Profile, ProfileScope, ProfileStore};

struct Files {
    _dir: tempfile::TempDir,
    machine: PathBuf,
    user: PathBuf,
}

const MACHINE: &str = r#"# Machine Config: shared by every account.
schema_version = 1

[sftp]
# the Destination
host = "sftp.example.invalid"
username = "uploader"
port = 2200

[[source]]
name = "alpha"
directory = "/data/alpha"

[[source.rules]]
kind = "ignore"
pattern = '^scratch/'
"#;

fn files(machine: &str, user: Option<&str>) -> Files {
    let dir = tempfile::tempdir().unwrap();
    let machine_path = dir.path().join("config.toml");
    let user_path = dir.path().join("account").join("overrides.toml");
    std::fs::write(&machine_path, machine).unwrap();
    if let Some(user) = user {
        std::fs::create_dir_all(user_path.parent().unwrap()).unwrap();
        std::fs::write(&user_path, user).unwrap();
    }
    Files {
        _dir: dir,
        machine: machine_path,
        user: user_path,
    }
}

impl Files {
    fn inputs(&self) -> ConfigInputs {
        ConfigInputs {
            machine_config: Some(self.machine.clone()),
            user_overrides: Some(self.user.clone()),
            ..ConfigInputs::default()
        }
    }

    fn machine_text(&self) -> String {
        std::fs::read_to_string(&self.machine).unwrap()
    }

    fn user_text(&self) -> Option<String> {
        std::fs::read_to_string(&self.user).ok()
    }

    fn read_only_machine(&self) {
        let mut perms = std::fs::metadata(&self.machine).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&self.machine, perms).unwrap();
    }

    fn editor(&self) -> SettingsEditor {
        SettingsEditor::open(&self.inputs())
    }
}

#[test]
fn a_writable_machine_config_takes_the_edit_and_keeps_its_comments() {
    let files = files(MACHINE, None);
    let mut editor = files.editor();
    editor.apply(Edit::set("sftp.port", 2222)).unwrap();
    let saved = editor.save().unwrap();

    assert_eq!(saved.written, vec![Layer::Machine]);
    let text = files.machine_text();
    assert!(text.contains("port = 2222"), "{text}");
    assert!(text.contains("# Machine Config: shared by every account."));
    assert!(text.contains("# the Destination"));
    assert_eq!(files.user_text(), None);
    let loaded = load(&files.inputs());
    assert_eq!(loaded.config().unwrap().sftp.port, 2222);
}

#[test]
fn a_read_only_machine_config_sends_the_edit_to_the_users_overrides() {
    let files = files(MACHINE, None);
    files.read_only_machine();
    let mut editor = files.editor();
    assert!(!editor.machine_config_writable());
    editor.apply(Edit::set("sftp.port", 2222)).unwrap();
    let saved = editor.save().unwrap();

    assert_eq!(saved.written, vec![Layer::User]);
    assert_eq!(files.machine_text(), MACHINE);
    let loaded = load(&files.inputs());
    assert_eq!(loaded.config().unwrap().sftp.port, 2222);
    assert_eq!(loaded.origin("sftp.port").layer, Layer::User);

    // The machine value stays visible next to the override.
    let editor = files.editor();
    assert_eq!(
        editor.value_in(Layer::Machine, "sftp.port"),
        Some(toml::Value::Integer(2200))
    );
    assert_eq!(
        editor.value_in(Layer::User, "sftp.port"),
        Some(toml::Value::Integer(2222))
    );
}

#[test]
fn revert_drops_the_users_override() {
    let files = files(
        MACHINE,
        Some("# mine\nschema_version = 1\n[sftp]\nport = 2222\n[logging]\nlevel = \"debug\"\n"),
    );
    files.read_only_machine();
    let mut editor = files.editor();
    editor.apply(Edit::revert("sftp.port")).unwrap();
    editor.save().unwrap();

    let user = files.user_text().unwrap();
    assert!(!user.contains("port"), "{user}");
    assert!(
        !user.contains("[sftp]"),
        "an emptied table goes too: {user}"
    );
    assert!(user.contains("# mine") && user.contains("level = \"debug\""));
    let loaded = load(&files.inputs());
    assert_eq!(loaded.config().unwrap().sftp.port, 2200);
}

#[test]
fn an_invalid_result_writes_nothing_and_reports_every_problem() {
    let files = files(MACHINE, None);
    let mut editor = files.editor();
    editor.apply(Edit::set("sftp.port", 0)).unwrap();
    editor.apply(Edit::set("logging.level", "loud")).unwrap();

    let Err(SaveError::Invalid(problems)) = editor.save() else {
        panic!("expected the save to be refused");
    };
    let keys: Vec<&str> = problems.iter().map(|p| p.key_path.as_str()).collect();
    assert!(keys.contains(&"sftp.port"), "{keys:?}");
    assert!(keys.contains(&"logging.level"), "{keys:?}");
    assert_eq!(files.machine_text(), MACHINE);

    // validate() reports the same without saving.
    assert!(editor.validate().iter().any(|p| p.key_path == "sftp.port"));
}

#[test]
fn unknown_and_locked_settings_are_refused() {
    let files = files(MACHINE, None);
    let mut inputs = files.inputs();
    inputs.env = vec![("SFTPUPLOADER_SFTP__PORT".into(), "22".into())];
    let mut editor = SettingsEditor::open(&inputs);

    assert!(matches!(
        editor.apply(Edit::set("sftp.colour", "red")),
        Err(EditError::UnknownSetting(_))
    ));
    assert!(matches!(
        editor.apply(Edit::set("sftp.port", 2222)),
        Err(EditError::Locked { .. })
    ));
}

#[test]
fn machine_target_is_refused_when_the_file_is_read_only() {
    let files = files(MACHINE, None);
    files.read_only_machine();
    let mut editor = files.editor();
    assert!(matches!(
        editor.apply(Edit::Set {
            key: "sftp.port".into(),
            value: toml::Value::Integer(2222),
            target: Target::Machine,
        }),
        Err(EditError::MachineConfigReadOnly)
    ));
}

#[test]
fn user_target_writes_the_overrides_even_when_the_machine_config_is_writable() {
    let files = files(MACHINE, None);
    let mut editor = files.editor();
    editor
        .apply(Edit::Set {
            key: "ui.theme".into(),
            value: "light".into(),
            target: Target::User,
        })
        .unwrap();
    assert_eq!(editor.save().unwrap().written, vec![Layer::User]);
    let user = files.user_text().unwrap();
    assert!(user.contains("theme = \"light\""), "{user}");
    assert!(
        user.contains("schema_version = 1"),
        "a new file gets the schema version"
    );
    assert_eq!(files.machine_text(), MACHINE);
}

#[test]
fn a_machine_source_field_is_overridden_per_user_and_reverted() {
    let files = files(MACHINE, None);
    files.read_only_machine();
    let mut editor = files.editor();
    editor
        .apply(Edit::set("source[alpha].directory", "/home/me/alpha"))
        .unwrap();
    editor.save().unwrap();

    let loaded = load(&files.inputs());
    let alpha = &loaded.config().unwrap().source[0];
    assert_eq!(alpha.directory.as_deref(), Some("/home/me/alpha".as_ref()));
    assert_eq!(alpha.rules.len(), 1, "the machine's rules are untouched");
    assert_eq!(loaded.origin("source[alpha].directory").layer, Layer::User);

    let mut editor = files.editor();
    assert_eq!(
        editor.value_in(Layer::Machine, "source[alpha].directory"),
        Some(toml::Value::String("/data/alpha".into()))
    );
    editor
        .apply(Edit::revert("source[alpha].directory"))
        .unwrap();
    editor.save().unwrap();
    let user = files.user_text().unwrap();
    assert!(
        !user.contains("alpha"),
        "an entry left with only its name goes: {user}"
    );
    let loaded = load(&files.inputs());
    assert_eq!(
        loaded.config().unwrap().source[0].directory.as_deref(),
        Some("/data/alpha".as_ref())
    );
}

#[test]
fn the_users_rules_are_added_after_the_machine_rules() {
    let files = files(MACHINE, None);
    files.read_only_machine();
    let mut editor = files.editor();
    let rules: toml::Value = toml::from_str::<toml::Table>(
        "v = [{ kind = \"archive\", pattern = '\\.raw$', name = \"raw\" }]",
    )
    .unwrap()["v"]
        .clone();
    editor
        .apply(Edit::Set {
            key: "source[alpha].rules".into(),
            value: rules,
            target: Target::User,
        })
        .unwrap();
    editor.save().unwrap();

    let loaded = load(&files.inputs());
    let alpha = &loaded.config().unwrap().source[0];
    let kinds: Vec<RuleKind> = alpha.rules.iter().map(|r| r.kind).collect();
    assert_eq!(kinds, vec![RuleKind::Ignore, RuleKind::Archive]);
    let editor = files.editor();
    let user_rules = editor.value_in(Layer::User, "source[alpha].rules").unwrap();
    assert_eq!(user_rules.as_array().unwrap().len(), 1);
}

#[test]
fn a_user_adds_and_removes_a_source_of_their_own() {
    let files = files(MACHINE, None);
    files.read_only_machine();
    let mut editor = files.editor();
    let mut fields = toml::Table::new();
    fields.insert("directory".into(), "/home/me/beta".into());
    fields.insert("remote_path".into(), "beta".into());
    editor
        .apply(Edit::AddSource {
            name: "beta".into(),
            fields,
        })
        .unwrap();
    assert_eq!(editor.save().unwrap().written, vec![Layer::User]);
    let loaded = load(&files.inputs());
    let names: Vec<&str> = loaded
        .config()
        .unwrap()
        .source
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, vec!["alpha", "beta"]);
    assert_eq!(loaded.origin("source[beta]").layer, Layer::User);

    let mut editor = files.editor();
    assert!(matches!(
        editor.apply(Edit::AddSource {
            name: "alpha".into(),
            fields: toml::Table::new(),
        }),
        Err(EditError::SourceExists(_))
    ));
    assert!(matches!(
        editor.apply(Edit::RemoveSource {
            name: "alpha".into()
        }),
        Err(EditError::MachineConfigReadOnly)
    ));
    editor
        .apply(Edit::RemoveSource {
            name: "beta".into(),
        })
        .unwrap();
    editor.save().unwrap();
    let loaded = load(&files.inputs());
    assert_eq!(loaded.config().unwrap().source.len(), 1);
}

#[test]
fn a_new_source_goes_to_a_writable_machine_config() {
    let files = files(MACHINE, None);
    let mut editor = files.editor();
    let mut fields = toml::Table::new();
    fields.insert("directory".into(), "/data/gamma".into());
    editor
        .apply(Edit::AddSource {
            name: "gamma".into(),
            fields,
        })
        .unwrap();
    assert_eq!(editor.save().unwrap().written, vec![Layer::Machine]);
    let loaded = load(&files.inputs());
    assert_eq!(loaded.origin("source[gamma]").layer, Layer::Machine);
    assert!(files.machine_text().contains("# the Destination"));
}

#[test]
fn a_profile_and_the_source_naming_it_are_saved_together() {
    let files = files(MACHINE, None);
    let mut editor = files.editor();
    let profile = Profile::parse(b"name = \"cams\"\nprofile_version = 1\n").unwrap();
    editor
        .apply(Edit::set("source[alpha].profile", "cams"))
        .unwrap();

    // Without the profile the Source names a missing profile.
    assert!(
        editor
            .validate()
            .iter()
            .any(|p| p.key_path == "source[alpha].profile")
    );
    editor
        .apply(Edit::SaveProfile {
            profile,
            scope: ProfileScope::Machine,
        })
        .unwrap();
    let saved = editor.save().unwrap();
    assert_eq!(saved.profiles.len(), 1);
    assert_eq!(saved.profiles[0].profile.profile_version, 2);

    let store = ProfileStore::for_inputs(&files.inputs());
    assert_eq!(store.load("cams").unwrap().profile.profile_version, 2);
}

#[test]
fn an_invalid_profile_blocks_the_whole_save() {
    let files = files(MACHINE, None);
    let mut editor = files.editor();
    let mut profile = Profile::parse(b"name = \"cams\"\nprofile_version = 1\n").unwrap();
    profile.group_pattern = Some("(no group capture)".into());
    editor.apply(Edit::set("sftp.port", 2222)).unwrap();
    editor
        .apply(Edit::SaveProfile {
            profile,
            scope: ProfileScope::User,
        })
        .unwrap();
    let Err(SaveError::Invalid(problems)) = editor.save() else {
        panic!("expected the save to be refused");
    };
    assert!(
        problems
            .iter()
            .any(|p| p.key_path.starts_with("profile[cams]"))
    );
    assert_eq!(files.machine_text(), MACHINE);
    assert!(
        ProfileStore::for_inputs(&files.inputs())
            .load("cams")
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn a_save_keeps_the_file_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let files = files(MACHINE, None);
    std::fs::set_permissions(&files.machine, std::fs::Permissions::from_mode(0o640)).unwrap();
    let mut editor = files.editor();
    editor.apply(Edit::set("sftp.port", 2222)).unwrap();
    editor.save().unwrap();
    let mode = std::fs::metadata(&files.machine)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o640);
}

#[test]
fn nothing_to_save_writes_nothing() {
    let files = files(MACHINE, None);
    let editor = files.editor();
    assert!(!editor.is_dirty());
    assert!(editor.save().unwrap().written.is_empty());
}
