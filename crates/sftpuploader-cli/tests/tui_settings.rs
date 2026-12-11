//! The Settings page of the terminal UI: layered edits, one validated save,
//! overrides of a read-only Machine Config, Secrets, Sources and rules,
//! profiles, issues and the connection check.

mod tui_support;

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use sftpuploader_cli::tui::{PageId, Theme};
use tui_support::{Fixture, fixture};

fn settings(size: (u16, u16)) -> Fixture {
    let mut f = fixture(Theme::FULL, size);
    f.key(KeyCode::F(11));
    assert_eq!(f.tui.current_page(), PageId::Settings);
    f
}

fn ctrl(f: &mut Fixture, c: char) {
    f.tui.press(KeyCode::Char(c), KeyModifiers::CONTROL);
}

fn type_text(f: &mut Fixture, text: &str) {
    for c in text.chars() {
        f.char(c);
    }
}

/// Opens the field of the selected row, clears it, types `text`, Enter.
fn replace(f: &mut Fixture, text: &str) {
    f.key(KeyCode::Enter);
    ctrl(f, 'u');
    type_text(f, text);
    f.key(KeyCode::Enter);
}

fn section(f: &mut Fixture, steps: usize) {
    for _ in 0..steps {
        f.tui.press(KeyCode::PageDown, KeyModifiers::CONTROL);
    }
}

fn down(f: &mut Fixture, n: usize) {
    for _ in 0..n {
        f.key(KeyCode::Down);
    }
}

#[cfg(unix)]
fn make_read_only(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o444)).unwrap();
}

fn config_text(f: &Fixture) -> String {
    std::fs::read_to_string(&f.config).unwrap()
}

#[test]
fn destination_80x24() {
    let mut f = settings((80, 24));
    let screen = f.screen(80, 24);
    // The data paths are temp folders: keep them out of the snapshot.
    let screen: String = screen
        .lines()
        .map(|l| l.replace(&f.dir.path().display().to_string(), "<tmp>"))
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!(screen);
}

#[test]
fn an_edit_is_saved_with_ctrl_s_and_the_configuration_reloads() {
    let mut f = settings((100, 30));
    down(&mut f, 1); // sftp.port
    replace(&mut f, "2222");
    assert!(f.tui.context().runner.config().unwrap().sftp.port == 22);
    assert!(f.screen(100, 30).contains("unsaved changes"));
    ctrl(&mut f, 's');
    assert!(
        config_text(&f).contains("port = 2222"),
        "{}",
        config_text(&f)
    );
    assert_eq!(f.tui.context().runner.config().unwrap().sftp.port, 2222);
    let screen = f.screen(100, 30);
    assert!(screen.contains("saved: Machine Config"), "{screen}");
    assert!(!screen.contains("unsaved changes"));
}

#[test]
fn ctrl_r_discards_and_ctrl_q_asks_about_unsaved_settings() {
    let mut f = settings((100, 30));
    down(&mut f, 1);
    replace(&mut f, "2222");
    ctrl(&mut f, 'q');
    assert!(f.screen(100, 30).contains("Settings has unsaved changes"));
    f.char('n');
    ctrl(&mut f, 'r');
    assert!(!f.screen(100, 30).contains("unsaved changes"));
    assert!(f.screen(100, 30).contains("port"));
    ctrl(&mut f, 'q');
    assert!(f.tui.should_quit());
}

#[test]
fn an_invalid_value_is_refused_in_the_field() {
    let mut f = settings((100, 30));
    down(&mut f, 1);
    replace(&mut f, "70000");
    // The field stays open with the reason.
    assert!(f.tui.current_page() == PageId::Settings);
    let screen = f.screen(100, 30);
    assert!(screen.contains("out of range"), "{screen}");
    f.key(KeyCode::Esc);
    assert!(!f.screen(100, 30).contains("unsaved changes"));
}

#[cfg(unix)]
#[test]
fn edits_to_a_read_only_machine_config_become_revertible_user_overrides() {
    let mut f = tui_support::fixture_with(Theme::FULL, (100, 30), make_read_only);
    f.key(KeyCode::F(11));
    let before = config_text(&f);
    assert!(f.screen(100, 30).contains("edits become your overrides"));
    down(&mut f, 1);
    replace(&mut f, "2200");
    let screen = f.screen(100, 30);
    assert!(
        screen.contains("your override (machine: default)"),
        "{screen}"
    );
    ctrl(&mut f, 's');
    assert_eq!(config_text(&f), before);
    let user = std::fs::read_to_string(&f.user).unwrap();
    assert!(user.contains("port = 2200"), "{user}");
    assert_eq!(f.tui.context().runner.config().unwrap().sftp.port, 2200);

    f.key(KeyCode::Delete);
    assert!(f.screen(100, 30).contains("your override reverted"));
    ctrl(&mut f, 's');
    assert_eq!(f.tui.context().runner.config().unwrap().sftp.port, 22);
    assert!(!std::fs::read_to_string(&f.user).unwrap().contains("port"));
}

