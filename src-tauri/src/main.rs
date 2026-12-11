// No console window behind the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Before any thread exists: the time crate reads the offset only then.
    sftpuploader_engine::logging::capture_local_offset();
    sftpuploader_app::run();
}
