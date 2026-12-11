//! The masking engine (docs/spec/packaging.md, Shapes; delivery.md,
//! Diagnostics Bundle): deterministic, and no real value survives.

use sftpuploader_core::config::SourceConfig;
use sftpuploader_core::mask::Masker;
use sftpuploader_core::profile::MaskPattern;

fn mask(pattern: &str, token: &str) -> MaskPattern {
    MaskPattern {
        pattern: pattern.into(),
        token: token.into(),
    }
}

fn grouped_source() -> SourceConfig {
    let mut source = SourceConfig::directory("alpha", "/data/alpha");
    source.run_pattern = Some(r"^(?<run>[^/]+)/".into());
    source.group_pattern = Some(r"/(?<group>[A-Z]+-[A-Z]+)/".into());
    source
}

#[test]
fn digit_runs_become_a_hash_and_the_extension_is_kept() {
    let masker = Masker::new();
    assert_eq!(masker.shape("scan/tile-0001.jpg"), "scan/tile-#.jpg");
    assert_eq!(masker.shape("2024/05/report_v12.mp4"), "#/#/report_v#.mp4");
}

#[test]
fn an_extension_that_is_only_digits_is_masked_too() {
    assert_eq!(Masker::new().shape("dump/core.12345"), "dump/core.#");
}

#[test]
fn group_and_run_captures_become_tokens() {
    let masker = Masker::for_source(&grouped_source(), &[]).unwrap();
    assert_eq!(
        masker.shape("RUNALPHA/PRJ-OMEGA/slide_17.svs"),
        "{run}/{group}/slide_#.svs"
    );
}

#[test]
fn a_captured_value_is_masked_wherever_it_appears_in_the_path() {
    let masker = Masker::for_source(&grouped_source(), &[]).unwrap();
    assert_eq!(
        masker.shape("RUNALPHA/PRJ-OMEGA/prj-omega_RUNALPHA.txt"),
        "{run}/{group}/{group}_{run}.txt"
    );
}

#[test]
fn profile_mask_patterns_apply_in_order_before_digit_runs() {
    let masker = Masker::for_source(
        &SourceConfig::directory("alpha", "/x"),
        &[
            mask(r"patient[A-Z]+", "<patient>"),
            mask(r"[A-Z]{3}\d{2}", "<site>"),
            mask(r"<site>", "never-applies-to-a-token"),
        ],
    )
    .unwrap();
    assert_eq!(
        masker.shape("patientSMITH/abc12/img7.png"),
        "<patient>/<site>/img#.png"
    );
}

#[test]
fn a_mask_pattern_cannot_reach_into_a_token_already_placed() {
    // The token contains digits; digit masking must not touch it.
    let masker = Masker::for_source(
        &SourceConfig::directory("alpha", "/x"),
        &[mask(r"secret", "tok2")],
    )
    .unwrap();
    assert_eq!(masker.shape("secret/a1.txt"), "tok2/a#.txt");
}

#[test]
fn literal_values_are_masked_case_insensitively_for_diagnostics() {
    let masker = Masker::new()
        .literal("files.example.invalid", "<host>")
        .literal("/home/someone", "<home>");
    assert_eq!(
        masker.mask("connect to FILES.example.invalid as uid 501 from /home/someone/x.toml"),
        "connect to <host> as uid # from <home>/x.toml"
    );
}

#[test]
fn free_text_masking_keeps_no_extension_exception() {
    assert_eq!(Masker::new().mask("v1.2 took 30s"), "v#.# took #s");
}

#[test]
fn an_invalid_mask_pattern_is_a_configuration_error_naming_it() {
    let error = Masker::for_source(
        &SourceConfig::directory("alpha", "/x"),
        &[mask(r"ok", "a"), mask(r"(unclosed", "b")],
    )
    .unwrap_err();
    assert!(error.to_string().contains("mask_patterns[1]"), "{error}");
}

#[test]
fn masking_is_deterministic() {
    let masker = Masker::for_source(&grouped_source(), &[mask(r"slide", "<s>")]).unwrap();
    let path = "RUNALPHA/PRJ-OMEGA/slide_17.svs";
    let first = masker.shape(path);
    for _ in 0..10 {
        assert_eq!(masker.shape(path), first);
    }
}
