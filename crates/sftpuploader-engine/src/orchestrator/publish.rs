//! Publishing: Verification of what was written, the rename to the final
//! name, the check of unchanged files against the server, and the Tool
//! files (the Manifest).

use std::time::Duration;

use sftpuploader_core::config::{SourceConfig, join_remote};
use sftpuploader_core::manifest::{
    EncoderInfo, ManifestHeader, ManifestNode, NodeKind, Packaging, Problem, RunKind,
    write_manifest,
};
use sftpuploader_core::run::FileOutcome;
use sftpuploader_core::zip::DEFLATE_ENCODER;
use tokio_util::io::SyncIoBridge;

use super::transfer::{AttemptError, Uploaded, Worker, ensure_dir, put};
use super::{Plan, Run, Step};
use crate::remote::{AckedBytes, RemoteError, RemoteSession};
use crate::run::RunEvent;
use crate::source::SourceFile;
use crate::verify::{Unverifiable, Verdict, Verifier};

/// Pipe buffer between the Manifest writer and its upload.
const MANIFEST_PIPE_BYTES: usize = 64 * 1024;

/// What a Source's Manifest lists, owned by the writer thread.
pub(super) struct ManifestContent {
    pub failures: Vec<Problem>,
    pub deferred: Vec<Problem>,
    /// Sorted by `compare_paths`.
    pub nodes: Vec<ManifestNode>,
}

