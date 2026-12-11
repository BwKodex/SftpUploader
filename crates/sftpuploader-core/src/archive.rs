//! The Archive planner for the legacy `archive.rules` (the .NET model).
//!
//! Each file is matched against the rules in order (case-insensitive regex
//! searched in the Source-relative path); the first match wins. Matches are
//! grouped per rule and directory (`per_directory`) or per rule
//! (`per_rule`); a group with fewer than `min_files` files stays individual
//! files. Everything else is uploaded as-is.
//!
//! The plan holds indices into the caller's file list, so the engine keeps
//! its own file records. The packaging model ([`crate::packaging`]) runs
//! these rules after a Source's Ignore, Keep and Archive rules and produces
//! the same [`Plan`] shape.

use std::collections::{BTreeMap, HashMap};

use regex::{Regex, RegexBuilder};
use time::Date;

use crate::config::{ArchiveGrouping, ConfigError, LegacyArchiveRule};
use crate::manifest::compare_paths;
use crate::zip::compare_entry_names;

/// A file as the planner sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanFile {
    /// Source-relative, forward slashes.
    pub path: String,
    pub size: u64,
}

/// Values for the Archive name placeholders.
#[derive(Debug, Clone)]
pub struct NameContext {
    /// The Source name: `{dir}` of files at the Source root.
    pub source: String,
    /// `{date}`, written `YYYY-MM-DD` (the Run's start date, UTC).
    pub date: Date,
}

/// Packed files and their Archives, plus the files uploaded as-is.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Indices of files uploaded individually, in input order.
    pub as_is: Vec<usize>,
    /// Sorted by `path` ([`compare_paths`]).
    pub archives: Vec<PlannedArchive>,
    /// Indices of files an Ignore Rule excluded, in input order.
    pub ignored: Vec<usize>,
    /// Indices of files no rule selected, so they followed the Packaging
    /// Policy (uploaded as-is or packed), in input order.
    pub default_routed: Vec<usize>,
}

/// One Archive to build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedArchive {
    /// Source-relative path of the Archive object.
    pub path: String,
    /// The Archive Rule's name (Manifest `rule`); `None` for an Archive of
    /// files packed by the `archive` Packaging Policy.
    pub rule: Option<String>,
    /// `per_directory` only: the directory the entry names are relative to
    /// (Manifest `entryBase`; empty for the Source root).
    pub entry_base: Option<String>,
    /// The Run Unit (the `run` capture of the Source's `run_pattern`) of the
    /// members; `None` without a run pattern or for files that have none.
    pub run_unit: Option<String>,
    /// The Group (the `group` capture of the Source's `group_pattern`) of
    /// the members; `None` for a run-level Archive.
    pub group: Option<String>,
    /// A run-level Archive of a Source with a group or run pattern: it is
    /// deferred while any file of its Run Unit is Too Recent.
    pub run_level: bool,
    /// Sorted by entry name, the order the zip stores them in.
    pub members: Vec<PlannedMember>,
    /// Set when another object of the Source has the same path: the Archive
    /// is not uploaded and fails with this reason (`NameCollision`).
    pub collision: Option<String>,
}

/// One file inside a [`PlannedArchive`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedMember {
    /// Index into the planned file list.
    pub index: usize,
    pub entry_name: String,
}

/// Compiled `archive.rules`.
#[derive(Debug, Clone, Default)]
pub struct LegacyRules {
    rules: Vec<(LegacyArchiveRule, Regex)>,
}

