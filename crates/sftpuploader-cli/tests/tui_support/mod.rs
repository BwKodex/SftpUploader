//! The in-process terminal UI fixture shared by the `tui_*` tests: key
//! presses in, a ratatui `TestBackend` screen out, Runs against the
//! in-memory remote.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::style::Color;
use sftpuploader_cli::tui::{PageId, Theme, Tui, TuiSetup};
use sftpuploader_core::config::{ConfigInputs, FlagSetting};
use sftpuploader_engine::EngineDeps;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::{FakeRemote, FakeSecrets};
use sftpuploader_engine::secrets::{LayeredSecrets, SecretStore, StoreIdentity};
use sftpuploader_engine::source::DefaultSourceFactory;

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub state: PathBuf,
    /// The Machine Config file.
    pub config: PathBuf,
    /// The User Overrides file (missing at start).
    pub user: PathBuf,
    pub remote: FakeRemote,
    _runtime: tokio::runtime::Runtime,
    pub tui: Tui,
}

/// Source `alpha` (three files, `zz-fail.txt` fails to upload) and a
/// disabled Source `beta`, with an existing Data Directory.
pub fn fixture(theme: Theme, size: (u16, u16)) -> Fixture {
    fixture_with(theme, size, |_| {})
}

/// [`fixture`], calling `prepare` with the Machine Config path before the
/// terminal UI starts.
pub fn fixture_with(
    theme: Theme,
    size: (u16, u16),
    prepare: impl FnOnce(&std::path::Path),
) -> Fixture {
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
    let user = dir.path().join("account").join("overrides.toml");
    let inputs = ConfigInputs {
        machine_config: Some(config.clone()),
        machine_config_required: true,
        user_overrides: Some(user.clone()),
        env: Vec::new(),
        flags: vec![FlagSetting {
            flag: "--data-dir".into(),
            key: "state.path".into(),
            value: state.to_string_lossy().into_owned(),
        }],
    };
    prepare(&config);
    let remote = FakeRemote::new();
    remote.fail_uploads_to("/upload/alpha/zz-fail.txt", "disk quota exceeded");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let tui = Tui::new(TuiSetup {
        inputs,
        redactor: None,
        secrets: LayeredSecrets::new(
            Vec::new(),
            Some(SecretStore::open(
                dir.path().join("account"),
                StoreIdentity::new("test-machine", "tester"),
            )),
        ),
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
        dir,
        state,
        config,
        user,
        remote,
        _runtime: runtime,
        tui,
    }
}

impl Fixture {
    pub fn key(&mut self, code: KeyCode) {
        self.tui.press(code, KeyModifiers::NONE);
    }

    pub fn char(&mut self, c: char) {
        self.key(KeyCode::Char(c));
    }

    /// Ticks until the active Run has ended.
    pub fn wait_idle(&mut self) {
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

    pub fn draw(&mut self, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| self.tui.render(frame)).unwrap();
        terminal
    }

    pub fn screen(&mut self, width: u16, height: u16) -> String {
        text(&self.draw(width, height))
    }

    pub fn log_text(&self) -> String {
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
pub fn text(terminal: &Terminal<TestBackend>) -> String {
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

pub fn uses_colour(terminal: &Terminal<TestBackend>) -> bool {
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .any(|cell| cell.fg != Color::Reset || cell.bg != Color::Reset)
}
