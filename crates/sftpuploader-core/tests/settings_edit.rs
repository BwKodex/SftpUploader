//! The settings editor (`config::edit`): layered edits to the Machine Config
//! or the User Overrides, revert, discard and one validated save.

use std::path::{Path, PathBuf};

use sftpuploader_core::config::edit::{EditError, SaveError, SettingsEditor};
use sftpuploader_core::config::{ConfigInputs, FlagSetting, Layer};
use toml::Value;

const MACHINE: &str = "\
# The machine-wide configuration.
schema_version = 1

[sftp]
host = \"sftp.example.invalid\" # the Destination
username = \"tester\"
port = 22

[[source]]
name = \"alpha\"
directory = \"/data/alpha\"

[[source.rules]]
kind = \"ignore\"
pattern = '\\.tmp$'
";

struct Setup {
    dir: tempfile::TempDir,
    inputs: ConfigInputs,
}

impl Setup {
    fn machine(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }
    fn user(&self) -> PathBuf {
        self.dir.path().join("account").join("overrides.toml")
    }
    fn editor(&self) -> SettingsEditor {
        SettingsEditor::open(&self.inputs).expect("opens")
    }
}

fn setup(machine: &str, user: Option<&str>) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let machine_path = dir.path().join("config.toml");
    std::fs::write(&machine_path, machine).unwrap();
    let user_path = dir.path().join("account").join("overrides.toml");
    if let Some(user) = user {
        std::fs::create_dir_all(user_path.parent().unwrap()).unwrap();
        std::fs::write(&user_path, user).unwrap();
    }
    let inputs = ConfigInputs {
        machine_config: Some(machine_path),
        machine_config_required: false,
        user_overrides: Some(user_path),
        env: Vec::new(),
        flags: Vec::new(),
    };
    Setup { dir, inputs }
}

#[cfg(unix)]
fn make_read_only(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o444)).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn int(v: i64) -> Value {
    Value::Integer(v)
}

fn string(v: &str) -> Value {
    Value::String(v.into())
}

#[test]
fn shows_the_effective_value_and_where_it_comes_from() {
    let s = setup(
        MACHINE,
        Some("schema_version = 1\n[upload]\nmax_parallel_uploads = 2\n"),
    );
    let editor = s.editor();
    let host = editor.entry("sftp.host").unwrap();
    assert_eq!(host.value, Some(string("sftp.example.invalid")));
    assert_eq!(host.origin.layer, Layer::Machine);
    assert!(!host.locked);
    let parallel = editor.entry("upload.max_parallel_uploads").unwrap();
    assert_eq!(parallel.value, Some(int(2)));
    assert_eq!(parallel.user, Some(int(2)));
    assert_eq!(parallel.machine, None);
    assert!(parallel.overridden);
    let dir = editor.entry("source[alpha].directory").unwrap();
    assert_eq!(dir.value, Some(string("/data/alpha")));
    assert!(editor.entry("sftp.nonsense").is_err());
}

#[test]
fn an_edit_to_a_writable_machine_config_is_saved_there_keeping_comments() {
    let s = setup(MACHINE, None);
    let mut editor = s.editor();
    assert!(editor.machine_writable());
    editor.set("sftp.port", int(2222)).unwrap();
    assert!(editor.is_dirty());
    assert_eq!(editor.entry("sftp.port").unwrap().value, Some(int(2222)));
    let outcome = editor.save().unwrap();
    assert_eq!(outcome.written, vec![(Layer::Machine, s.machine())]);
    let text = read(&s.machine());
    assert!(text.contains("port = 2222"), "{text}");
    assert!(text.contains("# The machine-wide configuration."));
    assert!(text.contains("# the Destination"));
    assert!(!s.user().exists());
    assert!(!editor.is_dirty());
}

