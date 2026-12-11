//! `sftp.key_exchange` against a real OpenSSH server (container tier:
//! `cargo test --features container-tests`). The container's OpenSSH 10.3
//! offers hybrid post-quantum key exchanges by default; `KexAlgorithms
//! curve25519-sha256` turns it into a classical-only server.
//!
//! The last two tests answer the open questions of docs/spec (S02) against
//! the pinned russh directly: an error from the key-exchange completion hook
//! ends the connection before authentication, and rekeys run the same
//! restricted negotiation (and the completion hook) again.

#![cfg(feature = "container-tests")]

#[path = "support/sftp_server.rs"]
mod sftp_server;

use std::path::Path;
use std::sync::{Arc, Mutex};

use sftp_server::{PASSWORD, SftpServer, USER};
use sftpuploader_core::config::Config;
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::FakeSecrets;
use sftpuploader_engine::secrets::names::SFTP_PASSWORD;
use sftpuploader_engine::sftp::SftpRemote;
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunRequest};

const CLASSICAL_ONLY: &str = "KexAlgorithms curve25519-sha256";

struct Outcome {
    exit: ExitCode,
    negotiated: Vec<(String, bool)>,
    warnings: Vec<String>,
}

/// Uploads one file of `size` bytes with `key_exchange` set (or not).
async fn upload(server: &SftpServer, key_exchange: Option<&str>, size: usize) -> Outcome {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/a.bin"), vec![7u8; size]).unwrap();
    let setting = key_exchange
        .map(|k| format!("key_exchange = \"{k}\"\n"))
        .unwrap_or_default();
    let toml = format!(
        "{}{setting}\n[[source]]\nname = \"alpha\"\ndirectory = {}\n",
        server.sftp_toml("/upload"),
        toml_string(&dir.path().join("data")),
    );
    let deps = EngineDeps {
        remote: Arc::new(SftpRemote::new()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(FakeSecrets::new().with(SFTP_PASSWORD, PASSWORD)),
    };
    let mut handle =
        Engine::new(deps).start(RunRequest::upload(Config::from_toml_str(&toml).unwrap()));
    let mut events = handle.events();
    let result = handle.join().await;
    let mut outcome = Outcome {
        exit: result.exit_code,
        negotiated: Vec::new(),
        warnings: Vec::new(),
    };
    while let Some(event) = events.recv().await {
        match event {
            RunEvent::KexNegotiated {
                algorithm,
                post_quantum,
            } => outcome.negotiated.push((algorithm, post_quantum)),
            RunEvent::Warning { message, .. } => outcome.warnings.push(message),
            _ => {}
        }
    }
    outcome
}

fn toml_string(path: &Path) -> String {
    format!("{:?}", path.to_string_lossy())
}

#[tokio::test(flavor = "multi_thread")]
async fn prefer_negotiates_the_ml_kem_hybrid_with_a_hybrid_capable_server() {
    let Some(server) = SftpServer::start() else {
        return;
    };

    let outcome = upload(&server, None, 10).await;

    assert_eq!(outcome.exit, ExitCode::Ok, "{:?}", outcome.warnings);
    assert_eq!(
        outcome.negotiated,
        [("mlkem768x25519-sha256".to_owned(), true)]
    );
    assert_eq!(outcome.warnings, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn prefer_falls_back_to_classical_with_a_warning() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    server.configure_sshd(&[CLASSICAL_ONLY]);

    let outcome = upload(&server, Some("prefer"), 10).await;

    assert_eq!(outcome.exit, ExitCode::Ok, "{:?}", outcome.warnings);
    assert_eq!(
        outcome.negotiated,
        [("curve25519-sha256".to_owned(), false)]
    );
    assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
    assert!(server.exists("/upload/alpha/a.bin"));
}

#[tokio::test(flavor = "multi_thread")]
async fn require_is_refused_by_a_classical_only_server_with_exit_3() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    server.configure_sshd(&[CLASSICAL_ONLY]);

    let outcome = upload(&server, Some("require"), 10).await;

    assert_eq!(outcome.exit, ExitCode::ConnectFailed);
    assert_eq!(outcome.negotiated, Vec::new());
    assert!(
        outcome
            .warnings
            .iter()
            .any(|w| w.contains("post-quantum") && w.contains("require")),
        "{:?}",
        outcome.warnings
    );
    assert!(!server.exists("/upload/alpha"));
}

#[tokio::test(flavor = "multi_thread")]
async fn require_uploads_through_a_hybrid_session_across_rekeys() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    // The server rekeys after every 64 KiB; each rekey must stay hybrid.
    server.configure_sshd(&["RekeyLimit 64K"]);

    let outcome = upload(&server, Some("require"), 1024 * 1024).await;

    assert_eq!(outcome.exit, ExitCode::Ok, "{:?}", outcome.warnings);
    assert_eq!(
        outcome.negotiated,
        [("mlkem768x25519-sha256".to_owned(), true)]
    );
    assert_eq!(server.read("/upload/alpha/a.bin").len(), 1024 * 1024);
}

