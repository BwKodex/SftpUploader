//! The TypeScript IPC bindings are generated from the Rust types; the
//! committed file must match what the Rust side exports now.
//! `UPDATE_BINDINGS=1 cargo test -p sftpuploader-app --test bindings`
//! (or `npm run bindings` in gui/) rewrites it.

use std::path::Path;

#[test]
fn the_committed_typescript_bindings_match_the_rust_commands() {
    let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gui/src/ipc/bindings.ts");
    if std::env::var_os("UPDATE_BINDINGS").is_some() {
        sftpuploader_app::export_bindings(&committed).unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let fresh = dir.path().join("bindings.ts");
    sftpuploader_app::export_bindings(&fresh).unwrap();

    let fresh = std::fs::read_to_string(fresh).unwrap();
    let committed = std::fs::read_to_string(&committed).unwrap_or_default();
    assert!(
        fresh.replace("\r\n", "\n") == committed.replace("\r\n", "\n"),
        "gui/src/ipc/bindings.ts is stale: run `npm run bindings` in gui/"
    );
}
