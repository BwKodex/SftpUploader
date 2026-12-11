//! Restore: rebuild a Source's files from its downloaded objects and the
//! Manifest (docs/spec/packaging.md, "Restore").
//!
//! The input is a local folder holding the objects as they sit under the
//! Source's remote path, plus the Manifest JSON at its top level. With several
//! Manifests (run-stamped), the one with the latest `generatedAt` wins. Kept
//! files are copied, Archive members are extracted, and every SHA-256 is
//! checked against the Manifest: each object's own hash and each restored
//! file's hash. A file that already exists at the target is left alone: an
//! identical one counts as already present, a differing one fails.
//!
//! This is the one implementation: the CLI `restore` subcommand and the GUI
//! Restore screen both call [`restore`].

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::hash::Sha256Hasher;
use crate::run::ExitCode;

/// What to restore, from where, to where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RestoreRequest {
    /// The folder of downloaded objects plus the Manifest.
    pub from: PathBuf,
    /// The folder the Source's files are restored into (created if missing).
    pub to: PathBuf,
    /// Verify only: read and check every object, write nothing.
    pub dry_run: bool,
}

/// The outcome of one file of the Source (a kept file or an Archive member),
/// or of an Archive object itself when the Archive is unusable or corrupt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum RestoreStatus {
    /// Written to the target.
    Restored,
    /// An identical file was already at the target; nothing written.
    AlreadyPresent,
    /// Dry Run: the object checks out and the file would be restored.
    Verified,
    /// Not restored; see the reason.
    Failed,
}

/// One line of progress, in Manifest order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum RestoreEvent {
    /// The Manifest the restore follows.
    #[serde(rename_all = "camelCase")]
    ManifestChosen {
        manifest: PathBuf,
        source: String,
        #[serde(with = "time::serde::rfc3339")]
        #[cfg_attr(feature = "specta", specta(type = String))]
        generated_at: OffsetDateTime,
        /// False when the Manifest lists failed or deferred files: those are
        /// not on the server and cannot be restored.
        complete: bool,
    },
    Item(RestoreItem),
}

/// One restored (or not) file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RestoreItem {
    /// Source-relative path (forward slashes): the file restored, or the
    /// Archive when the Archive object itself failed.
    pub path: String,
    /// The Archive the file comes from; `None` for a kept file.
    pub archive: Option<String>,
    pub status: RestoreStatus,
    pub reason: Option<String>,
}

/// The totals and the exit code (as for every command).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RestoreReport {
    /// The Manifest followed; `None` when none was found.
    pub manifest: Option<PathBuf>,
    pub restored: u64,
    pub already_present: u64,
    pub verified: u64,
    pub failed: u64,
    /// 0 all good, 1 some file failed, 2 no usable Manifest or folder.
    pub exit_code: ExitCode,
    /// Why the restore could not start (exit 2).
    pub error: Option<String>,
}

impl RestoreReport {
    fn environment_error(manifest: Option<PathBuf>, error: String) -> Self {
        Self {
            manifest,
            restored: 0,
            already_present: 0,
            verified: 0,
            failed: 0,
            exit_code: ExitCode::ConfigError,
            error: Some(error),
        }
    }
}

/// Restores the Source described by the latest Manifest in `request.from`
/// into `request.to`, reporting each file through `on_event`.
pub fn restore(request: &RestoreRequest, on_event: &mut dyn FnMut(&RestoreEvent)) -> RestoreReport {
    let (manifest_path, manifest) = match latest_manifest(&request.from) {
        Ok(found) => found,
        Err(error) => return RestoreReport::environment_error(None, error),
    };
    if request.to.exists() && !request.to.is_dir() {
        return RestoreReport::environment_error(
            Some(manifest_path),
            format!("{} is not a folder", request.to.display()),
        );
    }
    on_event(&RestoreEvent::ManifestChosen {
        manifest: manifest_path.clone(),
        source: manifest.source.clone(),
        generated_at: manifest.generated_at,
        complete: manifest.complete,
    });

    let mut objects = Vec::new();
    collect_objects(&manifest.root, "", &mut objects);
    let mut run = Restorer {
        request,
        on_event,
        report: RestoreReport {
            manifest: Some(manifest_path),
            restored: 0,
            already_present: 0,
            verified: 0,
            failed: 0,
            exit_code: ExitCode::Ok,
            error: None,
        },
    };
    for (path, node) in objects {
        match node {
            RawNode::File { size, sha256, .. } => run.file(&path, *size, sha256),
            RawNode::Archive {
                size,
                sha256,
                entry_base,
                members,
                ..
            } => run.archive(&path, *size, sha256, entry_base.as_deref(), members),
            RawNode::Directory { .. } => {}
        }
    }
    let mut report = run.report;
    if report.failed > 0 {
        report.exit_code = ExitCode::SomeFailed;
    }
    report
}

