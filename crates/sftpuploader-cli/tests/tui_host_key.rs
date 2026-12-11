//! The first-connection host-key prompt in the terminal UI.

mod tui_support;

use std::time::{Duration, Instant};

use sftpuploader_cli::tui::Theme;
use tui_support::fixture;

const SHA: &str = "SHA256:dGVzdC1ob3N0LWtleS1maW5nZXJwcmludA";
const MD5: &str = "MD5:00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff";

fn wait_for_prompt(f: &mut tui_support::Fixture) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while f.tui.context().runner.host_key_question().is_none() {
        f.tui.tick();
        assert!(Instant::now() < deadline, "no host-key prompt");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_trusted_host_key_is_saved_to_the_user_overrides_and_the_run_goes_on() {
    let mut f = fixture(Theme::FULL, (100, 30));
    f.remote.present_host_key(SHA, MD5);
    f.char('r');
    wait_for_prompt(&mut f);
    let screen = f.screen(100, 30);
    assert!(screen.contains("Unknown host key"), "{screen}");
    assert!(screen.contains(SHA), "{screen}");
    assert!(screen.contains(MD5), "{screen}");
    // Page keys are paused while it asks.
    f.char('x');
    assert!(f.tui.context().runner.host_key_question().is_some());
    f.char('y');
    f.wait_idle();
    let saved = std::fs::read_to_string(&f.user).unwrap();
    assert!(
        saved.contains(&format!("host_key_fingerprint = \"{SHA}\"")),
        "{saved}"
    );
    assert!(!std::fs::read_to_string(&f.config).unwrap().contains(SHA));
    let log = f.log_text();
    assert!(log.contains("saved to your User Overrides"), "{log}");
    assert!(
        f.remote.object("/upload/alpha/hello.txt").is_some(),
        "{log}"
    );
}

#[test]
fn a_rejected_host_key_ends_the_run_without_saving() {
    let mut f = fixture(Theme::FULL, (100, 30));
    f.remote.present_host_key(SHA, MD5);
    f.char('r');
    wait_for_prompt(&mut f);
    f.char('n');
    f.wait_idle();
    assert!(!f.user.exists());
    let last = f.tui.context().runner.last_run().unwrap();
    assert_eq!(last.result.exit_code.code(), 3);
}
