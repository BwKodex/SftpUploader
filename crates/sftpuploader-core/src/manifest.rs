//! The Manifest (schema v1): its model and the streaming writer.
//!
//! The JSON Schema is `docs/manifest.schema.json` (also available as
//! [`SCHEMA_JSON`]); every Manifest a test produces should validate against it.
//! Changes within schema v1 are additive only.
//!
//! The writer streams: nodes come from a factory that is called twice (once
//! for the `root` tree, once for the flat `members`), so a caller can feed it
//! from an iterator over a sorted store instead of a list in memory. Nodes must
//! be sorted by [`compare_paths`] (UTF-16 ordinal, as the .NET tool sorts).

use std::cmp::Ordering;
use std::io::{self, Write};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::config::PackagingPolicy;

/// The Manifest JSON Schema (schema v1 with the additive SftpUploader fields).
pub const SCHEMA_JSON: &str = include_str!("../../../docs/manifest.schema.json");

/// The `schemaVersion` written into every Manifest.
pub const SCHEMA_VERSION: u32 = 1;

/// The Run kind recorded in `run.mode` (`"Run"` or `"Retry"`, as in .NET).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunKind {
    Run,
    Retry,
}

impl RunKind {
    fn as_str(self) -> &'static str {
        match self {
            RunKind::Run => "Run",
            RunKind::Retry => "Retry",
        }
    }
}

/// Provenance and verdict of the Manifest of one Source.
#[derive(Debug, Clone)]
pub struct ManifestHeader {
    pub source: String,
    /// True only when no file failed and none was deferred.
    pub complete: bool,
    pub run_id: Uuid,
    pub started_at: OffsetDateTime,
    /// Also written as `generatedAt`.
    pub completed_at: OffsetDateTime,
    pub mode: RunKind,
    /// Use [`crate::TOOL_VERSION`].
    pub tool_version: String,
    pub machine_name: String,
    /// Names of earlier Manifests this one replaces (run-stamped Manifests).
    pub supersedes: Vec<String>,
    /// How the Source was packaged (top-level `packaging`); omitted if `None`.
    pub packaging: Option<Packaging>,
}

/// The Manifest's `packaging` object: patterns and versions only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packaging {
    pub policy: PackagingPolicy,
    /// The Packaging Profile the Source used, if any.
    pub profile: Option<ProfileInfo>,
    /// The pinned deflate encoder; only when a member is compressed.
    pub encoder: Option<EncoderInfo>,
}

/// `packaging.profile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileInfo {
    pub name: String,
    pub version: u64,
    /// Lower-case hex SHA-256 of the profile file.
    pub sha256: String,
}

/// `packaging.encoder`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderInfo {
    pub name: String,
    pub version: String,
    pub level: i64,
}

/// A file of the Source whose newest version is not on the server
/// (`failures`), or that was deferred as Too Recent (`deferred`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub reason: String,
}

/// An original file packed into an Archive, with its own hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveMember {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub modified: Option<OffsetDateTime>,
    /// Compressed with the pinned deflate encoder (Manifest
    /// `compression: "deflate"`); stored otherwise.
    pub deflated: bool,
}

/// What kind of object a [`ManifestNode`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    File,
    Archive {
        members: Vec<ArchiveMember>,
        /// The Archive Rule that selected the members (Manifest `rule`).
        rule: Option<String>,
        /// Legacy `per_directory` Archives: the directory prefix the entry
        /// names are relative to (Manifest `entryBase`).
        entry_base: Option<String>,
        /// The Run Unit the Archive belongs to (Manifest `runUnit`).
        run_unit: Option<String>,
        /// The Group it holds (Manifest `group`); `None` when run-level.
        group: Option<String>,
    },
}

