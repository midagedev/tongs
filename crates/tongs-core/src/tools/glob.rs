//! Compact `.gitignore` and glob matcher for `list`, `grep --glob`, and `stop_checks`.
//!
//! Replaces `ignore` + `globset` (and their transitive `aho-corasick` / `walkdir` / `crossbeam` / `regex-automata`
//! engines) with a direct, linear-space path/segment matcher supporting `.gitignore` rules (comments, trailing-space
//! trimming, `!` negation, anchored `/`, dir-only trailing `/`, `**`, `*`, `?`, `[...]` classes, `\` escapes) and
//! brace expansion `{a,b}` for `grep` / `stop_checks` globs.

use std::fmt;
use std::path::{Path, PathBuf};

/// Maximum brace-expanded variants from one glob pattern, bounding worst-case compile time.
// PIN(2026-12-13): design bound; 64 alternatives covers any realistic file-extension brace group (`*.{rs,toml,md}`)
// while preventing exponential expansion from adversarial nested braces.
const MAX_BRACE_EXPANSIONS: usize = 64;

/// Whether a rule set ignores, whitelists, or has no opinion on a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Match {
    /// No rule matched.
    None,
    /// A positive ignore rule (or negated override) matched.
    Ignore,
    /// A negated ignore rule (or positive override) matched.
    Whitelist,
}

/// Whether a glob override may match inside a directory subtree or unconditionally negates every path beneath it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SubtreeMatch {
    /// This override has no opinion on descendants of the directory.
    None,
    /// A positive rule in this override can match at least one path beneath the directory.
    MayMatch,
    /// A negated rule in this override unconditionally matches every path beneath the directory.
    UnmatchesAll,
}

/// Structured cause of a malformed glob pattern (R3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GlobErrorKind {
    /// Pattern was empty or had no path segments.
    Empty,
    /// Trailing backslash without an escaped character.
    DanglingEscape,
    /// Unclosed `[...]` character class.
    UnclosedClass,
    /// Inverted character class range (for example `[z-a]`).
    InvertedRange,
    /// Brace expansion exceeded [`MAX_BRACE_EXPANSIONS`].
    TooManyBraces,
    /// Closing `}` without a matching `{`.
    UnmatchedClosingBrace,
    /// Unclosed `{` brace group.
    UnclosedBrace,
}

impl GlobErrorKind {
    /// Human-readable cause for display messages.
    pub(super) const fn detail(self) -> &'static str {
        match self {
            Self::Empty => "glob pattern is empty",
            Self::DanglingEscape => "dangling backslash escape in glob",
            Self::UnclosedClass => "unclosed character class `[` in glob",
            Self::InvertedRange => "inverted character range in glob",
            Self::TooManyBraces => "too many brace alternatives in glob",
            Self::UnmatchedClosingBrace => "unmatched closing `}` in glob",
            Self::UnclosedBrace => "unclosed brace `{` in glob",
        }
    }
}

/// Error returned when a glob pattern is malformed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GlobError {
    kind: GlobErrorKind,
}

impl GlobError {
    const fn new(kind: GlobErrorKind) -> Self {
        Self { kind }
    }

    /// Structured cause of why the glob was rejected.
    pub(super) const fn kind(self) -> GlobErrorKind {
        self.kind
    }
}

impl fmt::Display for GlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.detail())
    }
}

/// One element inside a `[...]` character class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClassItem {
    Single(char),
    Range(char, char),
}

/// One token of a single path-segment wildcard pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Literal(char),
    AnyChar,
    AnyRun,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
}

/// One path segment of a compiled glob pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Segment {
    /// `**`: matches zero or more path segments.
    DoubleStar,
    /// Matches one path segment (no `/`).
    Pattern(Vec<Token>),
}

/// One compiled glob pattern (either anchored to a root or matching the basename at any depth).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    segments: Vec<Segment>,
}

impl Rule {
    fn matches(&self, rel: &str, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        let rel = rel.trim_start_matches('/');
        if rel.is_empty() {
            return false;
        }
        if !self.anchored
            && let [Segment::Pattern(tokens)] = self.segments.as_slice()
        {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            return match_segment(tokens, name);
        }
        let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
        if self.anchored {
            match_segments(&self.segments, &parts)
        } else {
            // Unanchored multi-segment pattern (only via `**` without `/`, or general suffix match).
            for start in 0..parts.len() {
                if let Some(tail) = parts.get(start..)
                    && match_segments(&self.segments, tail)
                {
                    return true;
                }
            }
            false
        }
    }

