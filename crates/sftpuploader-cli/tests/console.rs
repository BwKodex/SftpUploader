//! The headless live status line (docs/spec/parity-and-cli.md, "Output").

use sftpuploader_cli::console::{Console, console_line, status_line_wanted};
use sftpuploader_core::config::LogLevel;
use sftpuploader_engine::logging::LogRecord;

#[test]
fn the_status_line_needs_a_terminal_a_usable_term_and_no_ci() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    assert!(status_line_wanted(true, &env(&[("TERM", "xterm")])));
    assert!(
        !status_line_wanted(false, &env(&[("TERM", "xterm")])),
        "redirected"
    );
    assert!(!status_line_wanted(true, &env(&[])), "TERM unset");
    assert!(!status_line_wanted(true, &env(&[("TERM", "dumb")])));
    assert!(!status_line_wanted(
        true,
        &env(&[("TERM", "xterm"), ("CI", "true")])
    ));
}

#[test]
fn a_log_line_clears_the_status_line_which_comes_back_below_it_cut_to_the_width() {
    let mut out = Vec::new();
    {
        let mut console = Console::with_status(&mut out, || 12);
        console.status("uploading 1/2 files");
        console.line("warning: slow");
        console.status("uploading 2/2 files");
        console.clear_status();
        console.line("done");
    }
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "\r\x1b[2Kuploading 1\
         \r\x1b[2Kwarning: slow\n\r\x1b[2Kuploading 1\
         \r\x1b[2Kuploading 2\
         \r\x1b[2K\
         done\n"
    );
}

#[test]
fn without_a_status_line_only_log_lines_are_written() {
    let mut out = Vec::new();
    {
        let mut console = Console::plain(&mut out);
        console.status("uploading");
        console.line("warning: slow");
        console.clear_status();
    }
    assert_eq!(String::from_utf8(out).unwrap(), "warning: slow\n");
}

#[test]
fn console_lines_name_the_level_of_warnings_and_errors() {
    let record = |level, message: &str| LogRecord {
        time: time::OffsetDateTime::UNIX_EPOCH,
        level,
        target: "sftpuploader::run".into(),
        message: message.into(),
    };
    assert_eq!(console_line(&record(LogLevel::Warn, "w")), "warning: w");
    assert_eq!(console_line(&record(LogLevel::Error, "e")), "error: e");
    assert_eq!(console_line(&record(LogLevel::Info, "i")), "i");
}
