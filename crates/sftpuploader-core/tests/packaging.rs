//! The packaging model (docs/spec/packaging.md), seen from outside: which
//! files of a Source are ignored, uploaded as-is or packed into which
//! Archive, given its Packaging Policy and rules.

use sftpuploader_core::archive::{LegacyRules, NameContext, Plan, PlanFile};
use sftpuploader_core::config::Config;
use sftpuploader_core::packaging::Packager;
use time::macros::date;

/// A config with one Source `alpha` whose extra settings are `source`.
fn packager(source: &str) -> Packager {
    packager_with("", source)
}

fn packager_with(global: &str, source: &str) -> Packager {
    let toml = format!("{global}\n[[source]]\nname = \"alpha\"\ndirectory = \"/data\"\n{source}");
    let config = Config::from_toml_str(&toml).expect("valid config");
    Packager::compile(&config, &config.source[0]).expect("valid rules")
}

fn files(paths: &[&str]) -> Vec<PlanFile> {
    paths
        .iter()
        .map(|p| PlanFile {
            path: (*p).to_owned(),
            size: p.len() as u64,
        })
        .collect()
}

fn context() -> NameContext {
    NameContext {
        source: "alpha".into(),
        date: date!(2026 - 12 - 11),
    }
}

/// What happened to the files, by path.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    ignored: Vec<String>,
    as_is: Vec<String>,
    /// `(archive path, rule, member paths)`.
    archives: Vec<(String, Option<String>, Vec<String>)>,
    default_routed: Vec<String>,
}

fn outcome(plan: &Plan, files: &[PlanFile]) -> Outcome {
    let paths = |indices: &[usize]| -> Vec<String> {
        let mut paths: Vec<String> = indices.iter().map(|&i| files[i].path.clone()).collect();
        paths.sort();
        paths
    };
    Outcome {
        ignored: paths(&plan.ignored),
        as_is: paths(&plan.as_is),
        archives: plan
            .archives
            .iter()
            .map(|a| {
                (
                    a.path.clone(),
                    a.rule.clone(),
                    a.members
                        .iter()
                        .map(|m| files[m.index].path.clone())
                        .collect(),
                )
            })
            .collect(),
        default_routed: paths(&plan.default_routed),
    }
}

fn s(v: &str) -> String {
    v.to_owned()
}

fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|i| s(i)).collect()
}

const PRECEDENCE_RULES: &str = r#"
[[source.rules]]
kind = "archive"
name = "images"
pattern = '\.tif$'

[[source.rules]]
kind = "keep"
pattern = '^keep/'

[[source.rules]]
kind = "ignore"
pattern = 'tmp'
"#;

#[test]
fn ignore_beats_keep_beats_archive_beats_the_upload_policy() {
    let files = files(&[
        "keep/tmp.tif",
        "keep/a.tif",
        "scan/b.TIF",
        "scan/notes.txt",
        "scan/tmp/c.tif",
    ]);
    let plan = packager(PRECEDENCE_RULES).plan(&files, &context());
    assert_eq!(
        outcome(&plan, &files),
        Outcome {
            ignored: v(&["keep/tmp.tif", "scan/tmp/c.tif"]),
            as_is: v(&["keep/a.tif", "scan/notes.txt"]),
            archives: vec![(s("images-alpha.zip"), Some(s("images")), v(&["scan/b.TIF"]))],
            default_routed: v(&["scan/notes.txt"]),
        }
    );
}

#[test]
fn under_the_archive_policy_every_file_not_ignored_or_kept_is_packed() {
    let files = files(&[
        "keep/a.tif",
        "scan/b.tif",
        "scan/notes.txt",
        "scan/tmp/c.tif",
        "readme.md",
    ]);
    let rules = format!("packaging_policy = \"archive\"\n{PRECEDENCE_RULES}");
    let plan = packager(&rules).plan(&files, &context());
    assert_eq!(
        outcome(&plan, &files),
        Outcome {
            ignored: v(&["scan/tmp/c.tif"]),
            as_is: v(&["keep/a.tif"]),
            archives: vec![
                (s("_run.zip"), None, v(&["readme.md", "scan/notes.txt"])),
                (s("images-alpha.zip"), Some(s("images")), v(&["scan/b.tif"])),
            ],
            default_routed: v(&["readme.md", "scan/notes.txt"]),
        }
    );
}

