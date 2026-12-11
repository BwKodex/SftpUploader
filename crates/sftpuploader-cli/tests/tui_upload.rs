//! The terminal UI shell and Upload page, driven in-process: key presses in,
//! a ratatui `TestBackend` screen out, Runs against the in-memory remote.
//! Screens are insta snapshots (`tests/snapshots/`).

mod tui_support;

use std::time::Duration;

use ratatui::crossterm::event::{Event, KeyCode, KeyModifiers};
use sftpuploader_cli::tui::{PageId, Theme};
use sftpuploader_engine::RunMode;
use sftpuploader_engine::data_dir::RunLock;
use tui_support::{fixture, text, uses_colour};

#[test]
fn opens_on_upload_with_the_configured_sources() {
    let mut f = fixture(Theme::FULL, (80, 24));
    assert_eq!(f.tui.current_page(), PageId::Upload);
    insta::assert_snapshot!("idle_80x24", f.screen(80, 24));
}

#[test]
fn an_upload_run_fills_the_file_table_and_the_log() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char('r');
    assert!(f.tui.context().runner.is_running());
    f.wait_idle();
    let last = f.tui.context().runner.last_run().unwrap();
    assert_eq!(last.mode, RunMode::Upload);
    assert_eq!(last.result.exit_code.code(), 1);
    assert!(f.remote.object("/upload/alpha/hello.txt").is_some());
    assert!(f.log_text().contains("failed: alpha/zz-fail.txt"));
    insta::assert_snapshot!("after_run_80x24", f.screen(80, 24));
}

#[test]
fn failed_filter_and_collapsing_a_source() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char('R');
    f.wait_idle();
    f.char('3');
    insta::assert_snapshot!("failed_filter_80x24", f.screen(80, 24));
    // Left collapses the Source under the cursor, Enter expands it again.
    f.key(KeyCode::Left);
    assert!(!f.screen(80, 24).contains("✗ zz-fail.txt"));
    f.key(KeyCode::Enter);
    assert!(f.screen(80, 24).contains("✗ zz-fail.txt"));
}

#[test]
fn space_excludes_a_source_from_the_next_run() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char(' ');
    assert!(f.screen(80, 24).contains("[ ] alpha"));
    f.char('r');
    assert!(!f.tui.context().runner.is_running());
    assert!(f.log_text().contains("no Source selected"));
    // Including the disabled Source runs it on request.
    f.key(KeyCode::Down);
    f.char(' ');
    assert!(f.screen(80, 24).contains("[x] beta"));
    f.char('r');
    f.wait_idle();
    assert_eq!(
        f.tui
            .context()
            .runner
            .last_run()
            .unwrap()
            .result
            .exit_code
            .code(),
        0
    );
    assert!(f.remote.object("/upload/alpha/hello.txt").is_none());
}

#[test]
fn retry_starts_a_run_limited_to_the_last_failures() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char('t');
    assert!(f.log_text().contains("no failed files to retry"));
    f.char('r');
    f.wait_idle();
    let failed_run = f.tui.context().runner.last_run().unwrap().result.run_id;
    f.char('t');
    f.wait_idle();
    assert_eq!(
        f.tui.context().runner.last_run().unwrap().mode,
        RunMode::Retry {
            retry_of: failed_run
        }
    );
}

#[test]
fn a_held_run_lock_is_reported_in_the_log() {
    let mut f = fixture(Theme::FULL, (80, 24));
    let _other = RunLock::acquire(&f.state).unwrap();
    f.char('r');
    assert!(!f.tui.context().runner.is_running());
    assert!(f.log_text().contains("lock"), "log: {}", f.log_text());
}

#[test]
fn ctrl_q_quits_at_once_when_idle() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.tui.press(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(f.tui.should_quit());
}

#[test]
fn ctrl_q_during_a_run_asks_then_cancels_and_quits() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.remote.ack_slowly(1, Duration::from_millis(200));
    f.char('r');
    f.tui.press(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(!f.tui.should_quit());
    let screen = f.screen(80, 24);
    assert!(screen.contains("Cancel it and quit? (y/n)"), "{screen}");
    // `n` keeps going.
    f.char('n');
    assert!(!f.screen(80, 24).contains("(y/n)"));
    assert!(f.tui.context().runner.is_running());
    f.tui.press(KeyCode::Char('q'), KeyModifiers::CONTROL);
    f.char('y');
    f.wait_idle();
    assert!(f.tui.should_quit());
    assert_eq!(
        f.tui
            .context()
            .runner
            .last_run()
            .unwrap()
            .result
            .exit_code
            .code(),
        130
    );
}

