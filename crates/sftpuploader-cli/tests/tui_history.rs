//! The terminal UI History page: Runs of every account sharing the Data
//! Directory, the Live and Mine filters, request-cancel, retry of failed
//! files and Report export.

mod tui_support;

use std::path::Path;

use ratatui::crossterm::event::KeyCode;
use sftpuploader_cli::tui::{PageId, Theme};
use sftpuploader_engine::state::{RunFileRecord, RunRecord, RunStatus, StateStore};
use sftpuploader_engine::{FileOutcome, RunId, RunMode, Totals};
use time::OffsetDateTime;
use time::macros::datetime;
use tui_support::fixture;

const OTHERS_LIVE: &str = "11111111-1111-4111-8111-111111111111";
const SCHEDULED: &str = "22222222-2222-4222-8222-222222222222";

fn id(text: &str) -> RunId {
    RunId::parse_str(text).unwrap()
}

/// A Running Run of another account (on another machine) and a finished
/// scheduled Run with one failed file.
fn seed(state: &Path) {
    let store = StateStore::open_in(state).unwrap();
    store.record_run_started(&record(
        SCHEDULED,
        "svc-scheduler",
        datetime!(2026-03-04 02:00:00 UTC),
    ));
    for (path, outcome, reason) in [
        ("plate-01.tif", FileOutcome::Succeeded, None),
        (
            "plate-02.tif",
            FileOutcome::Failed,
            Some("connection reset"),
        ),
    ] {
        store.record_run_file(
            id(SCHEDULED),
            &RunFileRecord {
                source: "alpha".into(),
                relative_path: path.into(),
                outcome,
                reason: reason.map(str::to_owned),
                bytes_sent: (outcome == FileOutcome::Succeeded).then_some(2048),
                upload_time: None,
            },
        );
    }
    store.record_run_finished(
        id(SCHEDULED),
        datetime!(2026-03-04 02:01:00 UTC),
        1,
        Totals {
            succeeded: 1,
            skipped: 3,
            failed: 1,
        },
    );
    store.record_run_started(&record(
        OTHERS_LIVE,
        "operator",
        datetime!(2026-03-04 09:30:00 UTC),
    ));
    store.flush_blocking().unwrap();
}

fn record(run_id: &str, by: &str, at: OffsetDateTime) -> RunRecord {
    RunRecord {
        run_id: id(run_id),
        mode: "upload".into(),
        retry_of: None,
        started_by: by.into(),
        machine: "host-b".into(),
        started_at: at,
        finished_at: None,
        status: RunStatus::Running,
        exit_code: None,
        totals: Totals::default(),
    }
}

fn history() -> tui_support::Fixture {
    let mut f = fixture(Theme::FULL, (80, 24));
    seed(&f.state);
    f.key(KeyCode::F(10));
    assert_eq!(f.tui.current_page(), PageId::History);
    f
}

#[test]
fn lists_runs_of_every_account_with_the_selected_runs_report() {
    let mut f = history();
    insta::assert_snapshot!("history_80x24", f.screen(80, 24));
    // Down selects the scheduled Run: its files show below.
    f.key(KeyCode::Down);
    let screen = f.screen(80, 24);
    assert!(screen.contains("✗ alpha/plate-02.tif"), "{screen}");
    assert!(screen.contains("connection reset"), "{screen}");
    insta::assert_snapshot!("history_selected_80x24", screen);
}

#[test]
fn live_filter_shows_running_runs_and_f_failed_only() {
    let mut f = history();
    f.char('2');
    let screen = f.screen(80, 24);
    assert!(screen.contains("operator@host-b"), "{screen}");
    assert!(!screen.contains("svc-scheduler"), "{screen}");
    f.char('1');
    f.char('f');
    let screen = f.screen(80, 24);
    assert!(!screen.contains("operator@host-b"), "{screen}");
    assert!(screen.contains("svc-scheduler"), "{screen}");
    // Mine: Runs of this account only (none of the seeded ones).
    f.char('f');
    f.char('3');
    let screen = f.screen(80, 24);
    assert!(!screen.contains("svc-scheduler"), "{screen}");
    assert!(!screen.contains("operator"), "{screen}");
}

#[test]
fn x_requests_cancel_of_another_process_run() {
    let mut f = history();
    // The newest Run (the other account's live one) is selected first.
    f.char('x');
    let store = StateStore::open_in(&f.state).unwrap();
    assert!(store.cancel_requested(id(OTHERS_LIVE)).unwrap());
    assert!(
        f.screen(80, 24).contains("cancel requested"),
        "{}",
        f.screen(80, 24)
    );
    // A finished Run cannot be cancelled.
    f.key(KeyCode::Down);
    f.char('x');
    assert!(!store.cancel_requested(id(SCHEDULED)).unwrap());
}

#[test]
fn r_retries_the_failed_files_of_the_selected_run() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.char('r');
    f.wait_idle();
    let failed_run = f.tui.context().runner.last_run().unwrap().result.run_id;
    f.key(KeyCode::F(10));
    // The Run just made is the newest one.
    assert!(f.screen(80, 24).contains("✗ alpha/zz-fail.txt"));
    f.char('r');
    assert!(f.tui.context().runner.is_running());
    f.wait_idle();
    assert_eq!(
        f.tui.context().runner.last_run().unwrap().mode,
        RunMode::Retry {
            retry_of: failed_run
        }
    );
    // The retry Run appears after it ended.
    let screen = f.screen(80, 24);
    assert!(screen.contains("retry"), "{screen}");
}

#[test]
fn r_refuses_a_run_still_running() {
    let mut f = history();
    f.char('r');
    assert!(!f.tui.context().runner.is_running());
    assert!(f.log_text().contains("still running"), "{}", f.log_text());
}

#[test]
fn j_and_c_export_the_selected_runs_report() {
    let mut f = history();
    f.key(KeyCode::Down);
    f.char('j');
    f.char('c');
    let reports = f.state.join("reports");
    let json = std::fs::read_to_string(reports.join(format!("run-{SCHEDULED}.json"))).unwrap();
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["run"]["startedBy"], "svc-scheduler");
    let csv = std::fs::read_to_string(reports.join(format!("run-{SCHEDULED}.csv"))).unwrap();
    assert!(csv.contains("File,alpha,plate-02.tif,failed,connection reset"));
    assert!(f.screen(80, 24).contains("Report written"));
}

#[test]
fn f5_reloads_runs_another_process_recorded() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.key(KeyCode::F(10));
    assert!(f.screen(80, 24).contains("No Runs"));
    seed(&f.state);
    f.key(KeyCode::F(5));
    let screen = f.screen(80, 24);
    assert!(screen.contains("operator@host-b"), "{screen}");
}

#[test]
fn history_refreshes_while_a_run_of_this_tui_runs() {
    let mut f = fixture(Theme::FULL, (80, 24));
    f.key(KeyCode::F(10));
    f.screen(80, 24);
    f.key(KeyCode::F(9));
    f.char('r');
    f.key(KeyCode::F(10));
    f.wait_idle();
    // The finished Run is listed without F5.
    let screen = f.screen(80, 24);
    assert!(screen.contains("✗ alpha/zz-fail.txt"), "{screen}");
}
