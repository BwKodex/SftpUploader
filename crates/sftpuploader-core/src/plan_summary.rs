//! The Plan Summary of a Dry Run (docs/spec/packaging.md, "Dry Run and Plan
//! Summary") and the per-file Report it is never mixed with.
//!
//! - [`PlanSummary`]: the only exportable artefact. Counts and sizes per
//!   rule, per Archive set and per default-routed bucket, plus warnings. No
//!   real path: where a file or Archive must be shown it is a Shape
//!   ([`Masker::shape`]). Deterministic: everything is sorted, the only
//!   timestamp is `generatedAt` in the header, `summaryVersion` versions the
//!   format, and [`PlanSummary::to_json`] is pretty JSON so plain `diff`
//!   compares two summaries line by line.
//! - [`file_report`]: one [`PlannedFile`] per scanned file with its real
//!   path. Local only, never exported, never part of the summary.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::archive::{Plan, PlanFile, percent_encode};
use crate::config::PackagingPolicy;
use crate::manifest::ProfileInfo;
use crate::mask::{GROUP_TOKEN, Masker, RUN_TOKEN};

/// The `summaryVersion` written by this tool. Bump it when a field changes
/// meaning or is removed; adding a field keeps it.
pub const SUMMARY_VERSION: u32 = 1;

const MIB: u64 = 1024 * 1024;

/// The Plan Summary of one Dry Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PlanSummary {
    pub summary_version: u32,
    pub tool_version: String,
    /// The Dry Run's start: the only timestamp in the summary.
    #[serde(with = "time::serde::rfc3339")]
    #[cfg_attr(feature = "specta", specta(type = String))]
    pub generated_at: OffsetDateTime,
    /// Sorted by Source name.
    pub sources: Vec<SourceSummary>,
    /// Sorted by Source, then kind, then shape.
    pub warnings: Vec<PlanWarning>,
}

/// One Source's part of the summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SourceSummary {
    pub source: String,
    pub policy: PackagingPolicy,
    /// The Packaging Profile the Source uses, if any.
    pub profile: Option<PlanProfile>,
    /// Every scanned file, ignored ones included.
    pub files: u64,
    pub bytes: u64,
    /// Files an Ignore rule (or ignore list) excluded: a count only.
    pub ignored: FileCount,
    /// Files a Keep rule uploads as-is (not the default-routed ones).
    pub kept: Tally,
    /// Per named Archive rule (Source, profile and legacy `archive.rules`),
    /// sorted by name.
    pub rules: Vec<RuleTally>,
    /// Archives grouped by (rule, Shape of the Archive path), sorted.
    pub archive_sets: Vec<ArchiveSet>,
    pub default_routed: DefaultRouted,
}

/// A Packaging Profile as the Manifest records it: name, version and the
/// SHA-256 of its file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PlanProfile {
    pub name: String,
    pub version: u64,
    pub sha256: String,
}

impl From<&ProfileInfo> for PlanProfile {
    fn from(info: &ProfileInfo) -> Self {
        Self {
            name: info.name.clone(),
            version: info.version,
            sha256: info.sha256.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct FileCount {
    pub files: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct Tally {
    pub files: u64,
    pub bytes: u64,
}

/// What one named Archive rule packs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RuleTally {
    pub rule: String,
    pub archives: u64,
    pub files: u64,
    pub bytes: u64,
}

/// Archives of one rule (`None`: packed by the `archive` policy) whose paths
/// share a Shape, such as every `{run}/{group}.zip`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ArchiveSet {
    pub rule: Option<String>,
    pub shape: String,
    pub archives: u64,
    /// Members, and the sum of their sizes (before any compression).
    pub files: u64,
    pub bytes: u64,
    pub largest_archive_bytes: u64,
}

/// Files no rule selected, so they followed the Packaging Policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct DefaultRouted {
    pub files: u64,
    pub bytes: u64,
    pub routed_to: RoutedTo,
    /// Sorted by shape.
    pub shapes: Vec<ShapeTally>,
}

/// Where the policy sends default-routed files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum RoutedTo {
    AsIs,
    Archive,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ShapeTally {
    pub shape: String,
    pub files: u64,
    pub bytes: u64,
}

/// A non-fatal finding; `--strict` makes any of them exit 1.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum PlanWarning {
    /// Files planned into an Archive above the large-file threshold.
    #[serde(rename_all = "camelCase")]
    LargeFiles {
        source: String,
        threshold_mib: u64,
        files: u64,
        largest_bytes: u64,
        shapes: Vec<ShapeTally>,
    },
    /// Archives that share their path with another object of the Source
    /// (they would fail with `NameCollision`).
    #[serde(rename_all = "camelCase")]
    NameCollision {
        source: String,
        shape: String,
        archives: u64,
    },
}