/// An object physically on the server: a plain file or an Archive.
/// `path` is relative to the Source with forward slashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestNode {
    pub path: String,
    pub size: u64,
    /// Lower-case hex SHA-256.
    pub sha256: String,
    pub kind: NodeKind,
    /// The file left its Source after it was delivered.
    pub missing_at_source: bool,
    /// Written straight to its final name (upload strategy `direct`).
    pub direct_upload: bool,
}

impl ManifestNode {
    pub fn file(path: impl Into<String>, size: u64, sha256: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            size,
            sha256: sha256.into(),
            kind: NodeKind::File,
            missing_at_source: false,
            direct_upload: false,
        }
    }

    pub fn archive(
        path: impl Into<String>,
        size: u64,
        sha256: impl Into<String>,
        members: Vec<ArchiveMember>,
    ) -> Self {
        Self {
            kind: NodeKind::Archive {
                members,
                rule: None,
                entry_base: None,
                run_unit: None,
                group: None,
            },
            ..Self::file(path, size, sha256)
        }
    }

    /// Records the Archive Rule of an Archive node (no effect on a file).
    pub fn with_rule(mut self, name: impl Into<String>) -> Self {
        if let NodeKind::Archive { rule, .. } = &mut self.kind {
            *rule = Some(name.into());
        }
        self
    }

    /// Records the `entryBase` of a legacy `per_directory` Archive node (no
    /// effect on a file).
    pub fn with_entry_base(mut self, base: impl Into<String>) -> Self {
        if let NodeKind::Archive { entry_base, .. } = &mut self.kind {
            *entry_base = Some(base.into());
        }
        self
    }

    /// Records the Run Unit of an Archive node (no effect on a file).
    pub fn with_run_unit(mut self, value: impl Into<String>) -> Self {
        if let NodeKind::Archive { run_unit, .. } = &mut self.kind {
            *run_unit = Some(value.into());
        }
        self
    }

    /// Records the Group of an Archive node (no effect on a file).
    pub fn with_group(mut self, value: impl Into<String>) -> Self {
        if let NodeKind::Archive { group, .. } = &mut self.kind {
            *group = Some(value.into());
        }
        self
    }

    fn type_name(&self) -> &'static str {
        match self.kind {
            NodeKind::File => "file",
            NodeKind::Archive { .. } => "archive",
        }
    }
}

/// Orders Source-relative paths by UTF-16 code units (the .NET ordinal
/// order). The Manifest, the Flat Manifest and Archive entries use it.
pub fn compare_paths(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Writes the Manifest JSON of one Source. `nodes` is called twice and must
/// yield the same nodes, sorted by [`compare_paths`], each time.
pub fn write_manifest<'a, W, F, I>(
    out: W,
    header: &ManifestHeader,
    failures: &[Problem],
    deferred: &[Problem],
    nodes: F,
) -> io::Result<()>
where
    W: Write,
    F: Fn() -> I,
    I: IntoIterator<Item = &'a ManifestNode>,
{
    let mut json = JsonWriter::new(io::BufWriter::new(out));
    json.begin_object(None)?;
    json.number("schemaVersion", u64::from(SCHEMA_VERSION))?;
    json.string("hashAlgorithm", "sha256")?;
    json.string("generatedAt", &timestamp(header.completed_at))?;
    json.boolean("complete", header.complete)?;
    json.string("source", &header.source)?;

    json.begin_object(Some("run"))?;
    json.string("runId", &header.run_id.hyphenated().to_string())?;
    json.string("startedAt", &timestamp(header.started_at))?;
    json.string("completedAt", &timestamp(header.completed_at))?;
    json.string("mode", header.mode.as_str())?;
    json.string("toolVersion", &header.tool_version)?;
    json.string("machineName", &header.machine_name)?;
    if !header.supersedes.is_empty() {
        json.begin_array(Some("supersedes"))?;
        for name in &header.supersedes {
            json.string_value(name)?;
        }
        json.end_array()?;
    }
    json.end_object()?;

    if let Some(packaging) = &header.packaging {
        write_packaging(&mut json, packaging)?;
    }
    write_problems(&mut json, "failures", failures)?;
    write_problems(&mut json, "deferred", deferred)?;
    write_tree(&mut json, nodes())?;
    write_members(&mut json, nodes())?;
    json.end_object()?;
    json.finish()
}

