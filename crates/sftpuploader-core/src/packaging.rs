//! The packaging model of one Source (docs/spec/packaging.md): its
//! Packaging Policy and its Ignore, Keep and Archive rules.
//!
//! Fixed precedence: Ignore, then Keep, then Archive, then the policy
//! default. Every file ends up in exactly one bucket of the [`Plan`]:
//! `ignored`, `as_is` (kept, or default-routed under `upload`) or an
//! Archive's members.
//!
//! A Keep rule with a Companion keeps a file only when its data file (the
//! companion template expanded for that file) was found in the scan and is
//! itself kept; otherwise the file falls through to the Archive rules and
//! the policy default.
//!
//! With a `group_pattern` or `run_pattern`, packed files go to one Archive
//! per (Archive rule if any, Run Unit, Group): `{run}/{group}.zip`, or the
//! run-level `{run}/_run.zip` for files without a Group (`{run}/` is
//! dropped for files without a Run Unit). Entry names are the full
//! Source-relative paths, so extracting every Archive at the Source root
//! rebuilds the tree; a manual `unzip` inside a run folder repeats the
//! prefix (use `unzip -d <Source root>`). The global legacy `archive.rules`
//! ignore both patterns.

use std::collections::{BTreeMap, HashMap, HashSet};

use regex::Regex;

use crate::archive::{
    LegacyRules, NameContext, Plan, PlanFile, PlannedArchive, PlannedMember, expand,
    mark_collisions, parent, percent_encode,
};
use crate::config::{
    Config, ConfigError, PackagingPolicy, RuleKind, SourceConfig, compile_pattern,
};
use crate::manifest::compare_paths;
use crate::zip::compare_entry_names;

/// The name of the policy-default Archive of a Source without group or
/// run patterns: the run-level Archive of its only Run Unit.
const RUN_LEVEL_NAME: &str = "_run.zip";

/// The default name of an Archive of one (Run Unit, Group).
const GROUPED_TEMPLATE: &str = "{run}/{group}.zip";

/// The default name of the run-level Archive of a Run Unit.
const RUN_LEVEL_TEMPLATE: &str = "{run}/_run.zip";

/// The built-in junk files (`ignore.use_defaults`), in any directory.
const JUNK_PATTERN: &str = r"(^|/)(\.DS_Store|Thumbs\.db|desktop\.ini)$";

/// The compiled packaging rules of one Source.
#[derive(Debug, Clone)]
pub struct Packager {
    policy: PackagingPolicy,
    /// Exact Source-relative paths (`ignore.files`, `source.ignore.files`).
    ignore_files: HashSet<String>,
    /// Ignore rules, the ignore pattern lists and the junk patterns.
    ignore: Vec<Regex>,
    keep: Vec<Regex>,
    companions: Vec<CompanionRule>,
    /// In config order; the first match wins.
    archive: Vec<(String, Regex)>,
    /// The global legacy `archive.rules`: ranked with the Archive rules,
    /// after the Source's own.
    legacy: LegacyRules,
    /// `group_pattern`, with its `(?<group>…)` capture.
    group: Option<Regex>,
    /// `run_pattern`, with its `(?<run>…)` capture.
    run: Option<Regex>,
}

/// A Keep rule that declares a Companion.
#[derive(Debug, Clone)]
struct CompanionRule {
    pattern: Regex,
    template: Vec<Part>,
}

/// A piece of a companion template.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    /// Literal text; `*` and `?` are wildcards within one path segment.
    Text(String),
    /// `{dir}`: the companion's directory (empty at the Source root).
    Dir,
    /// `{name}`: the companion's file name.
    Name,
    /// `{<group>}`: a named capture of the rule's pattern.
    Capture(String),
}

/// Where one file goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Ignored,
    Kept,
    Archived(usize),
    Default,
}

