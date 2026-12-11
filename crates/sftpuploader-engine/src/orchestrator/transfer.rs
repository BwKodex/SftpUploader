//! Transfer: building Archives and uploading files and Archives over a pool
//! of sessions (at most `upload.max_parallel_uploads` at once), each object
//! retried on transient failures (`[retry]`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use sftpuploader_core::archive::PlannedArchive;
use sftpuploader_core::config::{RetryConfig, UploadStrategy, join_remote};
use sftpuploader_core::manifest::{ManifestNode, Problem};
use sftpuploader_core::run::{ExitCode, FileOutcome};
use tokio::sync::Semaphore;

use super::{Item, NOT_RETRIED, Plan, Run, Step};
use crate::archives::{self, BuiltArchive, Staging};
use crate::hashing::HashingReader;
use crate::remote::{AckedBytes, RemoteError, RemoteErrorKind, RemoteSession};
use crate::run::RunEvent;
use crate::source::{Source, SourceFile};
use crate::state::{FileState, InFlight, StoredKind, archive_member_digest};

/// One session and the directories it has made sure of.
pub(super) struct Worker {
    pub session: Box<dyn RemoteSession>,
    pub known_dirs: HashSet<String>,
}

impl Worker {
    fn new(session: Box<dyn RemoteSession>) -> Self {
        Self {
            session,
            known_dirs: HashSet::new(),
        }
    }
}

/// The Run's sessions. The first one is opened before any Source; the
/// others only when more than one object waits for upload.
pub(super) struct Workers {
    idle: Vec<Worker>,
    opened: usize,
    limit: usize,
}

impl Workers {
    pub(super) fn new(session: Box<dyn RemoteSession>, max_parallel_uploads: u32) -> Self {
        Self {
            idle: vec![Worker::new(session)],
            opened: 1,
            limit: (max_parallel_uploads as usize).max(1),
        }
    }

    /// A session for work outside the transfer (verifying unchanged files,
    /// Tool files). Every worker is idle then.
    pub(super) fn main(&mut self) -> &mut Worker {
        self.idle.first_mut().expect("the first session stays")
    }
}

/// One Source's transfer: what every item of it shares.
pub(super) struct SourceJob<'a> {
    pub name: &'a str,
    pub source: &'a dyn Source,
    pub files: &'a [SourceFile],
    pub remote_dir: &'a str,
    /// The Upload State of the Source (Archive change detection).
    pub known: &'a HashMap<String, FileState>,
    /// Whether a path is part of this Run (a Retry wants only its failed
    /// paths; others are handled quietly).
    pub wanted: &'a (dyn Fn(&str) -> bool + Sync),
}

/// What the transfer adds to the Manifest.
#[derive(Default)]
pub(super) struct Delivered {
    pub nodes: Vec<ManifestNode>,
    pub failures: Vec<Problem>,
}

impl Delivered {
    fn add(&mut self, part: Part) {
        match part {
            Part::Node(node) => self.nodes.push(node),
            Part::Failures(failures) => self.failures.extend(failures),
        }
    }
}

/// One item's share of the Manifest.
enum Part {
    Node(ManifestNode),
    Failures(Vec<Problem>),
}

/// Why one attempt to deliver an object failed, and whether another
/// attempt could succeed.
pub(super) struct AttemptError {
    pub reason: String,
    pub transient: bool,
}

impl AttemptError {
    pub(super) fn transient(reason: String) -> Self {
        Self {
            reason,
            transient: true,
        }
    }

    pub(super) fn fatal(reason: String) -> Self {
        Self {
            reason,
            transient: false,
        }
    }

    /// A refusal (denied, not found, unsupported) stays a refusal; any other
    /// failure (a dropped connection, an I/O error) may pass.
    pub(super) fn remote(what: &str, error: &RemoteError) -> Self {
        Self {
            reason: format!("{what}: {error}"),
            transient: error.kind == RemoteErrorKind::Failed,
        }
    }
}

/// A file or Archive written to the server but not yet published under its
/// final name (with `part_then_rename`).
pub(super) struct Uploaded {
    pub node: ManifestNode,
    /// An Archive's member digest.
    pub digest: Option<String>,
    /// Where the bytes are: `<target>.part`, or the target itself.
    pub written: String,
    pub target: String,
}

/// The wait before attempt `attempt + 1`: `base_delay_seconds` doubled per
/// failed attempt, at most `max_delay_seconds`.
pub(super) fn backoff(retry: &RetryConfig, attempt: u32) -> Duration {
    let factor = 1u64
        .checked_shl(attempt.saturating_sub(1))
        .unwrap_or(u64::MAX);
    Duration::from_secs(
        retry
            .base_delay_seconds
            .saturating_mul(factor)
            .min(retry.max_delay_seconds),
    )
}

