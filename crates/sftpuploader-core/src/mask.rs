//! The masking engine (docs/spec/packaging.md "Dry Run and Plan Summary",
//! docs/spec/delivery.md "Diagnostics Bundle"): turns text that may hold
//! real identifiers into a deterministic, token-only form.
//!
//! A [`Masker`] applies, in this order, to the original text:
//!
//! 1. (Shapes only) the file extension of the last path segment is kept
//!    verbatim when it holds a letter (`.svs`, `.mp4`; not `.12345`);
//! 2. **captures**: every non-empty value of a named capture (the Source's
//!    `(?<group>…)` and `(?<run>…)`) becomes its token (`{group}`, `{run}`)
//!    wherever it appears in the text, case-insensitively;
//! 3. **literals**: fixed values (host names, user names, folders) become
//!    their tokens, case-insensitively; with 2, longest value first;
//! 4. **patterns**: ordered regex-to-token masks (a profile's
//!    `mask_patterns`), each matched against the original text;
//! 5. every remaining run of digits becomes `#`.
//!
//! A step never reaches into text an earlier step already replaced: a match
//! that overlaps a token only replaces its uncovered parts, and tokens are
//! never digit-masked. Matching is always on the original text, so a token
//! cannot be matched by a later pattern.

use regex::{Regex, RegexBuilder};

use crate::config::{ConfigError, SourceConfig, compile_pattern};
use crate::profile::MaskPattern;

/// The token of a Group value in a Shape.
pub const GROUP_TOKEN: &str = "{group}";
/// The token of a Run Unit value in a Shape.
pub const RUN_TOKEN: &str = "{run}";
/// What a run of digits becomes.
pub const DIGITS_TOKEN: &str = "#";

/// Longest extension kept by [`Masker::shape`], in characters.
const MAX_EXTENSION: usize = 10;

/// Masks text and paths; see the module documentation. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct Masker {
    /// Regex with the named capture whose values are masked, and its token.
    captures: Vec<(Regex, String, String)>,
    /// Fixed values and their tokens.
    literals: Vec<(String, String)>,
    /// Ordered patterns and their tokens.
    patterns: Vec<(Regex, String)>,
    /// Leave digit runs alone (step 5 off).
    keep_digits: bool,
}

impl Masker {
    /// Masks digit runs only.
    pub fn new() -> Self {
        Self::default()
    }

    /// The masker of a Source's Shapes: its `group_pattern` and
    /// `run_pattern` captures, then `masks` (a profile's `mask_patterns`,
    /// in order). Pass the Source after [`crate::profile::Profile::apply_to`].
    /// Every unusable pattern is reported with its key.
    pub fn for_source(source: &SourceConfig, masks: &[MaskPattern]) -> Result<Self, ConfigError> {
        let mut problems = Vec::new();
        let mut masker = Self::new();
        let at = format!("source[{}]", source.name);
        for (key, name, token, text) in [
            ("run_pattern", "run", RUN_TOKEN, &source.run_pattern),
            ("group_pattern", "group", GROUP_TOKEN, &source.group_pattern),
        ] {
            let Some(text) = text else { continue };
            match compile_pattern(text) {
                Ok(regex) => masker = masker.capture(regex, name, token),
                Err((message, suggestion)) => {
                    problems.push(format!("{at}.{key}: {message}; {suggestion}"))
                }
            }
        }
        for (i, mask) in masks.iter().enumerate() {
            match compile_pattern(&mask.pattern) {
                Ok(regex) => masker.patterns.push((regex, mask.token.clone())),
                Err((message, suggestion)) => problems.push(format!(
                    "mask_patterns[{i}].pattern: {message}; {suggestion}"
                )),
            }
        }
        if problems.is_empty() {
            Ok(masker)
        } else {
            Err(ConfigError(problems.join("\n")))
        }
    }

    /// Leaves digit runs as they are (backtraces keep their line numbers).
    pub fn keep_digits(mut self) -> Self {
        self.keep_digits = true;
        self
    }

    /// Adds `other`'s captures, literals and patterns after this one's (one
    /// masker for the text of several Sources).
    pub fn and(mut self, other: Masker) -> Self {
        self.captures.extend(other.captures);
        self.literals.extend(other.literals);
        self.patterns.extend(other.patterns);
        self
    }

    /// Masks every value of the named capture `name` of `regex` as `token`.
    pub fn capture(mut self, regex: Regex, name: &str, token: &str) -> Self {
        self.captures
            .push((regex, name.to_owned(), token.to_owned()));
        self
    }

