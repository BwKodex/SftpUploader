//! The SFTP adapter against a real OpenSSH server in a container
//! (container tier: `cargo test --features container-tests`).

#![cfg(feature = "container-tests")]

#[path = "support/sftp_server.rs"]
mod sftp_server;

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use sftp_server::{PASSWORD, SftpServer};
use sftpuploader_core::config::Config;
use sftpuploader_core::run::ExitCode;
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::fakes::FakeSecrets;
use sftpuploader_engine::remote::{AckedBytes, Remote};
use sftpuploader_engine::secrets::names::SFTP_PASSWORD;
use sftpuploader_engine::sftp::{MAX_UNACKED_BYTES, SftpRemote};
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{Engine, EngineDeps, RunEvent, RunRequest, RunResult};
use tokio::io::AsyncRead;

fn deps(password: &str) -> EngineDeps {
    EngineDeps {
        remote: Arc::new(SftpRemote::new()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(FakeSecrets::new().with(SFTP_PASSWORD, password)),
    }
}

/// A Source directory `data` holding the given files.
fn source_dir(files: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, bytes) in files {
        let full = dir.path().join("data").join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, bytes).unwrap();
    }
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    dir
}

fn config(server: &SftpServer, dir: &Path, extra_sftp: &str) -> Config {
    let toml = format!(
        "{}{extra_sftp}\n[[source]]\nname = \"alpha\"\ndirectory = {}\n",
        server.sftp_toml("/upload"),
        toml_string(&dir.join("data")),
    );
    Config::from_toml_str(&toml).unwrap()
}

fn toml_string(path: &Path) -> String {
    format!("{:?}", path.to_string_lossy())
}

/// Runs an upload and returns its result and warning messages.
async fn run(deps: EngineDeps, config: Config) -> (RunResult, Vec<String>) {
    let mut handle = Engine::new(deps).start(RunRequest::upload(config));
    let mut events = handle.events();
    let result = handle.join().await;
    let mut warnings = Vec::new();
    while let Some(event) = events.recv().await {
        match event {
            RunEvent::Warning { message, .. } => warnings.push(message),
            RunEvent::FileOutcome {
                reason: Some(reason),
                path,
                ..
            } => warnings.push(format!("{path}: {reason}")),
            _ => {}
        }
    }
    (result, warnings)
}

fn manifest(server: &SftpServer) -> Value {
    serde_json::from_slice(&server.read("/upload/alpha/manifest.json")).unwrap()
}