#[cfg(unix)]
#[test]
fn an_edit_to_a_read_only_machine_config_becomes_a_revertible_user_override() {
    let s = setup(MACHINE, None);
    make_read_only(&s.machine());
    let mut editor = s.editor();
    assert!(!editor.machine_writable());
    editor.set("sftp.port", int(2222)).unwrap();
    let port = editor.entry("sftp.port").unwrap();
    assert_eq!(port.value, Some(int(2222)));
    assert_eq!(port.machine, Some(int(22)));
    assert!(port.overridden);
    editor.save().unwrap();
    assert_eq!(read(&s.machine()), MACHINE);
    let user = read(&s.user());
    assert!(user.contains("schema_version = 1"), "{user}");
    assert!(user.contains("port = 2222"), "{user}");

    let mut editor = s.editor();
    assert!(editor.entry("sftp.port").unwrap().overridden);
    editor.revert("sftp.port").unwrap();
    let port = editor.entry("sftp.port").unwrap();
    assert_eq!(port.value, Some(int(22)));
    assert!(!port.overridden);
    editor.save().unwrap();
    assert!(!read(&s.user()).contains("port"));
}

#[test]
fn an_existing_user_override_is_edited_in_place() {
    let s = setup(MACHINE, Some("schema_version = 1\n[sftp]\nport = 2022\n"));
    let mut editor = s.editor();
    editor.set("sftp.port", int(2023)).unwrap();
    editor.save().unwrap();
    assert!(read(&s.user()).contains("port = 2023"));
    assert_eq!(read(&s.machine()), MACHINE);
}

#[test]
fn locked_settings_cannot_be_edited() {
    let mut s = setup(MACHINE, None);
    s.inputs.flags.push(FlagSetting {
        flag: "--log-level".into(),
        key: "logging.level".into(),
        value: "debug".into(),
    });
    s.inputs
        .env
        .push(("SFTPUPLOADER_SFTP__PORT".into(), "2200".into()));
    let mut editor = s.editor();
    let level = editor.entry("logging.level").unwrap();
    assert!(level.locked);
    assert_eq!(level.value, Some(string("debug")));
    assert!(matches!(
        editor.set("logging.level", string("info")),
        Err(EditError::Locked { .. })
    ));
    assert!(editor.entry("sftp.port").unwrap().locked);
    assert!(matches!(
        editor.set("sftp.port", int(1)),
        Err(EditError::Locked { .. })
    ));
}

#[test]
fn text_is_parsed_like_an_environment_value() {
    let s = setup(MACHINE, None);
    let mut editor = s.editor();
    editor.set_text("sftp.port", "2200").unwrap();
    editor
        .set_text("upload.verify_after_upload", "hash")
        .unwrap();
    editor.set_text("manifest.write_flat", "true").unwrap();
    assert_eq!(editor.entry("sftp.port").unwrap().value, Some(int(2200)));
    assert!(matches!(
        editor.set_text("sftp.port", "many"),
        Err(EditError::Invalid(_))
    ));
    assert!(matches!(
        editor.set_text("sftp.port", "0"),
        Err(EditError::Invalid(_))
    ));
}

#[test]
fn save_refuses_an_invalid_merged_result_and_writes_nothing() {
    let s = setup(MACHINE, None);
    let mut editor = s.editor();
    // A value is checked on its own when set...
    assert!(matches!(
        editor.set("source[alpha].group_pattern", string("^(\\w+)/")),
        Err(EditError::Invalid(_))
    ));
    // ...the merged result on save: a directory Source needs a directory.
    editor.add_source("mine").unwrap();
    let err = editor.save().unwrap_err();
    let SaveError::Invalid(problems) = err else {
        panic!("expected Invalid, got {err:?}");
    };
    assert!(!problems.is_empty());
    assert_eq!(read(&s.machine()), MACHINE);
    assert!(editor.is_dirty());
    assert!(editor.validate().has_errors());
}

