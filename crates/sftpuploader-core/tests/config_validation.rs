//! Loading and validating the layered configuration
//! (docs/spec/state-secrets-config.md, "Validation").

use std::path::PathBuf;

use sftpuploader_core::config::{ConfigInputs, Severity, load};

fn machine(text: &str) -> (tempfile::TempDir, ConfigInputs) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, text).unwrap();
    let inputs = ConfigInputs {
        machine_config: Some(path),
        ..ConfigInputs::default()
    };
    (dir, inputs)
}

fn problem_lines(inputs: &ConfigInputs) -> Vec<String> {
    load(inputs)
        .problems()
        .iter()
        .map(|p| {
            format!(
                "{:?} {} | {} | {}",
                p.severity,
                p.key_path,
                p.message,
                p.suggestion.as_deref().unwrap_or("-")
            )
        })
        .collect()
}

#[test]
fn unknown_keys_are_errors_with_the_key_path_and_a_suggestion() {
    let (_dir, inputs) = machine(
        r#"
        schema_version = 1
        [sftp]
        hots = "sftp.example.invalid"
        [upload]
        max_paralel_uploads = 4
        [[source]]
        name = "alpha"
        directory = "/data/alpha"
        folow_symlinks = true
        "#,
    );
    let loaded = load(&inputs);
    assert!(loaded.has_errors());
    assert!(loaded.config().is_none());
    let lines = problem_lines(&inputs);
    for (key, suggestion) in [
        ("sftp.hots", "`host`"),
        ("upload.max_paralel_uploads", "`max_parallel_uploads`"),
        ("source[alpha].folow_symlinks", "`follow_symlinks`"),
    ] {
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with(&format!("Error {key} |"))
                    && l.contains("unknown key")
                    && l.contains(suggestion)),
            "no error for {key} suggesting {suggestion} in {lines:#?}"
        );
    }
}

#[test]
fn every_problem_is_reported_not_just_the_first() {
    let (_dir, inputs) = machine(
        r#"
        schema_version = 1
        [sftp]
        port = "twenty-two"
        upload_strategy = "sideways"
        [retry]
        max_attempts = 0
        "#,
    );
    let lines = problem_lines(&inputs);
    assert!(
        lines.iter().any(|l| l.starts_with("Error sftp.port |")),
        "{lines:#?}"
    );
    assert!(
        lines.iter().any(
            |l| l.starts_with("Error sftp.upload_strategy |") && l.contains("part_then_rename")
        ),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Error retry.max_attempts |")),
        "{lines:#?}"
    );
}

#[test]
fn a_toml_syntax_error_is_an_error_naming_the_file() {
    let (_dir, inputs) = machine("[sftp\nhost = 1\n");
    let loaded = load(&inputs);
    assert!(loaded.has_errors());
    let problem = &loaded.problems()[0];
    assert!(
        problem
            .location
            .as_deref()
            .unwrap_or_default()
            .contains("config.toml"),
        "{problem:?}"
    );
}

#[test]
fn schema_version_is_checked() {
    let (_d1, missing) = machine("[sftp]\nhost = \"h\"\n");
    let lines = problem_lines(&missing);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Warning schema_version |") && l.contains("schema_version = 1")),
        "{lines:#?}"
    );
    assert!(!load(&missing).has_errors(), "{lines:#?}");

    let (_d2, newer) = machine("schema_version = 2\n");
    let lines = problem_lines(&newer);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Error schema_version |")),
        "{lines:#?}"
    );

    let (_d3, wrong) = machine("schema_version = 0\n");
    assert!(load(&wrong).has_errors());
}

#[test]
fn errors_and_warnings_are_separated() {
    let (_dir, inputs) = machine("[sftp]\nhots = 1\n");
    let loaded = load(&inputs);
    let errors: Vec<_> = loaded.errors().collect();
    let warnings: Vec<_> = loaded.warnings().collect();
    assert!(errors.iter().all(|p| p.severity == Severity::Error));
    assert!(warnings.iter().all(|p| p.severity == Severity::Warning));
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(!warnings.is_empty());
    // The report lists every error before any warning.
    let first_warning = loaded
        .problems()
        .iter()
        .position(|p| p.severity == Severity::Warning)
        .unwrap();
    assert!(
        loaded.problems()[..first_warning]
            .iter()
            .all(|p| p.severity == Severity::Error)
    );
}

#[test]
fn an_explicit_config_that_does_not_exist_is_an_error() {
    let inputs = ConfigInputs {
        machine_config: Some(PathBuf::from("/nonexistent/sftpuploader/config.toml")),
        machine_config_required: true,
        ..ConfigInputs::default()
    };
    assert!(load(&inputs).has_errors());
}

