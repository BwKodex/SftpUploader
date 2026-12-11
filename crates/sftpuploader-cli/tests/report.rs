//! The Report of a past Run (History `J`/`C`): read from the Run History,
//! written as JSON or CSV under `report.file_name_pattern`.

use std::time::Duration;

use sftpuploader_cli::report::{Report, report_file_name};
use sftpuploader_core::config::ReportFormat;
use sftpuploader_engine::state::{RunFileRecord, RunRecord, RunStatus, StateStore};
use sftpuploader_engine::{FileOutcome, RunId, Totals};
use time::macros::datetime;

const RUN: &str = "0b5c6f9e-1d2a-4c3b-9e8f-7a6b5c4d3e2f";

fn store_with_a_run(dir: &std::path::Path) -> StateStore {
    let store = StateStore::open_in(dir).unwrap();
    let run_id = RunId::parse_str(RUN).unwrap();
    store.record_run_started(&RunRecord {
        run_id,
        mode: "upload".into(),
        retry_of: None,
        started_by: "tester".into(),
        machine: "host-a".into(),
        started_at: datetime!(2026-03-04 05:06:07 UTC),
        finished_at: None,
        status: RunStatus::Running,
        exit_code: None,
        totals: Totals::default(),
    });
    store.record_run_file(
        run_id,
        &RunFileRecord {
            source: "alpha".into(),
            relative_path: "a, \"quoted\".txt".into(),
            outcome: FileOutcome::Succeeded,
            reason: None,
            bytes_sent: Some(11),
            upload_time: Some(Duration::from_millis(250)),
        },
    );
    store.record_run_file(
        run_id,
        &RunFileRecord {
            source: "alpha".into(),
            relative_path: "zz-fail.txt".into(),
            outcome: FileOutcome::Failed,
            reason: Some("disk quota exceeded".into()),
            bytes_sent: None,
            upload_time: None,
        },
    );
    store.record_run_finished(
        run_id,
        datetime!(2026-03-04 05:07:00 UTC),
        1,
        Totals {
            succeeded: 1,
            skipped: 4,
            failed: 1,
        },
    );
    store.flush_blocking().unwrap();
    store
}

#[test]
fn json_report_has_the_run_summary_and_every_recorded_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with_a_run(dir.path());
    let report = Report::from_history(&store, RunId::parse_str(RUN).unwrap()).unwrap();
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "reportVersion": 1,
            "run": {
                "runId": RUN,
                "mode": "upload",
                "retryOf": null,
                "startedBy": "tester",
                "machine": "host-a",
                "startedAt": "2026-03-04T05:06:07Z",
                "finishedAt": "2026-03-04T05:07:00Z",
                "status": "finished",
                "exitCode": 1,
                "totals": {"succeeded": 1, "skipped": 4, "failed": 1}
            },
            "files": [
                {"source": "alpha", "path": "a, \"quoted\".txt", "outcome": "succeeded",
                 "reason": null, "bytesSent": 11, "uploadTimeMs": 250},
                {"source": "alpha", "path": "zz-fail.txt", "outcome": "failed",
                 "reason": "disk quota exceeded", "bytesSent": null, "uploadTimeMs": null}
            ],
            "toolFiles": []
        })
    );
}

#[test]
fn csv_report_has_one_row_per_file_with_quoting() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with_a_run(dir.path());
    let report = Report::from_history(&store, RunId::parse_str(RUN).unwrap()).unwrap();
    assert_eq!(
        report.to_csv(),
        "Kind,Source,Path,Outcome,Reason,BytesSent,UploadTimeMs\r\n\
         File,alpha,\"a, \"\"quoted\"\".txt\",succeeded,,11,250\r\n\
         File,alpha,zz-fail.txt,failed,disk quota exceeded,,\r\n"
    );
}

#[test]
fn unknown_run_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with_a_run(dir.path());
    let err = Report::from_history(&store, RunId::nil()).unwrap_err();
    assert!(err.to_string().contains("no Run"), "{err}");
}

#[test]
fn file_name_follows_the_pattern() {
    let id = RunId::parse_str(RUN).unwrap();
    assert_eq!(
        report_file_name("run-{runId}.{format}", id, ReportFormat::Csv),
        format!("run-{RUN}.csv")
    );
    assert_eq!(
        report_file_name("report_{runId}.{format}", id, ReportFormat::Json),
        format!("report_{RUN}.json")
    );
}
