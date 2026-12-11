//! The first-connection host-key prompt (docs/spec/sftp-and-security.md,
//! "Host keys"): with no `sftp.host_key_fingerprint`, a Run that connects
//! asks the surface's decider; accepting connects with the key pinned,
//! rejecting ends the Run with exit 3. Observed through the run API with the
//! fake remote and the reusable [`HostKeyPrompts`] decider.

use std::sync::Arc;
use std::time::Duration;

use sftpuploader_core::config::Config;
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::host_key::{HostKeyDecision, HostKeyPrompts, HostKeyQuestion};
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunHandle, RunMode, RunRequest};
use time::macros::datetime;

const SHA256: &str = "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU";
const MD5: &str = "MD5:d4:1d:8c:d9:8f:00:b2:04:e9:80:09:98:ec:f8:42:7e";

fn config(pin: Option<&str>) -> Config {
    let pin = pin
        .map(|p| format!("host_key_fingerprint = \"{p}\"\n"))
        .unwrap_or_default();
    Config::from_toml_str(&format!(
        "[sftp]\nhost = \"sftp.example.invalid\"\nport = 2222\nremote_root = \"/upload\"\n{pin}\n\
         [[source]]\nname = \"alpha\"\n"
    ))
    .unwrap()
}

fn remote() -> FakeRemote {
    let remote = FakeRemote::new();
    remote.present_host_key(SHA256, MD5);
    remote
}

fn engine(remote: &FakeRemote, prompts: Option<&HostKeyPrompts>) -> Engine {
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(FakeSources::new().with("alpha", FakeSource::new().file("a.txt", b"a"))),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    });
    match prompts {
        Some(prompts) => engine.with_host_key_decider(Arc::new(prompts.clone())),
        None => engine,
    }
}

/// Waits until the Run asks about the host key.
async fn question(prompts: &HostKeyPrompts) -> HostKeyQuestion {
    for _ in 0..2000 {
        if let Some(q) = prompts.pending() {
            return q;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the Run never asked about the host key");
}

async fn finish(mut handle: RunHandle) -> (ExitCode, Vec<RunEvent>) {
    let mut events_rx = handle.events();
    let result = handle.join().await;
    let mut events = Vec::new();
    while let Some(event) = events_rx.recv().await {
        events.push(event);
    }
    (result.exit_code, events)
}

fn host_key_events(events: &[RunEvent]) -> Vec<RunEvent> {
    events
        .iter()
        .filter(|e| {
            matches!(
                e,
                RunEvent::HostKeyPrompt { .. } | RunEvent::HostKeyDecided { .. }
            )
        })
        .cloned()
        .collect()
}

#[tokio::test]
async fn accepting_an_unknown_host_key_connects_with_it_pinned() {
    let remote = remote();
    let prompts = HostKeyPrompts::new();
    let handle = engine(&remote, Some(&prompts)).start(RunRequest::upload(config(None)));
    let run_id = handle.run_id();

    let asked = question(&prompts).await;
    assert_eq!(
        asked,
        HostKeyQuestion {
            run_id,
            host: "sftp.example.invalid".into(),
            port: 2222,
            sha256: SHA256.into(),
            md5: MD5.into(),
        }
    );
    assert!(prompts.answer(run_id, HostKeyDecision::Accept));
    let (exit, events) = finish(handle).await;

    assert_eq!(exit, ExitCode::Ok, "{events:#?}");
    assert_eq!(
        remote.object("/upload/alpha/a.txt").as_deref(),
        Some(&b"a"[..])
    );
    let pins: Vec<Option<String>> = remote
        .destinations()
        .into_iter()
        .map(|d| d.host_key_fingerprint)
        .collect();
    assert_eq!(pins, [None, Some(SHA256.to_owned())]);
    assert_eq!(
        host_key_events(&events),
        [
            RunEvent::HostKeyPrompt {
                host: "sftp.example.invalid".into(),
                port: 2222,
                sha256: SHA256.into(),
                md5: MD5.into(),
            },
            RunEvent::HostKeyDecided { accepted: true },
        ]
    );
    assert_eq!(prompts.pending(), None);
}

#[tokio::test]
async fn rejecting_an_unknown_host_key_ends_the_run_with_exit_3() {
    let remote = remote();
    let prompts = HostKeyPrompts::new();
    let handle = engine(&remote, Some(&prompts)).start(RunRequest::upload(config(None)));
    let run_id = handle.run_id();

    question(&prompts).await;
    assert!(prompts.answer(run_id, HostKeyDecision::Reject));
    let (exit, events) = finish(handle).await;

    assert_eq!(exit, ExitCode::ConnectFailed);
    assert_eq!(remote.paths(), Vec::<String>::new());
    assert_eq!(remote.destinations().len(), 1, "no second connection");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, RunEvent::HostKeyDecided { accepted: false })),
        "{events:#?}"
    );
}

