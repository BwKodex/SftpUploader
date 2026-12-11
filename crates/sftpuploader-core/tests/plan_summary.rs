//! The Plan Summary (docs/spec/packaging.md, "Dry Run and Plan Summary"):
//! aggregate, masked, deterministic; the per-file Report keeps real paths.

use serde_json::{Value, json};
use sftpuploader_core::archive::{NameContext, PlanFile};
use sftpuploader_core::config::Config;
use sftpuploader_core::mask::Masker;
use sftpuploader_core::packaging::Packager;
use sftpuploader_core::plan_summary::{PlanSummary, PlannedRoute, SourcePlan, file_report};
use sftpuploader_core::profile::MaskPattern;
use time::macros::{date, datetime};

const MIB: u64 = 1024 * 1024;

/// Real-looking identifiers that must never reach the summary.
const SECRETS: &[&str] = &["CASEALPHA", "CASEBRAVO", "RUNX", "RUNY", "SMITH", "4711"];

const SOURCE: &str = r#"
[[source]]
name = "alpha"
directory = "/data/alpha"
packaging_policy = "archive"
run_pattern = '^(?<run>RUN[A-Z]+)/'
group_pattern = '/(?<group>CASE[A-Z]+)/'

[[source.rules]]
kind = "ignore"
pattern = '\.tmp$'

[[source.rules]]
kind = "keep"
pattern = '\.pdf$'

[[source.rules]]
kind = "archive"
name = "images"
pattern = '\.tif$'
"#;

fn files() -> Vec<PlanFile> {
    let file = |path: &str, size: u64| PlanFile {
        path: path.into(),
        size,
    };
    vec![
        file("RUNX/CASEALPHA/slide_4711.tif", 150 * MIB),
        file("RUNX/CASEALPHA/slide_4712.tif", 10),
        file("RUNX/CASEBRAVO/slide_1.tif", 20),
        file("RUNY/CASEBRAVO/notes_SMITH.txt", 5),
        file("RUNX/run-info.xml", 7),
        file("RUNY/CASEALPHA/report.pdf", 30),
        file("RUNY/scratch.tmp", 1),
        file("loose/readme.txt", 3),
    ]
}

fn summary_of(
    config: &str,
    files: &[PlanFile],
    masks: &[MaskPattern],
    warn_mib: u64,
) -> PlanSummary {
    let config = Config::from_toml_str(config).unwrap();
    let source = &config.source[0];
    let packager = Packager::compile(&config, source).unwrap();
    let names = NameContext {
        source: source.name.clone(),
        date: date!(2026 - 12 - 11),
    };
    let plan = packager.plan(files, &names);
    let masker = Masker::for_source(source, masks).unwrap();
    let mut summary = PlanSummary::new(datetime!(2026-12-11 10:00:00 UTC));
    summary.add_source(&SourcePlan {
        source: &source.name,
        policy: source.packaging_policy,
        profile: None,
        files,
        plan: &plan,
        masker: &masker,
        large_file_warn_mib: warn_mib,
    });
    summary
}

fn json_of(summary: &PlanSummary) -> Value {
    serde_json::from_str(&summary.to_json()).unwrap()
}

#[test]
fn no_real_value_appears_in_the_summary() {
    let masks = [MaskPattern {
        pattern: "smith".into(),
        token: "<name>".into(),
    }];
    let text = summary_of(SOURCE, &files(), &masks, 100).to_json();
    for secret in SECRETS {
        assert!(
            !text.to_ascii_uppercase().contains(secret),
            "{secret} leaked:\n{text}"
        );
    }
    assert!(!text.contains("/data/alpha"), "{text}");
}

#[test]
fn counts_and_sizes_per_rule_and_archive_set() {
    let summary = json_of(&summary_of(SOURCE, &files(), &[], 100));
    assert_eq!(summary["summaryVersion"], 1);
    let source = &summary["sources"][0];
    assert_eq!(source["source"], "alpha");
    assert_eq!(source["policy"], "archive");
    assert_eq!(source["profile"], Value::Null);
    assert_eq!(source["files"], 8);
    assert_eq!(source["ignored"], json!({ "files": 1 }));
    assert_eq!(source["kept"], json!({ "files": 1, "bytes": 30 }));
    assert_eq!(
        source["rules"],
        json!([{ "rule": "images", "archives": 2, "files": 3, "bytes": 150 * MIB + 30 }])
    );
    assert_eq!(
        source["archiveSets"],
        json!([
            {
                "rule": null,
                "shape": "_run.zip",
                "archives": 1,
                "files": 1,
                "bytes": 3,
                "largestArchiveBytes": 3
            },
            {
                "rule": null,
                "shape": "{run}/_run.zip",
                "archives": 1,
                "files": 1,
                "bytes": 7,
                "largestArchiveBytes": 7
            },
            {
                "rule": null,
                "shape": "{run}/{group}.zip",
                "archives": 1,
                "files": 1,
                "bytes": 5,
                "largestArchiveBytes": 5
            },
            {
                "rule": "images",
                "shape": "{run}/{group}.zip",
                "archives": 2,
                "files": 3,
                "bytes": 150 * MIB + 30,
                "largestArchiveBytes": 150 * MIB + 10
            }
        ])
    );
}