#[test]
fn locked_settings_are_shown_and_not_editable() {
    let mut f = settings((120, 30));
    // `state.path` is set by the `--data-dir` flag in the fixture.
    section(&mut f, 6); // Data Directory
    let screen = f.screen(120, 30);
    assert!(screen.contains("locked by --data-dir"), "{screen}");
    f.key(KeyCode::Enter);
    assert!(!f.tui.context().runner.config().is_none());
    let screen = f.screen(120, 30);
    assert!(screen.contains("is locked by --data-dir"), "{screen}");
}

#[test]
fn f4_lists_the_issues_and_a_save_with_errors_writes_nothing() {
    let mut f = settings((100, 30));
    section(&mut f, 2); // Sources
    f.char('a');
    type_text(&mut f, "mine");
    f.key(KeyCode::Enter);
    // In the new Source: no directory yet, so the result is invalid.
    let before = config_text(&f);
    ctrl(&mut f, 's');
    assert_eq!(config_text(&f), before);
    let screen = f.screen(100, 30);
    assert!(screen.contains("Issues"), "{screen}");
    assert!(screen.contains("source[mine].directory"), "{screen}");
    f.key(KeyCode::F(4));
    assert!(!f.screen(100, 30).contains("F4 or Esc closes"));
    f.key(KeyCode::F(4));
    assert!(f.screen(100, 30).contains("F4 or Esc closes"));
    f.key(KeyCode::Esc);
}

#[test]
fn secrets_show_names_and_state_only() {
    let mut f = settings((100, 30));
    section(&mut f, 1);
    let screen = f.screen(100, 30);
    assert!(screen.contains("SFTPUPLOADER_SFTP_PASSWORD"), "{screen}");
    assert!(screen.contains("unset"), "{screen}");
    f.key(KeyCode::Enter);
    type_text(&mut f, "hunter2-value");
    let screen = f.screen(100, 30);
    assert!(!screen.contains("hunter2"), "{screen}");
    assert!(screen.contains("*************"), "{screen}");
    f.key(KeyCode::Enter);
    let screen = f.screen(100, 30);
    assert!(!screen.contains("hunter2"), "{screen}");
    assert!(screen.contains(" set"), "{screen}");
    assert_eq!(
        f.tui
            .context()
            .secrets
            .status("SFTPUPLOADER_SFTP_PASSWORD")
            .state,
        sftpuploader_engine::secrets::SecretState::Set
    );
    assert!(!f.log_text().contains("hunter2"));
    f.key(KeyCode::Delete);
    assert_eq!(
        f.tui
            .context()
            .secrets
            .status("SFTPUPLOADER_SFTP_PASSWORD")
            .state,
        sftpuploader_engine::secrets::SecretState::Unset
    );
}

#[test]
fn a_users_own_source_with_a_rule_and_the_live_pattern_check() {
    let mut f = settings((100, 30));
    let data = f.dir.path().join("data");
    section(&mut f, 2);
    f.char('a');
    type_text(&mut f, "mine");
    f.key(KeyCode::Enter);
    // Source rows: type, enabled, directory, ...
    down(&mut f, 2);
    replace(&mut f, &data.display().to_string());
    // Rules row.
    let rules_at = sftpuploader_core::config::settings::SOURCE_SETTINGS
        .iter()
        .filter(|s| s.key != "name")
        .position(|s| s.key == "rules")
        .unwrap();
    f.key(KeyCode::Home);
    down(&mut f, rules_at);
    f.key(KeyCode::Enter);
    f.char('a');
    ctrl(&mut f, 'u');
    type_text(&mut f, "{ kind = \"ignore\", pattern = '\\.txt$' }");
    let screen = f.screen(100, 30);
    assert!(screen.contains("ok: matches 2 of 3 files"), "{screen}");
    assert!(!screen.contains("hello.txt"), "{screen}");
    f.key(KeyCode::Enter);
    ctrl(&mut f, 's');
    let text = config_text(&f);
    assert!(text.contains("name = \"mine\""), "{text}");
    assert!(text.contains("\\.txt$"), "{text}");
    let config = f.tui.context().runner.config().unwrap();
    let mine = config.source.iter().find(|s| s.name == "mine").unwrap();
    assert_eq!(mine.rules.len(), 1);
}