impl Packager {
    /// Compiles the rules that apply to `source`. Every unusable pattern or
    /// companion template is reported (key path, message and suggestion),
    /// not only the first.
    pub fn compile(config: &Config, source: &SourceConfig) -> Result<Self, ConfigError> {
        let mut problems = Vec::new();
        let at = format!("source[{}]", source.name);
        let mut packager = Packager {
            policy: source.packaging_policy,
            ignore_files: config
                .ignore
                .files
                .iter()
                .chain(&source.ignore.files)
                .cloned()
                .collect(),
            ignore: Vec::new(),
            keep: Vec::new(),
            companions: Vec::new(),
            archive: Vec::new(),
            legacy: LegacyRules::default(),
            group: None,
            run: None,
        };
        let captures = [
            ("group_pattern", "group", &source.group_pattern),
            ("run_pattern", "run", &source.run_pattern),
        ];
        for (key, capture, text) in captures {
            let Some(text) = text else { continue };
            let key = format!("{at}.{key}");
            let Some(regex) = pattern(&key, text, &mut problems) else {
                continue;
            };
            if !regex.capture_names().flatten().any(|n| n == capture) {
                problems.push(format!(
                    "{key}: the pattern has no named capture `(?<{capture}>...)`; \
                     wrap the part that names the {capture} in `(?<{capture}>...)`"
                ));
            } else if capture == "group" {
                packager.group = Some(regex);
            } else {
                packager.run = Some(regex);
            }
        }
        match LegacyRules::compile(&config.archive.rules) {
            Ok(legacy) => packager.legacy = legacy,
            Err(e) => problems.push(e.to_string()),
        }
        if config.ignore.use_defaults {
            packager
                .ignore
                .push(compile_pattern(JUNK_PATTERN).expect("valid"));
        }
        let ignore_lists = [
            ("ignore.patterns".to_owned(), &config.ignore.patterns),
            (format!("{at}.ignore.patterns"), &source.ignore.patterns),
        ];
        for (key, list) in ignore_lists {
            for (i, text) in list.iter().enumerate() {
                if let Some(regex) = pattern(&format!("{key}[{i}]"), text, &mut problems) {
                    packager.ignore.push(regex);
                }
            }
        }
        for (i, rule) in source.rules.iter().enumerate() {
            let key = format!("{at}.rules[{i}]");
            let Some(regex) = pattern(&format!("{key}.pattern"), &rule.pattern, &mut problems)
            else {
                continue;
            };
            match (rule.kind, &rule.companion) {
                (RuleKind::Ignore, _) => packager.ignore.push(regex),
                (RuleKind::Keep, None) => packager.keep.push(regex),
                (RuleKind::Keep, Some(template)) => match parse_template(template, &regex) {
                    Ok(template) => packager.companions.push(CompanionRule {
                        pattern: regex,
                        template,
                    }),
                    Err((message, suggestion)) => {
                        problems.push(format!("{key}.companion: {message}; {suggestion}"))
                    }
                },
                (RuleKind::Archive, _) => {
                    let name = rule.name.clone().unwrap_or_default();
                    packager.archive.push((name, regex));
                }
            }
        }
        if problems.is_empty() {
            Ok(packager)
        } else {
            Err(ConfigError(problems.join("\n")))
        }
    }

