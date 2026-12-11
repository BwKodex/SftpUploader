//! The `Source` seam: where a Source's files are read from.
//!
//! Adapters: [`DirectorySource`] here, [`crate::s3::S3Source`], and
//! [`crate::fakes::FakeSource`]. A [`SourceFactory`] turns one configured
//! `[[source]]` into a [`Source`]; the engine asks it once per Run and Source.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use sftpuploader_core::config::{AfterUploadAction, AfterUploadKind, SourceConfig, SourceType};
use sftpuploader_core::hash::Sha256Hasher;
use time::OffsetDateTime;
use tokio::io::AsyncRead;

use crate::secrets::SecretProvider;

/// One file found in a Source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    /// Relative to the Source, forward slashes, no leading slash.
    pub relative_path: String,
    pub size: u64,
    pub modified: OffsetDateTime,
    /// S3 Sources only: a version identifier, never a content hash.
    pub etag: Option<String>,
}

/// A place files are read from.
#[async_trait]
pub trait Source: Send + Sync {
    /// Every file, recursively, in any order (the engine sorts).
    async fn list(&self) -> Result<Vec<SourceFile>, SourceError>;

    /// Describes one file without listing; `Ok(None)` when it is gone.
    async fn stat(&self, relative_path: &str) -> Result<Option<SourceFile>, SourceError>;

    async fn open_read(
        &self,
        relative_path: &str,
    ) -> Result<Box<dyn AsyncRead + Send + Unpin>, SourceError>;

    /// Post-upload Move: moves one file below `target`, keeping its
    /// relative path. Never overwrites; the original is removed only once
    /// its copy is checked.
    async fn move_to(&self, relative_path: &str, target: &MoveTarget) -> Result<(), SourceError> {
        let _ = target;
        Err(SourceError::new(format!(
            "cannot move {relative_path}: this Source does not support moving files"
        )))
    }
}

/// Where a Post-upload Move puts files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveTarget {
    /// A directory (Directory Sources).
    Directory(PathBuf),
    /// A key prefix (empty or ending in `/`) in a bucket (S3 Sources);
    /// `bucket: None` is the Source's own bucket.
    Bucket {
        bucket: Option<String>,
        prefix: String,
    },
}

impl MoveTarget {
    /// The target of one `after_upload` action; `Ok(None)` for no move.
    pub fn of(
        config: &SourceConfig,
        action: &AfterUploadAction,
    ) -> Result<Option<Self>, SourceError> {
        if action.action != AfterUploadKind::Move {
            return Ok(None);
        }
        let missing = |key: &str| {
            SourceError::new(format!(
                "source '{}': a Post-upload Move needs a target `{key}`",
                config.name
            ))
        };
        match config.source_type {
            SourceType::Directory => {
                let path = action.path.as_deref().filter(|p| !p.is_empty());
                Ok(Some(MoveTarget::Directory(
                    path.ok_or_else(|| missing("path"))?.into(),
                )))
            }
            SourceType::S3 => {
                let prefix = action
                    .prefix
                    .as_deref()
                    .map(|p| p.trim_start_matches('/'))
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| missing("prefix"))?;
                let prefix = if prefix.ends_with('/') {
                    prefix.to_owned()
                } else {
                    format!("{prefix}/")
                };
                Ok(Some(MoveTarget::Bucket {
                    bucket: action.bucket.clone().filter(|b| !b.is_empty()),
                    prefix,
                }))
            }
        }
    }
}

/// Builds the [`Source`] of one configured Source.
pub trait SourceFactory: Send + Sync {
    /// Errors here are configuration or environment errors (exit code 2).
    fn open(
        &self,
        config: &SourceConfig,
        secrets: &dyn SecretProvider,
    ) -> Result<Arc<dyn Source>, SourceError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    pub message: String,
}

impl SourceError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SourceError {}

/// The production [`SourceFactory`]: Directory and S3 Sources.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultSourceFactory;

impl SourceFactory for DefaultSourceFactory {
    fn open(
        &self,
        config: &SourceConfig,
        secrets: &dyn SecretProvider,
    ) -> Result<Arc<dyn Source>, SourceError> {
        match config.source_type {
            SourceType::Directory => {
                let directory = config.directory.clone().ok_or_else(|| {
                    SourceError::new(format!(
                        "source '{}': `directory` is required for a directory Source",
                        config.name
                    ))
                })?;
                Ok(Arc::new(DirectorySource::new(directory)))
            }
            SourceType::S3 => Ok(Arc::new(crate::s3::S3Source::open(config, secrets)?)),
        }
    }
}