    /// Whether there exists any non-empty relative path strictly beneath `dir_parts` that matches this rule.
    fn could_match_under(&self, dir_parts: &[&str]) -> bool {
        if !self.anchored {
            // An unanchored basename/suffix pattern can match a descendant inside any directory.
            return !self.segments.is_empty();
        }
        let reachable = reachable_after_prefix(&self.segments, dir_parts);
        reachable.iter().take(self.segments.len()).any(|&ok| ok)
    }

    /// Whether this rule unconditionally matches every non-empty file path strictly beneath `dir_parts` (for example
    /// `!tests/scratch/**` over `["tests", "scratch"]`).
    fn covers_subtree(&self, dir_parts: &[&str]) -> bool {
        if self.dir_only {
            return false;
        }
        let Some(Segment::DoubleStar) = self.segments.last() else {
            return false;
        };
        if !self.anchored {
            return self.segments.len() == 1;
        }
        let reachable = reachable_after_prefix(&self.segments, dir_parts);
        reachable
            .get(self.segments.len().saturating_sub(1))
            .copied()
            .unwrap_or(false)
    }
}

/// A compiled `.gitignore` file rooted at `root`.
#[derive(Clone, Debug)]
pub(super) struct Gitignore {
    root: PathBuf,
    rules: Vec<Rule>,
}

impl Gitignore {
    /// Parses `.gitignore` lines rooted at `root`, skipping blank lines, comments, and malformed patterns just as git
    /// does.
    pub(super) fn parse(root: PathBuf, text: &str) -> Self {
        let mut rules = Vec::new();
        for raw_line in text.lines() {
            if let Some(mut parsed) = parse_gitignore_line(raw_line) {
                rules.append(&mut parsed);
            }
        }
        Self { root, rules }
    }

    /// Evaluates `path` (which may be absolute under `root` or relative) against these rules; the last matching rule
    /// wins.
    pub(super) fn matched(&self, path: &Path, is_dir: bool) -> Match {
        let rel = path.strip_prefix(&self.root).unwrap_or(path);
        let Some(rel_str) = rel.to_str() else {
            return Match::None;
        };
        let normalized = if rel_str.contains('\\') {
            std::borrow::Cow::Owned(rel_str.replace('\\', "/"))
        } else {
            std::borrow::Cow::Borrowed(rel_str)
        };
        for rule in self.rules.iter().rev() {
            if rule.matches(normalized.as_ref(), is_dir) {
                return if rule.negated {
                    Match::Whitelist
                } else {
                    Match::Ignore
                };
            }
        }
        Match::None
    }
}

/// A compiled single-glob override (used by `grep --glob` and `stop_checks.when`).
///
/// Polarity matches `ignore::overrides::Override`: a plain glob whitelists matching paths; a `!`-prefixed glob ignores
/// matching paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GlobOverride {
    rules: Vec<Rule>,
}

impl GlobOverride {
    /// Compiles one glob override pattern (with brace expansion `{a,b}`).
    ///
    /// # Errors
    ///
    /// [`GlobError`] when the pattern is empty or has invalid wildcard/class/brace syntax.
    pub(super) fn parse(pattern: &str) -> Result<Self, GlobError> {
        let trimmed = pattern.trim_end_matches('\r');
        if trimmed.trim().is_empty() {
            return Err(GlobError::new(GlobErrorKind::Empty));
        }
        let (negated, rest) = if let Some(after) = trimmed.strip_prefix('!') {
            (true, after)
        } else {
            (false, trimmed)
        };
        if rest.is_empty() {
            return Err(GlobError::new(GlobErrorKind::Empty));
        }
        let expanded = expand_braces(rest)?;
        let mut rules = Vec::with_capacity(expanded.len());
        for variant in expanded {
            rules.push(compile_pattern(&variant, negated)?);
        }
        Ok(Self { rules })
    }

    /// Matches a relative `/`-separated path against this override.
    pub(super) fn matched_rel(&self, rel: &str, is_dir: bool) -> Match {
        for rule in self.rules.iter().rev() {
            if rule.matches(rel, is_dir) {
                return if rule.negated {
                    Match::Ignore
                } else {
                    Match::Whitelist
                };
            }
        }
        Match::None
    }

