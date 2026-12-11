//! The slow test tiers are opt-in cargo features: `container-tests` (needs
//! Docker) and `scale-tests`. Every Rust crate except the Tauri app declares
//! both, and none turns them on by default.

use std::path::Path;

const TIERS: [&str; 2] = ["container-tests", "scale-tests"];
const CRATES: [&str; 3] = [
    "crates/sftpuploader-core",
    "crates/sftpuploader-engine",
    "crates/sftpuploader-cli",
];

#[test]
fn test_tier_features_exist_and_are_off_by_default() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for dir in CRATES {
        let path = root.join(dir).join("Cargo.toml");
        let manifest: toml::Table = std::fs::read_to_string(&path)
            .expect("Cargo.toml readable")
            .parse()
            .expect("Cargo.toml parses");
        let features = manifest["features"].as_table().expect("[features]");

        for tier in TIERS {
            assert!(features.contains_key(tier), "{dir} lacks feature {tier}");
        }
        let default = features
            .get("default")
            .and_then(toml::Value::as_array)
            .cloned()
            .unwrap_or_default();
        for tier in TIERS {
            assert!(
                !default.iter().any(|f| f.as_str() == Some(tier)),
                "{dir} enables {tier} by default"
            );
        }
    }
}
