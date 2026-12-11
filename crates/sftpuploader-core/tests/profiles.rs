//! Packaging Profiles (docs/spec/state-secrets-config.md): the file format,
//! the folders they live in, import, save, delete and how a profile merges
//! into the Source that names it.

use std::path::Path;

use sftpuploader_core::archive::{NameContext, PlanFile};
use sftpuploader_core::config::Config;
use sftpuploader_core::hash::sha256_hex;
use sftpuploader_core::packaging::Packager;
use sftpuploader_core::profile::{
    CompressPatterns, Profile, ProfileError, ProfileScope, ProfileStore,
};
use time::macros::date;

const SLIDES: &str = r#"
# A shared profile: patterns only.
name = "slides"
profile_version = 3
group_pattern = '(?<group>S\d+)/'
compress_patterns = ['\.txt$', '\.csv$']
large_file_warn_mib = 500

[[rules]]
kind = "archive"
name = "images"
pattern = '\.tif$'

[[rules]]
kind = "keep"
pattern = '\.idx$'

[[mask_patterns]]
pattern = 'scan-\d+'
token = "{scan}"
"#;

struct Folders {
    _tmp: tempfile::TempDir,
    store: ProfileStore,
}

impl Folders {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(
            Some(tmp.path().join("machine")),
            Some(tmp.path().join("user")),
        );
        Self { _tmp: tmp, store }
    }

    fn dir(&self, scope: ProfileScope) -> &Path {
        self.store.dir(scope).unwrap()
    }

    fn put(&self, scope: ProfileScope, file: &str, text: &str) {
        std::fs::create_dir_all(self.dir(scope)).unwrap();
        std::fs::write(self.dir(scope).join(file), text).unwrap();
    }
}

fn config(sources: &str) -> Config {
    Config::from_toml_str(sources).expect("valid config")
}

#[test]
fn an_imported_profile_is_found_by_name_with_the_hash_of_its_file() {
    let folders = Folders::new();
    let imported = folders
        .store
        .import(SLIDES.as_bytes(), ProfileScope::User, false)
        .expect("a valid profile");
    assert_eq!(imported.profile.name, "slides");

    let loaded = folders.store.load("slides").unwrap();
    let info = loaded.info();
    assert_eq!(info.name, "slides");
    assert_eq!(info.version, 3);
    assert_eq!(info.sha256, sha256_hex(SLIDES.as_bytes()));
    assert_eq!(loaded.scope, ProfileScope::User);
    assert_eq!(loaded.profile.compress_patterns, ["\\.txt$", "\\.csv$"]);
    assert_eq!(loaded.profile.large_file_warn_mib, Some(500));
    assert_eq!(loaded.profile.mask_patterns[0].token, "{scan}");
    assert_eq!(
        std::fs::read_to_string(folders.dir(ProfileScope::User).join("slides.toml")).unwrap(),
        SLIDES,
        "the file is kept as imported, comments included"
    );
}

#[test]
fn import_rejects_unknown_keys_and_unsupported_patterns_and_writes_nothing() {
    let folders = Folders::new();
    let text = r#"
name = "bad"
profile_version = 1
colour = "blue"
compress_patterns = ['(?<=x)\.txt$']

[[rules]]
kind = "archive"
pattern = '(a)\1'
"#;
    let err = folders
        .store
        .import(text.as_bytes(), ProfileScope::User, false)
        .unwrap_err();
    let ProfileError::Invalid { problems, .. } = &err else {
        panic!("expected Invalid, got {err:?}");
    };
    assert_eq!(problems.len(), 1, "a schema error stops before patterns");
    assert!(problems[0].contains("colour"), "{problems:?}");

    let text = text.replace("colour = \"blue\"\n", "");
    let err = folders
        .store
        .import(text.as_bytes(), ProfileScope::User, false)
        .unwrap_err();
    let ProfileError::Invalid { problems, .. } = &err else {
        panic!("expected Invalid, got {err:?}");
    };
    let all = problems.join("\n");
    assert!(all.contains("compress_patterns[0]"), "{all}");
    assert!(all.contains("lookaround"), "{all}");
    assert!(all.contains("rules[0].pattern"), "{all}");
    assert!(all.contains("backreference"), "{all}");
    assert!(folders.store.load("bad").is_err());
    assert!(!folders.dir(ProfileScope::User).join("bad.toml").exists());
}

