//! The terminal UI Help page, the `?` tips and the Plan Summary view
//! (`P`) and export (`E`) on the Upload page.

mod tui_support;

use std::path::Path;

use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use sftpuploader_cli::tui::help::GUI_TOOLTIPS;
use sftpuploader_cli::tui::{PageId, Theme};
use tui_support::fixture;

#[test]
fn help_page_lists_topics_and_opens_on_keys() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.key(KeyCode::F(12));
    assert_eq!(f.tui.current_page(), PageId::Help);
    insta::assert_snapshot!("help_keys_80x24", f.screen(80, 24));
}

#[test]
fn keys_topic_lists_every_key_hint_of_every_page() {
    let mut f = fixture(Theme::FULL, (120, 60));
    // Each page's hint line, read off the screen, must be in the Keys topic.
    let mut hints = Vec::new();
    for page in [9, 10, 11, 12] {
        f.key(KeyCode::F(page));
        let screen = f.screen(400, 60);
        let last = screen.lines().rfind(|l| !l.trim().is_empty()).unwrap();
        hints.push(last.trim().to_owned());
    }
    f.key(KeyCode::F(12));
    let keys = f.screen(120, 60);
    for line in &hints {
        // `R run  D dry run ...`: every key token of the hint line.
        for pair in line.split("  ").map(str::trim).filter(|p| !p.is_empty()) {
            let key = pair.split_whitespace().next().unwrap();
            assert!(
                keys.contains(&format!("│  {key} ")),
                "Keys topic misses {key:?} (from {line:?}):\n{keys}"
            );
        }
    }
    assert!(keys.contains("Ctrl") || keys.contains("^Q"));
    assert!(keys.contains("F9-F12"));
}

#[test]
fn help_topics_scroll_and_switch() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.key(KeyCode::F(12));
    for _ in 0..4 {
        f.key(KeyCode::Down);
    }
    let screen = f.screen(80, 24);
    assert!(screen.contains("Scheduling uploads"), "{screen}");
    f.key(KeyCode::PageDown);
    assert!(!f.screen(80, 24).contains("Scheduling uploads"));
    f.key(KeyCode::Home);
    assert!(f.screen(80, 24).contains("Scheduling uploads"));
}

#[test]
fn question_mark_shows_the_selected_sources_policy_tooltip() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char('?');
    let tip = f.tui.tip().expect("a tip").clone();
    assert!(tip.title.contains("alpha"), "{tip:?}");
    assert!(tip.text.starts_with("Upload as-is (default)"), "{tip:?}");
    insta::assert_snapshot!("tip_policy_80x24", f.screen(80, 24));
    // Any key closes it, and does nothing else.
    f.char('r');
    assert!(f.tui.tip().is_none());
    assert!(!f.tui.context().runner.is_running());
}

#[test]
fn question_mark_on_other_pages_explains_the_page() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.key(KeyCode::F(10));
    f.char('?');
    assert_eq!(f.tui.tip().unwrap().title, "History");
    f.key(KeyCode::Esc);
    f.key(KeyCode::F(12));
    f.char('?');
    assert_eq!(f.tui.tip().unwrap().title, "Help");
}

/// The `?` tips that mirror GUI tooltips use the GUI's words.
#[test]
fn tooltips_match_the_gui_text() {
    let gui = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gui/src");
    let mut sources = String::new();
    collect(&gui, &mut sources);
    for tip in GUI_TOOLTIPS {
        assert!(
            sources.contains(tip.text),
            "GUI has no tooltip {:?}",
            tip.text
        );
    }
}

fn collect(dir: &Path, out: &mut String) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "ts" || e == "tsx") {
            out.push_str(&std::fs::read_to_string(&path).unwrap());
        }
    }
}

#[test]
fn p_without_a_dry_run_says_how_to_get_one() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char('p');
    assert!(
        f.log_text().contains("no Plan Summary yet"),
        "{}",
        f.log_text()
    );
    f.char('e');
    assert!(!f.tui.context().runner.is_running());
}

#[test]
fn p_shows_the_plan_summary_of_the_last_dry_run() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char('d');
    f.wait_idle();
    f.char('p');
    insta::assert_snapshot!("plan_view_80x24", f.screen(80, 24));
    f.char('?');
    assert_eq!(f.tui.tip().unwrap().title, "Plan Summary");
    f.key(KeyCode::Esc);
    // P again returns to the file table.
    f.char('p');
    assert!(f.screen(80, 24).contains("1 All"));
}

#[test]
fn e_exports_the_plan_summary_to_the_typed_path() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char('d');
    f.wait_idle();
    f.char('e');
    let screen = f.screen(80, 24);
    assert!(screen.contains("plan-summary-"), "{screen}");
    // While typing, letters are text, not commands (r would start a Run).
    f.tui.press(KeyCode::Char('u'), KeyModifiers::CONTROL);
    let target = f.dir.path().join("out").join("plan.json");
    for c in target.to_string_lossy().chars() {
        f.char(c);
    }
    // `?` is typed as text too, not opened as help (erased again: Windows
    // refuses it in file names).
    f.char('?');
    assert!(f.tui.tip().is_none());
    f.key(KeyCode::Backspace);
    assert!(!f.tui.context().runner.is_running());
    f.key(KeyCode::Enter);
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(json["summaryVersion"], 1);
    assert_eq!(json["sources"][0]["source"], "alpha");
    assert!(
        f.log_text().contains("Plan Summary written"),
        "{}",
        f.log_text()
    );
}

#[test]
fn e_prompt_completes_paths_with_tab_and_esc_cancels() {
    let mut f = fixture(Theme::FULL, (80, 24));
    std::fs::create_dir_all(f.dir.path().join("exports-folder")).unwrap();
    f.char('d');
    f.wait_idle();
    f.char('e');
    f.tui.press(KeyCode::Char('u'), KeyModifiers::CONTROL);
    let partial = f
        .dir
        .path()
        .join("exports-f")
        .to_string_lossy()
        .into_owned();
    for c in partial.chars() {
        f.char(c);
    }
    f.key(KeyCode::Tab);
    let completed = format!("exports-folder{}", std::path::MAIN_SEPARATOR);
    let screen = f.screen(200, 24);
    assert!(screen.contains(&completed), "{screen}");
    f.key(KeyCode::Esc);
    assert!(!f.screen(200, 24).contains(&completed));
    // Keys are commands again.
    f.char('p');
    assert!(f.screen(80, 24).contains("Plan Summary"));
}