#[test]
fn rule_patterns_are_checked_for_dialect_errors_at_load() {
    let (_dir, inputs) = machine(
        r#"
        schema_version = 1
        [ignore]
        patterns = ['^tmp/(?=x)']
        [[archive.rules]]
        name = "logs"
        pattern = '(a)\1'
        [[source]]
        name = "alpha"
        directory = "/data/alpha"
        group_pattern = '(?<grp>\d+)'
        run_pattern = '(?<run>run_\d+)'
        ignore.patterns = ['(?<!x)y']
        [[source.rules]]
        kind = "keep"
        pattern = '\.idx$'
        [[source.rules]]
        kind = "archive"
        name = "raw"
        pattern = '(unclosed'
        "#,
    );
    let lines = problem_lines(&inputs);
    let has = |prefix: &str, needle: &str| {
        lines
            .iter()
            .any(|l| l.starts_with(prefix) && l.contains(needle))
    };
    assert!(
        has("Error ignore.patterns[0] |", "lookaround"),
        "{lines:#?}"
    );
    assert!(
        has("Error archive.rules[0].pattern |", "backreference"),
        "{lines:#?}"
    );
    assert!(
        has("Error source[alpha].ignore.patterns[0] |", "lookaround"),
        "{lines:#?}"
    );
    assert!(
        has("Error source[alpha].rules[1].pattern |", ""),
        "{lines:#?}"
    );
    assert!(
        has("Error source[alpha].group_pattern |", "(?<group>"),
        "{lines:#?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("run_pattern")),
        "{lines:#?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("rules[0]") && l.contains("source")),
        "{lines:#?}"
    );
}

#[test]
fn a_valid_config_has_no_errors_and_yields_the_model() {
    let (_dir, inputs) = machine(
        r#"
        schema_version = 1
        [sftp]
        host = "sftp.example.invalid"
        username = "uploader"
        [[source]]
        name = "alpha"
        directory = "/data/alpha"
        "#,
    );
    let loaded = load(&inputs);
    assert!(!loaded.has_errors(), "{:#?}", loaded.problems());
    let config = loaded.config().unwrap();
    assert_eq!(config.source[0].name, "alpha");
    assert_eq!(config.upload.max_parallel_uploads, 3);
}

#[test]
fn source_semantics_are_checked() {
    let (_dir, inputs) = machine(
        r#"
        schema_version = 1
        [[source]]
        name = "alpha"
        [[source]]
        name = "alpha"
        directory = "/x"
        [[source]]
        directory = "/y"
        "#,
    );
    let lines = problem_lines(&inputs);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Error source[alpha].directory |")),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Error source[alpha].name |") && l.contains("unique")),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Error source[2].name |")),
        "{lines:#?}"
    );
}

#[test]
fn companion_templates_may_only_use_known_placeholders() {
    let (_dir, inputs) = machine(
        r#"
        schema_version = 1
        [[source]]
        name = "alpha"
        directory = "/x"
        [[source.rules]]
        kind = "keep"
        pattern = '^(?<base>.*)\.idx$'
        companion = "{dir}/{base}.dat"
        [[source.rules]]
        kind = "keep"
        pattern = '\.idx$'
        companion = "{stem}.dat"
        "#,
    );
    let lines = problem_lines(&inputs);
    let companions: Vec<&String> = lines.iter().filter(|l| l.contains("companion")).collect();
    assert_eq!(companions.len(), 1, "{lines:#?}");
    assert!(
        companions[0].starts_with("Error source[alpha].rules[1].companion |")
            && companions[0].contains("{stem}"),
        "{lines:#?}"
    );
}

#[test]
fn a_post_upload_move_needs_a_target_of_the_source_kind_outside_the_source() {
    let (_dir, inputs) = machine(
        r#"
        schema_version = 1
        [[source]]
        name = "alpha"
        directory = "/x"
        after_upload.on_success = { action = "move" }
        after_upload.on_failure = { action = "move", path = "/failed", bucket = "b" }
        [[source]]
        name = "beta"
        type = "s3"
        bucket = "data"
        after_upload.on_success = { action = "move", path = "/done" }
        [[source]]
        name = "gamma"
        directory = "/y"
        after_upload.on_success = { action = "move", path = "/y/done" }
        [[source]]
        name = "delta"
        directory = "/z"
        after_upload.on_success = { action = "move", path = "/z-done" }
        after_upload.on_failure = { action = "none" }
        "#,
    );
    let lines = problem_lines(&inputs);
    let moves: Vec<&String> = lines
        .iter()
        .filter(|l| l.contains("after_upload"))
        .collect();
    let expected = [
        "Error source[alpha].after_upload.on_success.path |",
        "Error source[alpha].after_upload.on_failure.bucket |",
        "Error source[beta].after_upload.on_success.path |",
        "Error source[beta].after_upload.on_success.prefix |",
        "Error source[gamma].after_upload.on_success.path |",
    ];
    assert_eq!(moves.len(), expected.len(), "{lines:#?}");
    for start in expected {
        assert!(
            moves.iter().any(|l| l.starts_with(start)),
            "{start}: {lines:#?}"
        );
    }
}
