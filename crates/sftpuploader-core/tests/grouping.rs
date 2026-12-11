//! Group and run patterns (docs/spec/packaging.md, "Grouping and run
//! units"), seen from outside: which Archive each packed file lands in, the
//! Archive's name, its entry names and its identity.

use sftpuploader_core::archive::{NameContext, Plan, PlanFile};
use sftpuploader_core::config::Config;
use sftpuploader_core::packaging::Packager;
use time::macros::date;

fn packager(source: &str) -> Packager {
    let toml = format!("[[source]]\nname = \"alpha\"\ndirectory = \"/data\"\n{source}");
    let config = Config::from_toml_str(&toml).expect("valid config");
    Packager::compile(&config, &config.source[0]).expect("valid rules")
}

fn files(paths: &[&str]) -> Vec<PlanFile> {
    paths
        .iter()
        .map(|p| PlanFile {
            path: (*p).to_owned(),
            size: 1,
        })
        .collect()
}

fn plan(source: &str, paths: &[&str]) -> (Plan, Vec<PlanFile>) {
    let files = files(paths);
    let names = NameContext {
        source: "alpha".into(),
        date: date!(2026 - 12 - 11),
    };
    (packager(source).plan(&files, &names), files)
}

/// One Archive as seen from outside.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    path: String,
    rule: Option<String>,
    run_unit: Option<String>,
    group: Option<String>,
    /// `(entry name, member path)` in entry order.
    entries: Vec<(String, String)>,
    collision: bool,
}

fn seen(plan: &Plan, files: &[PlanFile]) -> Vec<Seen> {
    plan.archives
        .iter()
        .map(|a| Seen {
            path: a.path.clone(),
            rule: a.rule.clone(),
            run_unit: a.run_unit.clone(),
            group: a.group.clone(),
            entries: a
                .members
                .iter()
                .map(|m| (m.entry_name.clone(), files[m.index].path.clone()))
                .collect(),
            collision: a.collision.is_some(),
        })
        .collect()
}

fn archive(path: &str, run_unit: Option<&str>, group: Option<&str>, members: &[&str]) -> Seen {
    Seen {
        path: path.into(),
        rule: None,
        run_unit: run_unit.map(Into::into),
        group: group.map(Into::into),
        entries: members
            .iter()
            .map(|m| (m.to_string(), m.to_string()))
            .collect(),
        collision: false,
    }
}

const GROUPED: &str = r#"
packaging_policy = "archive"
group_pattern = '(?<group>S\d+)'
"#;

#[test]
fn files_with_one_group_value_are_packed_per_group_and_the_rest_run_level() {
    let (plan, files) = plan(
        GROUPED,
        &[
            "slides/S1_a.tif",
            "slides/S1_b.tif",
            "slides/S2_a.tif",
            "notes.txt",
        ],
    );
    assert_eq!(
        seen(&plan, &files),
        [
            archive(
                "S1.zip",
                None,
                Some("S1"),
                &["slides/S1_a.tif", "slides/S1_b.tif"]
            ),
            archive("S2.zip", None, Some("S2"), &["slides/S2_a.tif"]),
            archive("_run.zip", None, None, &["notes.txt"]),
        ]
    );
}

#[test]
fn several_distinct_group_values_make_a_file_run_level_but_a_repeated_one_does_not() {
    let (plan, files) = plan(GROUPED, &["S1/S1_a.tif", "S1/S2_mix.tif"]);
    assert_eq!(
        seen(&plan, &files),
        [
            archive("S1.zip", None, Some("S1"), &["S1/S1_a.tif"]),
            archive("_run.zip", None, None, &["S1/S2_mix.tif"]),
        ]
    );
}

#[test]
fn a_group_is_the_whole_captured_string_so_a_rerun_is_its_own_group() {
    let source = r#"
packaging_policy = "archive"
group_pattern = '(?<group>S\d+(_rerun)?)'
"#;
    let (plan, files) = plan(source, &["S1/a.tif", "S1_rerun/a.tif"]);
    let paths: Vec<_> = seen(&plan, &files).into_iter().map(|s| s.path).collect();
    assert_eq!(paths, ["S1.zip", "S1_rerun.zip"]);
}

const RUNS: &str = r#"
packaging_policy = "archive"
group_pattern = '(?<group>S\d+)'
run_pattern = '^(?<run>run_\d+)/'
"#;

#[test]
fn run_units_split_the_archives_and_files_without_one_go_to_a_source_level_archive() {
    let (plan, files) = plan(
        RUNS,
        &[
            "run_1/S1.tif",
            "run_1/S2.tif",
            "run_1/log.txt",
            "run_2/S1.tif",
            "loose.txt",
            "other/S1.tif",
        ],
    );
    assert_eq!(
        seen(&plan, &files),
        [
            archive("S1.zip", None, Some("S1"), &["other/S1.tif"]),
            archive("_run.zip", None, None, &["loose.txt"]),
            archive("run_1/S1.zip", Some("run_1"), Some("S1"), &["run_1/S1.tif"]),
            archive("run_1/S2.zip", Some("run_1"), Some("S2"), &["run_1/S2.tif"]),
            archive("run_1/_run.zip", Some("run_1"), None, &["run_1/log.txt"]),
            archive("run_2/S1.zip", Some("run_2"), Some("S1"), &["run_2/S1.tif"]),
        ]
    );
}

