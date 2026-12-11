//! The binary's `--tui` in a pseudo-terminal: it refuses a terminal under
//! 80x24 (exit 2) and, in one big enough, draws the tab bar and quits on
//! Ctrl+Q with exit 0. Unix only: the pseudo-terminal is the process's
//! controlling terminal there, as it is for a person over SSH.
#![cfg(unix)]

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, ExitStatus, PtySize, native_pty_system};

struct Session {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    output: Arc<Mutex<Vec<u8>>>,
    _home: tempfile::TempDir,
}

fn spawn(cols: u16, rows: u16) -> Session {
    spawn_with("--tui", cols, rows)
}

fn spawn_with(action: &str, cols: u16, rows: u16) -> Session {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let state = home.path().join("state");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let config = home.path().join("config.toml");
    let directory = toml::Value::String(data.to_string_lossy().into_owned());
    std::fs::write(
        &config,
        format!(
            "schema_version = 1\n[sftp]\nhost = \"sftp.example.invalid\"\nusername = \"tester\"\n\
             remote_root = \"/upload\"\n\n[[source]]\nname = \"alpha\"\ndirectory = {directory}\n"
        ),
    )
    .unwrap();

    let pty = native_pty_system()
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_sftpuploader"));
    command.args([action, "--config"]);
    command.arg(&config);
    command.arg("--data-dir");
    command.arg(&state);
    command.env_clear();
    command.env("HOME", home.path());
    command.env("SFTPUPLOADER_LOGGING__DIRECTORY", home.path().join("logs"));
    command.env("TERM", "xterm-256color");
    command.env("LANG", "en_US.UTF-8");
    if let Ok(path) = std::env::var("PATH") {
        command.env("PATH", path);
    }
    let child = pty.slave.spawn_command(command).unwrap();
    drop(pty.slave);

    let output = Arc::new(Mutex::new(Vec::new()));
    let mut reader = pty.master.try_clone_reader().unwrap();
    let sink = output.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            sink.lock().unwrap().extend_from_slice(&buf[..n]);
        }
    });
    let writer = pty.master.take_writer().unwrap();
    // The master must outlive the child; leak it for the test's duration.
    std::mem::forget(pty.master);
    Session {
        child,
        writer,
        output,
        _home: home,
    }
}

impl Session {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned()
    }

    fn wait_for_text(&self, needle: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if self.text().contains(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "still running:\n{}", self.text());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn refuses_a_terminal_under_80x24() {
    let mut session = spawn(60, 20);
    let status = session.wait_exit();
    assert_eq!(status.exit_code(), 2);
    assert!(
        session.wait_for_text("needs at least 80x24"),
        "message: {}",
        session.text()
    );
    assert!(session.text().contains("60x20"));
}

#[test]
fn opens_upload_and_quits_on_ctrl_q() {
    let mut session = spawn(80, 24);
    assert!(
        session.wait_for_text("F9 Upload"),
        "tab bar: {}",
        session.text()
    );
    assert!(
        session.wait_for_text("alpha"),
        "Source row: {}",
        session.text()
    );
    session.writer.write_all(b"\x11").unwrap(); // Ctrl+Q
    session.writer.flush().unwrap();
    let status = session.wait_exit();
    assert_eq!(status.exit_code(), 0, "output: {}", session.text());
}

#[test]
fn configure_opens_settings_directly() {
    let mut session = spawn_with("--configure", 80, 24);
    assert!(
        session.wait_for_text("Destination"),
        "Settings: {}",
        session.text()
    );
    assert!(session.wait_for_text("sftp.host"), "{}", session.text());
    session.writer.write_all(b"\x11").unwrap(); // Ctrl+Q
    session.writer.flush().unwrap();
    let status = session.wait_exit();
    assert_eq!(status.exit_code(), 0, "output: {}", session.text());
}
