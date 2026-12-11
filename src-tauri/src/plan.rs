//! The Plan Summary as the Upload screen's inline "View plan" shows it.
//!
//! PROVISIONAL: the Dry Run ticket (#36) owns the Plan Summary model in the
//! core. Until it lands this is the GUI's view of it (shape from the
//! prototype contract and docs/spec/packaging.md) and `latest_plan_summary`
//! has nothing to return. #36 should replace these types with the core's
//! (or map the core's onto them) and keep the command name.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PlanSummary {
    pub summary_version: u32,
    pub profile: Option<PlanProfile>,
    pub sources: Vec<PlanSource>,
    pub warnings: Vec<PlanWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PlanProfile {
    pub name: String,
    pub version: u32,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PlanSource {
    pub source: String,
    pub policy: sftpuploader_core::config::PackagingPolicy,
    pub files: u64,
    pub bytes: u64,
    pub shapes: Vec<PlanShape>,
}

/// A masked path pattern: no real names, digit runs as `#`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PlanShape {
    pub shape: String,
    pub route: PlanRoute,
    pub files: u64,
    pub bytes: u64,
    /// Matched no rule and fell to the Source's policy.
    pub default_routed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum PlanRoute {
    Upload,
    Keep,
    Archive,
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PlanWarning {
    pub code: String,
    pub message: String,
}
