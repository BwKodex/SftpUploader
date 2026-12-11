//! Packaging Profiles (docs/spec/state-secrets-config.md): versioned TOML
//! files of rules and patterns that Sources share by name.
//!
//! - Format: [`Profile`]; `name` and `profile_version` are required, unknown
//!   keys are errors, every pattern must compile in the pattern dialect.
//! - Folders ([`ProfileStore`]): machine profiles in `profiles/` beside the
//!   Machine Config, the user's own in `profiles/` of the per-account folder.
//!   A file is `<name>.toml`. The user's own profile shadows a machine
//!   profile of the same name (like User Overrides).
//! - Merge ([`Profile::apply_to`]): lists concatenate (profile entries first,
//!   then the Source's own), Source scalars override.
//! - The SHA-256 of the file's bytes goes into the Manifest
//!   ([`LoadedProfile::info`]). [`ProfileStore::save`] bumps the version;
//!   [`ProfileStore::import`] validates before writing and keeps the bytes
//!   as given; [`ProfileStore::delete`] refuses a profile a Source uses.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::{Config, ConfigInputs, Problem, Rule, SourceConfig, compile_pattern};
use crate::hash::sha256_hex;
use crate::manifest::ProfileInfo;
use crate::packaging::check_companion;

/// The folder name of profiles, in the Machine Config's folder and in the
/// per-account folder.
pub const PROFILES_DIR: &str = "profiles";

/// A Packaging Profile file. Patterns only, never real identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Letters, digits, `.`, `_` and `-`; also the file name (`<name>.toml`).
    pub name: String,
    pub profile_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_pattern: Option<String>,
    /// Members of an Archive matching one of these are deflated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compress_patterns: Vec<String>,
    /// Overrides `plan.large_file_warn_mib` for the Sources using the profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub large_file_warn_mib: Option<u64>,
    /// Ignore, Keep and Archive rules, ranked before the Source's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
    /// Ordered regex-to-token masks for the Plan Summary's Shapes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mask_patterns: Vec<MaskPattern>,
}

/// One `[[mask_patterns]]`: matches of `pattern` become `token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaskPattern {
    pub pattern: String,
    pub token: String,
}

impl Profile {
    /// Parses and validates a profile file: schema first (unknown keys,
    /// types, required `name` and `profile_version`), then the name and every
    /// pattern. All pattern problems are reported, one per entry.
    pub fn parse(text: &[u8]) -> Result<Self, ProfileError> {
        let invalid = |problems| ProfileError::Invalid {
            name: None,
            problems,
        };
        let text = std::str::from_utf8(text)
            .map_err(|_| invalid(vec!["the profile is not UTF-8 text".into()]))?;
        let profile: Profile = toml::from_str(text).map_err(|e| invalid(vec![e.to_string()]))?;
        let problems = profile.problems();
        if problems.is_empty() {
            Ok(profile)
        } else {
            Err(ProfileError::Invalid {
                name: Some(profile.name),
                problems,
            })
        }
    }

    fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if !valid_name(&self.name) {
            problems.push(format!(
                "name: {:?} is not a usable profile name; use letters, digits, `.`, `_` \
                 and `-` (at most 64, not starting with `.`)",
                self.name
            ));
        }
        let mut check = |key: String, pattern: &str| match compile_pattern(pattern) {
            Ok(regex) => Some(regex),
            Err((message, suggestion)) => {
                problems.push(format!("{key}: {message}; {suggestion}"));
                None
            }
        };
        let mut captures = Vec::new();
        for (key, capture, text) in [
            ("group_pattern", "group", &self.group_pattern),
            ("run_pattern", "run", &self.run_pattern),
        ] {
            if let Some(text) = text
                && let Some(regex) = check(key.into(), text)
                && !regex.capture_names().flatten().any(|n| n == capture)
            {
                captures.push(format!(
                    "{key}: the pattern has no named capture `(?<{capture}>...)`; \
                     wrap the part that names the {capture} in `(?<{capture}>...)`"
                ));
            }
        }
        for (i, text) in self.compress_patterns.iter().enumerate() {
            check(format!("compress_patterns[{i}]"), text);
        }
        for (i, mask) in self.mask_patterns.iter().enumerate() {
            check(format!("mask_patterns[{i}].pattern"), &mask.pattern);
        }
        let mut companions = Vec::new();
        for (i, rule) in self.rules.iter().enumerate() {
            if let Some(regex) = check(format!("rules[{i}].pattern"), &rule.pattern)
                && let Some(template) = &rule.companion
                && let Err((message, suggestion)) = check_companion(template, &regex)
            {
                companions.push(format!("rules[{i}].companion: {message}; {suggestion}"));
            }
        }
        problems.extend(captures);
        problems.extend(companions);
        problems
    }

    /// The Source as a Run uses it: the profile's rules first, then the
    /// Source's own; the Source's group and run patterns win over the
    /// profile's.
    pub fn apply_to(&self, source: &SourceConfig) -> SourceConfig {
        let mut merged = source.clone();
        merged.rules = self.rules.iter().chain(&source.rules).cloned().collect();
        merged.group_pattern = source
            .group_pattern
            .clone()
            .or_else(|| self.group_pattern.clone());
        merged.run_pattern = source
            .run_pattern
            .clone()
            .or_else(|| self.run_pattern.clone());
        merged
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Which folder a profile lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProfileScope {
    /// Beside the Machine Config; shared by every account.
    Machine,
    /// The account's own, in the per-account folder.
    User,
}

/// A profile read from its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedProfile {
    pub profile: Profile,
    pub scope: ProfileScope,
    pub path: PathBuf,
    /// Lower-case hex SHA-256 of the file's bytes.
    pub sha256: String,
}