impl Run {
    /// Delivers the items of one Source, at most one per session at a time.
    /// Unchanged files are recorded at once; the rest go to the workers.
    pub(super) async fn transfer_items(
        &self,
        job: &SourceJob<'_>,
        items: Vec<Item<'_>>,
        workers: &mut Workers,
    ) -> Step<Delivered> {
        let mut delivered = Delivered::default();
        let staging = items
            .iter()
            .any(|item| matches!(item, Item::Archive(_)))
            .then(|| {
                Staging::create(self.staging_base().as_deref(), self.ctx.run_id)
                    .map_err(|e| format!("cannot create the Staging Folder: {e}"))
            });
        let staging = staging.as_ref();
        let builds = Semaphore::new((self.config.archive.max_parallel_builds as usize).max(1));
        let builds = &builds;
        let mut running = FuturesUnordered::new();
        for item in items {
            let path = item.path();
            let quiet = !(job.wanted)(path);
            match &item {
                Item::File(_, Plan::Skip(node)) => {
                    if !quiet {
                        self.skip(job.name, path);
                    }
                    delivered.nodes.push(node.clone());
                    continue;
                }
                Item::File(_, Plan::Upload) if quiet => {
                    delivered.failures.extend(item_problems(
                        &item,
                        job.files,
                        NOT_RETRIED.to_owned(),
                    ));
                    continue;
                }
                _ => {}
            }
            self.check_cancelled()?;
            if workers.idle.is_empty() && workers.opened < workers.limit {
                let connecting = self.try_connect();
                tokio::pin!(connecting);
                let opened = loop {
                    tokio::select! {
                        opened = &mut connecting => break opened?,
                        Some((worker, part)) = running.next() => {
                            workers.idle.push(worker);
                            delivered.add(part?);
                        }
                    }
                };
                match opened {
                    Ok(session) => {
                        workers.idle.push(Worker::new(session));
                        workers.opened += 1;
                    }
                    Err(e) => {
                        self.warn(
                            None,
                            format!(
                                "cannot open another session ({e}); uploading over {}",
                                workers.opened
                            ),
                        );
                        workers.limit = workers.opened;
                    }
                }
            }
            while workers.idle.is_empty() {
                let (worker, part) = running.next().await.expect("a busy worker");
                workers.idle.push(worker);
                delivered.add(part?);
            }
            let mut worker = workers.idle.pop().expect("an idle worker");
            running.push(async move {
                let part = self.deliver(job, &item, &mut worker, staging, builds).await;
                (worker, part)
            });
        }
        while let Some((worker, part)) = running.next().await {
            workers.idle.push(worker);
            delivered.add(part?);
        }
        Ok(delivered)
    }

    /// Builds (an Archive) and uploads one item that is not skipped.
    async fn deliver(
        &self,
        job: &SourceJob<'_>,
        item: &Item<'_>,
        worker: &mut Worker,
        staging: Option<&Result<Staging, String>>,
        builds: &Semaphore,
    ) -> Step<Part> {
        let path = item.path();
        let quiet = !(job.wanted)(path);
        let built = match item {
            Item::File(..) => None,
            Item::Archive(archive) => {
                let built = {
                    let _build = builds.acquire().await.expect("never closed");
                    self.build_archive(job, archive, staging, quiet).await?
                };
                let built = match built {
                    Ok(built) => built,
                    Err(_) if quiet => {
                        return Ok(Part::Failures(item_problems(
                            item,
                            job.files,
                            NOT_RETRIED.to_owned(),
                        )));
                    }
                    Err(reason) => return Ok(self.fail_item(job, item, reason)),
                };
                let digest = member_digest(&built);
                if let Some(stored) = job.known.get(&archive.path)
                    && stored.kind == StoredKind::Archive
                    && stored.member_digest.as_deref() == Some(digest.as_str())
                    && stored.sha256.eq_ignore_ascii_case(&built.sha256)
                {
                    let mut node = archive_node(archive, &built);
                    node.direct_upload = stored.direct_upload;
                    if !quiet {
                        self.skip(job.name, path);
                    }
                    return Ok(Part::Node(node));
                }
                if quiet {
                    return Ok(Part::Failures(item_problems(
                        item,
                        job.files,
                        NOT_RETRIED.to_owned(),
                    )));
                }
                Some(built)
            }
        };
        self.upload_with_retries(job, item, built.as_ref(), worker)
            .await
    }

