//! The terminal UI shell and Upload page, driven in-process: key presses in,
//! a ratatui `TestBackend` screen out, Runs against the in-memory remote.
//! Screens are insta snapshots (`tests/snapshots/`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{Event, KeyCode, KeyModifiers};
use ratatui::style::Color;
use sftpuploader_cli::tui::{PageId, Theme, Tui, TuiSetup};
use sftpuploader_core::config::{ConfigInputs, FlagSetting};
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::data_dir::RunLock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{EngineDeps, RunMode};

struct Fixture {
    _dir: tempfile::TempDir,
    state: PathBuf,
    remote: FakeRemote,
    _runtime: tokio::runtime::Runtime,
    tui: Tui,
}

/// Source `alpha` (three files, `zz-fail.txt` fails to upload) and a
/// disabled Source `beta`, with an existing Data Directory.
fn fixture(theme: Theme, size: (u16, u16)) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("sub")).unwrap();
    std::fs::write(data.join("hello.txt"), b"hello world").unwrap();
    std::fs::write(data.join("sub").join("b.bin"), vec![7u8; 2048]).unwrap();
    std::fs::write(data.join("zz-fail.txt"), b"nope").unwrap();
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let quote = |p: &PathBuf| toml::Value::String(p.to_string_lossy().into_owned());
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "schema_version = 1\n\
             [sftp]\nhost = \"sftp.example.invalid\"\nusername = \"tester\"\nremote_root = \"/upload\"\n\n\
             [[source]]\nname = \"alpha\"\ndirectory = {}\nremote_path = \"alpha\"\n\n\
             [[source]]\nname = \"beta\"\nenabled = false\ndirectory = {}\n",
            quote(&data),
            quote(&other)
        ),
    )
    .unwrap();
    let inputs = ConfigInputs {
        machine_config: Some(config),
        machine_config_required: true,
        user_overrides: None,
        env: Vec::new(),
        flags: vec![FlagSetting {
            flag: "--data-dir".into(),
            key: "state.path".into(),
            value: state.to_string_lossy().into_owned(),
        }],
    };
    let remote = FakeRemote::new();
    remote.fail_uploads_to("/upload/alpha/zz-fail.txt", "disk quota exceeded");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let tui = Tui::new(TuiSetup {
        inputs,
        deps: EngineDeps {
            remote: Arc::new(remote.clone()),
            sources: Arc::new(DefaultSourceFactory),
            clock: Arc::new(SystemClock),
            secrets: Arc::new(FakeSecrets::new()),
        },
        runtime: runtime.handle().clone(),
        theme,
        start_page: PageId::Upload,
        size,
    });
    Fixture {
        _dir: dir,
        state,
        remote,
        _runtime: runtime,
        tui,
    }
}

impl Fixture {
    fn key(&mut self, code: KeyCode) {
        self.tui.press(code, KeyModifiers::NONE);
    }

    fn char(&mut self, c: char) {
        self.key(KeyCode::Char(c));
    }

    /// Ticks until the active Run has ended.
    fn wait_idle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.tui.tick();
            if !self.tui.context().runner.is_running() {
                return;
            }
            assert!(Instant::now() < deadline, "Run did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn draw(&mut self, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| self.tui.render(frame)).unwrap();
        terminal
    }

    fn screen(&mut self, width: u16, height: u16) -> String {
        text(&self.draw(width, height))
    }

    fn log_text(&self) -> String {
        self.tui
            .context()
            .log
            .lines()
            .iter()
            .map(|l| l.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// The screen as text, one line per row, trailing spaces kept.
fn text(terminal: &Terminal<TestBackend>) -> String {
    let buffer = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn uses_colour(terminal: &Terminal<TestBackend>) -> bool {
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .any(|cell| cell.fg != Color::Reset || cell.bg != Color::Reset)
}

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
