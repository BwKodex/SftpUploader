//! The legacy Archive planner (`archive.rules`), seen from outside: which
//! files are packed into which Archive, under which names.

use sftpuploader_core::archive::{LegacyRules, NameContext, Plan, PlanFile};
use sftpuploader_core::config::Config;
use time::macros::date;

fn rules(toml: &str) -> LegacyRules {
    let config = Config::from_toml_str(toml).expect("valid config");
    LegacyRules::compile(&config.archive.rules).expect("valid rules")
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

/// `(archive path, entryBase, [(member path, entry name)])` per Archive,
/// and the paths uploaded as-is.
type Summary = (
    Vec<(String, Option<String>, Vec<(String, String)>)>,
    Vec<String>,
);

fn summary(plan: &Plan, files: &[PlanFile]) -> Summary {
    let archives = plan
        .archives
        .iter()
        .map(|a| {
            (
                a.path.clone(),
                a.entry_base.clone(),
                a.members
                    .iter()
                    .map(|m| (files[m.index].path.clone(), m.entry_name.clone()))
                    .collect(),
            )
        })
        .collect();
    let as_is = plan.as_is.iter().map(|&i| files[i].path.clone()).collect();
    (archives, as_is)
}

fn s(v: &str) -> String {
    v.to_owned()
}

const PER_DIRECTORY: &str = r#"
[[archive.rules]]
name = "tiles"
pattern = '\.jpg$'
grouping = "per_directory"
"#;

#[test]
fn per_directory_rules_pack_each_directory_into_its_own_archive_with_relative_entry_names() {
    let files = files(&[
        "slide1/b.jpg",
        "slide1/a.JPG",
        "slide1/notes.txt",
        "slide2/deep/c.jpg",
        "top.jpg",
    ]);
    let plan = rules(PER_DIRECTORY).plan(&files, &context());
    let (archives, as_is) = summary(&plan, &files);
    assert_eq!(
        archives,
        [
            (
                s("slide1/tiles-slide1.zip"),
                Some(s("slide1")),
                vec![
                    (s("slide1/a.JPG"), s("a.JPG")),
                    (s("slide1/b.jpg"), s("b.jpg"))
                ]
            ),
            (
                s("slide2/deep/tiles-deep.zip"),
                Some(s("slide2/deep")),
                vec![(s("slide2/deep/c.jpg"), s("c.jpg"))]
            ),
            (
                s("tiles-alpha.zip"),
                Some(s("")),
                vec![(s("top.jpg"), s("top.jpg"))]
            ),
        ]
    );
    assert_eq!(as_is, ["slide1/notes.txt"]);
}

#[test]
fn a_per_rule_archive_holds_every_match_under_its_full_path() {
    let files = files(&["b/x.log", "a/y.log", "keep.txt"]);
    let plan = rules(
        r#"
[[archive.rules]]
name = "logs"
pattern = 'LOG$'
grouping = "per_rule"
archive_name = "{rule}/{date}.zip"
"#,
    )
    .plan(&files, &context());
    let (archives, as_is) = summary(&plan, &files);
    assert_eq!(
        archives,
        [(
            s("logs/2026-12-11.zip"),
            None,
            vec![(s("a/y.log"), s("a/y.log")), (s("b/x.log"), s("b/x.log"))]
        )]
    );
    assert_eq!(as_is, ["keep.txt"]);
    assert_eq!(plan.archives[0].rule.as_deref(), Some("logs"));
}

#[test]
fn the_first_matching_rule_wins() {
    let files = files(&["d/a.jpg", "d/b.png"]);
    let plan = rules(
        r#"
[[archive.rules]]
name = "jpg"
pattern = 'jpg'
grouping = "per_directory"

[[archive.rules]]
name = "images"
pattern = '\.(jpg|png)$'
grouping = "per_directory"
"#,
    )
    .plan(&files, &context());
    let (archives, _) = summary(&plan, &files);
    let names: Vec<(&str, usize)> = archives
        .iter()
        .map(|(path, _, members)| (path.as_str(), members.len()))
        .collect();
    assert_eq!(names, [("d/images-d.zip", 1), ("d/jpg-d.zip", 1)]);
}

#[test]
fn groups_below_min_files_stay_individual_files() {
    let files = files(&["one/a.jpg", "two/a.jpg", "two/b.jpg"]);
    let plan = rules(&format!("{PER_DIRECTORY}min_files = 2\n")).plan(&files, &context());
    let (archives, as_is) = summary(&plan, &files);
    assert_eq!(archives.len(), 1);
    assert_eq!(archives[0].0, "two/tiles-two.zip");
    assert_eq!(as_is, ["one/a.jpg"]);
}

#[test]
fn placeholder_values_are_percent_encoded() {
    let files = files(&["my dir/ä.jpg"]);
    let plan = rules(PER_DIRECTORY).plan(&files, &context());
    assert_eq!(plan.archives[0].path, "my dir/tiles-my%20dir.zip");
}

#[test]
fn an_archive_named_like_another_object_is_marked_as_a_collision() {
    let files = files(&["d/a.jpg", "d/tiles-d.zip"]);
    let plan = rules(PER_DIRECTORY).plan(&files, &context());
    assert_eq!(plan.archives.len(), 1);
    assert!(plan.archives[0].collision.is_some());
    let (_, as_is) = summary(&plan, &files);
    assert_eq!(as_is, ["d/tiles-d.zip"], "the plain file still uploads");
}

#[test]
fn an_invalid_pattern_is_a_configuration_error_naming_the_rule() {
    let config = Config::from_toml_str(
        r#"
[[archive.rules]]
name = "broken"
pattern = '(unclosed'
grouping = "per_rule"
"#,
    )
    .unwrap();
    let err = LegacyRules::compile(&config.archive.rules).unwrap_err();
    assert!(err.to_string().contains("broken"), "{err}");
}