// ---------------------------------------------------------------------------
// The Manifest, as far as restore reads it (unknown fields are ignored, as
// schema v1 asks of consumers).

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawManifest {
    schema_version: u32,
    hash_algorithm: String,
    #[serde(with = "time::serde::rfc3339")]
    generated_at: OffsetDateTime,
    complete: bool,
    source: String,
    root: RawNode,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum RawNode {
    Directory {
        name: String,
        children: Vec<RawNode>,
    },
    File {
        name: String,
        size: u64,
        sha256: String,
    },
    Archive {
        name: String,
        size: u64,
        sha256: String,
        #[serde(rename = "entryBase")]
        entry_base: Option<String>,
        members: Vec<RawMember>,
    },
}

#[derive(Debug, Deserialize)]
struct RawMember {
    path: String,
    size: u64,
    sha256: String,
}

/// Every top-level `*.json` in `from` that reads as a schema v1 Manifest;
/// the latest `generatedAt` wins (ties: the greater file name).
fn latest_manifest(from: &Path) -> Result<(PathBuf, RawManifest), String> {
    let entries = fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?;
    let mut best: Option<(PathBuf, RawManifest)> = None;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", from.display()))?;
        let path = entry.path();
        let is_json = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"));
        if !is_json || !path.is_file() {
            continue;
        }
        let Some(manifest) = read_manifest(&path) else {
            continue;
        };
        let newer = match &best {
            None => true,
            Some((best_path, best_manifest)) => {
                (manifest.generated_at, path.file_name())
                    > (best_manifest.generated_at, best_path.file_name())
            }
        };
        if newer {
            best = Some((path, manifest));
        }
    }
    best.ok_or_else(|| format!("no Manifest found in {}", from.display()))
}

fn read_manifest(path: &Path) -> Option<RawManifest> {
    let file = File::open(path).ok()?;
    let manifest: RawManifest = serde_json::from_reader(io::BufReader::new(file)).ok()?;
    (manifest.schema_version == 1
        && manifest.hash_algorithm == "sha256"
        && matches!(manifest.root, RawNode::Directory { .. }))
    .then_some(manifest)
}

/// Flattens the tree into (Source-relative path, node), in Manifest order.
fn collect_objects<'a>(node: &'a RawNode, prefix: &str, out: &mut Vec<(String, &'a RawNode)>) {
    match node {
        RawNode::Directory { name, children } => {
            let prefix = join(prefix, name);
            for child in children {
                collect_objects(child, &prefix, out);
            }
        }
        RawNode::File { name, .. } | RawNode::Archive { name, .. } => {
            out.push((join(prefix, name), node));
        }
    }
}

fn join(prefix: &str, name: &str) -> String {
    match (prefix.is_empty(), name.is_empty()) {
        (_, true) => prefix.to_owned(),
        (true, false) => name.to_owned(),
        (false, false) => format!("{prefix}/{name}"),
    }
}

/// Turns a Source-relative path from the Manifest into a path under `base`,
/// refusing anything that could leave it (`..`, absolute, drive letters).
fn safe_join(base: &Path, path: &str) -> Result<PathBuf, String> {
    let mut out = base.to_path_buf();
    for segment in path.split('/') {
        let unsafe_segment = segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains(['\\', ':', '\0']);
        if unsafe_segment {
            return Err(format!("unsafe path in the Manifest: {path:?}"));
        }
        out.push(segment);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------

struct Restorer<'a> {
    request: &'a RestoreRequest,
    on_event: &'a mut dyn FnMut(&RestoreEvent),
    report: RestoreReport,
}

impl Restorer<'_> {
    fn emit(&mut self, path: &str, archive: Option<&str>, result: Result<RestoreStatus, String>) {
        let (status, reason) = match result {
            Ok(status) => (status, None),
            Err(reason) => (RestoreStatus::Failed, Some(reason)),
        };
        match status {
            RestoreStatus::Restored => self.report.restored += 1,
            RestoreStatus::AlreadyPresent => self.report.already_present += 1,
            RestoreStatus::Verified => self.report.verified += 1,
            RestoreStatus::Failed => self.report.failed += 1,
        }
        (self.on_event)(&RestoreEvent::Item(RestoreItem {
            path: path.to_owned(),
            archive: archive.map(str::to_owned),
            status,
            reason,
        }));
    }

    fn file(&mut self, path: &str, size: u64, sha256: &str) {
        let result = (|| {
            let object = safe_join(&self.request.from, path)?;
            let target = safe_join(&self.request.to, path)?;
            let mut reader = File::open(&object)
                .map_err(|e| format!("cannot open the downloaded object: {e}"))?;
            place(&mut reader, size, sha256, &target, self.request.dry_run)
        })();
        self.emit(path, None, result);
    }

    fn archive(
        &mut self,
        path: &str,
        size: u64,
        sha256: &str,
        entry_base: Option<&str>,
        members: &[RawMember],
    ) {
        let opened = (|| {
            let object = safe_join(&self.request.from, path)?;
            let mut file = File::open(&object)
                .map_err(|e| format!("cannot open the downloaded Archive: {e}"))?;
            check(&mut file, &mut io::sink(), size, sha256)
                .map_err(|e| format!("the downloaded Archive {e}"))?;
            let file = File::open(&object)
                .map_err(|e| format!("cannot open the downloaded Archive: {e}"))?;
            ::zip::ZipArchive::new(file).map_err(|e| format!("cannot read the Archive: {e}"))
        })();
        let mut zip = match opened {
            Ok(zip) => zip,
            Err(reason) => {
                self.emit(path, None, Err(reason));
                for member in members {
                    self.emit(
                        &member.path,
                        Some(path),
                        Err(format!("Archive {path} is unusable")),
                    );
                }
                return;
            }
        };
        for member in members {
            let result = (|| {
                let entry = entry_name(&member.path, entry_base)?;
                let target = safe_join(&self.request.to, &member.path)?;
                let mut reader = zip
                    .by_name(entry)
                    .map_err(|e| format!("cannot find entry {entry:?} in the Archive: {e}"))?;
                place(
                    &mut reader,
                    member.size,
                    &member.sha256,
                    &target,
                    self.request.dry_run,
                )
            })();
            self.emit(&member.path, Some(path), result);
        }
    }
}

