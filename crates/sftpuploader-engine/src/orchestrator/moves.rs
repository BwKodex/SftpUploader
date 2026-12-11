//! Post-upload Move (`source.after_upload`) and the Moved Away files it
//! leaves in the Upload State.
//!
//! Plain files move once the Manifest is written: those delivered (uploaded
//! or already there unchanged) to `on_success`, failed ones to
//! `on_failure`. Archive members do not move: the Archive is rebuilt from
//! its members on every Run, so moving some would change it.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use sftpuploader_core::config::SourceConfig;
use sftpuploader_core::manifest::{ManifestNode, compare_paths};
use sftpuploader_core::run::ExitCode;

use super::{Run, Step};
use crate::source::{MoveTarget, Source};
use crate::state::{FileState, StoredKind};

/// Where one Source's files go after their final outcome.
#[derive(Default)]
pub(super) struct Moves {
    pub on_success: Option<MoveTarget>,
    pub on_failure: Option<MoveTarget>,
}

impl Moves {
    fn none(&self) -> bool {
        self.on_success.is_none() && self.on_failure.is_none()
    }
}

impl Run {
    /// The Source's move targets; an incomplete one is a configuration
    /// error.
    pub(super) fn moves(&self, config: &SourceConfig) -> Step<Moves> {
        let target = |action| {
            MoveTarget::of(config, action).map_err(|e| {
                self.warn(Some(&config.name), e.to_string());
                ExitCode::ConfigError
            })
        };
        Ok(Moves {
            on_success: target(&config.after_upload.on_success)?,
            on_failure: target(&config.after_upload.on_failure)?,
        })
    }

    /// Manifest nodes of the Source's Moved Away files that are not back in
    /// the Source (`missingAtSource`).
    pub(super) fn moved_away_nodes(
        known: &HashMap<String, FileState>,
        present: &HashSet<String>,
    ) -> Vec<ManifestNode> {
        let mut nodes: Vec<ManifestNode> = known
            .iter()
            .filter(|(path, stored)| {
                stored.moved_away && stored.kind == StoredKind::File && !present.contains(*path)
            })
            .map(|(path, stored)| {
                let mut node = ManifestNode::file(path.clone(), stored.size, stored.sha256.clone());
                node.direct_upload = stored.direct_upload;
                node.missing_at_source = true;
                node
            })
            .collect();
        nodes.sort_by(|a, b| compare_paths(&a.path, &b.path));
        nodes
    }

    /// Moves the delivered and the failed files of one Source. A failed
    /// move is a warning (an error with `upload.move_failures_are_errors`)
    /// and leaves the file where it is.
    pub(super) async fn move_files(
        &self,
        name: &str,
        remote_dir: &str,
        source: &dyn Source,
        moves: &Moves,
        delivered: &[String],
        failed: &[String],
    ) {
        if moves.none() {
            return;
        }
        let groups = [
            (&moves.on_success, delivered, true),
            (&moves.on_failure, failed, false),
        ];
        for (target, paths, success) in groups {
            let Some(target) = target else {
                continue;
            };
            for path in paths {
                if self.ctx.cancel.is_cancelled() {
                    return;
                }
                match source.move_to(path, target).await {
                    Ok(()) => {
                        if success && let Some(state) = &self.ctx.state {
                            state.record_moved_away(&self.file_key(name, remote_dir, path));
                        }
                    }
                    Err(e) => {
                        if self.config.upload.move_failures_are_errors {
                            self.other_failure.store(true, Ordering::Relaxed);
                        }
                        self.warn(Some(name), format!("Post-upload Move of {path}: {e}"));
                    }
                }
            }
        }
    }
}
