//! The Manifest writer, seen from outside: the JSON it produces.

use serde_json::{Value, json};
use sftpuploader_core::config::PackagingPolicy;
use sftpuploader_core::manifest::{
    ArchiveMember, EncoderInfo, ManifestHeader, ManifestNode, Packaging, Problem, ProfileInfo,
    RunKind, write_manifest,
};
use time::macros::datetime;

const HASH_A: &str = "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";
const HASH_B: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn validate(manifest: &Value) {
    let schema: Value = serde_json::from_str(sftpuploader_core::manifest::SCHEMA_JSON).unwrap();
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap();
    let errors: Vec<String> = validator
        .iter_errors(manifest)
        .map(|e| format!("{} at {}", e, e.instance_path))
        .collect();
    assert!(
        errors.is_empty(),
        "Manifest violates the schema: {errors:#?}"
    );
}

fn header(complete: bool) -> ManifestHeader {
    ManifestHeader {
        source: "alpha".into(),
        complete,
        run_id: uuid::Uuid::parse_str("6f1c1a52-6c1e-4d8a-9a52-1f0f4b1c2d3e").unwrap(),
        started_at: datetime!(2026-12-11 10:00:00 UTC),
        completed_at: datetime!(2026-12-11 10:05:30.25 UTC),
        mode: RunKind::Run,
        tool_version: "2026.12.0".into(),
        machine_name: "host-1".into(),
        supersedes: vec![],
        packaging: None,
    }
}

fn write(header: &ManifestHeader, failures: &[Problem], nodes: &[ManifestNode]) -> Value {
    let mut out = Vec::new();
    write_manifest(&mut out, header, failures, &[], || nodes.iter()).unwrap();
    serde_json::from_slice(&out).expect("the Manifest is JSON")
}

#[test]
fn a_manifest_of_nested_files_and_an_archive_is_valid_and_lists_everything() {
    let nodes = vec![
        ManifestNode::file("a.txt", 11, HASH_A),
        ManifestNode::archive(
            "data/bundle.zip",
            22,
            HASH_B,
            vec![ArchiveMember {
                path: "data/x/one.bin".into(),
                size: 11,
                sha256: HASH_A.into(),
                modified: Some(datetime!(2026-01-02 03:04:05 UTC)),
                deflated: false,
            }],
        ),
        ManifestNode::file("data/x/two.bin", 0, HASH_B),
    ];
    let manifest = write(&header(true), &[], &nodes);
    validate(&manifest);

    assert_eq!(manifest["schemaVersion"], 1);
    assert_eq!(manifest["hashAlgorithm"], "sha256");
    assert_eq!(manifest["complete"], true);
    assert_eq!(manifest["source"], "alpha");
    assert_eq!(manifest["generatedAt"], "2026-12-11T10:05:30.25Z");
    assert_eq!(
        manifest["run"],
        json!({
            "runId": "6f1c1a52-6c1e-4d8a-9a52-1f0f4b1c2d3e",
            "startedAt": "2026-12-11T10:00:00Z",
            "completedAt": "2026-12-11T10:05:30.25Z",
            "mode": "Run",
            "toolVersion": "2026.12.0",
            "machineName": "host-1"
        })
    );
    assert_eq!(manifest["failures"], json!([]));
    assert_eq!(
        manifest["members"],
        json!([
            { "path": "a.txt", "type": "file", "size": 11, "sha256": HASH_A },
            { "path": "data/bundle.zip", "type": "archive", "size": 22, "sha256": HASH_B },
            { "path": "data/x/two.bin", "type": "file", "size": 0, "sha256": HASH_B }
        ])
    );
    assert_eq!(
        manifest["root"],
        json!({
            "type": "directory", "name": "", "children": [
                { "type": "file", "name": "a.txt", "size": 11, "sha256": HASH_A },
                { "type": "directory", "name": "data", "children": [
                    { "type": "archive", "name": "bundle.zip", "size": 22, "sha256": HASH_B, "members": [
                        { "path": "data/x/one.bin", "size": 11, "sha256": HASH_A, "modified": "2026-01-02T03:04:05Z" }
                    ]},
                    { "type": "directory", "name": "x", "children": [
                        { "type": "file", "name": "two.bin", "size": 0, "sha256": HASH_B }
                    ]}
                ]}
            ]
        })
    );
}

#[test]
fn failures_make_the_manifest_incomplete_and_are_listed_with_reasons() {
    let failures = vec![Problem {
        path: "b \"quoted\".txt".into(),
        reason: "upload failed: denied".into(),
    }];
    let manifest = write(&header(false), &failures, &[]);
    validate(&manifest);
    assert_eq!(manifest["complete"], false);
    assert_eq!(
        manifest["failures"],
        json!([{ "path": "b \"quoted\".txt", "reason": "upload failed: denied" }])
    );
    assert_eq!(manifest["deferred"], json!([]));
    assert_eq!(manifest["members"], json!([]));
    assert_eq!(
        manifest["root"],
        json!({ "type": "directory", "name": "", "children": [] })
    );
}