#[test]
fn import_requires_a_name_and_a_version_and_a_safe_name() {
    let folders = Folders::new();
    for text in [
        "profile_version = 1\n",
        "name = \"x\"\n",
        "name = \"../escape\"\nprofile_version = 1\n",
        "name = \"\"\nprofile_version = 1\n",
    ] {
        let err = folders
            .store
            .import(text.as_bytes(), ProfileScope::User, false)
            .unwrap_err();
        assert!(
            matches!(err, ProfileError::Invalid { .. }),
            "{text}: {err:?}"
        );
    }
}

#[test]
fn a_group_pattern_without_its_capture_is_rejected() {
    let folders = Folders::new();
    let text = "name = \"g\"\nprofile_version = 1\ngroup_pattern = 'S\\d+'\n";
    let err = folders
        .store
        .import(text.as_bytes(), ProfileScope::User, false)
        .unwrap_err();
    assert!(err.to_string().contains("group_pattern"), "{err}");
}

#[test]
fn import_does_not_replace_an_existing_profile_unless_asked() {
    let folders = Folders::new();
    let store = &folders.store;
    store
        .import(SLIDES.as_bytes(), ProfileScope::User, false)
        .unwrap();
    let newer = SLIDES.replace("profile_version = 3", "profile_version = 4");
    let err = store
        .import(newer.as_bytes(), ProfileScope::User, false)
        .unwrap_err();
    assert!(matches!(err, ProfileError::Exists { .. }), "{err:?}");
    store
        .import(newer.as_bytes(), ProfileScope::User, true)
        .unwrap();
    assert_eq!(store.load("slides").unwrap().info().version, 4);
}

#[test]
fn the_users_own_profile_shadows_a_machine_profile_of_the_same_name() {
    let folders = Folders::new();
    folders.put(ProfileScope::Machine, "slides.toml", SLIDES);
    assert_eq!(
        folders.store.load("slides").unwrap().scope,
        ProfileScope::Machine
    );
    let own = SLIDES.replace("profile_version = 3", "profile_version = 9");
    folders.put(ProfileScope::User, "slides.toml", &own);
    let loaded = folders.store.load("slides").unwrap();
    assert_eq!(loaded.scope, ProfileScope::User);
    assert_eq!(loaded.info().version, 9);

    let names = folders.store.list().unwrap();
    assert_eq!(
        names,
        [
            (ProfileScope::Machine, "slides".to_owned()),
            (ProfileScope::User, "slides".to_owned())
        ]
    );
}

#[test]
fn a_missing_profile_and_a_file_whose_name_differs_are_errors() {
    let folders = Folders::new();
    assert!(matches!(
        folders.store.load("nope"),
        Err(ProfileError::NotFound { .. })
    ));
    folders.put(ProfileScope::Machine, "other.toml", SLIDES);
    let err = folders.store.load("other").unwrap_err();
    assert!(err.to_string().contains("slides"), "{err}");
}

#[test]
fn saving_bumps_the_version_and_recomputes_the_hash() {
    let folders = Folders::new();
    folders.put(ProfileScope::Machine, "slides.toml", SLIDES);
    let machine = folders.store.load("slides").unwrap();

    // Editing a read-only machine profile: save a copy as the user's own.
    let mut edited: Profile = machine.profile.clone();
    edited.compress_patterns.push("\\.log$".into());
    let saved = folders.store.save(&edited, ProfileScope::User).unwrap();
    assert_eq!(saved.info().version, 4);
    let bytes = std::fs::read(folders.dir(ProfileScope::User).join("slides.toml")).unwrap();
    assert_eq!(saved.info().sha256, sha256_hex(&bytes));
    assert_ne!(saved.info().sha256, machine.info().sha256);

    let again = folders.store.load("slides").unwrap();
    assert_eq!(again.profile.compress_patterns.len(), 3);
    assert_eq!(again.info(), saved.info());

    let saved = folders
        .store
        .save(&again.profile, ProfileScope::User)
        .unwrap();
    assert_eq!(saved.info().version, 5);
}