    /// Plans the given files (any order).
    pub fn plan(&self, files: &[PlanFile], names: &NameContext) -> Plan {
        let routes = self.routes(files);
        let mut plan = Plan::default();
        let mut packed: Vec<Vec<usize>> = vec![Vec::new(); self.archive.len()];
        let mut unmatched = Vec::new();
        for (index, route) in routes.iter().enumerate() {
            match route {
                Route::Ignored => plan.ignored.push(index),
                Route::Kept => plan.as_is.push(index),
                Route::Archived(rule) => packed[*rule].push(index),
                Route::Default => unmatched.push(index),
            }
        }
        if !self.legacy.is_empty() {
            let legacy = self.legacy.plan_indices(files, unmatched, names);
            plan.archives.extend(legacy.archives);
            unmatched = legacy.as_is;
        }
        let mut default_packed = Vec::new();
        for index in unmatched {
            plan.default_routed.push(index);
            match self.policy {
                PackagingPolicy::Upload => plan.as_is.push(index),
                PackagingPolicy::Archive => default_packed.push(index),
            }
        }
        plan.as_is.sort_unstable();
        plan.default_routed.sort_unstable();
        if self.group.is_some() || self.run.is_some() {
            self.pack_grouped(&mut plan, packed, default_packed, files, names);
        } else {
            if !default_packed.is_empty() {
                // The Source root is the only Run Unit and there is no Group,
                // so this is its run-level Archive.
                plan.archives.push(archive(
                    RUN_LEVEL_NAME.to_owned(),
                    None,
                    default_packed,
                    files,
                ));
            }
            for (rule, indices) in packed.into_iter().enumerate() {
                if indices.is_empty() {
                    continue;
                }
                let name = &self.archive[rule].0;
                let path = expand("{rule}-{dir}.zip", name, &names.source, names.date);
                plan.archives
                    .push(archive(path, Some(name.clone()), indices, files));
            }
        }
        for archive in &mut plan.archives {
            archive.collision = None;
        }
        mark_collisions(&mut plan.archives, files, &plan.as_is);
        plan.archives
            .sort_by(|a, b| compare_paths(&a.path, &b.path));
        plan
    }

    /// The Run Unit of a file: the single distinct value the `run_pattern`
    /// captures in its path, if any.
    pub fn run_unit_of(&self, path: &str) -> Option<String> {
        single_capture(self.run.as_ref()?, "run", path)
    }

    /// The Group of a file: the single distinct value the `group_pattern`
    /// captures in its path, if any.
    pub fn group_of(&self, path: &str) -> Option<String> {
        single_capture(self.group.as_ref()?, "group", path)
    }

    /// Packs per Archive identity (Archive rule if any, Run Unit, Group);
    /// files without a Group go to their Run Unit's run-level Archive.
    fn pack_grouped(
        &self,
        plan: &mut Plan,
        packed: Vec<Vec<usize>>,
        default_packed: Vec<usize>,
        files: &[PlanFile],
        names: &NameContext,
    ) {
        type Identity = (Option<usize>, Option<String>, Option<String>);
        let mut sets: BTreeMap<Identity, Vec<usize>> = BTreeMap::new();
        let by_rule = packed
            .into_iter()
            .enumerate()
            .map(|(rule, indices)| (Some(rule), indices));
        for (rule, indices) in by_rule.chain([(None, default_packed)]) {
            for index in indices {
                let path = &files[index].path;
                let identity = (rule, self.run_unit_of(path), self.group_of(path));
                sets.entry(identity).or_default().push(index);
            }
        }
        for ((rule, run_unit, group), indices) in sets {
            let rule = rule.map(|r| self.archive[r].0.clone());
            let template = if group.is_some() {
                GROUPED_TEMPLATE
            } else {
                RUN_LEVEL_TEMPLATE
            };
            let path = expand_grouped(
                template,
                rule.as_deref().unwrap_or_default(),
                names,
                run_unit.as_deref(),
                group.as_deref(),
            );
            let mut archive = archive(path, rule, indices, files);
            archive.run_level = group.is_none();
            archive.run_unit = run_unit;
            archive.group = group;
            plan.archives.push(archive);
        }
    }