fn manifest_sha256(manifest: &Value, path: &str) -> String {
    manifest["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["path"] == path)
        .unwrap_or_else(|| panic!("{path} in the Manifest: {manifest}"))["sha256"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_uploads_through_part_files_and_leaves_none_behind() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = source_dir(&[("hello.txt", b"hello world"), ("sub/deeper/empty.bin", b"")]);

    let (result, warnings) = run(deps(PASSWORD), config(&server, dir.path(), "")).await;

    assert_eq!(result.exit_code, ExitCode::Ok, "{warnings:?}");
    assert_eq!(
        server.files_under("/upload"),
        [
            "/upload/alpha/hello.txt",
            "/upload/alpha/manifest.json",
            "/upload/alpha/sub/deeper/empty.bin",
        ]
    );
    assert_eq!(server.read("/upload/alpha/hello.txt"), b"hello world");
}

/// Deterministic, incompressible-looking bytes (xorshift), so a 64 MiB file
/// needs no fixture on disk.
fn pseudo_random(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(len);
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn the_streamed_sha256_of_64_mib_equals_the_servers() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let big = pseudo_random(64 * 1024 * 1024 + 123, 27);
    let dir = source_dir(&[("big.bin", &big)]);

    let (result, warnings) = run(deps(PASSWORD), config(&server, dir.path(), "")).await;

    assert_eq!(result.exit_code, ExitCode::Ok, "{warnings:?}");
    let on_server = server.sha256("/upload/alpha/big.bin");
    assert_eq!(manifest_sha256(&manifest(&server), "big.bin"), on_server);
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_mode_writes_straight_to_the_final_name() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = source_dir(&[("hello.txt", b"hello world")]);
    let config = config(&server, dir.path(), "upload_strategy = \"direct\"\n");

    let (result, warnings) = run(deps(PASSWORD), config).await;

    assert_eq!(result.exit_code, ExitCode::Ok, "{warnings:?}");
    assert_eq!(server.read("/upload/alpha/hello.txt"), b"hello world");
    let manifest = manifest(&server);
    let node = &manifest["members"][0];
    assert_eq!(node["path"], "hello.txt");
    assert_eq!(node["directUpload"], true, "{manifest}");
    assert_eq!(
        manifest_sha256(&manifest, "hello.txt"),
        "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_matching_host_key_pin_is_accepted_in_either_spelling() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = source_dir(&[("hello.txt", b"hello world")]);
    let mut config = config(&server, dir.path(), "");
    // `ssh-keygen` prints unpadded base64; a padded, lower-case-prefixed
    // copy is the same key.
    let pinned = server.fingerprint().replacen("SHA256:", "sha256:", 1) + "=";
    config.sftp.host_key_fingerprint = Some(pinned);

    let (result, warnings) = run(deps(PASSWORD), config).await;

    assert_eq!(result.exit_code, ExitCode::Ok, "{warnings:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mismatched_host_key_is_refused_with_exit_3_before_anything_is_written() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = source_dir(&[("hello.txt", b"hello world")]);
    let mut config = config(&server, dir.path(), "");
    config.sftp.host_key_fingerprint =
        Some("SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU".into());

    let (result, warnings) = run(deps(PASSWORD), config).await;

    assert_eq!(result.exit_code, ExitCode::ConnectFailed);
    let presented = server.fingerprint();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("mismatch") && w.contains(&presented)),
        "the warning names the presented key: {warnings:?}"
    );
    assert!(server.files_under("/upload").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unpinned_host_key_is_refused_with_exit_3_naming_the_servers_fingerprint() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = source_dir(&[("hello.txt", b"hello world")]);
    let mut config = config(&server, dir.path(), "");
    config.sftp.host_key_fingerprint = None;

    let (result, warnings) = run(deps(PASSWORD), config).await;

    assert_eq!(result.exit_code, ExitCode::ConnectFailed);
    let presented = server.fingerprint();
    assert!(
        warnings.iter().any(|w| w.contains(&presented)),
        "{warnings:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_password_ends_the_run_with_exit_3() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = source_dir(&[("hello.txt", b"hello world")]);

    let (result, warnings) = run(deps("not-the-password"), config(&server, dir.path(), "")).await;

    assert_eq!(result.exit_code, ExitCode::ConnectFailed);
    assert!(
        warnings.iter().any(|w| w.contains("authentication failed")),
        "{warnings:?}"
    );
    assert!(
        !warnings.iter().any(|w| w.contains("not-the-password")),
        "the password never appears: {warnings:?}"
    );
}

/// Serves `data` in odd-sized reads and, each time it is asked for more,
/// records how far reading is ahead of the server's acknowledgements.
struct ProbingReader {
    data: Vec<u8>,
    pos: usize,
    acked: Arc<AckedBytes>,
    /// (bytes handed out so far, bytes acknowledged) at each read.
    samples: Vec<(u64, u64)>,
}

impl AsyncRead for ProbingReader {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = &mut *self;
        this.samples.push((this.pos as u64, this.acked.get()));
        let n = buf.remaining().min(7_001).min(this.data.len() - this.pos);
        buf.put_slice(&this.data[this.pos..this.pos + n]);
        this.pos += n;
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn acknowledged_bytes_rise_monotonically_within_a_bounded_window_to_the_object_size() {
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let config = config(&server, dir.path(), "");
    let secrets = FakeSecrets::new().with(SFTP_PASSWORD, PASSWORD);
    let mut session = SftpRemote::new()
        .connect(&config.sftp, &secrets)
        .await
        .expect("connects");
    let size = 8 * 1024 * 1024 + 5;
    let acked = Arc::new(AckedBytes::new());
    let mut reader = ProbingReader {
        data: pseudo_random(size, 3),
        pos: 0,
        acked: acked.clone(),
        samples: Vec::new(),
    };

    // Sample the counter as the progress meter would, while uploading.
    let sampler = {
        let acked = acked.clone();
        tokio::spawn(async move {
            let mut seen = Vec::new();
            loop {
                let value = acked.get();
                seen.push(value);
                if value == size as u64 {
                    return seen;
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
    };
    session
        .upload("/upload/progress.bin", &mut reader, &acked)
        .await
        .expect("uploads");
    let seen = tokio::time::timeout(std::time::Duration::from_secs(10), sampler)
        .await
        .expect("the counter reaches the object size")
        .unwrap();

    assert_eq!(
        acked.get(),
        size as u64,
        "the last value is the object size"
    );
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "monotonic");
    for &(read, acknowledged) in &reader.samples {
        assert!(acknowledged <= read, "never ahead of what was sent");
        assert!(
            read - acknowledged <= MAX_UNACKED_BYTES,
            "read {read} with only {acknowledged} acknowledged"
        );
    }
    assert!(
        reader
            .samples
            .iter()
            .any(|&(read, acknowledged)| acknowledged > 0 && acknowledged < read),
        "acknowledgements arrive while the upload is still reading"
    );
    assert_eq!(server.sha256("/upload/progress.bin"), {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(&reader.data))
    });
}

/// Streams `remaining` pseudo-random bytes without holding them, hashing
/// them as they are handed out.
#[cfg(feature = "scale-tests")]
struct GeneratedReader {
    remaining: u64,
    state: u64,
    hasher: sha2::Sha256,
}

#[cfg(feature = "scale-tests")]
impl AsyncRead for GeneratedReader {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        use sha2::Digest;
        let this = &mut *self;
        let mut chunk = [0u8; 8192];
        let n = (buf.remaining().min(chunk.len()) as u64).min(this.remaining) as usize;
        for word in chunk[..n].chunks_mut(8) {
            this.state ^= this.state << 13;
            this.state ^= this.state >> 7;
            this.state ^= this.state << 17;
            word.copy_from_slice(&this.state.to_le_bytes()[..word.len()]);
        }
        this.hasher.update(&chunk[..n]);
        buf.put_slice(&chunk[..n]);
        this.remaining -= n as u64;
        std::task::Poll::Ready(Ok(()))
    }
}

/// The 4 GiB hash proof: opt-in, needs both test-tier features and about
/// 4 GiB free in Docker (`--features container-tests,scale-tests`).
#[cfg(feature = "scale-tests")]
#[tokio::test(flavor = "multi_thread")]
async fn the_streamed_sha256_of_4_gib_equals_the_servers() {
    use sha2::Digest;
    let Some(server) = SftpServer::start() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let config = config(&server, dir.path(), "");
    let secrets = FakeSecrets::new().with(SFTP_PASSWORD, PASSWORD);
    let mut session = SftpRemote::new()
        .connect(&config.sftp, &secrets)
        .await
        .expect("connects");
    let size = 4 * 1024 * 1024 * 1024 + 7;
    let mut reader = GeneratedReader {
        remaining: size,
        state: 4,
        hasher: sha2::Sha256::new(),
    };
    let acked = AckedBytes::new();

    session
        .upload("/upload/huge.bin", &mut reader, &acked)
        .await
        .expect("uploads");

    assert_eq!(acked.get(), size);
    assert_eq!(
        server.sha256("/upload/huge.bin"),
        hex::encode(reader.hasher.finalize())
    );
}