    /// Masks `value` (case-insensitively) as `token`. An empty value is
    /// ignored.
    pub fn literal(mut self, value: &str, token: &str) -> Self {
        if !value.is_empty() {
            self.literals.push((value.to_owned(), token.to_owned()));
        }
        self
    }

    /// Adds an ordered regex-to-token mask (pattern dialect,
    /// case-insensitive), after the ones already added.
    pub fn pattern(mut self, pattern: &str, token: &str) -> Result<Self, ConfigError> {
        let regex = compile_pattern(pattern)
            .map_err(|(message, suggestion)| ConfigError(format!("{message}; {suggestion}")))?;
        self.patterns.push((regex, token.to_owned()));
        Ok(self)
    }

    /// Masks free text (a log line, a setting value): captures, literals,
    /// patterns, digit runs.
    pub fn mask(&self, text: &str) -> String {
        self.run(text, Cover::default())
    }

    /// The Shape of a Source-relative path: like [`Masker::mask`], but the
    /// last segment's extension is kept when it holds a letter.
    pub fn shape(&self, path: &str) -> String {
        let mut cover = Cover::default();
        if let Some(range) = extension(path) {
            let kept = path[range.clone()].to_owned();
            cover.add(range.start, range.end, &kept);
        }
        self.run(path, cover)
    }

    fn run(&self, text: &str, mut cover: Cover) -> String {
        // Captured values and literals, longest first so a value containing
        // another is masked whole.
        let mut values: Vec<(String, &str)> = Vec::new();
        for (regex, name, token) in &self.captures {
            for captures in regex.captures_iter(text) {
                if let Some(m) = captures.name(name).filter(|m| !m.is_empty()) {
                    values.push((m.as_str().to_owned(), token));
                }
            }
        }
        values.extend(self.literals.iter().map(|(v, t)| (v.clone(), t.as_str())));
        values.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.cmp(b)));
        values.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
        for (value, token) in values {
            let regex = RegexBuilder::new(&regex::escape(&value))
                .case_insensitive(true)
                .build()
                .expect("an escaped literal is a valid pattern");
            for m in regex.find_iter(text) {
                cover.add(m.start(), m.end(), token);
            }
        }
        for (regex, token) in &self.patterns {
            for m in regex.find_iter(text) {
                cover.add(m.start(), m.end(), token);
            }
        }
        cover.render(text, !self.keep_digits)
    }
}

/// The byte range of the extension (after the dot) of the last segment of
/// `path`, if it is kept: 1 to 10 letters or digits, at least one letter,
/// and the name is not only a leading dot.
fn extension(path: &str) -> Option<std::ops::Range<usize>> {
    let name_start = path.rfind('/').map_or(0, |i| i + 1);
    let dot = path[name_start..].rfind('.')? + name_start;
    if dot == name_start {
        return None;
    }
    let ext = &path[dot + 1..];
    let usable = !ext.is_empty()
        && ext.chars().count() <= MAX_EXTENSION
        && ext.chars().all(char::is_alphanumeric)
        && ext.chars().any(char::is_alphabetic);
    usable.then_some(dot + 1..path.len())
}

/// Replaced byte ranges of the original text, kept sorted and disjoint.
#[derive(Default)]
struct Cover {
    spans: Vec<(usize, usize, String)>,
}

impl Cover {
    /// Replaces the parts of `start..end` not yet covered with `token`.
    fn add(&mut self, start: usize, end: usize, token: &str) {
        if start >= end {
            return;
        }
        let mut gaps = Vec::new();
        let mut at = start;
        for &(s, e, _) in &self.spans {
            if e <= at {
                continue;
            }
            if s >= end {
                break;
            }
            if s > at {
                gaps.push((at, s));
            }
            at = at.max(e);
        }
        if at < end {
            gaps.push((at, end));
        }
        for (s, e) in gaps {
            let index = self.spans.partition_point(|span| span.0 < s);
            self.spans.insert(index, (s, e, token.to_owned()));
        }
    }

    /// The text with every span replaced and digit runs masked elsewhere.
    fn render(&self, text: &str, digits: bool) -> String {
        let plain = |part: &str, out: &mut String| {
            if digits {
                mask_digits(part, out);
            } else {
                out.push_str(part);
            }
        };
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for (s, e, token) in &self.spans {
            plain(&text[at..*s], &mut out);
            out.push_str(token);
            at = *e;
        }
        plain(&text[at..], &mut out);
        out
    }
}

fn mask_digits(text: &str, out: &mut String) {
    let mut in_digits = false;
    for c in text.chars() {
        if c.is_numeric() {
            if !in_digits {
                out.push_str(DIGITS_TOKEN);
            }
            in_digits = true;
        } else {
            out.push(c);
            in_digits = false;
        }
    }
}
