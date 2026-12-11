//! Building planned Archives in the Staging Folder.
//!
//! Each member is read once: its bytes go into the zip writer and into its
//! own SHA-256 in the same pass, and the Archive's SHA-256 is computed over
//! the bytes written. A member whose size or modification time differs from
//! the listing (before, during or after the read) fails the Archive with
//! `ChangedDuringArchive`; any failure deletes the partial file.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sftpuploader_core::archive::PlannedArchive;
use sftpuploader_core::hash::Sha256Hasher;
use sftpuploader_core::manifest::ArchiveMember;
use sftpuploader_core::profile::CompressPatterns;
use sftpuploader_core::zip::ZipWriter;
use tokio::io::AsyncReadExt;

use crate::run::RunId;
use crate::source::{Source, SourceFile};

/// The Run's own subfolder of the Staging Folder, removed when dropped.
pub(crate) struct Staging {
    dir: PathBuf,
    next: AtomicU64,
}

impl Staging {
    /// `<base>/<run id>`; `base` defaults to a folder in the system
    /// temporary directory.
    pub(crate) fn create(base: Option<&Path>, run_id: RunId) -> io::Result<Self> {
        let base = base
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::temp_dir().join("sftpuploader-staging"));
        let dir = base.join(run_id.hyphenated().to_string());
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            next: AtomicU64::new(0),
        })
    }

    /// The Run's folder.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// A fresh file name inside the Run's folder.
    fn next_file(&self) -> PathBuf {
        let n = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.dir.join(format!("{n}.zip"))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // Best effort: a leftover folder is only disk space.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A built Archive waiting in the Staging Folder.
pub(crate) struct BuiltArchive {
    pub file: StagedFile,
    pub size: u64,
    pub sha256: String,
    /// In entry order.
    pub members: Vec<ArchiveMember>,
}

/// A staged file, deleted when dropped.
pub(crate) struct StagedFile(PathBuf);

impl StagedFile {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes to a file and hashes every byte written.
struct HashingWriter<W> {
    inner: W,
    hasher: Sha256Hasher,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hasher.update(&buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Builds `archive` from `files` (the planned file list); members matching
/// `compress` are deflated. Returns the reason on failure.
pub(crate) async fn build(
    staging: &Staging,
    source: &dyn Source,
    files: &[SourceFile],
    archive: &PlannedArchive,
    compress: &CompressPatterns,
) -> Result<BuiltArchive, String> {
    let staged = StagedFile(staging.next_file());
    let file =
        File::create(staged.path()).map_err(|e| format!("cannot create the staging file: {e}"))?;
    let out = BufWriter::with_capacity(
        256 * 1024,
        HashingWriter {
            inner: file,
            hasher: Sha256Hasher::new(),
        },
    );
    let mut zip = ZipWriter::new(out);
    let mut members = Vec::with_capacity(archive.members.len());
    let mut buffer = vec![0u8; 256 * 1024];
    for member in &archive.members {
        let listed = &files[member.index];
        let path = listed.relative_path.as_str();
        let changed = || format!("ChangedDuringArchive: {path} changed while it was archived");
        let write_err = |e: io::Error| format!("cannot write the Archive: {e}");

        let deflated = compress.matches(path);
        if deflated {
            zip.start_deflated_entry(&member.entry_name, listed.size)
        } else {
            zip.start_entry(&member.entry_name, listed.size)
        }
        .map_err(write_err)?;
        let mut reader = source
            .open_read(path)
            .await
            .map_err(|e| format!("cannot read {path}: {e}"))?;
        let mut hasher = Sha256Hasher::new();
        loop {
            let read = reader
                .read(&mut buffer)
                .await
                .map_err(|e| format!("cannot read {path}: {e}"))?;
            if read == 0 {
                break;
            }
            if hasher.bytes() + read as u64 > listed.size {
                return Err(changed());
            }
            hasher.update(&buffer[..read]);
            zip.write_all(&buffer[..read]).map_err(write_err)?;
        }
        if hasher.bytes() != listed.size {
            return Err(changed());
        }
        match source.stat(path).await {
            Ok(Some(now)) if now.size == listed.size && now.modified == listed.modified => {}
            Ok(_) => return Err(changed()),
            Err(e) => return Err(format!("cannot check {path}: {e}")),
        }
        zip.finish_entry().map_err(write_err)?;
        members.push(ArchiveMember {
            path: path.to_owned(),
            size: listed.size,
            sha256: hasher.finish_hex(),
            modified: Some(listed.modified),
            deflated,
        });
    }
    let (out, size) = zip
        .finish()
        .map_err(|e| format!("cannot write the Archive: {e}"))?;
    let hashing = out
        .into_inner()
        .map_err(|e| format!("cannot write the Archive: {}", e.error()))?;
    hashing
        .inner
        .sync_all()
        .map_err(|e| format!("cannot write the Archive: {e}"))?;
    Ok(BuiltArchive {
        file: staged,
        size,
        sha256: hashing.hasher.finish_hex(),
        members,
    })
}
