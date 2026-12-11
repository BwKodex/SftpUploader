//! The minimal configuration a first Run needs (the full model is ticket #24).

use std::path::Path;

use sftpuploader_core::config::{Config, SourceType, UploadStrategy};

#[test]
fn a_minimal_config_parses_with_defaults() {
    let config = Config::from_toml_str(
        r#"
        [sftp]
        host = "sftp.example.invalid"
        username = "uploader"

        [[source]]
        name = "alpha"
        directory = "/data/alpha"
        "#,
    )
    .unwrap();

    assert_eq!(config.sftp.host.as_deref(), Some("sftp.example.invalid"));
    assert_eq!(config.sftp.port, 22);
    assert_eq!(config.sftp.remote_root, "/");
    assert_eq!(config.sftp.upload_strategy, UploadStrategy::PartThenRename);
    assert_eq!(config.manifest.json_name, "manifest.json");
    let source = &config.source[0];
    assert_eq!(source.name, "alpha");
    assert_eq!(source.source_type, SourceType::Directory);
    assert!(source.enabled);
    assert_eq!(source.directory.as_deref(), Some(Path::new("/data/alpha")));
    assert_eq!(source.remote_path, None);
}

#[test]
fn the_remote_path_defaults_to_the_remote_root_plus_the_source_name() {
    let config = Config::from_toml_str(
        r#"
        [sftp]
        remote_root = "/incoming/"

        [[source]]
        name = "alpha"
        directory = "a"

        [[source]]
        name = "beta"
        directory = "b"
        remote_path = "custom/beta"

        [[source]]
        name = "gamma"
        directory = "c"
        remote_path = "/elsewhere"
        "#,
    )
    .unwrap();
    let paths: Vec<String> = config
        .source
        .iter()
        .map(|s| config.remote_path_of(s))
        .collect();
    assert_eq!(
        paths,
        ["/incoming/alpha", "/incoming/custom/beta", "/elsewhere"]
    );
}

#[test]
fn unknown_keys_are_errors_that_name_the_key() {
    let error = Config::from_toml_str("[sftp]\nhots = \"x\"\n").unwrap_err();
    assert!(error.to_string().contains("hots"), "{error}");
}

#[test]
fn enums_are_lowercase_snake_case() {
    let config = Config::from_toml_str(
        "[sftp]\nupload_strategy = \"direct\"\n[[source]]\nname = \"s\"\ntype = \"s3\"\n",
    )
    .unwrap();
    assert_eq!(config.sftp.upload_strategy, UploadStrategy::Direct);
    assert_eq!(config.source[0].source_type, SourceType::S3);
}

#[test]
fn the_host_key_fingerprint_is_optional_and_kept_verbatim() {
    let pinned = Config::from_toml_str(
        "[sftp]\nhost_key_fingerprint = \"SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU\"\n",
    )
    .unwrap();
    assert_eq!(
        pinned.sftp.host_key_fingerprint.as_deref(),
        Some("SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU")
    );
    assert_eq!(
        Config::from_toml_str("").unwrap().sftp.host_key_fingerprint,
        None
    );
}