#[test]
fn default_routed_files_are_listed_by_shape() {
    let summary = json_of(&summary_of(SOURCE, &files(), &[], 100));
    assert_eq!(
        summary["sources"][0]["defaultRouted"],
        json!({
            "files": 3,
            "bytes": 15,
            "routedTo": "archive",
            "shapes": [
                { "shape": "loose/readme.txt", "files": 1, "bytes": 3 },
                { "shape": "{run}/run-info.xml", "files": 1, "bytes": 7 },
                { "shape": "{run}/{group}/notes_SMITH.txt", "files": 1, "bytes": 5 }
            ]
        })
    );
}

#[test]
fn under_the_upload_policy_default_routed_files_go_as_is() {
    let config = SOURCE.replace(r#"packaging_policy = "archive""#, "");
    let summary = json_of(&summary_of(&config, &files(), &[], 100));
    let source = &summary["sources"][0];
    assert_eq!(source["defaultRouted"]["routedTo"], "asIs");
    assert_eq!(source["defaultRouted"]["files"], 3);
    // Kept counts only files a rule kept, not the default-routed ones.
    assert_eq!(source["kept"], json!({ "files": 1, "bytes": 30 }));
}

#[test]
fn files_planned_into_an_archive_above_the_threshold_are_a_warning() {
    let summary = summary_of(SOURCE, &files(), &[], 100);
    assert!(summary.has_warnings());
    assert_eq!(
        json_of(&summary)["warnings"],
        json!([{
            "kind": "largeFiles",
            "source": "alpha",
            "thresholdMib": 100,
            "files": 1,
            "largestBytes": 150 * MIB,
            "shapes": [{ "shape": "{run}/{group}/slide_#.tif", "files": 1, "bytes": 150 * MIB }]
        }])
    );
}

#[test]
fn a_higher_threshold_gives_no_warning() {
    let summary = summary_of(SOURCE, &files(), &[], 200);
    assert!(!summary.has_warnings());
    assert_eq!(json_of(&summary)["warnings"], json!([]));
}

#[test]
fn a_large_file_uploaded_as_is_is_not_a_warning() {
    let mut files = files();
    files.push(PlanFile {
        path: "RUNY/CASEALPHA/big.pdf".into(),
        size: 500 * MIB,
    });
    files.remove(0);
    assert!(!summary_of(SOURCE, &files, &[], 100).has_warnings());
}

#[test]
fn the_output_is_deterministic_whatever_the_scan_order() {
    let forward = summary_of(SOURCE, &files(), &[], 100).to_json();
    let mut reversed = files();
    reversed.reverse();
    assert_eq!(summary_of(SOURCE, &reversed, &[], 100).to_json(), forward);
    assert!(forward.ends_with('\n'));
    // Only the header carries a timestamp.
    assert_eq!(forward.matches("2026-12-11T").count(), 1, "{forward}");
}

#[test]
fn the_per_file_report_keeps_real_paths() {
    let config = Config::from_toml_str(SOURCE).unwrap();
    let source = &config.source[0];
    let files = files();
    let names = NameContext {
        source: source.name.clone(),
        date: date!(2026 - 12 - 11),
    };
    let plan = Packager::compile(&config, source)
        .unwrap()
        .plan(&files, &names);
    let report = file_report(&files, &plan);
    let find = |path: &str| report.iter().find(|f| f.path == path).unwrap();
    assert_eq!(find("RUNY/scratch.tmp").route, PlannedRoute::Ignored);
    assert_eq!(find("RUNY/CASEALPHA/report.pdf").route, PlannedRoute::Kept);
    let slide = find("RUNX/CASEALPHA/slide_4711.tif");
    assert_eq!(slide.route, PlannedRoute::Archived);
    assert_eq!(slide.archive.as_deref(), Some("RUNX/CASEALPHA.zip"));
    assert!(!slide.default_routed);
    let notes = find("RUNY/CASEBRAVO/notes_SMITH.txt");
    assert!(notes.default_routed);
    assert_eq!(notes.archive.as_deref(), Some("RUNY/CASEBRAVO.zip"));
    let paths: Vec<&str> = report.iter().map(|f| f.path.as_str()).collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted);
}

#[test]
fn a_name_collision_is_a_warning_by_shape() {
    let mut files = files();
    // The images rule and the policy both want RUNX/CASEBRAVO.zip.
    files.push(PlanFile {
        path: "RUNX/CASEBRAVO/extra.txt".into(),
        size: 1,
    });
    let summary = summary_of(SOURCE, &files, &[], 200);
    assert!(summary.has_warnings());
    assert_eq!(
        json_of(&summary)["warnings"],
        json!([{ "kind": "nameCollision", "source": "alpha", "shape": "{run}/{group}.zip", "archives": 2 }])
    );
}