#[test]
fn a_profile_in_use_cannot_be_deleted() {
    let folders = Folders::new();
    folders
        .store
        .import(SLIDES.as_bytes(), ProfileScope::User, false)
        .unwrap();
    let in_use = config(
        "[[source]]\nname = \"alpha\"\ndirectory = \"/a\"\nprofile = \"slides\"\n\
         [[source]]\nname = \"beta\"\ndirectory = \"/b\"\nprofile = \"slides\"\n",
    );
    let err = folders
        .store
        .delete("slides", ProfileScope::User, &in_use)
        .unwrap_err();
    let ProfileError::InUse { sources, .. } = &err else {
        panic!("expected InUse, got {err:?}");
    };
    assert_eq!(sources, &["alpha", "beta"]);
    assert!(folders.store.load("slides").is_ok());

    let unused = config("[[source]]\nname = \"alpha\"\ndirectory = \"/a\"\n");
    folders
        .store
        .delete("slides", ProfileScope::User, &unused)
        .unwrap();
    assert!(matches!(
        folders.store.load("slides"),
        Err(ProfileError::NotFound { .. })
    ));
}

#[test]
fn the_users_copy_of_a_machine_profile_in_use_can_be_deleted() {
    // Sources then fall back to the machine profile of the same name.
    let folders = Folders::new();
    folders.put(ProfileScope::Machine, "slides.toml", SLIDES);
    folders.put(ProfileScope::User, "slides.toml", SLIDES);
    let in_use = config("[[source]]\nname = \"alpha\"\ndirectory = \"/a\"\nprofile = \"slides\"\n");
    folders
        .store
        .delete("slides", ProfileScope::User, &in_use)
        .unwrap();
    assert_eq!(
        folders.store.load("slides").unwrap().scope,
        ProfileScope::Machine
    );
    assert!(matches!(
        folders
            .store
            .delete("slides", ProfileScope::Machine, &in_use),
        Err(ProfileError::InUse { .. })
    ));
}

#[test]
fn a_duplicate_is_a_new_user_profile_at_version_one() {
    let folders = Folders::new();
    folders.put(ProfileScope::Machine, "slides.toml", SLIDES);
    let machine = folders.store.load("slides").unwrap().profile;

    let copy = folders.store.duplicate(&machine, "my-slides").unwrap();
    assert_eq!(copy.scope, ProfileScope::User);
    let loaded = folders.store.load("my-slides").unwrap();
    assert_eq!(loaded.scope, ProfileScope::User);
    assert_eq!(loaded.profile.name, "my-slides");
    assert_eq!(loaded.profile.profile_version, 1);
    assert_eq!(loaded.profile.rules, machine.rules);

    // Never over a profile the user already has.
    assert!(matches!(
        folders.store.duplicate(&machine, "my-slides"),
        Err(ProfileError::Exists { .. })
    ));
}

#[test]
fn export_writes_the_file_unchanged_and_import_file_reads_it_back() {
    let folders = Folders::new();
    folders.put(ProfileScope::Machine, "slides.toml", SLIDES);
    let out = folders._tmp.path().join("shared.toml");
    folders
        .store
        .export(ProfileScope::Machine, "slides", &out)
        .unwrap();
    assert_eq!(std::fs::read_to_string(&out).unwrap(), SLIDES);
    assert!(matches!(
        folders.store.export(ProfileScope::User, "slides", &out),
        Err(ProfileError::NotFound { .. })
    ));

    let imported = folders
        .store
        .import_file(&out, ProfileScope::User, false)
        .unwrap();
    assert_eq!(imported.profile.name, "slides");
    assert_eq!(
        folders.store.load("slides").unwrap().scope,
        ProfileScope::User
    );
    assert!(matches!(
        folders.store.import_file(
            &folders._tmp.path().join("absent.toml"),
            ProfileScope::User,
            false
        ),
        Err(ProfileError::Io { .. })
    ));
}