const COMPANION_RULES: &str = r#"
packaging_policy = "archive"

[[source.rules]]
kind = "keep"
pattern = '^kept/.*\.tif$'

[[source.rules]]
kind = "keep"
pattern = '(^|/)index\.xml$'
companion = "{dir}/IMG_*.tif"
"#;

#[test]
fn a_companion_is_kept_only_when_its_data_file_was_found_and_is_itself_kept() {
    let files = files(&[
        "kept/s1/IMG_1.tif",
        "kept/s1/index.xml",
        "other/s2/IMG_2.tif",
        "other/s2/index.xml",
        "kept/s3/index.xml",
        "kept/s4/img_4.TIF",
        "kept/s4/INDEX.XML",
    ]);
    let plan = packager(COMPANION_RULES).plan(&files, &context());
    let outcome = outcome(&plan, &files);
    assert_eq!(
        outcome.as_is,
        v(&[
            "kept/s1/IMG_1.tif",
            "kept/s1/index.xml",
            "kept/s4/INDEX.XML",
            "kept/s4/img_4.TIF",
        ])
    );
    assert_eq!(
        outcome.archives,
        vec![(
            s("_run.zip"),
            None,
            v(&[
                "kept/s3/index.xml",
                "other/s2/IMG_2.tif",
                "other/s2/index.xml"
            ])
        )]
    );
}

#[test]
fn a_companion_template_can_use_named_captures_of_its_pattern() {
    let files = files(&["a/run1.idx", "a/run1.dat", "a/run2.idx", "a/run3.dat"]);
    let plan = packager(
        r#"
packaging_policy = "archive"

[[source.rules]]
kind = "keep"
pattern = '\.dat$'

[[source.rules]]
kind = "keep"
pattern = '^(?<base>.*)\.idx$'
companion = "{base}.dat"
"#,
    )
    .plan(&files, &context());
    assert_eq!(
        outcome(&plan, &files).as_is,
        v(&["a/run1.dat", "a/run1.idx", "a/run3.dat"])
    );
}

#[test]
fn a_companion_whose_data_file_is_missing_falls_through_to_an_archive_rule() {
    let files = files(&["s/index.xml", "s/notes.txt"]);
    let rules = format!(
        "{COMPANION_RULES}\n[[source.rules]]\nkind = \"archive\"\nname = \"meta\"\npattern = 'xml$'\n"
    );
    let plan = packager(&rules).plan(&files, &context());
    let outcome = outcome(&plan, &files);
    assert_eq!(outcome.as_is, Vec::<String>::new());
    assert_eq!(
        outcome.archives,
        vec![
            (s("_run.zip"), None, v(&["s/notes.txt"])),
            (s("meta-alpha.zip"), Some(s("meta")), v(&["s/index.xml"])),
        ]
    );
}

#[test]
fn a_companion_template_with_an_unknown_placeholder_is_a_configuration_error() {
    let config = Config::from_toml_str(
        r#"
[[source]]
name = "alpha"
directory = "/data"

[[source.rules]]
kind = "keep"
pattern = '\.idx$'
companion = "{base}.dat"
"#,
    )
    .unwrap();
    let err = Packager::compile(&config, &config.source[0]).unwrap_err();
    let err = err.to_string();
    assert!(err.contains("source[alpha].rules[0].companion"), "{err}");
    assert!(err.contains("{base}"), "{err}");
}

#[test]
fn the_ignore_lists_and_built_in_junk_patterns_are_ignore_rules_too() {
    let files = files(&[
        ".DS_Store",
        "d/Thumbs.db",
        "d/global.txt",
        "d/source.txt",
        "d/a.bak",
        "d/b.old",
        "d/keep.txt",
    ]);
    let plan = packager_with(
        r#"
[ignore]
files = ["d/global.txt"]
patterns = ['\.bak$']
"#,
        r#"
ignore.files = ["d/source.txt"]
ignore.patterns = ['\.OLD$']

[[source.rules]]
kind = "keep"
pattern = '.'
"#,
    )
    .plan(&files, &context());
    let outcome = outcome(&plan, &files);
    assert_eq!(outcome.as_is, v(&["d/keep.txt"]));
    assert_eq!(
        outcome.ignored,
        v(&[
            ".DS_Store",
            "d/Thumbs.db",
            "d/a.bak",
            "d/b.old",
            "d/global.txt",
            "d/source.txt"
        ])
    );
}