#[tokio::test(flavor = "multi_thread")]
async fn classical_does_not_offer_hybrids() {
    let Some(server) = SftpServer::start() else {
        return;
    };

    let outcome = upload(&server, Some("classical"), 10).await;

    assert_eq!(outcome.exit, ExitCode::Ok, "{:?}", outcome.warnings);
    assert_eq!(outcome.negotiated.len(), 1);
    let (algorithm, post_quantum) = &outcome.negotiated[0];
    assert!(!post_quantum, "{algorithm}");
    assert_eq!(outcome.warnings, Vec::<String>::new());
}

// ------------------------------------------------- S02: russh behaviour

/// A russh client handler that accepts any host key and records every
/// completed key exchange; optionally fails the first completion.
struct Recorder {
    kex: Arc<Mutex<Vec<String>>>,
    fail_kex_done: bool,
}

impl russh::client::Handler for Recorder {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }

    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        self.kex.lock().unwrap().push(names.kex.as_ref().to_owned());
        if self.fail_kex_done {
            return Err(russh::Error::Kex);
        }
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_from_the_key_exchange_hook_ends_the_connection_before_authentication() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let kex = Arc::new(Mutex::new(Vec::new()));
    let handler = Recorder {
        kex: kex.clone(),
        fail_kex_done: true,
    };

    let connected = russh::client::connect(
        Arc::new(russh::client::Config::default()),
        (server.host(), server.port()),
        handler,
    )
    .await;

    // `connect` returns no handle, so nothing can authenticate; the server
    // saw no authentication attempt either.
    assert!(connected.is_err());
    assert_eq!(kex.lock().unwrap().len(), 1, "the hook ran once");
    std::thread::sleep(std::time::Duration::from_millis(500));
    let log = server.exec(&["cat", "/config/logs/openssh/current"]);
    assert!(
        !log.contains(&format!("password for {USER}")),
        "the server saw an authentication attempt:\n{log}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rekeys_run_the_restricted_negotiation_again() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    server.configure_sshd(&["RekeyLimit 32K"]);
    let kex = Arc::new(Mutex::new(Vec::new()));
    let handler = Recorder {
        kex: kex.clone(),
        fail_kex_done: false,
    };
    let config = russh::client::Config {
        preferred: russh::Preferred::POST_QUANTUM,
        ..Default::default()
    };

    let mut ssh = russh::client::connect(Arc::new(config), (server.host(), server.port()), handler)
        .await
        .unwrap();
    assert!(
        ssh.authenticate_password(USER, PASSWORD)
            .await
            .unwrap()
            .success()
    );
    let mut channel = ssh.channel_open_session().await.unwrap();
    channel
        .exec(true, "head -c 1048576 /dev/zero")
        .await
        .unwrap();
    let mut received = 0;
    while let Some(msg) = channel.wait().await {
        match msg {
            russh::ChannelMsg::Data { data } => received += data.len(),
            russh::ChannelMsg::Eof | russh::ChannelMsg::Close => break,
            _ => {}
        }
    }

    assert_eq!(received, 1024 * 1024);
    let kex = kex.lock().unwrap().clone();
    assert!(kex.len() > 2, "the server rekeyed: {kex:?}");
    assert!(kex.iter().all(|k| k == "mlkem768x25519-sha256"), "{kex:?}");
}