#[test]
fn discard_drops_every_pending_edit() {
    let s = setup(MACHINE, None);
    let mut editor = s.editor();
    editor.set("sftp.port", int(2222)).unwrap();
    editor.discard();
    assert!(!editor.is_dirty());
    assert_eq!(editor.entry("sftp.port").unwrap().value, Some(int(22)));
}

#[test]
fn save_refuses_when_a_file_changed_on_disk_since_open() {
    let s = setup(MACHINE, None);
    let mut editor = s.editor();
    editor.set("sftp.port", int(2222)).unwrap();
    std::fs::write(s.machine(), format!("{MACHINE}\n# edited elsewhere\n")).unwrap();
    assert!(matches!(editor.save(), Err(SaveError::Conflict { .. })));
}

#[test]
fn users_add_and_remove_their_own_sources_only() {
    let s = setup(MACHINE, None);
    #[cfg(unix)]
    make_read_only(&s.machine());
    let mut editor = s.editor();
    assert!(matches!(
        editor.add_source("alpha"),
        Err(EditError::NameTaken { .. })
    ));
    editor.add_source("mine").unwrap();
    editor
        .set("source[mine].directory", string("/home/me/data"))
        .unwrap();
    let sources = editor.sources();
    let names: Vec<_> = sources.iter().map(|s| (s.name.as_str(), s.own)).collect();
    assert_eq!(names, vec![("alpha", false), ("mine", true)]);
    #[cfg(unix)]
    assert!(matches!(
        editor.remove_source("alpha"),
        Err(EditError::ReadOnly { .. })
    ));
    editor.save().unwrap();
    assert!(read(&s.user()).contains("name = \"mine\""));

    let mut editor = s.editor();
    editor.remove_source("mine").unwrap();
    assert_eq!(editor.sources().len(), 1);
    editor.save().unwrap();
    assert!(!read(&s.user()).contains("mine"));
}

#[cfg(unix)]
#[test]
fn an_override_of_a_machine_source_field_is_revertible() {
    let s = setup(MACHINE, None);
    make_read_only(&s.machine());
    let mut editor = s.editor();
    editor
        .set("source[alpha].directory", string("/elsewhere"))
        .unwrap();
    let entry = editor.entry("source[alpha].directory").unwrap();
    assert!(entry.overridden);
    assert_eq!(entry.machine, Some(string("/data/alpha")));
    editor.save().unwrap();
    let mut editor = s.editor();
    assert_eq!(
        editor.entry("source[alpha].directory").unwrap().value,
        Some(string("/elsewhere"))
    );
    editor.revert("source[alpha].directory").unwrap();
    editor.save().unwrap();
    // The now empty override entry is gone: no stray Source of the user's own.
    let editor = s.editor();
    assert_eq!(editor.sources().len(), 1);
    assert!(!read(&s.user()).contains("alpha"));
}

#[test]
fn removing_a_machine_source_from_a_writable_config_also_drops_the_users_override() {
    let s = setup(
        MACHINE,
        Some("schema_version = 1\n[[source]]\nname = \"alpha\"\nenabled = false\n"),
    );
    let mut editor = s.editor();
    editor.remove_source("alpha").unwrap();
    assert!(editor.sources().is_empty());
    editor.save().unwrap();
    assert!(!read(&s.machine()).contains("alpha"));
    assert!(!read(&s.user()).contains("alpha"));
}

#[cfg(unix)]
#[test]
fn rule_lists_concatenate_and_machine_rules_stay_with_a_read_only_config() {
    let s = setup(MACHINE, None);
    make_read_only(&s.machine());
    let mut editor = s.editor();
    let key = "source[alpha].rules";
    let rule: Value = toml::from_str::<toml::Table>("kind = \"keep\"\npattern = 'keep\\.me$'")
        .map(Value::Table)
        .unwrap();
    editor.add_item(key, rule.clone()).unwrap();
    let items = editor.items(key).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].layer, Layer::Machine);
    assert!(!items[0].editable);
    assert_eq!(items[1].layer, Layer::User);
    assert!(items[1].editable);
    assert_eq!(items[1].value, rule);
    assert!(matches!(
        editor.remove_item(key, 0),
        Err(EditError::ReadOnly { .. })
    ));
    editor.save().unwrap();
    let editor2 = s.editor();
    assert_eq!(editor2.items(key).unwrap().len(), 2);
    let mut editor = editor2;
    editor.remove_item(key, 1).unwrap();
    assert_eq!(editor.items(key).unwrap().len(), 1);
}