#[test]
fn a_run_pattern_alone_packs_one_run_level_archive_per_run_unit() {
    let source = r#"
packaging_policy = "archive"
run_pattern = '^(?<run>run_\d+)/'
"#;
    let (plan, files) = plan(source, &["run_1/a.tif", "run_2/b.tif"]);
    assert_eq!(
        seen(&plan, &files),
        [
            archive("run_1/_run.zip", Some("run_1"), None, &["run_1/a.tif"]),
            archive("run_2/_run.zip", Some("run_2"), None, &["run_2/b.tif"]),
        ]
    );
}

#[test]
fn placeholder_values_are_percent_encoded_in_archive_names_only() {
    let source = r#"
packaging_policy = "archive"
group_pattern = '(?<group>S \d+)'
run_pattern = '^(?<run>[^/]+)/'
"#;
    let (plan, files) = plan(source, &["run #1/S 1.tif"]);
    assert_eq!(
        seen(&plan, &files),
        [archive(
            "run%20%231/S%201.zip",
            Some("run #1"),
            Some("S 1"),
            &["run #1/S 1.tif"]
        )]
    );
}

#[test]
fn archive_identity_includes_the_archive_rule() {
    let source = r#"
group_pattern = '(?<group>S\d+)'

[[source.rules]]
kind = "archive"
name = "images"
pattern = '\.tif$'
"#;
    let (plan, files) = plan(source, &["S1.tif", "S2.tif", "S1.txt"]);
    let seen = seen(&plan, &files);
    assert_eq!(
        seen.iter()
            .map(|s| (s.path.as_str(), s.rule.as_deref(), s.group.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("S1.zip", Some("images"), Some("S1")),
            ("S2.zip", Some("images"), Some("S2"))
        ]
    );
    assert_eq!(
        plan.as_is,
        [2],
        "the upload policy keeps the unmatched file as-is"
    );
}

#[test]
fn two_archives_with_the_same_name_collide() {
    // Two Archive rules over one group share the default name `{group}.zip`.
    let source = r#"
packaging_policy = "archive"
group_pattern = '(?<group>S\d+)'

[[source.rules]]
kind = "archive"
name = "images"
pattern = '\.tif$'
"#;
    let (plan, files) = plan(source, &["S1.tif", "S1.txt"]);
    let seen = seen(&plan, &files);
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|s| s.path == "S1.zip" && s.collision));
}

#[test]
fn without_group_or_run_patterns_the_names_stay_as_before() {
    let source = r#"
packaging_policy = "archive"

[[source.rules]]
kind = "archive"
name = "images"
pattern = '\.tif$'
"#;
    let (plan, files) = plan(source, &["S1/a.tif", "S1/b.txt"]);
    let seen = seen(&plan, &files);
    assert_eq!(
        seen.iter()
            .map(|s| (s.path.as_str(), s.run_unit.as_deref(), s.group.as_deref()))
            .collect::<Vec<_>>(),
        [("_run.zip", None, None), ("images-alpha.zip", None, None)]
    );
}

#[test]
fn a_group_or_run_pattern_without_its_named_capture_is_a_configuration_error() {
    let toml = r#"
[[source]]
name = "alpha"
directory = "/data"
group_pattern = '(?<grp>S\d+)'
run_pattern = 'run_\d+'
"#;
    let config = Config::from_toml_str(toml).unwrap();
    let error = Packager::compile(&config, &config.source[0])
        .unwrap_err()
        .to_string();
    assert!(error.contains("source[alpha].group_pattern"), "{error}");
    assert!(error.contains("source[alpha].run_pattern"), "{error}");
}

#[test]
fn legacy_rules_ignore_group_and_run_patterns() {
    let toml = r#"
[[archive.rules]]
name = "tiles"
pattern = '\.jpg$'

[[source]]
name = "alpha"
directory = "/data"
group_pattern = '(?<group>S\d+)'
"#;
    let config = Config::from_toml_str(toml).unwrap();
    let packager = Packager::compile(&config, &config.source[0]).unwrap();
    let files = files(&["S1/a.jpg"]);
    let names = NameContext {
        source: "alpha".into(),
        date: date!(2026 - 12 - 11),
    };
    let plan = packager.plan(&files, &names);
    let seen = seen(&plan, &files);
    assert_eq!(seen[0].path, "S1/tiles-S1.zip");
    assert_eq!(
        seen[0].entries,
        [("a.jpg".to_owned(), "S1/a.jpg".to_owned())]
    );
    assert_eq!(
        (seen[0].run_unit.as_deref(), seen[0].group.as_deref()),
        (None, None)
    );
}