impl LegacyRules {
    /// Compiles every pattern; an invalid one is a configuration error.
    pub fn compile(rules: &[LegacyArchiveRule]) -> Result<Self, ConfigError> {
        let rules = rules
            .iter()
            .map(|rule| {
                RegexBuilder::new(&rule.pattern)
                    .case_insensitive(true)
                    .build()
                    .map(|regex| (rule.clone(), regex))
                    .map_err(|e| {
                        ConfigError(format!(
                            "archive.rules '{}': invalid pattern: {e}",
                            rule.name
                        ))
                    })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { rules })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Plans the given files (any order).
    pub fn plan(&self, files: &[PlanFile], names: &NameContext) -> Plan {
        self.plan_indices(files, 0..files.len(), names)
    }

    /// Plans only the files at `indices` (the rest of `files` is not
    /// considered, except as names an Archive may collide with).
    pub(crate) fn plan_indices(
        &self,
        files: &[PlanFile],
        indices: impl IntoIterator<Item = usize>,
        names: &NameContext,
    ) -> Plan {
        // (rule index, directory or None for per_rule) -> member indices.
        let mut groups: BTreeMap<(usize, Option<String>), Vec<usize>> = BTreeMap::new();
        let mut as_is = Vec::new();
        for index in indices {
            let file = &files[index];
            let Some(rule_index) = self
                .rules
                .iter()
                .position(|(_, re)| re.is_match(&file.path))
            else {
                as_is.push(index);
                continue;
            };
            let dir = match self.rules[rule_index].0.grouping {
                ArchiveGrouping::PerDirectory => Some(parent(&file.path).to_owned()),
                ArchiveGrouping::PerRule => None,
            };
            groups.entry((rule_index, dir)).or_default().push(index);
        }

        let mut archives = Vec::new();
        for ((rule_index, dir), indices) in groups {
            let rule = &self.rules[rule_index].0;
            if indices.len() < rule.min_files as usize {
                as_is.extend(indices);
                continue;
            }
            let dir_name = match dir.as_deref() {
                Some(dir) if !dir.is_empty() => dir.rsplit('/').next().unwrap_or(dir),
                _ => names.source.as_str(),
            };
            let name = expand(&rule.archive_name, &rule.name, dir_name, names.date);
            let path = match dir.as_deref() {
                Some(dir) if !dir.is_empty() => format!("{dir}/{name}"),
                _ => name,
            };
            let mut members: Vec<PlannedMember> = indices
                .into_iter()
                .map(|index| {
                    let file_path = &files[index].path;
                    let entry_name = match dir.as_deref() {
                        Some(dir) if !dir.is_empty() => file_path[dir.len() + 1..].to_owned(),
                        _ => file_path.clone(),
                    };
                    PlannedMember { index, entry_name }
                })
                .collect();
            members.sort_by(|a, b| compare_entry_names(&a.entry_name, &b.entry_name));
            archives.push(PlannedArchive {
                path,
                rule: Some(rule.name.clone()),
                entry_base: dir,
                run_unit: None,
                group: None,
                run_level: false,
                members,
                collision: None,
            });
        }
        as_is.sort_unstable();

        mark_collisions(&mut archives, files, &as_is);
        archives.sort_by(|a, b| compare_paths(&a.path, &b.path));
        Plan {
            as_is,
            archives,
            ..Plan::default()
        }
    }
}

pub(crate) fn mark_collisions(
    archives: &mut [PlannedArchive],
    files: &[PlanFile],
    as_is: &[usize],
) {
    let mut archive_paths: HashMap<String, usize> = HashMap::new();
    for archive in archives.iter() {
        *archive_paths.entry(archive.path.clone()).or_default() += 1;
    }
    for archive in archives.iter_mut() {
        if archive_paths[&archive.path] > 1 {
            archive.collision = Some(format!(
                "NameCollision: another Archive is also named {}",
                archive.path
            ));
        } else if as_is.iter().any(|&i| files[i].path == archive.path) {
            archive.collision = Some(format!(
                "NameCollision: a file of the Source is also named {}",
                archive.path
            ));
        }
    }
}

/// The directory part of a Source-relative path (`""` at the root).
pub(crate) fn parent(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

pub(crate) fn expand(template: &str, rule: &str, dir: &str, date: Date) -> String {
    let date = format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    );
    template
        .replace("{rule}", &percent_encode(rule))
        .replace("{dir}", &percent_encode(dir))
        .replace("{date}", &date)
}

/// Percent-encodes every byte outside `[A-Za-z0-9._-]` (upper-case hex).
pub fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