impl LoadedProfile {
    /// The Manifest's `packaging.profile`.
    pub fn info(&self) -> ProfileInfo {
        ProfileInfo {
            name: self.profile.name.clone(),
            version: self.profile.profile_version,
            sha256: self.sha256.clone(),
        }
    }
}

/// Why a profile could not be loaded, imported, saved or deleted.
#[derive(Debug)]
pub enum ProfileError {
    NotFound {
        name: String,
    },
    /// The file breaks the schema or holds unusable patterns.
    Invalid {
        name: Option<String>,
        problems: Vec<String>,
    },
    /// Import without replace over an existing profile.
    Exists {
        name: String,
    },
    /// Delete of a profile that these Sources name.
    InUse {
        name: String,
        sources: Vec<String>,
    },
    /// The folder of that scope is unknown (no Machine Config or home).
    NoFolder {
        scope: ProfileScope,
    },
    /// A write to the machine folder while the Machine Config is read-only.
    ReadOnly {
        name: String,
    },
    Io {
        path: PathBuf,
        error: io::Error,
    },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProfileError::NotFound { name } => write!(f, "packaging profile {name:?} not found"),
            ProfileError::Invalid { name, problems } => {
                match name {
                    Some(name) => write!(f, "packaging profile {name:?} is invalid:")?,
                    None => write!(f, "the packaging profile is invalid:")?,
                }
                for problem in problems {
                    write!(f, "\n  {problem}")?;
                }
                Ok(())
            }
            ProfileError::Exists { name } => write!(
                f,
                "packaging profile {name:?} already exists; replace it or import under \
                 another name"
            ),
            ProfileError::InUse { name, sources } => write!(
                f,
                "packaging profile {name:?} is used by Source(s) {}; remove it from them first",
                sources.join(", ")
            ),
            ProfileError::NoFolder { scope } => {
                write!(f, "the {scope:?} profile folder is unknown")
            }
            ProfileError::ReadOnly { name } => write!(
                f,
                "packaging profile {name:?} is a read-only machine profile; duplicate it \
                 into your own folder to change it"
            ),
            ProfileError::Io { path, error } => write!(f, "{}: {error}", path.display()),
        }
    }
}

impl std::error::Error for ProfileError {}

/// The two profile folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileStore {
    machine: Option<PathBuf>,
    user: Option<PathBuf>,
    machine_read_only: bool,
}

impl ProfileStore {
    /// `machine` and `user` are the profile folders themselves. Both are
    /// writable until [`Self::with_machine_writable`] says otherwise.
    pub fn new(machine: Option<PathBuf>, user: Option<PathBuf>) -> Self {
        Self {
            machine,
            user,
            machine_read_only: false,
        }
    }

    /// Whether the machine folder may be written (it may when the Machine
    /// Config is writable). Writes to a read-only one fail with
    /// [`ProfileError::ReadOnly`].
    #[must_use]
    pub fn with_machine_writable(mut self, writable: bool) -> Self {
        self.machine_read_only = !writable;
        self
    }

    /// Whether profiles of `scope` may be written, saved or deleted.
    pub fn writable(&self, scope: ProfileScope) -> bool {
        scope == ProfileScope::User || !self.machine_read_only
    }

    fn check_writable(&self, scope: ProfileScope, name: &str) -> Result<(), ProfileError> {
        if self.writable(scope) {
            Ok(())
        } else {
            Err(ProfileError::ReadOnly { name: name.into() })
        }
    }

    /// `profiles/` beside the Machine Config and beside the User Overrides.
    pub fn for_inputs(inputs: &ConfigInputs) -> Self {
        let beside = |file: &Option<PathBuf>| {
            file.as_deref()
                .and_then(Path::parent)
                .map(|dir| dir.join(PROFILES_DIR))
        };
        Self::new(
            beside(&inputs.machine_config),
            beside(&inputs.user_overrides),
        )
    }

