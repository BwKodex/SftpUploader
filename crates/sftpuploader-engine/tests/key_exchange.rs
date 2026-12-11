//! `sftp.key_exchange`: what a Run reports about the negotiated key exchange
//! (docs/spec/sftp-and-security.md, "Key exchange policy"), observed through
//! the run API with the fake remote.

use std::sync::Arc;

use sftpuploader_core::config::Config;
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::fakes::{FakeClock, FakeRemote, FakeSecrets, FakeSource, FakeSources};
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunRequest};
use time::macros::datetime;

fn config(key_exchange: Option<&str>) -> Config {
    let setting = key_exchange
        .map(|k| format!("key_exchange = \"{k}\"\n"))
        .unwrap_or_default();
    Config::from_toml_str(&format!(
        "[sftp]\nhost = \"sftp.example.invalid\"\nremote_root = \"/upload\"\n{setting}\n\
         [[source]]\nname = \"alpha\"\n"
    ))
    .unwrap()
}

/// Runs an upload against a fake server that negotiates `algorithm` and
/// returns the exit code and every event.
async fn run(algorithm: &str, key_exchange: Option<&str>) -> (ExitCode, Vec<RunEvent>) {
    let remote = FakeRemote::new();
    remote.negotiate_kex(algorithm);
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote),
        sources: Arc::new(FakeSources::new().with("alpha", FakeSource::new().file("a.txt", b"a"))),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    });
    let mut handle = engine.start(RunRequest::upload(config(key_exchange)));
    let mut events_rx = handle.events();
    let result = handle.join().await;
    let mut events = Vec::new();
    while let Some(event) = events_rx.recv().await {
        events.push(event);
    }
    (result.exit_code, events)
}

fn negotiated(events: &[RunEvent]) -> Vec<(String, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::KexNegotiated {
                algorithm,
                post_quantum,
            } => Some((algorithm.clone(), *post_quantum)),
            _ => None,
        })
        .collect()
}

fn warnings(events: &[RunEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Warning { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_hybrid_session_is_recorded_without_a_warning() {
    let (exit, events) = run("mlkem768x25519-sha256", None).await;

    assert_eq!(exit, ExitCode::Ok);
    assert_eq!(
        negotiated(&events),
        [("mlkem768x25519-sha256".to_owned(), true)]
    );
    assert_eq!(warnings(&events), Vec::<String>::new());
}

#[tokio::test]
async fn prefer_warns_when_the_session_is_classical() {
    let (exit, events) = run("curve25519-sha256", Some("prefer")).await;

    assert_eq!(exit, ExitCode::Ok, "a classical session still uploads");
    assert_eq!(
        negotiated(&events),
        [("curve25519-sha256".to_owned(), false)]
    );
    let warnings = warnings(&events);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("curve25519-sha256") && warnings[0].contains("post-quantum"),
        "{warnings:?}"
    );
}

#[tokio::test]
async fn prefer_is_the_default() {
    let (_, events) = run("curve25519-sha256", None).await;

    assert_eq!(warnings(&events).len(), 1);
}

#[tokio::test]
async fn classical_records_the_session_without_a_warning() {
    let (exit, events) = run("curve25519-sha256", Some("classical")).await;

    assert_eq!(exit, ExitCode::Ok);
    assert_eq!(
        negotiated(&events),
        [("curve25519-sha256".to_owned(), false)]
    );
    assert_eq!(warnings(&events), Vec::<String>::new());
}

#[tokio::test]
async fn every_hybrid_name_counts_as_post_quantum() {
    for name in [
        "mlkem768x25519-sha256",
        "mlkem768nistp256-sha256",
        "mlkem1024nistp384-sha384",
        "sntrup761x25519-sha512",
        "sntrup761x25519-sha512@openssh.com",
    ] {
        let (_, events) = run(name, None).await;
        assert_eq!(negotiated(&events), [(name.to_owned(), true)], "{name}");
    }
}