#[test]
fn a_writable_config_takes_new_and_changed_rules() {
    let s = setup(MACHINE, None);
    let mut editor = s.editor();
    let key = "source[alpha].rules";
    let rule = |p: &str| {
        let mut t = toml::Table::new();
        t.insert("kind".into(), string("ignore"));
        t.insert("pattern".into(), string(p));
        Value::Table(t)
    };
    editor.update_item(key, 0, rule("\\.bak$")).unwrap();
    editor.add_item(key, rule("\\.old$")).unwrap();
    assert!(matches!(
        editor.set(key, Value::Array(vec![])),
        Err(EditError::ListSetting { .. })
    ));
    editor.save().unwrap();
    let text = read(&s.machine());
    assert!(text.contains("\\.bak$"), "{text}");
    assert!(text.contains("\\.old$"), "{text}");
    assert!(!text.contains("\\.tmp$"), "{text}");
    assert_eq!(s.editor().items(key).unwrap().len(), 2);
}

#[test]
fn a_missing_machine_config_is_created_when_its_folder_is_writable() {
    let dir = tempfile::tempdir().unwrap();
    let inputs = ConfigInputs {
        machine_config: Some(dir.path().join("config.toml")),
        machine_config_required: false,
        user_overrides: Some(dir.path().join("account").join("overrides.toml")),
        env: Vec::new(),
        flags: Vec::new(),
    };
    let mut editor = SettingsEditor::open(&inputs).unwrap();
    assert!(editor.machine_writable());
    editor
        .set("sftp.host", string("sftp.example.invalid"))
        .unwrap();
    editor.save().unwrap();
    let text = read(&dir.path().join("config.toml"));
    assert!(text.starts_with("schema_version = 1"), "{text}");
    assert!(text.contains("host = \"sftp.example.invalid\""), "{text}");
}

#[test]
fn pattern_test_reports_counts_only() {
    let dir = tempfile::tempdir().unwrap();
    for f in [
        "a/run1/x.raw",
        "a/run1/y.raw",
        "b/run2/z.raw",
        "b/notes.txt",
    ] {
        let p = dir.path().join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }
    let counts = sftpuploader_core::config::edit::test_pattern(
        dir.path(),
        "^(?<group>[ab])/.*\\.raw$",
        Some("group"),
    )
    .unwrap();
    assert_eq!(counts.files, 4);
    assert_eq!(counts.matched, 3);
    assert_eq!(counts.captures, Some(2));
    let err =
        sftpuploader_core::config::edit::test_pattern(dir.path(), "^(?=a)", None).unwrap_err();
    assert!(err.message.contains("lookaround"), "{}", err.message);
    let err = sftpuploader_core::config::edit::test_pattern(dir.path(), "^[ab]/", Some("group"))
        .unwrap_err();
    assert!(err.message.contains("group"), "{}", err.message);
}