/// The entry name of a member: its Source path, made relative to the
/// `entryBase` of a legacy per-directory Archive.
fn entry_name<'p>(path: &'p str, entry_base: Option<&str>) -> Result<&'p str, String> {
    match entry_base {
        None | Some("") => Ok(path),
        Some(base) => path
            .strip_prefix(base)
            .and_then(|rest| rest.strip_prefix('/'))
            .ok_or_else(|| format!("member {path:?} is not under entryBase {base:?}")),
    }
}

/// What is at a target path before restoring.
enum Existing {
    Absent,
    Same,
}

/// Restores one file from `reader` to `target`, checking size and SHA-256.
fn place(
    reader: &mut dyn Read,
    size: u64,
    sha256: &str,
    target: &Path,
    dry_run: bool,
) -> Result<RestoreStatus, String> {
    match existing(target, size, sha256)? {
        Existing::Same => {
            check(reader, &mut io::sink(), size, sha256).map_err(content)?;
            Ok(RestoreStatus::AlreadyPresent)
        }
        Existing::Absent if dry_run => {
            check(reader, &mut io::sink(), size, sha256).map_err(content)?;
            Ok(RestoreStatus::Verified)
        }
        Existing::Absent => {
            write_new(reader, size, sha256, target)?;
            Ok(RestoreStatus::Restored)
        }
    }
}

fn content(problem: String) -> String {
    format!("the downloaded content {problem}")
}

fn existing(target: &Path, size: u64, sha256: &str) -> Result<Existing, String> {
    let metadata = match fs::symlink_metadata(target) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Existing::Absent),
        Err(e) => return Err(format!("cannot check the target: {e}")),
    };
    let differs = || "a different file already exists at the target; not overwritten".to_owned();
    if !metadata.is_file() {
        return Err("something other than a file exists at the target; not overwritten".into());
    }
    if metadata.len() != size {
        return Err(differs());
    }
    let mut file = File::open(target).map_err(|e| format!("cannot read the target: {e}"))?;
    match check(&mut file, &mut io::sink(), size, sha256) {
        Ok(()) => Ok(Existing::Same),
        Err(_) => Err(differs()),
    }
}

/// Copies into a temporary file beside the target, then moves it into place
/// only if it checks out and the target is still free.
fn write_new(reader: &mut dyn Read, size: u64, sha256: &str, target: &Path) -> Result<(), String> {
    let parent = target.parent().expect("a target always has a parent");
    fs::create_dir_all(parent).map_err(|e| format!("cannot create the target folder: {e}"))?;
    let name = target
        .file_name()
        .expect("a target always has a name")
        .to_string_lossy();
    let temp = parent.join(format!(".{name}.{}.restoring", std::process::id()));
    let result = (|| {
        let mut out =
            File::create_new(&temp).map_err(|e| format!("cannot create a temporary file: {e}"))?;
        check(reader, &mut out, size, sha256).map_err(content)?;
        out.sync_all()
            .map_err(|e| format!("cannot write the target: {e}"))?;
        drop(out);
        if fs::symlink_metadata(target).is_ok() {
            return Err("a file appeared at the target meanwhile; not overwritten".to_owned());
        }
        fs::rename(&temp, target).map_err(|e| format!("cannot move the file into place: {e}"))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Streams `reader` into `out`, failing unless size and SHA-256 match.
fn check(
    reader: &mut dyn Read,
    out: &mut dyn Write,
    size: u64,
    sha256: &str,
) -> Result<(), String> {
    let mut hasher = Sha256Hasher::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("could not be read: {e}")),
        };
        hasher.update(&buffer[..read]);
        out.write_all(&buffer[..read])
            .map_err(|e| format!("could not be written to the target: {e}"))?;
    }
    if hasher.bytes() != size {
        return Err(format!(
            "is {} bytes, the Manifest lists {size}",
            hasher.bytes()
        ));
    }
    let actual = hasher.finish_hex();
    if !actual.eq_ignore_ascii_case(sha256) {
        return Err(format!(
            "does not match the Manifest SHA-256 (got {actual})"
        ));
    }
    Ok(())
}