    pub fn dir(&self, scope: ProfileScope) -> Option<&Path> {
        match scope {
            ProfileScope::Machine => self.machine.as_deref(),
            ProfileScope::User => self.user.as_deref(),
        }
    }

    fn file(&self, scope: ProfileScope, name: &str) -> Option<PathBuf> {
        self.dir(scope).map(|dir| dir.join(format!("{name}.toml")))
    }

    /// The profile a Source naming `name` uses: the user's own, else the
    /// machine profile.
    pub fn load(&self, name: &str) -> Result<LoadedProfile, ProfileError> {
        if valid_name(name) {
            for scope in [ProfileScope::User, ProfileScope::Machine] {
                if let Some(loaded) = self.load_from(scope, name)? {
                    return Ok(loaded);
                }
            }
        }
        Err(ProfileError::NotFound { name: name.into() })
    }

    fn load_from(
        &self,
        scope: ProfileScope,
        name: &str,
    ) -> Result<Option<LoadedProfile>, ProfileError> {
        let Some(path) = self.file(scope, name) else {
            return Ok(None);
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ProfileError::Io { path, error }),
        };
        let profile = Profile::parse(&bytes).map_err(|e| match e {
            ProfileError::Invalid { problems, .. } => ProfileError::Invalid {
                name: Some(name.into()),
                problems: problems
                    .into_iter()
                    .map(|p| format!("{}: {p}", path.display()))
                    .collect(),
            },
            other => other,
        })?;
        if profile.name != name {
            return Err(ProfileError::Invalid {
                name: Some(name.into()),
                problems: vec![format!(
                    "{}: the file names the profile {:?}; rename the file or the profile",
                    path.display(),
                    profile.name
                )],
            });
        }
        Ok(Some(LoadedProfile {
            profile,
            scope,
            path,
            sha256: sha256_hex(&bytes),
        }))
    }

    /// Every profile file by folder and name, sorted (machine first). The
    /// files are not parsed.
    pub fn list(&self) -> Result<Vec<(ProfileScope, String)>, ProfileError> {
        let mut out = Vec::new();
        for scope in [ProfileScope::Machine, ProfileScope::User] {
            let Some(dir) = self.dir(scope) else { continue };
            let entries = match std::fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(ProfileError::Io {
                        path: dir.into(),
                        error,
                    });
                }
            };
            let mut names: Vec<String> = entries
                .filter_map(Result::ok)
                .filter_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    let stem = name.strip_suffix(".toml")?;
                    valid_name(stem).then(|| stem.to_owned())
                })
                .collect();
            names.sort();
            out.extend(names.into_iter().map(|name| (scope, name)));
        }
        Ok(out)
    }

    /// Validates `bytes` as a profile and writes them unchanged to
    /// `<scope folder>/<name>.toml`. An existing profile there is replaced
    /// only when `replace` is set. Nothing is written when invalid.
    pub fn import(
        &self,
        bytes: &[u8],
        scope: ProfileScope,
        replace: bool,
    ) -> Result<LoadedProfile, ProfileError> {
        let profile = Profile::parse(bytes)?;
        self.check_writable(scope, &profile.name)?;
        let path = self
            .file(scope, &profile.name)
            .ok_or(ProfileError::NoFolder { scope })?;
        if !replace && path.exists() {
            return Err(ProfileError::Exists { name: profile.name });
        }
        write_atomically(&path, bytes)?;
        Ok(LoadedProfile {
            profile,
            scope,
            path,
            sha256: sha256_hex(bytes),
        })
    }

    /// Writes `profile` to the folder of `scope` with its version bumped
    /// (one above both the given version and the version the Sources use
    /// now) and returns it with the new file's SHA-256. Comments of an
    /// earlier file are not kept.
    pub fn save(
        &self,
        profile: &Profile,
        scope: ProfileScope,
    ) -> Result<LoadedProfile, ProfileError> {
        self.check_writable(scope, &profile.name)?;
        let current = match self.load(&profile.name) {
            Ok(loaded) => loaded.profile.profile_version,
            Err(ProfileError::NotFound { .. } | ProfileError::Invalid { .. }) => 0,
            Err(e) => return Err(e),
        };
        let mut profile = profile.clone();
        profile.profile_version = profile.profile_version.max(current) + 1;
        let text = toml::to_string(&profile).map_err(|e| ProfileError::Invalid {
            name: Some(profile.name.clone()),
            problems: vec![e.to_string()],
        })?;
        // Validates the result exactly as an import would.
        self.import(text.as_bytes(), scope, true)
    }

    /// Copies `profile` into the user's own folder as `new_name` at version
    /// 1 (how a read-only machine profile is edited). Never replaces a
    /// profile the user already has.
    pub fn duplicate(
        &self,
        profile: &Profile,
        new_name: &str,
    ) -> Result<LoadedProfile, ProfileError> {
        let mut copy = profile.clone();
        new_name.trim().clone_into(&mut copy.name);
        copy.profile_version = 1;
        let text = toml::to_string(&copy).map_err(|e| ProfileError::Invalid {
            name: Some(copy.name.clone()),
            problems: vec![e.to_string()],
        })?;
        self.import(text.as_bytes(), ProfileScope::User, false)
    }

    /// [`Self::import`] of the file at `path`.
    pub fn import_file(
        &self,
        path: &Path,
        scope: ProfileScope,
        replace: bool,
    ) -> Result<LoadedProfile, ProfileError> {
        let bytes = std::fs::read(path).map_err(|error| ProfileError::Io {
            path: path.into(),
            error,
        })?;
        self.import(&bytes, scope, replace)
    }

    /// Writes the bytes of the profile file of `scope` unchanged to `to`.
    pub fn export(&self, scope: ProfileScope, name: &str, to: &Path) -> Result<(), ProfileError> {
        let from = self
            .file(scope, name)
            .filter(|p| valid_name(name) && p.is_file())
            .ok_or_else(|| ProfileError::NotFound { name: name.into() })?;
        std::fs::copy(&from, to)
            .map(|_| ())
            .map_err(|error| ProfileError::Io {
                path: to.into(),
                error,
            })
    }

    /// Deletes the profile file of `scope`. Refused while a Source of
    /// `config` names the profile, unless another folder holds a profile of
    /// the same name for those Sources to fall back to.
    pub fn delete(
        &self,
        name: &str,
        scope: ProfileScope,
        config: &Config,
    ) -> Result<(), ProfileError> {
        self.check_writable(scope, name)?;
        let path = self
            .file(scope, name)
            .filter(|p| valid_name(name) && p.exists())
            .ok_or_else(|| ProfileError::NotFound { name: name.into() })?;
        let other = match scope {
            ProfileScope::Machine => ProfileScope::User,
            ProfileScope::User => ProfileScope::Machine,
        };
        let fallback = self.file(other, name).is_some_and(|p| p.exists());
        let sources: Vec<String> = config
            .source
            .iter()
            .filter(|s| s.profile.as_deref() == Some(name))
            .map(|s| s.name.clone())
            .collect();
        if !sources.is_empty() && !fallback {
            return Err(ProfileError::InUse {
                name: name.into(),
                sources,
            });
        }
        std::fs::remove_file(&path).map_err(|error| ProfileError::Io { path, error })
    }
}