    /// Builds one Archive in the Staging Folder. The inner result is the
    /// Archive's own outcome; the outer one stops the Run (cancel). `quiet`
    /// (an Archive a Retry does not repeat) emits no events.
    async fn build_archive(
        &self,
        job: &SourceJob<'_>,
        archive: &PlannedArchive,
        staging: Option<&Result<Staging, String>>,
        quiet: bool,
    ) -> Step<Result<BuiltArchive, String>> {
        if let Some(reason) = &archive.collision {
            return Ok(Err(reason.clone()));
        }
        if !quiet {
            self.file_event(job.name, &archive.path, FileOutcome::Hashing, None);
        }
        let staging = match staging.expect("staging is prepared for Archives") {
            Ok(staging) => staging,
            Err(reason) => return Ok(Err(reason.clone())),
        };
        let estimate: u64 = archive
            .members
            .iter()
            .map(|m| job.files[m.index].size)
            .sum();
        if let Err(reason) = self.check_free_space(staging, estimate) {
            return Ok(Err(reason));
        }
        let built = tokio::select! {
            _ = self.ctx.cancel.cancelled() => return Err(ExitCode::Cancelled),
            built = archives::build(
                staging,
                job.source,
                job.files,
                archive,
                &self.sources[job.name].compress,
            ) => built,
        };
        if let Ok(built) = &built
            && !quiet
        {
            self.emit(RunEvent::ArchiveBuilt {
                source: job.name.to_owned(),
                path: archive.path.clone(),
                members: built.members.len() as u64,
                bytes: built.size,
            });
        }
        let warn_above = self.config.archive.warn_above_bytes;
        if let Ok(built) = &built
            && warn_above > 0
            && built.size > warn_above
        {
            self.warn(
                Some(job.name),
                format!(
                    "{}: the Archive is {} bytes, above archive.warn_above_bytes ({warn_above})",
                    archive.path, built.size
                ),
            );
        }
        Ok(built)
    }

    /// `archive.min_free_space_bytes`: the Staging volume keeps at least
    /// that much free after an Archive of about `estimate` bytes is built.
    fn check_free_space(&self, staging: &Staging, estimate: u64) -> Result<(), String> {
        let floor = self.config.archive.min_free_space_bytes;
        if floor == 0 {
            return Ok(());
        }
        let available = fs4::available_space(staging.dir())
            .map_err(|e| format!("cannot read the free space of the Staging Folder: {e}"))?;
        let needed = estimate.saturating_add(floor);
        if available < needed {
            return Err(format!(
                "not enough free space in the Staging Folder: {available} bytes available, \
                 {needed} needed (the Archive plus archive.min_free_space_bytes)"
            ));
        }
        Ok(())
    }

    /// Uploads and publishes one file or built Archive, again after a
    /// transient failure (up to `retry.max_attempts` attempts, with
    /// backoff), each attempt on a fresh session.
    async fn upload_with_retries(
        &self,
        job: &SourceJob<'_>,
        item: &Item<'_>,
        built: Option<&BuiltArchive>,
        worker: &mut Worker,
    ) -> Step<Part> {
        let (name, path) = (job.name, item.path());
        let size = match (item, built) {
            (_, Some(built)) => built.size,
            (Item::File(file, _), None) => file.size,
            (Item::Archive(_), None) => unreachable!("an Archive is built first"),
        };
        self.file_event(name, path, FileOutcome::Uploading, None);
        if let Some(state) = &self.ctx.state {
            let target = join_remote(job.remote_dir, path);
            state.record_in_flight(
                self.ctx.run_id,
                &InFlight {
                    destination: self.destination(),
                    source: name.to_owned(),
                    relative_path: path.to_owned(),
                    partial_path: (self.config.sftp.upload_strategy
                        == UploadStrategy::PartThenRename)
                        .then(|| format!("{target}.part")),
                },
            );
        }
        let attempts = self.config.retry.max_attempts.max(1);
        let mut attempt = 1;
        loop {
            let acked = Arc::new(AckedBytes::new());
            let transfer = self.meter.begin(name, path, size, acked.clone());
            let result = tokio::select! {
                _ = self.ctx.cancel.cancelled() => {
                    self.meter.end(transfer, 0);
                    return Err(ExitCode::Cancelled);
                }
                result = self.attempt(job, item, built, worker, &acked) => result,
            };
            match result {
                Ok((uploaded, upload_time)) => {
                    self.meter.end(transfer, uploaded.node.size);
                    return Ok(self.succeed(job, item, uploaded, upload_time));
                }
                Err(e) if e.transient && attempt < attempts => {
                    self.meter.abandon(transfer);
                    let delay = backoff(&self.config.retry, attempt);
                    self.warn(
                        Some(name),
                        format!(
                            "{path}: attempt {attempt} of {attempts} failed: {}; trying again \
                             in {} s",
                            e.reason,
                            delay.as_secs()
                        ),
                    );
                    tokio::select! {
                        _ = self.ctx.cancel.cancelled() => return Err(ExitCode::Cancelled),
                        _ = tokio::time::sleep(delay) => {}
                    }
                    // The failure may have broken the session.
                    if let Ok(Ok(session)) = self.try_connect().await {
                        *worker = Worker::new(session);
                    }
                    attempt += 1;
                    self.file_event(name, path, FileOutcome::Uploading, None);
                }
                Err(e) => {
                    self.meter.end(transfer, 0);
                    return Ok(self.fail_item(job, item, e.reason));
                }
            }
        }
    }