impl PlanWarning {
    pub fn source(&self) -> &str {
        match self {
            PlanWarning::LargeFiles { source, .. } | PlanWarning::NameCollision { source, .. } => {
                source
            }
        }
    }
}

/// One Source's plan, as [`PlanSummary::add_source`] needs it.
pub struct SourcePlan<'a> {
    pub source: &'a str,
    pub policy: PackagingPolicy,
    pub profile: Option<&'a ProfileInfo>,
    /// The scanned files the plan's indices point into.
    pub files: &'a [PlanFile],
    pub plan: &'a Plan,
    /// The Source's masker ([`Masker::for_source`] with its profile's
    /// mask patterns).
    pub masker: &'a Masker,
    /// The profile's `large_file_warn_mib`, else `plan.large_file_warn_mib`;
    /// 0 turns the warning off.
    pub large_file_warn_mib: u64,
}

impl PlanSummary {
    /// An empty summary of a Dry Run started at `generated_at`.
    pub fn new(generated_at: OffsetDateTime) -> Self {
        Self {
            summary_version: SUMMARY_VERSION,
            tool_version: crate::TOOL_VERSION.to_owned(),
            generated_at,
            sources: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Adds one Source (in any order; the summary stays sorted).
    pub fn add_source(&mut self, input: &SourcePlan<'_>) {
        let (summary, warnings) = summarize(input);
        let at = self
            .sources
            .partition_point(|s| s.source.as_str() < input.source);
        self.sources.insert(at, summary);
        self.warnings.extend(warnings);
        self.warnings
            .sort_by(|a, b| a.source().cmp(b.source()).then_with(|| a.cmp(b)));
    }

    pub fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }

    /// Pretty JSON (two-space indent, fields in declaration order) ending in
    /// a newline.
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).expect("a summary serialises");
        text.push('\n');
        text
    }
}

fn summarize(input: &SourcePlan<'_>) -> (SourceSummary, Vec<PlanWarning>) {
    let SourcePlan {
        source,
        files,
        plan,
        masker,
        ..
    } = *input;
    let size = |i: usize| files[i].size;
    let default_routed: std::collections::HashSet<usize> =
        plan.default_routed.iter().copied().collect();

    let mut kept = Tally::default();
    for &i in plan.as_is.iter().filter(|i| !default_routed.contains(i)) {
        kept.files += 1;
        kept.bytes += size(i);
    }

    let mut rules: BTreeMap<String, RuleTally> = BTreeMap::new();
    let mut sets: BTreeMap<(Option<String>, String), ArchiveSet> = BTreeMap::new();
    let mut collisions: BTreeMap<String, u64> = BTreeMap::new();
    let threshold = input.large_file_warn_mib.saturating_mul(MIB);
    let mut large: BTreeMap<String, ShapeTally> = BTreeMap::new();
    for archive in &plan.archives {
        let bytes: u64 = archive.members.iter().map(|m| size(m.index)).sum();
        let members = archive.members.len() as u64;
        let shape = archive_masker(
            masker,
            archive.run_unit.as_deref(),
            archive.group.as_deref(),
        )
        .shape(&archive.path);
        if let Some(rule) = &archive.rule {
            let tally = rules.entry(rule.clone()).or_insert_with(|| RuleTally {
                rule: rule.clone(),
                archives: 0,
                files: 0,
                bytes: 0,
            });
            tally.archives += 1;
            tally.files += members;
            tally.bytes += bytes;
        }
        let set = sets
            .entry((archive.rule.clone(), shape.clone()))
            .or_insert_with(|| ArchiveSet {
                rule: archive.rule.clone(),
                shape: shape.clone(),
                archives: 0,
                files: 0,
                bytes: 0,
                largest_archive_bytes: 0,
            });
        set.archives += 1;
        set.files += members;
        set.bytes += bytes;
        set.largest_archive_bytes = set.largest_archive_bytes.max(bytes);
        if archive.collision.is_some() {
            *collisions.entry(shape).or_default() += 1;
        }
        if threshold > 0 {
            for member in &archive.members {
                let file = &files[member.index];
                if file.size > threshold {
                    add_shape(&mut large, masker.shape(&file.path), file.size);
                }
            }
        }
    }

    let mut routed: BTreeMap<String, ShapeTally> = BTreeMap::new();
    for &i in &plan.default_routed {
        add_shape(&mut routed, masker.shape(&files[i].path), size(i));
    }
    let summary = SourceSummary {
        source: source.to_owned(),
        policy: input.policy,
        profile: input.profile.map(PlanProfile::from),
        files: files.len() as u64,
        bytes: files.iter().map(|f| f.size).sum(),
        ignored: FileCount {
            files: plan.ignored.len() as u64,
        },
        kept,
        rules: rules.into_values().collect(),
        archive_sets: sets.into_values().collect(),
        default_routed: DefaultRouted {
            files: plan.default_routed.len() as u64,
            bytes: plan.default_routed.iter().map(|&i| size(i)).sum(),
            routed_to: match input.policy {
                PackagingPolicy::Upload => RoutedTo::AsIs,
                PackagingPolicy::Archive => RoutedTo::Archive,
            },
            shapes: routed.into_values().collect(),
        },
    };

    let mut warnings: Vec<PlanWarning> = collisions
        .into_iter()
        .map(|(shape, archives)| PlanWarning::NameCollision {
            source: source.to_owned(),
            shape,
            archives,
        })
        .collect();
    if !large.is_empty() {
        let shapes: Vec<ShapeTally> = large.into_values().collect();
        warnings.push(PlanWarning::LargeFiles {
            source: source.to_owned(),
            threshold_mib: input.large_file_warn_mib,
            files: shapes.iter().map(|s| s.files).sum(),
            largest_bytes: largest_of(plan, files, threshold),
            shapes,
        });
    }
    (summary, warnings)
}

