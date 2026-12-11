//! Heap targets of a Run over a large Source (docs/spec/delivery.md, scale
//! tier; docs/spec/state-secrets-config.md): the engine holds at or below
//! about 1.5 KB per file, an incremental Run costs about 1,400 bytes per file,
//! and the Manifest of a 100,000-file Source is streamed within about 20 MB.
//!
//! Heap is measured by a counting global allocator; the Source and Remote are
//! test adapters that hold nothing per file, so what the counter sees is the
//! engine. Run with `--features scale-tests`.
#![cfg(feature = "scale-tests")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use peak_alloc::PeakAlloc;
use sftpuploader_core::config::{Config, SftpConfig, SourceConfig};
use sftpuploader_engine::fakes::{FakeClock, FakeSecrets};
use sftpuploader_engine::remote::{
    AckedBytes, CommandOutput, Remote, RemoteError, RemoteErrorKind, RemoteFileInfo, RemoteSession,
};
use sftpuploader_engine::secrets::SecretProvider;
use sftpuploader_engine::source::{Source, SourceError, SourceFactory, SourceFile};
use sftpuploader_engine::state::StateStore;
use sftpuploader_engine::{Engine, EngineDeps, ExitCode, RunRequest, RunResult};
use time::OffsetDateTime;
use time::macros::datetime;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

#[global_allocator]
static HEAP: PeakAlloc = PeakAlloc;

/// The heap counter is process-wide: one measurement at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const FILES: usize = 100_000;
const CONTENT: &[u8] = b"tiny";
const MODIFIED: OffsetDateTime = datetime!(2026-01-01 00:00:00 UTC);

const CONFIG: &str = "[sftp]\nhost = \"sftp.example.invalid\"\nremote_root = \"/upload\"\n\n\
                      [[source]]\nname = \"alpha\"\n";

fn path_of(i: usize) -> String {
    format!("dir{:03}/sub{:02}/file{i:06}.dat", i % 1000, i % 7)
}

/// `FILES` tiny files, generated on demand: nothing per file lives here.
struct SyntheticSource;

#[async_trait]
impl Source for SyntheticSource {
    async fn list(&self) -> Result<Vec<SourceFile>, SourceError> {
        Ok((0..FILES)
            .map(|i| SourceFile {
                relative_path: path_of(i),
                size: CONTENT.len() as u64,
                modified: MODIFIED,
                etag: None,
            })
            .collect())
    }

    async fn stat(&self, relative_path: &str) -> Result<Option<SourceFile>, SourceError> {
        Ok(Some(SourceFile {
            relative_path: relative_path.to_owned(),
            size: CONTENT.len() as u64,
            modified: MODIFIED,
            etag: None,
        }))
    }

    async fn open_read(
        &self,
        _relative_path: &str,
    ) -> Result<Box<dyn AsyncRead + Send + Unpin>, SourceError> {
        Ok(Box::new(CONTENT))
    }
}

impl SourceFactory for SyntheticSource {
    fn open(
        &self,
        _config: &SourceConfig,
        _secrets: &dyn SecretProvider,
    ) -> Result<Arc<dyn Source>, SourceError> {
        Ok(Arc::new(SyntheticSource))
    }
}

/// Accepts everything and keeps nothing. With `measure_manifest` it measures
/// the heap the Manifest costs: from the end of the last other upload to the
/// end of the Manifest's.
#[derive(Clone, Default)]
struct NullRemote {
    measure_manifest: bool,
    manifest_bytes: Arc<AtomicUsize>,
    heap_before_manifest: Arc<AtomicUsize>,
    /// Peak heap above `heap_before_manifest` while the Manifest was written.
    manifest_heap: Arc<AtomicUsize>,
}

#[async_trait]
impl Remote for NullRemote {
    async fn connect(
        &self,
        _destination: &SftpConfig,
        _secrets: &dyn SecretProvider,
    ) -> Result<Box<dyn RemoteSession>, RemoteError> {
        Ok(Box::new(self.clone()))
    }
}

#[async_trait]
impl RemoteSession for NullRemote {
    async fn ensure_dir(&mut self, _path: &str) -> Result<(), RemoteError> {
        Ok(())
    }