impl Run {
    fn verifier(&self, level: sftpuploader_core::config::Verification) -> Verifier<'_> {
        Verifier {
            level,
            command: &self.config.upload.verify_command,
            timeout: Duration::from_secs(self.config.upload.verify_timeout_seconds),
        }
    }

    /// Checks the files planned as unchanged against the server
    /// (`upload.verify_remote`). One that no longer matches, or that cannot
    /// be checked on a server that should be readable, is uploaded again.
    pub(super) async fn verify_unchanged(
        &self,
        session: &mut dyn RemoteSession,
        name: &str,
        remote_dir: &str,
        files: &[SourceFile],
        mut plans: Vec<Plan>,
        wanted: &(dyn Fn(&str) -> bool + Sync),
    ) -> Step<Vec<Plan>> {
        let level = self.config.upload.verify_remote;
        for (file, plan) in files.iter().zip(plans.iter_mut()) {
            let Plan::Skip(node) = plan else { continue };
            // A Retry repeats only its failed files; leave the rest alone.
            if !wanted(&file.relative_path) {
                continue;
            }
            let (verify, warning) = self.access().should_verify(level);
            if let Some(warning) = warning {
                self.warn(None, warning);
            }
            if !verify {
                break;
            }
            self.check_cancelled()?;
            self.file_event(name, &file.relative_path, FileOutcome::Verifying, None);
            let target = join_remote(remote_dir, &file.relative_path);
            let verdict = self
                .verifier(level)
                .verify(session, &target, node.size, &node.sha256)
                .await;
            let upload_again = match verdict {
                Verdict::Verified => false,
                Verdict::Mismatch(how) => {
                    self.warn(
                        Some(name),
                        format!("{}: uploading again: {how}", file.relative_path),
                    );
                    true
                }
                Verdict::CannotVerify(error) => {
                    let decision = self.access().unverifiable(&error);
                    match decision {
                        Unverifiable::Accept(warning) => {
                            if let Some(warning) = warning {
                                self.warn(None, warning);
                            }
                            false
                        }
                        Unverifiable::Fail(reason) => {
                            self.warn(
                                Some(name),
                                format!("{}: uploading again: {reason}", file.relative_path),
                            );
                            true
                        }
                    }
                }
            };
            if upload_again {
                *plan = Plan::Upload;
            }
        }
        Ok(plans)
    }

    /// Verifies a written file or Archive (`upload.verify_after_upload`),
    /// then renames it to its final name.
    pub(super) async fn publish(
        &self,
        session: &mut dyn RemoteSession,
        name: &str,
        path: &str,
        uploaded: &Uploaded,
    ) -> Result<(), AttemptError> {
        let Uploaded {
            node,
            written,
            target,
            ..
        } = uploaded;
        let level = self.config.upload.verify_after_upload;
        let (verify, warning) = self.access().should_verify(level);
        if let Some(warning) = warning {
            self.warn(None, warning);
        }
        if verify {
            self.file_event(name, path, FileOutcome::Verifying, None);
            let verdict = self
                .verifier(level)
                .verify(session, written, node.size, &node.sha256)
                .await;
            match verdict {
                Verdict::Verified => {}
                Verdict::Mismatch(how) => {
                    if written != target {
                        // Best effort: a write-only account cannot delete.
                        let _ = session.delete(written).await;
                    }
                    // A damaged transfer is worth another attempt.
                    return Err(AttemptError::transient(format!(
                        "verification failed: {how}"
                    )));
                }
                Verdict::CannotVerify(error) => {
                    let decision = self.access().unverifiable(&error);
                    match decision {
                        Unverifiable::Accept(warning) => {
                            if let Some(warning) = warning {
                                self.warn(None, warning);
                            }
                        }
                        Unverifiable::Fail(reason) => return Err(AttemptError::fatal(reason)),
                    }
                }
            }
        }
        if written != target {
            session
                .rename(written, target, true)
                .await
                .map_err(|e| AttemptError::remote("upload failed", &e))?;
        }
        Ok(())
    }

    /// Streams the Manifest to the Destination while it is written: the
    /// writer runs on a blocking thread into a bounded pipe, so a large
    /// Source's Manifest never sits in memory whole.
    pub(super) async fn upload_manifest(
        &self,
        config: &SourceConfig,
        remote_dir: &str,
        kind: RunKind,
        content: ManifestContent,
        worker: &mut Worker,
    ) {
        let source = config.name.as_str();
        let json_name = self.config.manifest.json_name.clone();
        let tool_file = |outcome, reason| RunEvent::ToolFile {
            source: source.to_owned(),
            name: json_name.clone(),
            outcome,
            reason,
        };
        self.emit(tool_file(FileOutcome::Uploading, None));
        let header = ManifestHeader {
            source: source.to_owned(),
            complete: content.failures.is_empty() && content.deferred.is_empty(),
            run_id: self.ctx.run_id,
            started_at: self.ctx.started_at,
            completed_at: self.deps.clock.now(),
            mode: kind,
            tool_version: sftpuploader_core::TOOL_VERSION.to_owned(),
            machine_name: gethostname::gethostname().to_string_lossy().into_owned(),
            supersedes: Vec::new(),
            packaging: Some(Packaging {
                policy: config.packaging_policy,
                profile: self.sources.get(source).and_then(|p| p.profile.clone()),
                encoder: content
                    .nodes
                    .iter()
                    .any(|n| match &n.kind {
                        NodeKind::Archive { members, .. } => members.iter().any(|m| m.deflated),
                        NodeKind::File => false,
                    })
                    .then(|| EncoderInfo {
                        name: DEFLATE_ENCODER.name.to_owned(),
                        version: DEFLATE_ENCODER.version.to_owned(),
                        level: i64::from(DEFLATE_ENCODER.level),
                    }),
            }),
        };
        let target = join_remote(remote_dir, &json_name);
        let acked = AckedBytes::new();
        let strategy = self.config.sftp.upload_strategy;
        let Worker {
            session,
            known_dirs,
        } = worker;
        let result = async {
            ensure_dir(session.as_mut(), known_dirs, remote_dir).await?;
            let (mut reader, writer) = tokio::io::duplex(MANIFEST_PIPE_BYTES);
            let handle = tokio::runtime::Handle::current();
            let writing = tokio::task::spawn_blocking(move || {
                let out = SyncIoBridge::new_with_handle(writer, handle);
                write_manifest(out, &header, &content.failures, &content.deferred, || {
                    content.nodes.iter()
                })
            });
            let uploaded = put(session.as_mut(), &target, &mut reader, strategy, &acked).await;
            // An upload that stopped early closes the pipe, which ends the writer.
            drop(reader);
            let written = writing
                .await
                .map_err(|e| RemoteError::failed(format!("writing the Manifest: {e}")))
                .and_then(|r| {
                    r.map_err(|e| RemoteError::failed(format!("writing the Manifest: {e}")))
                });
            uploaded?;
            written
        }
        .await;
        match result {
            Ok(()) => self.emit(tool_file(FileOutcome::Succeeded, None)),
            Err(e) => {
                self.other_failure
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                self.emit(tool_file(FileOutcome::Failed, Some(e.message)));
            }
        }
    }
}