    /// One attempt: write the bytes, then verify and rename. Returns the
    /// Upload Time (the write only).
    async fn attempt(
        &self,
        job: &SourceJob<'_>,
        item: &Item<'_>,
        built: Option<&BuiltArchive>,
        worker: &mut Worker,
        acked: &AckedBytes,
    ) -> Result<(Uploaded, Duration), AttemptError> {
        let started = tokio::time::Instant::now();
        let strategy = self.config.sftp.upload_strategy;
        let uploaded = match (item, built) {
            (Item::Archive(archive), Some(built)) => {
                upload_archive(worker, archive, built, job.remote_dir, strategy, acked).await?
            }
            (Item::File(file, _), _) => {
                upload_file(worker, job.source, file, job.remote_dir, strategy, acked).await?
            }
            (Item::Archive(_), None) => unreachable!("an Archive is built first"),
        };
        let upload_time = started.elapsed();
        self.publish(worker.session.as_mut(), job.name, item.path(), &uploaded)
            .await?;
        Ok((uploaded, upload_time))
    }

    /// Records a delivered file or Archive.
    fn succeed(
        &self,
        job: &SourceJob<'_>,
        item: &Item<'_>,
        uploaded: Uploaded,
        upload_time: Duration,
    ) -> Part {
        let (name, path) = (job.name, item.path());
        let node = uploaded.node;
        self.count(|t| t.succeeded += 1);
        self.emit(RunEvent::FileOutcome {
            source: name.to_owned(),
            path: path.to_owned(),
            outcome: FileOutcome::Succeeded,
            reason: None,
            bytes_sent: Some(node.size),
            upload_time: Some(upload_time),
        });
        let (kind, modified) = match item {
            Item::File(file, _) => (StoredKind::File, Some(file.modified)),
            Item::Archive(_) => (StoredKind::Archive, None),
        };
        self.record_delivered(
            name,
            job.remote_dir,
            path,
            FileState {
                kind,
                size: node.size,
                modified,
                sha256: node.sha256.clone(),
                member_digest: uploaded.digest,
                direct_upload: node.direct_upload,
                run_id: self.ctx.run_id,
                uploaded_at: self.deps.clock.now(),
                moved_away: false,
            },
            upload_time,
        );
        Part::Node(node)
    }

    /// Records a failed file or Archive; an Archive's members are each
    /// listed in the Manifest's failures.
    fn fail_item(&self, job: &SourceJob<'_>, item: &Item<'_>, reason: String) -> Part {
        self.fail(job.name, item.path(), &reason);
        Part::Failures(item_problems(item, job.files, reason))
    }
}

/// The Manifest failures of an item not delivered: the file itself, or
/// each member of an Archive.
fn item_problems(item: &Item, files: &[SourceFile], reason: String) -> Vec<Problem> {
    match item {
        Item::File(..) => vec![Problem {
            path: item.path().to_owned(),
            reason,
        }],
        Item::Archive(archive) => archive
            .members
            .iter()
            .map(|m| Problem {
                path: files[m.index].relative_path.clone(),
                reason: format!("Archive {}: {reason}", archive.path),
            })
            .collect(),
    }
}

/// The Upload State digest of a built Archive's member list.
fn member_digest(built: &BuiltArchive) -> String {
    archive_member_digest(
        built
            .members
            .iter()
            .map(|m| (m.path.as_str(), m.size, m.sha256.as_str())),
    )
}