    async fn upload(
        &mut self,
        path: &str,
        content: &mut (dyn AsyncRead + Send + Unpin),
        acked: &AckedBytes,
    ) -> Result<(), RemoteError> {
        let mut buf = [0u8; 8192];
        let mut total = 0u64;
        loop {
            let n = content
                .read(&mut buf)
                .await
                .map_err(|e| RemoteError::failed(e.to_string()))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            acked.set(total);
        }
        if !self.measure_manifest || self.manifest_bytes.load(Ordering::SeqCst) > 0 {
            return Ok(());
        }
        if path.contains("manifest.json") {
            self.manifest_bytes.store(total as usize, Ordering::SeqCst);
            let before = self.heap_before_manifest.load(Ordering::SeqCst);
            self.manifest_heap
                .store(HEAP.peak_usage().saturating_sub(before), Ordering::SeqCst);
        } else {
            self.heap_before_manifest
                .store(HEAP.current_usage(), Ordering::SeqCst);
            HEAP.reset_peak_usage();
        }
        Ok(())
    }

    async fn rename(
        &mut self,
        _from: &str,
        _to: &str,
        _overwrite: bool,
    ) -> Result<(), RemoteError> {
        Ok(())
    }

    async fn delete(&mut self, _path: &str) -> Result<(), RemoteError> {
        Ok(())
    }

    async fn stat(&mut self, _path: &str) -> Result<Option<RemoteFileInfo>, RemoteError> {
        Ok(None)
    }

    async fn read(
        &mut self,
        _path: &str,
        _sink: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<(), RemoteError> {
        Err(RemoteError::denied("keeps nothing"))
    }

    async fn run_command(&mut self, _command: &str) -> Result<CommandOutput, RemoteError> {
        Err(RemoteError::new(
            RemoteErrorKind::Unsupported,
            "no commands",
        ))
    }
}

struct World {
    engine: Engine,
    remote: NullRemote,
    _dir: tempfile::TempDir,
}

fn world(remote: NullRemote) -> World {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineDeps {
        remote: Arc::new(remote.clone()),
        sources: Arc::new(SyntheticSource),
        clock: Arc::new(FakeClock::at(datetime!(2026-12-11 10:00:00 UTC))),
        secrets: Arc::new(FakeSecrets::new()),
    })
    .with_state(StateStore::open_in(dir.path()).unwrap());
    World {
        engine,
        remote,
        _dir: dir,
    }
}

/// Runs an upload while a surface drains its events, as every surface does.
/// Returns the result and the peak heap above the heap before the Run.
async fn measured_run(engine: &Engine) -> (RunResult, usize) {
    let config = Config::from_toml_str(CONFIG).unwrap();
    let baseline = HEAP.current_usage();
    HEAP.reset_peak_usage();
    let mut handle = engine.start(RunRequest::upload(config));
    let mut events = handle.events();
    let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
    let result = handle.join().await;
    drain.await.unwrap();
    (result, HEAP.peak_usage().saturating_sub(baseline))
}

fn per_file(bytes: usize) -> usize {
    bytes / FILES
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_run_holds_at_most_about_1_5_kb_per_file() {
    let _serial = SERIAL.lock().await;
    let w = world(NullRemote::default());
    let (result, peak) = measured_run(&w.engine).await;

    assert_eq!(result.exit_code, ExitCode::Ok);
    assert_eq!(result.totals.succeeded, FILES as u64);
    eprintln!("first Run: {} bytes per file", per_file(peak));
    assert!(
        per_file(peak) <= 1_536,
        "engine heap {} bytes per file (peak {peak})",
        per_file(peak)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_incremental_run_costs_about_1_400_bytes_per_file() {
    let _serial = SERIAL.lock().await;
    let w = world(NullRemote::default());
    let (first, _) = measured_run(&w.engine).await;
    assert_eq!(first.exit_code, ExitCode::Ok);

    let (second, peak) = measured_run(&w.engine).await;

    assert_eq!(second.exit_code, ExitCode::Ok);
    assert_eq!(second.totals.skipped, FILES as u64);
    eprintln!("incremental Run: {} bytes per file", per_file(peak));
    assert!(
        per_file(peak) <= 1_400,
        "incremental Run heap {} bytes per file (peak {peak})",
        per_file(peak)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_manifest_of_a_hundred_thousand_files_is_streamed_within_about_20_mb() {
    let _serial = SERIAL.lock().await;
    let w = world(NullRemote {
        measure_manifest: true,
        ..NullRemote::default()
    });
    let (result, _) = measured_run(&w.engine).await;
    assert_eq!(result.exit_code, ExitCode::Ok);

    let size = w.remote.manifest_bytes.load(Ordering::SeqCst);
    let extra = w.remote.manifest_heap.load(Ordering::SeqCst);
    eprintln!("Manifest {size} bytes, {extra} bytes of heap");
    assert!(
        size > 20 << 20,
        "the Manifest outgrows the budget: {size} bytes"
    );
    assert!(
        extra <= 20 << 20,
        "writing a {size}-byte Manifest took {extra} bytes of heap"
    );
}