    /// Routes every file, resolving companions against the whole scan.
    fn routes(&self, files: &[PlanFile]) -> Vec<Route> {
        let mut routes = Vec::with_capacity(files.len());
        // Companions waiting on their data files: (file, glob targets).
        let mut pending: Vec<(usize, Vec<Vec<Glob>>)> = Vec::new();
        for (index, file) in files.iter().enumerate() {
            let path = file.path.as_str();
            let route = if self.ignore_files.contains(path)
                || self.ignore.iter().any(|re| re.is_match(path))
            {
                Route::Ignored
            } else if self.keep.iter().any(|re| re.is_match(path)) {
                Route::Kept
            } else {
                let targets: Vec<Vec<Glob>> = self
                    .companions
                    .iter()
                    .filter_map(|rule| rule.target(path))
                    .collect();
                if !targets.is_empty() {
                    pending.push((index, targets));
                }
                self.after_keep(path)
            };
            routes.push(route);
        }
        if pending.is_empty() {
            return routes;
        }

        let index = DirIndex::new(files);
        let pending: Vec<(usize, Vec<usize>)> = pending
            .into_iter()
            .map(|(file, targets)| {
                let mut data: Vec<usize> = targets
                    .iter()
                    .flat_map(|target| index.matches(files, target))
                    .filter(|&d| d != file)
                    .collect();
                data.sort_unstable();
                data.dedup();
                (file, data)
            })
            .collect();
        // A companion can itself be another companion's data file, so keep
        // going until nothing changes (each pass keeps at least one more).
        let mut resolved = vec![false; pending.len()];
        loop {
            let mut changed = false;
            for (n, (file, data)) in pending.iter().enumerate() {
                if !resolved[n] && data.iter().any(|&d| routes[d] == Route::Kept) {
                    routes[*file] = Route::Kept;
                    resolved[n] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        routes
    }

    /// The route of a file no Ignore or Keep rule took.
    fn after_keep(&self, path: &str) -> Route {
        match self.archive.iter().position(|(_, re)| re.is_match(path)) {
            Some(rule) => Route::Archived(rule),
            None => Route::Default,
        }
    }
}

impl CompanionRule {
    /// The data file pattern for `path`, if the rule matches it.
    fn target(&self, path: &str) -> Option<Vec<Glob>> {
        let captures = self.pattern.captures(path)?;
        let mut glob = Vec::new();
        let mut drop_slash = false;
        for part in &self.template {
            let (value, literal) = match part {
                Part::Text(text) => (text.as_str(), false),
                Part::Dir => (parent(path), true),
                Part::Name => (path.rsplit('/').next().unwrap_or(path), true),
                Part::Capture(name) => (captures.name(name).map_or("", |m| m.as_str()), true),
            };
            let mut chars = value.chars().peekable();
            if drop_slash && chars.peek() == Some(&'/') {
                chars.next();
            }
            drop_slash = matches!(part, Part::Dir) && value.is_empty() && glob.is_empty();
            for c in chars {
                glob.push(match c {
                    '*' if !literal => Glob::Star,
                    '?' if !literal => Glob::One,
                    c => Glob::Char(fold(c)),
                });
            }
        }
        Some(glob)
    }
}

/// One token of an expanded companion target, matched case-insensitively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Glob {
    Char(char),
    /// Any run of characters within one path segment.
    Star,
    /// One character other than `/`.
    One,
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Files by (case-folded) directory, so a target with a literal directory
/// is only matched against the files in it.
struct DirIndex {
    by_dir: HashMap<String, Vec<usize>>,
}

impl DirIndex {
    fn new(files: &[PlanFile]) -> Self {
        let mut by_dir: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, file) in files.iter().enumerate() {
            by_dir
                .entry(parent(&file.path).chars().map(fold).collect())
                .or_default()
                .push(index);
        }
        Self { by_dir }
    }

    fn matches<'a>(
        &'a self,
        files: &'a [PlanFile],
        target: &'a [Glob],
    ) -> Box<dyn Iterator<Item = usize> + 'a> {
        let slash = target.iter().rposition(|g| *g == Glob::Char('/'));
        let dir = &target[..slash.unwrap_or(0)];
        let literal: Option<String> = dir
            .iter()
            .map(|g| match g {
                Glob::Char(c) => Some(*c),
                _ => None,
            })
            .collect();
        let candidates: Box<dyn Iterator<Item = usize>> = match literal {
            Some(dir) => Box::new(self.by_dir.get(&dir).into_iter().flatten().copied()),
            None => Box::new(0..files.len()),
        };
        Box::new(candidates.filter(move |&i| {
            let path: Vec<char> = files[i].path.chars().map(fold).collect();
            glob_match(target, &path)
        }))
    }
}