#[test]
fn a_bad_group_pattern_is_flagged_while_typing() {
    let mut f = settings((100, 30));
    section(&mut f, 2);
    f.key(KeyCode::Enter); // alpha
    let at = sftpuploader_core::config::settings::SOURCE_SETTINGS
        .iter()
        .filter(|s| s.key != "name")
        .position(|s| s.key == "group_pattern")
        .unwrap();
    down(&mut f, at);
    f.key(KeyCode::Enter);
    type_text(&mut f, "^(\\w+)/");
    let screen = f.screen(100, 30);
    assert!(screen.contains("needs a named capture"), "{screen}");
    ctrl(&mut f, 'u');
    type_text(&mut f, "^(?<group>[a-z]+)");
    let screen = f.screen(100, 30);
    assert!(screen.contains("ok: matches"), "{screen}");
    assert!(screen.contains("group(s)"), "{screen}");
}

#[test]
fn profiles_import_duplicate_edit_and_delete() {
    let mut f = settings((100, 30));
    let file = f.dir.path().join("night.toml");
    std::fs::write(
        &file,
        "name = \"night\"\nprofile_version = 1\ngroup_pattern = '^(?<group>[^/]+)/'\n",
    )
    .unwrap();
    section(&mut f, 3);
    f.char('i');
    ctrl(&mut f, 'u');
    type_text(&mut f, &file.display().to_string());
    f.key(KeyCode::Enter);
    let screen = f.screen(100, 30);
    assert!(screen.contains("imported profile night"), "{screen}");
    assert!(screen.contains("night"), "{screen}");
    f.char('d');
    ctrl(&mut f, 'u');
    type_text(&mut f, "day");
    f.key(KeyCode::Enter);
    let user_profiles = f.user.parent().unwrap().join("profiles");
    assert!(user_profiles.join("day.toml").exists());
    // Edit `day`: large_file_warn_mib, then save.
    f.key(KeyCode::Home);
    f.key(KeyCode::Enter);
    down(&mut f, 2);
    replace(&mut f, "512");
    assert!(f.tui.context().runner.config().is_some());
    f.key(KeyCode::Esc);
    assert!(f.screen(100, 30).contains("edited"));
    ctrl(&mut f, 's');
    let day = std::fs::read_to_string(user_profiles.join("day.toml")).unwrap();
    assert!(day.contains("large_file_warn_mib = 512"), "{day}");
    assert!(day.contains("profile_version = 2"), "{day}");
    f.key(KeyCode::Home);
    f.key(KeyCode::Delete);
    assert!(!user_profiles.join("day.toml").exists());
}

#[test]
fn f5_checks_the_connection() {
    let mut f = settings((100, 30));
    f.key(KeyCode::F(5));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let screen = f.screen(100, 30);
        if screen.contains("connected to sftp.example.invalid:22") {
            break;
        }
        assert!(Instant::now() < deadline, "{screen}");
        std::thread::sleep(Duration::from_millis(5));
    }
    f.remote.refuse_connections("connection refused");
    f.key(KeyCode::F(5));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let screen = f.screen(100, 30);
        if screen.contains("cannot connect") {
            assert!(screen.contains("connection refused"), "{screen}");
            break;
        }
        assert!(Instant::now() < deadline, "{screen}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn sections_cover_the_spec_and_there_is_no_appearance_page() {
    let mut f = settings((100, 30));
    let screen = f.screen(100, 30);
    for title in [
        "Destination",
        "Secrets",
        "Sources",
        "Profiles",
        "Upload",
        "Manifest",
        "Data Directory",
        "Reports and logs",
    ] {
        assert!(screen.contains(title), "{title}\n{screen}");
    }
    assert!(!screen.contains("Appearance"));
    for _ in 0..8 {
        section(&mut f, 1);
        assert!(!f.screen(100, 30).contains("ui.theme"));
    }
}

#[test]
fn the_help_tip_of_rules_explains_the_kinds() {
    let mut f = settings((100, 30));
    section(&mut f, 2);
    f.key(KeyCode::Enter);
    let rules_at = sftpuploader_core::config::settings::SOURCE_SETTINGS
        .iter()
        .filter(|s| s.key != "name")
        .position(|s| s.key == "rules")
        .unwrap();
    down(&mut f, rules_at);
    f.char('?');
    assert_eq!(f.tui.tip().unwrap().title, "Rule kinds");
}
