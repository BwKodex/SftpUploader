//! The `Source` seam: where a Source's files are read from.
//!
//! Adapters: [`DirectorySource`] here, the S3 Source later (ticket #31), and
//! [`crate::fakes::FakeSource`]. A [`SourceFactory`] turns one configured
//! `[[source]]` into a [`Source`]; the engine asks it once per Run and Source.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use sftpuploader_core::config::{SourceConfig, SourceType};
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

/// The production [`SourceFactory`]: Directory Sources (S3 comes with #31).
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultSourceFactory;

impl SourceFactory for DefaultSourceFactory {
    fn open(
        &self,
        config: &SourceConfig,
        _secrets: &dyn SecretProvider,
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
            SourceType::S3 => Err(SourceError::new(format!(
                "source '{}': S3 Sources are not supported yet",
                config.name
            ))),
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
}