fn timestamp(at: OffsetDateTime) -> String {
    at.to_offset(time::UtcOffset::UTC)
        .format(&Rfc3339)
        .expect("a UTC timestamp always formats as RFC 3339")
}

fn write_packaging<W: Write>(json: &mut JsonWriter<W>, packaging: &Packaging) -> io::Result<()> {
    json.begin_object(Some("packaging"))?;
    json.string(
        "policy",
        match packaging.policy {
            PackagingPolicy::Upload => "Upload",
            PackagingPolicy::Archive => "Archive",
        },
    )?;
    if let Some(profile) = &packaging.profile {
        json.begin_object(Some("profile"))?;
        json.string("name", &profile.name)?;
        json.number("version", profile.version)?;
        json.string("sha256", &profile.sha256)?;
        json.end_object()?;
    }
    if let Some(encoder) = &packaging.encoder {
        json.begin_object(Some("encoder"))?;
        json.string("name", &encoder.name)?;
        json.string("version", &encoder.version)?;
        json.element(Some("level"))?;
        write!(json.out, "{}", encoder.level)?;
        json.end_object()?;
    }
    json.end_object()
}

fn write_problems<W: Write>(
    json: &mut JsonWriter<W>,
    name: &str,
    problems: &[Problem],
) -> io::Result<()> {
    json.begin_array(Some(name))?;
    for problem in problems {
        json.begin_object(None)?;
        json.string("path", &problem.path)?;
        json.string("reason", &problem.reason)?;
        json.end_object()?;
    }
    json.end_array()
}

fn write_tree<'a, W: Write>(
    json: &mut JsonWriter<W>,
    nodes: impl IntoIterator<Item = &'a ManifestNode>,
) -> io::Result<()> {
    json.begin_object(Some("root"))?;
    json.string("type", "directory")?;
    json.string("name", "")?;
    json.begin_array(Some("children"))?;

    let mut open: Vec<&str> = Vec::new();
    for node in nodes {
        let mut parts: Vec<&str> = node.path.split('/').collect();
        let name = parts.pop().unwrap_or_default();
        let common = open.iter().zip(&parts).take_while(|(a, b)| a == b).count();
        for _ in common..open.len() {
            json.end_array()?;
            json.end_object()?;
        }
        open.truncate(common);
        for dir in &parts[common..] {
            json.begin_object(None)?;
            json.string("type", "directory")?;
            json.string("name", dir)?;
            json.begin_array(Some("children"))?;
            open.push(dir);
        }
        write_tree_node(json, node, name)?;
    }
    for _ in &open {
        json.end_array()?;
        json.end_object()?;
    }

    json.end_array()?;
    json.end_object()
}

fn write_node_fields<W: Write>(json: &mut JsonWriter<W>, node: &ManifestNode) -> io::Result<()> {
    json.number("size", node.size)?;
    json.string("sha256", &node.sha256)?;
    if node.missing_at_source {
        json.boolean("missingAtSource", true)?;
    }
    if node.direct_upload {
        json.boolean("directUpload", true)?;
    }
    if let NodeKind::Archive {
        rule,
        entry_base,
        run_unit,
        group,
        ..
    } = &node.kind
    {
        if let Some(rule) = rule {
            json.string("rule", rule)?;
        }
        if let Some(run_unit) = run_unit {
            json.string("runUnit", run_unit)?;
        }
        if let Some(group) = group {
            json.string("group", group)?;
        }
        if let Some(entry_base) = entry_base {
            json.string("entryBase", entry_base)?;
        }
    }
    Ok(())
}