#[test]
fn a_setting_key_names_its_source_and_setting() {
    use sftpuploader_core::config::settings::{Kind, SettingKey};
    let key = SettingKey::parse("source[alpha].ignore.patterns");
    assert_eq!((key.source, key.rel), (Some("alpha"), "ignore.patterns"));
    assert_eq!(key.kind(), Some(Kind::PatternList));
    assert!(key.is_list());
    assert_eq!(key.to_string(), "source[alpha].ignore.patterns");

    let key = SettingKey::parse("archive.rules");
    assert_eq!((key.source, key.rel), (None, "archive.rules"));
    assert!(key.is_list());
    assert!(!SettingKey::parse("sftp.port").is_list());
    assert!(!SettingKey::parse("source[alpha].directory").is_list());
    // Rules are a list of Sources only under that name.
    assert!(SettingKey::parse("source[alpha].rules").is_list());
    assert!(SettingKey::parse("rules").setting().is_none());

    assert_eq!(
        SettingKey::parse("source[].group_pattern").required_capture(),
        Some("group")
    );
    assert_eq!(SettingKey::parse("source[beta]").source, Some("beta"));
    assert!(SettingKey::parse("bogus").setting().is_none());
}

#[test]
fn the_pattern_check_counts_in_the_folder_of_the_source_as_edited() {
    let folder = tempfile::tempdir().unwrap();
    for f in ["a/x.raw", "b/y.raw", "b/notes.txt"] {
        let p = folder.path().join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }
    let s = setup(MACHINE, None);
    let mut editor = s.editor();
    editor
        .set(
            "source[alpha].directory",
            string(folder.path().to_str().unwrap()),
        )
        .unwrap();

    let counts = editor
        .check_pattern(
            Some("source[alpha].group_pattern"),
            "^(?<group>[ab])/.*\\.raw$",
        )
        .unwrap()
        .expect("a folder to count in");
    assert_eq!(
        (counts.files, counts.matched, counts.captures),
        (3, 2, Some(2))
    );

    // The required capture comes from the setting.
    let err = editor
        .check_pattern(Some("source[alpha].run_pattern"), "^[ab]/")
        .unwrap_err();
    assert!(err.message.contains("run"), "{}", err.message);

    // No Source (a profile field): the dialect only.
    assert_eq!(
        editor.check_pattern(Some("source[].group_pattern"), "^(?<group>a)"),
        Ok(None)
    );
    assert!(editor.check_pattern(None, "^(?=a)").is_err());
}

#[test]
fn a_per_user_choice_goes_to_the_user_overrides_even_with_a_writable_machine_config() {
    let s = setup(MACHINE, None);
    let mut editor = s.editor();
    editor
        .set_for_user("sftp.host_key_fingerprint", string("SHA256:abc"))
        .unwrap();
    editor.save().unwrap();
    assert_eq!(read(&s.machine()), MACHINE);
    assert!(read(&s.user()).contains("host_key_fingerprint = \"SHA256:abc\""));
}

#[cfg(unix)]
#[test]
fn one_layers_items_are_replaced_as_a_whole() {
    let s = setup(MACHINE, None);
    let key = "source[alpha].rules";
    let rule = |p: &str| {
        let mut t = toml::Table::new();
        t.insert("kind".into(), string("archive"));
        t.insert("pattern".into(), string(p));
        t.insert("name".into(), string("raw"));
        Value::Table(t)
    };
    // Writable: the user's own list stays the user's.
    let mut editor = s.editor();
    editor
        .set_items(key, Layer::User, vec![rule("\\.raw$"), rule("\\.dng$")])
        .unwrap();
    editor.set_items(key, Layer::Machine, vec![]).unwrap();
    editor.save().unwrap();
    let items = s.editor().items(key).unwrap();
    let layers: Vec<Layer> = items.iter().map(|i| i.layer).collect();
    assert_eq!(layers, vec![Layer::User, Layer::User]);
    assert!(!read(&s.machine()).contains("\\.tmp$"));

    // Read-only: the machine layer is refused, the user's still edits.
    make_read_only(&s.machine());
    let mut editor = s.editor();
    assert!(matches!(
        editor.set_items(key, Layer::Machine, vec![rule("x")]),
        Err(EditError::ReadOnly { .. })
    ));
    editor
        .set_items(key, Layer::User, vec![rule("\\.raw$")])
        .unwrap();
    editor.save().unwrap();
    assert_eq!(s.editor().items(key).unwrap().len(), 1);
}