    /// Evaluates how this override affects descendants of a directory at `dir_rel` (`""` for the root).
    pub(super) fn subtree_effect(&self, dir_rel: &str) -> SubtreeMatch {
        let parts: Vec<&str> = dir_rel
            .trim_start_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        let mut effect = SubtreeMatch::None;
        for rule in &self.rules {
            if rule.negated {
                if rule.covers_subtree(&parts) {
                    effect = SubtreeMatch::UnmatchesAll;
                }
            } else if rule.could_match_under(&parts) {
                effect = SubtreeMatch::MayMatch;
            }
        }
        effect
    }
}

/// Parses one `.gitignore` line into zero or more compiled rules, skipping comments, blanks, and malformed patterns.
fn parse_gitignore_line(raw: &str) -> Option<Vec<Rule>> {
    let line = strip_unescaped_trailing_spaces(raw.trim_end_matches('\r'));
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (negated, body) = if let Some(rest) = line.strip_prefix('!') {
        (true, rest)
    } else if line.starts_with(r"\#") || line.starts_with(r"\!") {
        (false, line.get(1..).unwrap_or(""))
    } else {
        (false, line)
    };
    if body.is_empty() {
        return None;
    }
    let rule = compile_pattern(body, negated).ok()?;
    Some(vec![rule])
}

/// Strips trailing unescaped ASCII spaces (preserving `\ `).
fn strip_unescaped_trailing_spaces(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes.get(end - 1) == Some(&b' ') {
        let mut backslashes = 0usize;
        let mut k = end - 1;
        while k > 0 && bytes.get(k - 1) == Some(&b'\\') {
            backslashes += 1;
            k -= 1;
        }
        if backslashes % 2 == 1 {
            break;
        }
        end -= 1;
    }
    s.get(..end).unwrap_or("")
}

/// Compiles one glob pattern (without leading `!` or brace syntax) into a [`Rule`].
fn compile_pattern(raw: &str, negated: bool) -> Result<Rule, GlobError> {
    let (body, dir_only) = if raw.len() > 1
        && let Some(stripped) = raw.strip_suffix('/')
    {
        (stripped, true)
    } else {
        (raw, false)
    };
    let anchored = body.contains('/');
    let body = body.strip_prefix('/').unwrap_or(body);
    if body.is_empty() {
        return Err(GlobError::new(GlobErrorKind::Empty));
    }
    let mut segments = Vec::new();
    for part in body.split('/') {
        if part.is_empty() {
            continue;
        }
        if part == "**" {
            if !matches!(segments.last(), Some(Segment::DoubleStar)) {
                segments.push(Segment::DoubleStar);
            }
        } else {
            segments.push(Segment::Pattern(parse_segment_tokens(part)?));
        }
    }
    if segments.is_empty() {
        return Err(GlobError::new(GlobErrorKind::Empty));
    }
    Ok(Rule {
        negated,
        dir_only,
        anchored,
        segments,
    })
}

/// Parses wildcard tokens for a single path segment (no `/`).
fn parse_segment_tokens(seg: &str) -> Result<Vec<Token>, GlobError> {
    let chars: Vec<char> = seg.chars().collect();
    let mut tokens = Vec::with_capacity(chars.len());
    let mut i = 0usize;
    while let Some(&ch) = chars.get(i) {
        match ch {
            '\\' => {
                if let Some(&escaped) = chars.get(i + 1) {
                    tokens.push(Token::Literal(escaped));
                    i += 2;
                } else {
                    return Err(GlobError::new(GlobErrorKind::DanglingEscape));
                }
            }
            '*' => {
                if !matches!(tokens.last(), Some(Token::AnyRun)) {
                    tokens.push(Token::AnyRun);
                }
                i += 1;
            }
            '?' => {
                tokens.push(Token::AnyChar);
                i += 1;
            }
            '[' => {
                let (token, next_i) = parse_char_class(&chars, i + 1)?;
                tokens.push(token);
                i = next_i;
            }
            other => {
                tokens.push(Token::Literal(other));
                i += 1;
            }
        }
    }
    Ok(tokens)
}