#[test]
fn function_keys_switch_pages() {
    let mut f = fixture(Theme::FULL, (80, 24));
    for (n, page) in [
        (10, PageId::History),
        (11, PageId::Settings),
        (12, PageId::Help),
        (9, PageId::Upload),
    ] {
        f.key(KeyCode::F(n));
        assert_eq!(f.tui.current_page(), page);
    }
    f.key(KeyCode::F(11));
    insta::assert_snapshot!("settings_placeholder_80x24", f.screen(80, 24));
}

#[test]
fn too_small_overlay_pauses_input_until_resized() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.tui.handle_event(&Event::Resize(60, 20));
    assert!(f.tui.too_small());
    insta::assert_snapshot!("too_small_60x20", f.screen(60, 20));
    f.char('r');
    f.key(KeyCode::F(10));
    f.tui.press(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(!f.tui.context().runner.is_running());
    assert_eq!(f.tui.current_page(), PageId::Upload);
    assert!(!f.tui.should_quit());
    // One dimension too small is enough.
    f.tui.handle_event(&Event::Resize(120, 23));
    assert!(f.tui.too_small());
    f.tui.handle_event(&Event::Resize(80, 24));
    assert!(!f.tui.too_small());
    f.char('r');
    assert!(f.tui.context().runner.is_running());
    f.wait_idle();
}

#[test]
fn wide_terminal_uses_the_space() {
    let mut f = fixture(Theme::FULL, (120, 30));
    f.char('r');
    f.wait_idle();
    insta::assert_snapshot!("after_run_120x30", f.screen(120, 30));
}

#[test]
fn colour_marks_outcomes_unless_no_color() {
    let mut coloured = fixture(Theme::FULL, (80, 24));
    coloured.char('r');
    coloured.wait_idle();
    assert!(uses_colour(&coloured.draw(80, 24)));

    // What NO_COLOR=1 on a non-UTF-8 terminal gives (see the next test).
    let plain_theme = Theme {
        color: false,
        unicode: false,
    };
    let mut plain = fixture(plain_theme, (80, 24));
    plain.char('r');
    plain.wait_idle();
    let terminal = plain.draw(80, 24);
    assert!(!uses_colour(&terminal), "NO_COLOR draws without colour");
    let screen = text(&terminal);
    assert!(screen.is_ascii(), "ASCII only:\n{screen}");
    insta::assert_snapshot!("after_run_ascii_no_color_80x24", screen);
}

#[test]
fn theme_reads_no_color_and_the_locale() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    let utf8 = Theme::from_env(env(&[("LANG", "en_US.UTF-8")]));
    assert!(utf8.color);
    assert!(utf8.unicode);
    // An empty NO_COLOR does not count (no-color.org).
    assert!(Theme::from_env(env(&[("NO_COLOR", ""), ("LANG", "en_US.UTF-8")])).color);
    if !cfg!(windows) {
        // LC_ALL wins over LANG; no locale at all is ASCII.
        assert!(!Theme::from_env(env(&[("LC_ALL", "C"), ("LANG", "en_US.UTF-8")])).unicode);
        assert!(Theme::from_env(env(&[("LC_CTYPE", "de_DE.utf8")])).unicode);
        assert!(!Theme::from_env(env(&[])).unicode);
        assert_eq!(
            Theme::from_env(env(&[("NO_COLOR", "1"), ("LANG", "C")])),
            Theme {
                color: false,
                unicode: false
            }
        );
    }
}

#[test]
fn log_scrolls_with_focus_and_end_follows_again() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char('r');
    f.wait_idle();
    assert!(f.screen(80, 24).contains("finished: succeeded=2"));
    f.char('l');
    f.key(KeyCode::Home);
    let screen = f.screen(80, 24);
    assert!(screen.contains("Log (End follows)"), "{screen}");
    assert!(screen.contains("Upload started"), "{screen}");
    assert!(!screen.contains("finished: succeeded=2"), "{screen}");
    f.key(KeyCode::End);
    let screen = f.screen(80, 24);
    assert!(!screen.contains("End follows"));
    assert!(screen.contains("finished: succeeded=2"));
}