/// Checks the profile every Source of `config` names: it must exist and be
/// valid. One error per Source, at `source[<name>].profile`.
pub fn check_sources(config: &Config, store: &ProfileStore) -> Vec<Problem> {
    config
        .source
        .iter()
        .filter_map(|source| {
            let name = source.profile.as_deref()?;
            let error = store.load(name).err()?;
            let problem = Problem::error(
                format!("source[{}].profile", source.name),
                error.to_string(),
            );
            Some(match error {
                ProfileError::NotFound { .. } => problem.suggest(format!(
                    "import it, or put `{name}.toml` in a `{PROFILES_DIR}` folder beside the \
                     Machine Config or in the per-account folder"
                )),
                _ => problem,
            })
        })
        .collect()
}

/// Writes through a temporary file in the same folder, then renames.
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), ProfileError> {
    let io_err = |path: &Path| {
        let path = path.to_path_buf();
        move |error| ProfileError::Io { path, error }
    };
    let dir = path.parent().expect("a profile file has a folder");
    std::fs::create_dir_all(dir).map_err(io_err(dir))?;
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&temp, bytes).map_err(io_err(&temp))?;
    std::fs::rename(&temp, path).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        io_err(path)(e)
    })
}

/// The compiled `compress_patterns` of a Source's profile: case-insensitive
/// regexes searched in the member's Source-relative path.
#[derive(Debug, Clone, Default)]
pub struct CompressPatterns(Vec<Regex>);

impl CompressPatterns {
    pub fn compile(patterns: &[String]) -> Result<Self, ProfileError> {
        let mut problems = Vec::new();
        let mut compiled = Vec::new();
        for (i, text) in patterns.iter().enumerate() {
            match compile_pattern(text) {
                Ok(regex) => compiled.push(regex),
                Err((message, suggestion)) => {
                    problems.push(format!("compress_patterns[{i}]: {message}; {suggestion}"))
                }
            }
        }
        if problems.is_empty() {
            Ok(Self(compiled))
        } else {
            Err(ProfileError::Invalid {
                name: None,
                problems,
            })
        }
    }

    /// Should the member at `path` be deflated?
    pub fn matches(&self, path: &str) -> bool {
        self.0.iter().any(|r| r.is_match(path))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