#[test]
fn a_read_only_machine_folder_refuses_every_write() {
    let folders = Folders::new();
    folders.put(ProfileScope::Machine, "slides.toml", SLIDES);
    let store = folders.store.clone().with_machine_writable(false);
    let unused = config("[[source]]\nname = \"alpha\"\ndirectory = \"/a\"\n");
    let profile = store.load("slides").unwrap().profile;
    assert!(matches!(
        store.delete("slides", ProfileScope::Machine, &unused),
        Err(ProfileError::ReadOnly { .. })
    ));
    assert!(matches!(
        store.save(&profile, ProfileScope::Machine),
        Err(ProfileError::ReadOnly { .. })
    ));
    assert!(matches!(
        store.import(SLIDES.as_bytes(), ProfileScope::Machine, true),
        Err(ProfileError::ReadOnly { .. })
    ));
    assert_eq!(store.load("slides").unwrap().profile.profile_version, 3);
    // The user's own folder stays writable.
    store.save(&profile, ProfileScope::User).unwrap();
}

fn plan_paths(config: &Config, profile: &Profile, paths: &[&str]) -> Vec<(String, Vec<String>)> {
    let source = profile.apply_to(&config.source[0]);
    let packager = Packager::compile(config, &source).expect("valid rules");
    let files: Vec<PlanFile> = paths
        .iter()
        .map(|p| PlanFile {
            path: (*p).into(),
            size: 1,
        })
        .collect();
    let plan = packager.plan(
        &files,
        &NameContext {
            source: "alpha".into(),
            date: date!(2026 - 12 - 11),
        },
    );
    let mut out: Vec<(String, Vec<String>)> = plan
        .archives
        .iter()
        .map(|a| {
            (
                a.path.clone(),
                a.members
                    .iter()
                    .map(|m| files[m.index].path.clone())
                    .collect(),
            )
        })
        .collect();
    out.push((
        "as-is".into(),
        plan.as_is.iter().map(|&i| files[i].path.clone()).collect(),
    ));
    out
}

#[test]
fn profile_rules_come_first_and_the_sources_own_follow() {
    // Without a group pattern, so Archives keep the `{rule}-{dir}.zip` name.
    let without_groups = SLIDES.replace("group_pattern = '(?<group>S\\d+)/'\n", "");
    let profile: Profile = toml::from_str(&without_groups).unwrap();
    assert!(profile.group_pattern.is_none());
    // The Source's own Archive rule also matches the .tif file, but the
    // profile's rule ranks first; its Keep rule adds to the profile's.
    let config = config(
        r#"
[[source]]
name = "alpha"
directory = "/a"
profile = "slides"
[[source.rules]]
kind = "archive"
name = "own"
pattern = 'S1/'
[[source.rules]]
kind = "keep"
pattern = '\.txt$'
"#,
    );
    let plan = plan_paths(
        &config,
        &profile,
        &["S1/a.tif", "S1/b.dat", "S1/c.idx", "S1/d.txt"],
    );
    assert_eq!(
        plan,
        [
            ("images-alpha.zip".to_owned(), vec!["S1/a.tif".to_owned()]),
            ("own-alpha.zip".to_owned(), vec!["S1/b.dat".to_owned()]),
            (
                "as-is".to_owned(),
                vec!["S1/c.idx".to_owned(), "S1/d.txt".to_owned()]
            ),
        ]
    );
}

#[test]
fn source_scalars_override_the_profiles() {
    let profile: Profile = toml::from_str(SLIDES).unwrap();
    let config = config(
        r#"
[[source]]
name = "alpha"
directory = "/a"
profile = "slides"
group_pattern = '(?<group>T\d+)/'
"#,
    );
    let merged = profile.apply_to(&config.source[0]);
    assert_eq!(merged.group_pattern.as_deref(), Some("(?<group>T\\d+)/"));
    assert_eq!(merged.rules.len(), 2);

    let plain = Config::from_toml_str("[[source]]\nname = \"b\"\ndirectory = \"/b\"\n").unwrap();
    let merged = profile.apply_to(&plain.source[0]);
    assert_eq!(merged.group_pattern.as_deref(), Some("(?<group>S\\d+)/"));
}

#[test]
fn compress_patterns_match_case_insensitively_anywhere_in_the_path() {
    let patterns = CompressPatterns::compile(&["\\.txt$".into(), "^logs/".into()]).unwrap();
    assert!(patterns.matches("a/B.TXT"));
    assert!(patterns.matches("logs/x.bin"));
    assert!(!patterns.matches("a/logs/x.bin"));
    assert!(!patterns.matches("a/b.jpg"));
    assert!(CompressPatterns::default().is_empty());
}