fn parse_char_class(chars: &[char], start: usize) -> Result<(Token, usize), GlobError> {
    let mut i = start;
    let negated = matches!(chars.get(i), Some('!' | '^'));
    if negated {
        i += 1;
    }
    let mut items = Vec::new();
    let first_idx = i;
    while let Some(&ch) = chars.get(i) {
        if ch == ']' && i > first_idx {
            return Ok((Token::Class { negated, items }, i + 1));
        }
        let lo = if ch == '\\' {
            let Some(&esc) = chars.get(i + 1) else {
                return Err(GlobError::new(GlobErrorKind::UnclosedClass));
            };
            i += 2;
            esc
        } else {
            i += 1;
            ch
        };
        if chars.get(i) == Some(&'-') && chars.get(i + 1).is_some_and(|&next| next != ']') {
            i += 1;
            let hi = if chars.get(i) == Some(&'\\') {
                let Some(&esc) = chars.get(i + 1) else {
                    return Err(GlobError::new(GlobErrorKind::UnclosedClass));
                };
                i += 2;
                esc
            } else {
                let Some(&c) = chars.get(i) else {
                    return Err(GlobError::new(GlobErrorKind::UnclosedClass));
                };
                i += 1;
                c
            };
            if lo > hi {
                return Err(GlobError::new(GlobErrorKind::InvertedRange));
            }
            items.push(ClassItem::Range(lo, hi));
        } else {
            items.push(ClassItem::Single(lo));
        }
    }
    Err(GlobError::new(GlobErrorKind::UnclosedClass))
}

/// Expands `{a,b}` brace groups into flat pattern strings, rejecting unbalanced braces.
fn expand_braces(pattern: &str) -> Result<Vec<String>, GlobError> {
    let mut out = vec![String::new()];
    let chars: Vec<char> = pattern.chars().collect();
    expand_slice(&chars, &mut out)?;
    Ok(out)
}

fn expand_slice(chars: &[char], out: &mut Vec<String>) -> Result<(), GlobError> {
    let mut i = 0usize;
    while let Some(&ch) = chars.get(i) {
        match ch {
            '\\' => {
                if let Some(&esc) = chars.get(i + 1) {
                    for s in out.iter_mut() {
                        s.push('\\');
                        s.push(esc);
                    }
                    i += 2;
                } else {
                    return Err(GlobError::new(GlobErrorKind::DanglingEscape));
                }
            }
            '[' => {
                // Keep character classes verbatim inside brace scanning.
                let start = i;
                i = skip_char_class(chars, i);
                for s in out.iter_mut() {
                    if let Some(slice) = chars.get(start..i) {
                        s.extend(slice.iter().copied());
                    }
                }
            }
            '{' => {
                let (alts, next_i) = split_brace_group(chars, i + 1)?;
                let mut combined = Vec::new();
                for alt in alts {
                    let mut branch = out.clone();
                    expand_slice(alt, &mut branch)?;
                    if combined.len().saturating_add(branch.len()) > MAX_BRACE_EXPANSIONS {
                        return Err(GlobError::new(GlobErrorKind::TooManyBraces));
                    }
                    combined.extend(branch);
                }
                *out = combined;
                i = next_i;
            }
            '}' => return Err(GlobError::new(GlobErrorKind::UnmatchedClosingBrace)),
            other => {
                for s in out.iter_mut() {
                    s.push(other);
                }
                i += 1;
            }
        }
    }
    Ok(())
}

/// Advances `i` past a `[...]` character class starting at `chars[start] == '['`.
fn skip_char_class(chars: &[char], start: usize) -> usize {
    let mut i = start + 1;
    if matches!(chars.get(i), Some('!' | '^')) {
        i += 1;
    }
    let first = i;
    while let Some(&c) = chars.get(i) {
        if c == '\\' {
            i = (i + 2).min(chars.len());
            continue;
        }
        i += 1;
        if c == ']' && i - 1 > first {
            break;
        }
    }
    i
}