/// The largest member above `threshold` of any Archive.
fn largest_of(plan: &Plan, files: &[PlanFile], threshold: u64) -> u64 {
    plan.archives
        .iter()
        .flat_map(|a| &a.members)
        .map(|m| files[m.index].size)
        .filter(|&s| s > threshold)
        .max()
        .unwrap_or(0)
}

/// The Source's masker plus the Archive's own Run Unit and Group values,
/// as written and percent-encoded (the form Archive names use).
fn archive_masker(masker: &Masker, run_unit: Option<&str>, group: Option<&str>) -> Masker {
    let mut masker = masker.clone();
    for (value, token) in [(run_unit, RUN_TOKEN), (group, GROUP_TOKEN)] {
        if let Some(value) = value {
            masker = masker
                .literal(value, token)
                .literal(&percent_encode(value), token);
        }
    }
    masker
}

fn add_shape(shapes: &mut BTreeMap<String, ShapeTally>, shape: String, bytes: u64) {
    let tally = shapes.entry(shape.clone()).or_insert_with(|| ShapeTally {
        shape,
        files: 0,
        bytes: 0,
    });
    tally.files += 1;
    tally.bytes += bytes;
}

/// One scanned file in the local per-file Report of a Dry Run. Real paths:
/// never exported, never part of the [`PlanSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PlannedFile {
    /// Source-relative path.
    pub path: String,
    pub size: u64,
    pub route: PlannedRoute,
    /// The Source-relative path of the Archive it is packed into.
    pub archive: Option<String>,
    /// No rule selected it; it followed the Packaging Policy.
    pub default_routed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum PlannedRoute {
    Ignored,
    /// Uploaded individually (kept, or default-routed under `upload`).
    Kept,
    Archived,
}

/// The per-file Report of one Source's plan, sorted by path.
pub fn file_report(files: &[PlanFile], plan: &Plan) -> Vec<PlannedFile> {
    let mut report: Vec<PlannedFile> = files
        .iter()
        .map(|f| PlannedFile {
            path: f.path.clone(),
            size: f.size,
            route: PlannedRoute::Kept,
            archive: None,
            default_routed: false,
        })
        .collect();
    for &i in &plan.ignored {
        report[i].route = PlannedRoute::Ignored;
    }
    for &i in &plan.default_routed {
        report[i].default_routed = true;
    }
    for archive in &plan.archives {
        for member in &archive.members {
            report[member.index].route = PlannedRoute::Archived;
            report[member.index].archive = Some(archive.path.clone());
        }
    }
    report.sort_by(|a, b| a.path.cmp(&b.path));
    report
}