/// A local directory. Symbolic links are not followed (yet: `follow_symlinks`).
#[derive(Debug, Clone)]
pub struct DirectorySource {
    root: PathBuf,
}

impl DirectorySource {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path_of(&self, relative_path: &str) -> PathBuf {
        relative_path
            .split('/')
            .fold(self.root.clone(), |path, part| path.join(part))
    }
}

fn describe(relative_path: String, metadata: &std::fs::Metadata) -> SourceFile {
    SourceFile {
        relative_path,
        size: metadata.len(),
        modified: metadata
            .modified()
            .map(OffsetDateTime::from)
            .unwrap_or(OffsetDateTime::UNIX_EPOCH),
        etag: None,
    }
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<SourceFile>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            // Non-UTF-8 names cannot be put in a Manifest; skipped for now.
            continue;
        };
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if file_type.is_dir() {
            walk(&entry.path(), &relative, out)?;
        } else if file_type.is_file() {
            out.push(describe(relative, &entry.metadata()?));
        }
    }
    Ok(())
}

#[async_trait]
impl Source for DirectorySource {
    async fn list(&self) -> Result<Vec<SourceFile>, SourceError> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || {
            let mut files = Vec::new();
            walk(&root, "", &mut files)
                .map_err(|e| SourceError::new(format!("cannot list {}: {e}", root.display())))?;
            Ok(files)
        })
        .await
        .map_err(|e| SourceError::new(format!("listing stopped: {e}")))?
    }

    async fn stat(&self, relative_path: &str) -> Result<Option<SourceFile>, SourceError> {
        match tokio::fs::symlink_metadata(self.path_of(relative_path)).await {
            Ok(metadata) if metadata.is_file() => {
                Ok(Some(describe(relative_path.to_owned(), &metadata)))
            }
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SourceError::new(format!(
                "cannot stat {relative_path}: {e}"
            ))),
        }
    }

    async fn open_read(
        &self,
        relative_path: &str,
    ) -> Result<Box<dyn AsyncRead + Send + Unpin>, SourceError> {
        let file = tokio::fs::File::open(self.path_of(relative_path))
            .await
            .map_err(|e| SourceError::new(format!("cannot open {relative_path}: {e}")))?;
        Ok(Box::new(file))
    }

    async fn move_to(&self, relative_path: &str, target: &MoveTarget) -> Result<(), SourceError> {
        let MoveTarget::Directory(dir) = target else {
            return Err(SourceError::new(format!(
                "cannot move {relative_path}: a directory Source moves to a directory"
            )));
        };
        let from = self.path_of(relative_path);
        let to = relative_path
            .split('/')
            .fold(dir.clone(), |path, part| path.join(part));
        let shown = to.display().to_string();
        tokio::task::spawn_blocking(move || move_file(&from, &to))
            .await
            .map_err(|e| SourceError::new(format!("move stopped: {e}")))?
            .map_err(|e| SourceError::new(format!("cannot move {relative_path} to {shown}: {e}")))
    }
}

/// Moves `from` to `to` without overwriting: a hard link where the file
/// system allows it, else a copy that is read back and compared before the
/// original is removed.
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::hard_link(from, to) {
        Ok(()) => return std::fs::remove_file(from),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            return Err(Error::new(ErrorKind::AlreadyExists, "the target exists"));
        }
        // Another file system, or no hard links: copy instead.
        Err(_) => {}
    }
    let mut copy = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(|e| match e.kind() {
            ErrorKind::AlreadyExists => Error::new(ErrorKind::AlreadyExists, "the target exists"),
            _ => e,
        })?;
    let copied = (|| {
        let original = hash_copy(&mut std::fs::File::open(from)?, Some(&mut copy))?;
        copy.sync_all()?;
        let written = hash_copy(&mut std::fs::File::open(to)?, None)?;
        if written != original {
            return Err(Error::other("the copy does not match the original"));
        }
        Ok(())
    })();
    match copied {
        Ok(()) => std::fs::remove_file(from),
        Err(e) => {
            let _ = std::fs::remove_file(to);
            Err(e)
        }
    }
}

/// SHA-256 of everything in `input`, also written to `output` if given.
fn hash_copy(
    input: &mut std::fs::File,
    mut output: Option<&mut std::fs::File>,
) -> std::io::Result<String> {
    use std::io::{Read, Write};
    let mut hasher = Sha256Hasher::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok(hasher.finish_hex());
        }
        hasher.update(&buffer[..n]);
        if let Some(out) = output.as_mut() {
            out.write_all(&buffer[..n])?;
        }
    }
}