fn split_brace_group(chars: &[char], start: usize) -> Result<(Vec<&[char]>, usize), GlobError> {
    let mut alts = Vec::new();
    let mut seg_start = start;
    let mut depth = 1usize;
    let mut i = start;
    while let Some(&ch) = chars.get(i) {
        match ch {
            '\\' => {
                i = (i + 2).min(chars.len());
            }
            '[' => {
                i = skip_char_class(chars, i);
            }
            '{' => {
                depth += 1;
                i += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    alts.push(chars.get(seg_start..i).unwrap_or(&[]));
                    return Ok((alts, i + 1));
                }
                i += 1;
            }
            ',' if depth == 1 => {
                alts.push(chars.get(seg_start..i).unwrap_or(&[]));
                seg_start = i + 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    Err(GlobError::new(GlobErrorKind::UnclosedBrace))
}

/// Computes the set of positions in `pattern` (`0..=pattern.len()`) reachable after consuming every directory segment
/// in `dir_parts` (linear-space NFA simulation with zero backtracking).
fn reachable_after_prefix(pattern: &[Segment], dir_parts: &[&str]) -> Vec<bool> {
    let n = pattern.len();
    let mut reachable = vec![false; n + 1];
    if let Some(first) = reachable.first_mut() {
        *first = true;
    }
    advance_double_stars(pattern, &mut reachable);
    for &part in dir_parts {
        let mut next = vec![false; n + 1];
        for (i, seg) in pattern.iter().enumerate() {
            if !reachable.get(i).copied().unwrap_or(false) {
                continue;
            }
            match seg {
                Segment::DoubleStar => {
                    if let Some(slot) = next.get_mut(i) {
                        *slot = true;
                    }
                }
                Segment::Pattern(tokens) => {
                    if match_segment(tokens, part)
                        && let Some(slot) = next.get_mut(i + 1)
                    {
                        *slot = true;
                    }
                }
            }
        }
        advance_double_stars(pattern, &mut next);
        reachable = next;
    }
    reachable
}

/// Propagates zero-segment transitions across non-trailing `**` segments in `pattern`.
fn advance_double_stars(pattern: &[Segment], reachable: &mut [bool]) {
    let last = pattern.len().saturating_sub(1);
    for (i, seg) in pattern.iter().enumerate() {
        if i < last
            && matches!(seg, Segment::DoubleStar)
            && reachable.get(i).copied().unwrap_or(false)
            && let Some(next) = reachable.get_mut(i + 1)
        {
            *next = true;
        }
    }
}

/// Matches a compiled segment list (including `**`) against path components.
fn match_segments(pattern: &[Segment], parts: &[&str]) -> bool {
    let mut pi = 0usize;
    let mut si = 0usize;
    let mut star: Option<(usize, usize)> = None;
    loop {
        match (pattern.get(pi), parts.get(si)) {
            (Some(Segment::DoubleStar), _) if pi + 1 == pattern.len() && si < parts.len() => {
                // Trailing `/**` matches one or more components beneath its parent, never the parent directory itself
                // (so `.gitignore` `src/**` + `!src/keep.rs` still descends into `src/`).
                return true;
            }
            (Some(Segment::DoubleStar), _) if pi + 1 < pattern.len() => {
                pi += 1;
                star = Some((pi, si));
            }
            (Some(Segment::Pattern(tokens)), Some(part)) if match_segment(tokens, part) => {
                pi += 1;
                si += 1;
            }
            (None, None) => return true,
            _ => {
                if let Some((star_pi, star_si)) = star
                    && star_si < parts.len()
                {
                    let next_si = star_si + 1;
                    star = Some((star_pi, next_si));
                    pi = star_pi;
                    si = next_si;
                } else {
                    return false;
                }
            }
        }
    }
}

/// Matches one path segment against a compiled token list (linear-space two-pointer wildcard matching).
fn match_segment(tokens: &[Token], text: &str) -> bool {
    let mut chars = text.chars();
    let mut ti = 0usize;
    let mut star: Option<(usize, &str)> = None;
    let mut current = chars.next();

    loop {
        match (tokens.get(ti), current) {
            (Some(Token::AnyRun), _) => {
                ti += 1;
                let rest = match current {
                    Some(c) => {
                        let tail = chars.as_str();
                        let start = text.len() - tail.len() - c.len_utf8();
                        text.get(start..).unwrap_or("")
                    }
                    None => "",
                };
                star = Some((ti, rest));
            }
            (Some(token), Some(c)) if token_matches(token, c) => {
                ti += 1;
                current = chars.next();
            }
            (None, None) => return true,
            _ => {
                if let Some((resume_ti, star_rest)) = star
                    && let Some(first) = star_rest.chars().next()
                {
                    let next_rest = star_rest.get(first.len_utf8()..).unwrap_or("");
                    star = Some((resume_ti, next_rest));
                    ti = resume_ti;
                    chars = next_rest.chars();
                    current = chars.next();
                } else {
                    return false;
                }
            }
        }
    }
}

fn token_matches(token: &Token, c: char) -> bool {
    match token {
        Token::Literal(lit) => *lit == c,
        Token::AnyChar => true,
        Token::AnyRun => false,
        Token::Class { negated, items } => {
            let hit = items.iter().any(|item| match *item {
                ClassItem::Single(ch) => ch == c,
                ClassItem::Range(lo, hi) => (lo..=hi).contains(&c),
            });
            if *negated { !hit } else { hit }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_globs_match_wildcards_anchors_braces_and_negation() {
        let rs = GlobOverride::parse("*.rs").expect("valid");
        assert_eq!(rs.matched_rel("lib.rs", false), Match::Whitelist);
        assert_eq!(rs.matched_rel("a/b/lib.rs", false), Match::Whitelist);
        assert_eq!(rs.matched_rel("lib.md", false), Match::None);

        let anchored = GlobOverride::parse("/Cargo.toml").expect("valid");
        assert_eq!(anchored.matched_rel("Cargo.toml", false), Match::Whitelist);
        assert_eq!(anchored.matched_rel("a/Cargo.toml", false), Match::None);

        let deep = GlobOverride::parse("src/**").expect("valid");
        assert_eq!(deep.matched_rel("src/lib.rs", false), Match::Whitelist);
        assert_eq!(deep.matched_rel("src/a/b.rs", false), Match::Whitelist);
        assert_eq!(deep.matched_rel("other/src/lib.rs", false), Match::None);

        let double = GlobOverride::parse("**/*.rs").expect("valid");
        assert_eq!(double.matched_rel("lib.rs", false), Match::Whitelist);
        assert_eq!(double.matched_rel("a/b/c.rs", false), Match::Whitelist);

        let braces = GlobOverride::parse("*.{rs,toml}").expect("valid");
        assert_eq!(braces.matched_rel("src/main.rs", false), Match::Whitelist);
        assert_eq!(braces.matched_rel("Cargo.toml", false), Match::Whitelist);
        assert_eq!(braces.matched_rel("README.md", false), Match::None);

        let neg = GlobOverride::parse("!*.tmp").expect("valid");
        assert_eq!(neg.matched_rel("a.tmp", false), Match::Ignore);
        assert_eq!(neg.matched_rel("a.rs", false), Match::None);

        assert!(GlobOverride::parse("[").is_err(), "unclosed class");
        assert!(GlobOverride::parse("{a,b").is_err(), "unclosed brace");
        assert!(GlobOverride::parse("[z-a]").is_err(), "inverted range");
    }

    #[test]
    fn gitignore_handles_comments_negation_dirs_and_trailing_spaces() {
        let gi = Gitignore::parse(
            PathBuf::from("/repo"),
            "# comment\n*.log\n!keep.log\nbuild/\n/root.txt\nfoo\\ \n",
        );
        assert_eq!(gi.matched(Path::new("/repo/a.log"), false), Match::Ignore);
        assert_eq!(
            gi.matched(Path::new("/repo/sub/a.log"), false),
            Match::Ignore
        );
        assert_eq!(
            gi.matched(Path::new("/repo/keep.log"), false),
            Match::Whitelist
        );
        assert_eq!(gi.matched(Path::new("/repo/build"), true), Match::Ignore);
        assert_eq!(gi.matched(Path::new("/repo/build"), false), Match::None);
        assert_eq!(
            gi.matched(Path::new("/repo/root.txt"), false),
            Match::Ignore
        );
        assert_eq!(
            gi.matched(Path::new("/repo/sub/root.txt"), false),
            Match::None
        );
        assert_eq!(gi.matched(Path::new("/repo/foo "), false), Match::Ignore);

        let trailing = Gitignore::parse(PathBuf::from("/repo"), "src/**\n!src/keep.rs\n");
        assert_eq!(
            trailing.matched(Path::new("/repo/src"), true),
            Match::None,
            "src/** must not match the src directory itself"
        );
        assert_eq!(
            trailing.matched(Path::new("/repo/src/drop.rs"), false),
            Match::Ignore
        );
        assert_eq!(
            trailing.matched(Path::new("/repo/src/keep.rs"), false),
            Match::Whitelist
        );

        let class_in_brace = GlobOverride::parse("{[a,b],c}.txt").expect("valid brace with class");
        assert_eq!(
            class_in_brace.matched_rel(",.txt", false),
            Match::Whitelist,
            "comma inside [...] must not split the brace group"
        );
        assert_eq!(class_in_brace.matched_rel("c.txt", false), Match::Whitelist);

        let close_in_brace =
            GlobOverride::parse("{[}],a}.txt").expect("valid brace with } in class");
        assert_eq!(close_in_brace.matched_rel("}.txt", false), Match::Whitelist);
        assert_eq!(close_in_brace.matched_rel("a.txt", false), Match::Whitelist);
    }
}