#[test]
fn built_in_junk_patterns_can_be_switched_off() {
    let files = files(&[".DS_Store"]);
    let plan = packager_with("[ignore]\nuse_defaults = false\n", "").plan(&files, &context());
    assert_eq!(outcome(&plan, &files).as_is, v(&[".DS_Store"]));
}

#[test]
fn unsupported_pattern_constructs_are_reported_for_every_rule() {
    let config = Config::from_toml_str(
        r#"
[[source]]
name = "alpha"
directory = "/data"

[[source.rules]]
kind = "ignore"
pattern = '^(?!keep)'

[[source.rules]]
kind = "archive"
name = "pairs"
pattern = '(a)\1'
"#,
    )
    .unwrap();
    let err = Packager::compile(&config, &config.source[0])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("source[alpha].rules[0].pattern: lookaround"),
        "{err}"
    );
    assert!(
        err.contains("source[alpha].rules[1].pattern: backreferences"),
        "{err}"
    );
}

const LEGACY: &str = r#"
[[archive.rules]]
name = "tiles"
pattern = '\.jpg$'
grouping = "per_directory"
"#;

#[test]
fn legacy_archive_rules_plan_exactly_as_before_when_the_source_has_no_rules() {
    let files = files(&["s1/b.jpg", "s1/a.JPG", "s1/notes.txt", "top.jpg"]);
    let legacy = {
        let config = Config::from_toml_str(LEGACY).unwrap();
        LegacyRules::compile(&config.archive.rules)
            .unwrap()
            .plan(&files, &context())
    };
    let plan = packager_with(&format!("[ignore]\nuse_defaults = false\n{LEGACY}"), "")
        .plan(&files, &context());
    assert_eq!(plan.archives, legacy.archives);
    assert_eq!(plan.as_is, legacy.as_is);
    assert_eq!(plan.archives[0].entry_base.as_deref(), Some("s1"));
    assert_eq!(outcome(&plan, &files).default_routed, v(&["s1/notes.txt"]));
}

#[test]
fn legacy_archive_rules_rank_with_archive_rules_below_ignore_and_keep() {
    let files = files(&["s1/a.jpg", "s1/b.jpg", "s1/c.jpg", "s1/d.tif", "s1/e.txt"]);
    let plan = packager_with(
        LEGACY,
        r#"
packaging_policy = "archive"

[[source.rules]]
kind = "ignore"
pattern = 'a\.jpg$'

[[source.rules]]
kind = "keep"
pattern = 'b\.jpg$'

[[source.rules]]
kind = "archive"
name = "first"
pattern = 'c\.jpg$|\.tif$'
"#,
    )
    .plan(&files, &context());
    assert_eq!(
        outcome(&plan, &files),
        Outcome {
            ignored: v(&["s1/a.jpg"]),
            as_is: v(&["s1/b.jpg"]),
            archives: vec![
                (s("_run.zip"), None, v(&["s1/e.txt"])),
                (
                    s("first-alpha.zip"),
                    Some(s("first")),
                    v(&["s1/c.jpg", "s1/d.tif"])
                ),
            ],
            default_routed: v(&["s1/e.txt"]),
        }
    );
}

#[test]
fn an_archive_named_like_a_kept_file_is_a_name_collision() {
    let files = files(&["images-alpha.zip", "x.tif"]);
    let plan = packager(
        r#"
[[source.rules]]
kind = "archive"
name = "images"
pattern = '\.tif$'
"#,
    )
    .plan(&files, &context());
    assert!(plan.archives[0].collision.is_some());
    assert_eq!(outcome(&plan, &files).as_is, v(&["images-alpha.zip"]));
}

#[test]
fn under_the_upload_policy_with_no_rules_every_file_is_uploaded_as_is() {
    let files = files(&["a.txt", "b/c.dat"]);
    let plan = packager("").plan(&files, &context());
    assert_eq!(
        outcome(&plan, &files),
        Outcome {
            ignored: vec![],
            as_is: v(&["a.txt", "b/c.dat"]),
            archives: vec![],
            default_routed: v(&["a.txt", "b/c.dat"]),
        }
    );
}