#[test]
fn the_schema_rejects_a_manifest_with_a_bad_hash_or_run_id() {
    let mut manifest = write(&header(true), &[], &[ManifestNode::file("a", 1, HASH_A)]);
    manifest["members"][0]["sha256"] = json!("ABC");
    manifest["run"]["runId"] = json!("not-a-uuid");
    let schema: Value = serde_json::from_str(sftpuploader_core::manifest::SCHEMA_JSON).unwrap();
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap();
    assert_eq!(validator.iter_errors(&manifest).count(), 2);
}

#[test]
fn supersedes_and_flags_are_written_only_when_set() {
    let mut h = header(true);
    h.supersedes = vec!["manifest.json".into()];
    let mut node = ManifestNode::file("a.txt", 11, HASH_A);
    node.direct_upload = true;
    node.missing_at_source = true;
    let manifest = write(&h, &[], &[node]);
    validate(&manifest);
    assert_eq!(manifest["run"]["supersedes"], json!(["manifest.json"]));
    assert_eq!(manifest["members"][0]["directUpload"], true);
    assert_eq!(manifest["members"][0]["missingAtSource"], true);
    assert_eq!(
        manifest["root"]["children"][0]["directUpload"], true,
        "tree nodes carry the same flags"
    );
}

#[test]
fn a_legacy_archive_carries_its_rule_and_entry_base_in_tree_and_members() {
    let node = ManifestNode::archive(
        "slide/tiles-slide.zip",
        22,
        HASH_B,
        vec![ArchiveMember {
            path: "slide/a.jpg".into(),
            size: 11,
            sha256: HASH_A.into(),
            modified: None,
            deflated: false,
        }],
    )
    .with_rule("tiles")
    .with_entry_base("slide");
    let manifest = write(&header(true), &[], &[node]);
    validate(&manifest);
    assert_eq!(
        manifest["members"][0],
        json!({ "path": "slide/tiles-slide.zip", "type": "archive", "size": 22,
                "sha256": HASH_B, "rule": "tiles", "entryBase": "slide" })
    );
    let archive = &manifest["root"]["children"][0]["children"][0];
    assert_eq!(archive["rule"], "tiles");
    assert_eq!(archive["entryBase"], "slide");
    assert_eq!(archive["members"][0]["path"], "slide/a.jpg");
}

#[test]
fn a_grouped_archive_carries_its_run_unit_and_group_and_a_run_level_one_no_group() {
    let member = |path: &str| ArchiveMember {
        path: path.into(),
        size: 11,
        sha256: HASH_A.into(),
        modified: None,
        deflated: false,
    };
    let nodes = vec![
        ManifestNode::archive("run_1/S1.zip", 22, HASH_B, vec![member("run_1/S1.tif")])
            .with_rule("images")
            .with_run_unit("run_1")
            .with_group("S1"),
        ManifestNode::archive("run_1/_run.zip", 22, HASH_B, vec![member("run_1/log.txt")])
            .with_run_unit("run_1"),
    ];
    let manifest = write(&header(true), &[], &nodes);
    validate(&manifest);
    assert_eq!(
        manifest["members"],
        json!([
            { "path": "run_1/S1.zip", "type": "archive", "size": 22, "sha256": HASH_B,
              "rule": "images", "runUnit": "run_1", "group": "S1" },
            { "path": "run_1/_run.zip", "type": "archive", "size": 22, "sha256": HASH_B,
              "runUnit": "run_1" }
        ])
    );
    let run = &manifest["root"]["children"][0]["children"];
    assert_eq!(run[0]["runUnit"], "run_1");
    assert_eq!(run[0]["group"], "S1");
    assert!(run[1].get("group").is_none());
}

#[test]
fn the_packaging_object_records_the_policy_and_is_omitted_when_unknown() {
    let mut h = header(true);
    assert!(write(&h, &[], &[]).get("packaging").is_none());

    h.packaging = Some(Packaging {
        policy: PackagingPolicy::Archive,
        profile: Some(ProfileInfo {
            name: "slides".into(),
            version: 3,
            sha256: HASH_A.into(),
        }),
        encoder: None,
    });
    let manifest = write(&h, &[], &[]);
    validate(&manifest);
    assert_eq!(
        manifest["packaging"],
        json!({ "policy": "Archive", "profile": { "name": "slides", "version": 3, "sha256": HASH_A } })
    );

    h.packaging = Some(Packaging {
        policy: PackagingPolicy::Upload,
        profile: None,
        encoder: Some(EncoderInfo {
            name: "deflate-crate".into(),
            version: "1.0.0".into(),
            level: 6,
        }),
    });
    let manifest = write(&h, &[], &[]);
    validate(&manifest);
    assert_eq!(
        manifest["packaging"],
        json!({ "policy": "Upload", "encoder": { "name": "deflate-crate", "version": "1.0.0", "level": 6 } })
    );
}

#[test]
fn a_compressed_member_is_marked_deflate_and_a_stored_one_is_not() {
    let member = |path: &str, deflated| ArchiveMember {
        path: path.into(),
        size: 11,
        sha256: HASH_A.into(),
        modified: None,
        deflated,
    };
    let node = ManifestNode::archive(
        "_run.zip",
        22,
        HASH_B,
        vec![member("a.txt", true), member("b.jpg", false)],
    );
    let manifest = write(&header(true), &[], &[node]);
    validate(&manifest);
    let members = &manifest["root"]["children"][0]["members"];
    assert_eq!(members[0]["compression"], "deflate");
    assert!(members[1].get("compression").is_none());
}