#[tokio::test]
async fn without_a_decider_an_unknown_host_key_is_refused_naming_its_fingerprint() {
    let remote = remote();
    let (exit, events) =
        finish(engine(&remote, None).start(RunRequest::upload(config(None)))).await;

    assert_eq!(exit, ExitCode::ConnectFailed);
    assert_eq!(host_key_events(&events), []);
    assert!(
        events.iter().any(|e| matches!(
            e,
            RunEvent::Warning { message, .. } if message.contains(SHA256)
        )),
        "{events:#?}"
    );
}

#[tokio::test]
async fn a_pinned_host_key_is_never_asked_about() {
    let remote = remote();
    let prompts = HostKeyPrompts::new();
    let (exit, events) =
        finish(engine(&remote, Some(&prompts)).start(RunRequest::upload(config(Some(MD5))))).await;

    assert_eq!(exit, ExitCode::Ok, "{events:#?}");
    assert_eq!(host_key_events(&events), []);
}

#[tokio::test]
async fn a_mismatched_pin_is_refused_without_asking() {
    let remote = remote();
    remote.present_host_key(
        "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "MD5:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00:00",
    );
    let prompts = HostKeyPrompts::new();
    let (exit, events) =
        finish(engine(&remote, Some(&prompts)).start(RunRequest::upload(config(Some(SHA256)))))
            .await;

    assert_eq!(exit, ExitCode::ConnectFailed);
    assert_eq!(host_key_events(&events), []);
}

#[tokio::test]
async fn a_dry_run_never_asks() {
    let remote = remote();
    let prompts = HostKeyPrompts::new();
    let mut request = RunRequest::upload(config(None));
    request.mode = RunMode::DryRun;
    let (exit, events) = finish(engine(&remote, Some(&prompts)).start(request)).await;

    assert_eq!(exit, ExitCode::Ok, "{events:#?}");
    assert_eq!(host_key_events(&events), []);
    assert_eq!(remote.connections(), 0);
}

#[tokio::test]
async fn cancelling_while_asked_ends_the_run_and_withdraws_the_question() {
    let remote = remote();
    let prompts = HostKeyPrompts::new();
    let handle = engine(&remote, Some(&prompts)).start(RunRequest::upload(config(None)));
    let run_id = handle.run_id();

    question(&prompts).await;
    handle.cancel();
    let (exit, _) = finish(handle).await;

    assert_eq!(exit, ExitCode::Cancelled);
    assert_eq!(prompts.pending(), None);
    assert!(!prompts.answer(run_id, HostKeyDecision::Accept));
}

#[tokio::test]
async fn an_answer_for_another_run_is_ignored() {
    let remote = remote();
    let prompts = HostKeyPrompts::new();
    let handle = engine(&remote, Some(&prompts)).start(RunRequest::upload(config(None)));
    let run_id = handle.run_id();

    question(&prompts).await;
    assert!(!prompts.answer(uuid::Uuid::new_v4(), HostKeyDecision::Accept));
    assert!(prompts.pending().is_some(), "still asked");
    prompts.answer(run_id, HostKeyDecision::Reject);
    let (exit, _) = finish(handle).await;
    assert_eq!(exit, ExitCode::ConnectFailed);
}