/// Matches a whole (case-folded) path against a target.
fn glob_match(glob: &[Glob], path: &[char]) -> bool {
    match glob.split_first() {
        None => path.is_empty(),
        Some((Glob::Star, rest)) => {
            let mut i = 0;
            loop {
                if glob_match(rest, &path[i..]) {
                    return true;
                }
                if i == path.len() || path[i] == '/' {
                    return false;
                }
                i += 1;
            }
        }
        Some((Glob::One, rest)) => {
            matches!(path.first(), Some(c) if *c != '/') && glob_match(rest, &path[1..])
        }
        Some((Glob::Char(c), rest)) => path.first() == Some(c) && glob_match(rest, &path[1..]),
    }
}

/// Checks a Keep rule's companion template against its compiled pattern;
/// returns a message and a suggestion on failure.
pub(crate) fn check_companion(template: &str, pattern: &Regex) -> Result<(), (String, String)> {
    parse_template(template, pattern).map(|_| ())
}

/// Splits a companion template into parts; every `{…}` must be `dir`,
/// `name` or a named capture of the rule's pattern.
fn parse_template(template: &str, pattern: &Regex) -> Result<Vec<Part>, (String, String)> {
    let mut parts = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            parts.push(Part::Text(rest[..open].to_owned()));
        }
        let Some(close) = rest[open..].find('}') else {
            return Err((
                format!("unclosed `{{` in companion template {template:?}"),
                "placeholders are written `{dir}`, `{name}` or `{<capture>}`".into(),
            ));
        };
        let name = &rest[open + 1..open + close];
        parts.push(match name {
            "dir" => Part::Dir,
            "name" => Part::Name,
            _ if pattern.capture_names().flatten().any(|n| n == name) => {
                Part::Capture(name.to_owned())
            }
            _ => {
                return Err((
                    format!("unknown placeholder {{{name}}} in companion template {template:?}"),
                    format!(
                        "use {{dir}}, {{name}} or a named capture `(?<{name}>...)` of the pattern"
                    ),
                ));
            }
        });
        rest = &rest[open + close + 1..];
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest.to_owned()));
    }
    Ok(parts)
}

/// The one distinct non-empty value of the capture `name` in `path`; none or
/// several distinct values give `None`.
fn single_capture(regex: &Regex, name: &str, path: &str) -> Option<String> {
    let mut found: Option<&str> = None;
    for captures in regex.captures_iter(path) {
        let Some(value) = captures.name(name).map(|m| m.as_str()) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        match found {
            None => found = Some(value),
            Some(seen) if seen == value => {}
            Some(_) => return None,
        }
    }
    found.map(str::to_owned)
}

/// Expands an Archive name template with `{run}` and `{group}` besides
/// `{rule}`, `{dir}` and `{date}`; without a Run Unit a leading `{run}/` is
/// dropped. Every value is percent-encoded.
fn expand_grouped(
    template: &str,
    rule: &str,
    names: &NameContext,
    run_unit: Option<&str>,
    group: Option<&str>,
) -> String {
    let template = match run_unit {
        Some(_) => template,
        None => template.strip_prefix("{run}/").unwrap_or(template),
    };
    // Expanded values are percent-encoded, so they hold no `{`.
    expand(template, rule, &names.source, names.date)
        .replace("{run}", &percent_encode(run_unit.unwrap_or_default()))
        .replace("{group}", &percent_encode(group.unwrap_or_default()))
}

/// An Archive at the Source root holding `indices` under their full paths.
fn archive(
    path: String,
    rule: Option<String>,
    indices: Vec<usize>,
    files: &[PlanFile],
) -> PlannedArchive {
    let mut members: Vec<PlannedMember> = indices
        .into_iter()
        .map(|index| PlannedMember {
            index,
            entry_name: files[index].path.clone(),
        })
        .collect();
    members.sort_by(|a, b| compare_entry_names(&a.entry_name, &b.entry_name));
    PlannedArchive {
        path,
        rule,
        entry_base: None,
        run_unit: None,
        group: None,
        run_level: false,
        members,
        collision: None,
    }
}

fn pattern(key: &str, pattern: &str, problems: &mut Vec<String>) -> Option<Regex> {
    match compile_pattern(pattern) {
        Ok(regex) => Some(regex),
        Err((message, suggestion)) => {
            problems.push(format!("{key}: {message}; {suggestion}"));
            None
        }
    }
}