fn write_tree_node<W: Write>(
    json: &mut JsonWriter<W>,
    node: &ManifestNode,
    name: &str,
) -> io::Result<()> {
    json.begin_object(None)?;
    json.string("type", node.type_name())?;
    json.string("name", name)?;
    write_node_fields(json, node)?;
    if let NodeKind::Archive { members, .. } = &node.kind {
        json.begin_array(Some("members"))?;
        for member in members {
            json.begin_object(None)?;
            json.string("path", &member.path)?;
            json.number("size", member.size)?;
            json.string("sha256", &member.sha256)?;
            if let Some(modified) = member.modified {
                json.string("modified", &timestamp(modified))?;
            }
            if member.deflated {
                json.string("compression", "deflate")?;
            }
            json.end_object()?;
        }
        json.end_array()?;
    }
    json.end_object()
}

fn write_members<'a, W: Write>(
    json: &mut JsonWriter<W>,
    nodes: impl IntoIterator<Item = &'a ManifestNode>,
) -> io::Result<()> {
    json.begin_array(Some("members"))?;
    for node in nodes {
        json.begin_object(None)?;
        json.string("path", &node.path)?;
        json.string("type", node.type_name())?;
        write_node_fields(json, node)?;
        json.end_object()?;
    }
    json.end_array()
}

/// A minimal streaming JSON writer with two-space indentation.
struct JsonWriter<W: Write> {
    out: W,
    /// One entry per open container: has it got an element yet?
    stack: Vec<bool>,
}

impl<W: Write> JsonWriter<W> {
    fn new(out: W) -> Self {
        Self {
            out,
            stack: Vec::new(),
        }
    }

    fn element(&mut self, key: Option<&str>) -> io::Result<()> {
        if let Some(has_element) = self.stack.last_mut() {
            if *has_element {
                self.out.write_all(b",")?;
            }
            *has_element = true;
            self.out.write_all(b"\n")?;
            for _ in 0..self.stack.len() {
                self.out.write_all(b"  ")?;
            }
        }
        if let Some(key) = key {
            serde_json::to_writer(&mut self.out, key)?;
            self.out.write_all(b": ")?;
        }
        Ok(())
    }

    fn close(&mut self, bracket: &[u8]) -> io::Result<()> {
        let had_element = self.stack.pop().unwrap_or(false);
        if had_element {
            self.out.write_all(b"\n")?;
            for _ in 0..self.stack.len() {
                self.out.write_all(b"  ")?;
            }
        }
        self.out.write_all(bracket)
    }

    fn begin_object(&mut self, key: Option<&str>) -> io::Result<()> {
        self.element(key)?;
        self.out.write_all(b"{")?;
        self.stack.push(false);
        Ok(())
    }

    fn end_object(&mut self) -> io::Result<()> {
        self.close(b"}")
    }

    fn begin_array(&mut self, key: Option<&str>) -> io::Result<()> {
        self.element(key)?;
        self.out.write_all(b"[")?;
        self.stack.push(false);
        Ok(())
    }

    fn end_array(&mut self) -> io::Result<()> {
        self.close(b"]")
    }

    fn string(&mut self, key: &str, value: &str) -> io::Result<()> {
        self.element(Some(key))?;
        serde_json::to_writer(&mut self.out, value).map_err(io::Error::from)
    }

    fn string_value(&mut self, value: &str) -> io::Result<()> {
        self.element(None)?;
        serde_json::to_writer(&mut self.out, value).map_err(io::Error::from)
    }

    fn number(&mut self, key: &str, value: u64) -> io::Result<()> {
        self.element(Some(key))?;
        write!(self.out, "{value}")
    }

    fn boolean(&mut self, key: &str, value: bool) -> io::Result<()> {
        self.element(Some(key))?;
        self.out.write_all(if value { b"true" } else { b"false" })
    }

    fn finish(mut self) -> io::Result<()> {
        self.out.write_all(b"\n")?;
        self.out.flush()
    }
}