/// The Manifest node of a built Archive.
fn archive_node(archive: &PlannedArchive, built: &BuiltArchive) -> ManifestNode {
    let mut node = ManifestNode::archive(
        archive.path.clone(),
        built.size,
        built.sha256.clone(),
        built.members.clone(),
    );
    if let Some(rule) = &archive.rule {
        node = node.with_rule(rule.clone());
    }
    if let Some(run_unit) = &archive.run_unit {
        node = node.with_run_unit(run_unit.clone());
    }
    if let Some(group) = &archive.group {
        node = node.with_group(group.clone());
    }
    match &archive.entry_base {
        Some(base) => node.with_entry_base(base.clone()),
        None => node,
    }
}

/// Uploads a built Archive from the Staging Folder. Returns its Manifest
/// node and member digest.
async fn upload_archive(
    worker: &mut Worker,
    archive: &PlannedArchive,
    built: &BuiltArchive,
    remote_dir: &str,
    strategy: UploadStrategy,
    acked: &AckedBytes,
) -> Result<Uploaded, AttemptError> {
    let target = join_remote(remote_dir, &archive.path);
    let parent = parent_of(&target);
    ensure_dir(worker.session.as_mut(), &mut worker.known_dirs, parent)
        .await
        .map_err(|e| AttemptError::remote(&format!("cannot create {parent}"), &e))?;
    let mut staged = tokio::fs::File::open(built.file.path())
        .await
        .map_err(|e| AttemptError::fatal(format!("cannot read the staged Archive: {e}")))?;
    let written = written_name(&target, strategy);
    let uploaded = worker.session.upload(&written, &mut staged, acked).await;
    // Close the handle now, so the staged file can be deleted (Windows).
    drop(staged.into_std().await);
    uploaded.map_err(|e| AttemptError::remote("upload failed", &e))?;
    let mut node = archive_node(archive, built);
    node.direct_upload = strategy == UploadStrategy::Direct;
    Ok(Uploaded {
        node,
        digest: Some(member_digest(built)),
        written,
        target,
    })
}

/// Uploads one Source file as-is (to its `.part` name with
/// `part_then_rename`), hashing it in the same pass.
async fn upload_file(
    worker: &mut Worker,
    source: &dyn Source,
    file: &SourceFile,
    remote_dir: &str,
    strategy: UploadStrategy,
    acked: &AckedBytes,
) -> Result<Uploaded, AttemptError> {
    let target = join_remote(remote_dir, &file.relative_path);
    let parent = parent_of(&target);
    ensure_dir(worker.session.as_mut(), &mut worker.known_dirs, parent)
        .await
        .map_err(|e| AttemptError::remote(&format!("cannot create {parent}"), &e))?;
    let reader = source
        .open_read(&file.relative_path)
        .await
        .map_err(|e| AttemptError::fatal(format!("cannot read: {e}")))?;
    let mut hashing = HashingReader::new(reader);
    let written = written_name(&target, strategy);
    worker
        .session
        .upload(&written, &mut hashing, acked)
        .await
        .map_err(|e| AttemptError::remote("upload failed", &e))?;
    let (size, sha256) = hashing.finish();
    let mut node = ManifestNode::file(file.relative_path.clone(), size, sha256);
    node.direct_upload = strategy == UploadStrategy::Direct;
    Ok(Uploaded {
        node,
        digest: None,
        written,
        target,
    })
}

/// Where an object is written before it is published: `<target>.part`
/// with `part_then_rename`, the target itself with `direct`.
fn written_name(target: &str, strategy: UploadStrategy) -> String {
    match strategy {
        UploadStrategy::Direct => target.to_owned(),
        UploadStrategy::PartThenRename => format!("{target}.part"),
    }
}

/// The parent directory of an absolute remote path.
pub(super) fn parent_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
    }
}

/// Creates `dir` on the server once per session.
pub(super) async fn ensure_dir(
    session: &mut dyn RemoteSession,
    known: &mut HashSet<String>,
    dir: &str,
) -> Result<(), RemoteError> {
    if !known.contains(dir) {
        session.ensure_dir(dir).await?;
        known.insert(dir.to_owned());
    }
    Ok(())
}

/// Writes one object with the configured strategy.
pub(super) async fn put(
    session: &mut dyn RemoteSession,
    target: &str,
    content: &mut (dyn tokio::io::AsyncRead + Send + Unpin),
    strategy: UploadStrategy,
    acked: &AckedBytes,
) -> Result<(), RemoteError> {
    match strategy {
        UploadStrategy::Direct => session.upload(target, content, acked).await,
        UploadStrategy::PartThenRename => {
            let part = format!("{target}.part");
            session.upload(&part, content, acked).await?;
            session.rename(&part, target, true).await
        }
    }
}
