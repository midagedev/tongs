use std::fmt;
use std::path::{Path, PathBuf};

// PIN(2026-12-13): design bound; 64 alternatives covers any realistic file-extension brace group (`*.{rs,toml,md}`)
// while preventing exponential expansion from adversarial nested braces.
const MAX_BRACE_EXPANSIONS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Match {
    None,
    Ignore,
    Whitelist,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SubtreeMatch {
    None,
    MayMatch,
    UnmatchesAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GlobErrorKind {
    Empty,
    DanglingEscape,
    UnclosedClass,
    InvertedRange,
    TooManyBraces,
    UnmatchedClosingBrace,
    UnclosedBrace,
}

impl GlobErrorKind {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GlobError {
    kind: GlobErrorKind,
}

impl GlobError {
    const fn new(kind: GlobErrorKind) -> Self {
        Self { kind }
    }

    pub(super) const fn kind(self) -> GlobErrorKind {
        self.kind
    }
}

impl fmt::Display for GlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.detail())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClassItem {
    Single(char),
    Range(char, char),
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
enum Segment {
    DoubleStar,
    Pattern(Vec<Token>),
}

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

    fn could_match_under(&self, dir_parts: &[&str]) -> bool {
        if !self.anchored {
            return !self.segments.is_empty();
        }
        let reachable = reachable_after_prefix(&self.segments, dir_parts);
        reachable.iter().take(self.segments.len()).any(|&ok| ok)
    }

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

#[derive(Clone, Debug)]
pub(super) struct Gitignore {
    root: PathBuf,
    rules: Vec<Rule>,
}

impl Gitignore {
    pub(super) fn parse(root: PathBuf, text: &str) -> Self {
        let mut rules = Vec::new();
        for raw_line in text.lines() {
            if let Some(mut parsed) = parse_gitignore_line(raw_line) {
                rules.append(&mut parsed);
            }
        }
        Self { root, rules }
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GlobOverride {
    rules: Vec<Rule>,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SeatbeltRule {
    AllowSubpath(String),
    DenySubpath(String),
    AllowRegex(String),
    DenyRegex(String),
    DenyAncestorUnlink(String),
}

impl GlobOverride {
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

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn seatbelt_rules(&self, root: &str, out: &mut Vec<SeatbeltRule>) {
        let base = root.trim_end_matches('/');
        for rule in &self.rules {
            push_seatbelt_rule(base, rule, out);
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn literal_segment(seg: &Segment) -> Option<String> {
    let Segment::Pattern(tokens) = seg else {
        return None;
    };
    let mut out = String::with_capacity(tokens.len());
    for token in tokens {
        let Token::Literal(ch) = *token else {
            return None;
        };
        out.push(ch);
    }
    Some(out)
}

#[cfg(any(target_os = "macos", test))]
fn join_root(base: &str, parts: &[String]) -> String {
    let mut path = String::from(base);
    for part in parts {
        path.push('/');
        path.push_str(part);
    }
    path
}

#[cfg(any(target_os = "macos", test))]
fn push_ancestors(base: &str, parts: &[String], out: &mut Vec<SeatbeltRule>) {
    let mut path = String::from(base);
    for part in parts {
        path.push('/');
        path.push_str(part);
        out.push(SeatbeltRule::DenyAncestorUnlink(path.clone()));
    }
}

#[cfg(any(target_os = "macos", test))]
fn push_seatbelt_rule(base: &str, rule: &Rule, out: &mut Vec<SeatbeltRule>) {
    let mut lit_prefix = Vec::new();
    for seg in &rule.segments {
        let Some(lit) = literal_segment(seg) else {
            break;
        };
        lit_prefix.push(lit);
    }
    let subpath_rule = |path: String| {
        if rule.negated {
            SeatbeltRule::AllowSubpath(path)
        } else {
            SeatbeltRule::DenySubpath(path)
        }
    };
    if matches!(rule.segments.as_slice(), [Segment::DoubleStar]) {
        let target = if base.is_empty() { "/" } else { base };
        out.push(subpath_rule(target.to_owned()));
        return;
    }
    if rule.anchored {
        if lit_prefix.len() == rule.segments.len() {
            if !rule.negated
                && let Some(ancestors) = lit_prefix.get(..lit_prefix.len().saturating_sub(1))
                && !ancestors.is_empty()
            {
                push_ancestors(base, ancestors, out);
            }
            out.push(subpath_rule(join_root(base, &lit_prefix)));
            return;
        }
        if lit_prefix.len() + 1 == rule.segments.len()
            && matches!(rule.segments.last(), Some(Segment::DoubleStar))
        {
            if !rule.negated
                && let Some(ancestors) = lit_prefix.get(..lit_prefix.len().saturating_sub(1))
                && !ancestors.is_empty()
            {
                push_ancestors(base, ancestors, out);
            }
            out.push(subpath_rule(join_root(base, &lit_prefix)));
            return;
        }
        if !rule.negated && !lit_prefix.is_empty() {
            push_ancestors(base, &lit_prefix, out);
        }
    }
    let mut ere = String::from("^");
    ere_escape_str(base, &mut ere);
    ere.push('/');
    if !rule.anchored {
        ere.push_str("(.*/)?");
    }
    segments_to_ere(&rule.segments, &mut ere);
    if rule.dir_only && !matches!(rule.segments.last(), Some(Segment::DoubleStar)) {
        ere.push_str("(/.*)?");
    }
    ere.push('$');
    out.push(if rule.negated {
        SeatbeltRule::AllowRegex(ere)
    } else {
        SeatbeltRule::DenyRegex(ere)
    });
}

#[cfg(any(target_os = "macos", test))]
fn ere_escape_char(ch: char, out: &mut String) {
    if matches!(
        ch,
        '\\' | '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
    ) {
        out.push('\\');
    }
    out.push(ch);
}

#[cfg(any(target_os = "macos", test))]
fn ere_escape_str(text: &str, out: &mut String) {
    for ch in text.chars() {
        ere_escape_char(ch, out);
    }
}

#[cfg(any(target_os = "macos", test))]
fn segments_to_ere(segments: &[Segment], out: &mut String) {
    for (i, seg) in segments.iter().enumerate() {
        let is_last = i + 1 == segments.len();
        match seg {
            Segment::DoubleStar => {
                if is_last {
                    if i == 0 {
                        out.push_str(".*");
                    } else {
                        if out.ends_with('/') {
                            out.pop();
                        }
                        out.push_str("(/.*)?");
                    }
                } else {
                    out.push_str("(.*/)?");
                }
            }
            Segment::Pattern(tokens) => {
                tokens_to_ere(tokens, out);
                if !is_last {
                    out.push('/');
                }
            }
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn tokens_to_ere(tokens: &[Token], out: &mut String) {
    for token in tokens {
        match token {
            Token::Literal(ch) => ere_escape_char(*ch, out),
            Token::AnyChar => out.push_str("[^/]"),
            Token::AnyRun => out.push_str("[^/]*"),
            Token::Class { negated, items } => class_to_ere(*negated, items, out),
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn class_to_ere(negated: bool, items: &[ClassItem], out: &mut String) {
    if !negated && items == [ClassItem::Single('^')] {
        out.push_str("\\^");
        return;
    }
    out.push('[');
    if negated {
        out.push('^');
    }
    let has_rbracket = items.contains(&ClassItem::Single(']'));
    let has_dash = items.contains(&ClassItem::Single('-'));
    if has_rbracket {
        out.push(']');
    }
    if negated {
        out.push('/');
    }
    let mut deferred_caret = false;
    for item in items {
        match *item {
            ClassItem::Single(']' | '-') => {}
            ClassItem::Single('/') if !negated => {}
            ClassItem::Single('^') if !negated => deferred_caret = true,
            ClassItem::Single(ch) => out.push(ch),
            ClassItem::Range(lo, hi) => {
                out.push(lo);
                out.push('-');
                out.push(hi);
            }
        }
    }
    if deferred_caret {
        out.push('^');
    }
    if has_dash {
        out.push('-');
    }
    out.push(']');
}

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

fn match_segments(pattern: &[Segment], parts: &[&str]) -> bool {
    let mut pi = 0usize;
    let mut si = 0usize;
    let mut star: Option<(usize, usize)> = None;
    loop {
        match (pattern.get(pi), parts.get(si)) {
            (Some(Segment::DoubleStar), _) if pi + 1 == pattern.len() && si < parts.len() => {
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

    #[test]
    fn seatbelt_rules_translate_subtrees_ancestors_negations_and_wildcards() {
        let rules_of = |pat: &str, root: &str| {
            let mut out = Vec::new();
            GlobOverride::parse(pat)
                .expect("valid glob")
                .seatbelt_rules(root, &mut out);
            out
        };
        assert_eq!(
            rules_of("tests/**", "/work"),
            [SeatbeltRule::DenySubpath("/work/tests".to_owned())],
            "anchored subtree becomes subpath deny"
        );
        assert_eq!(
            rules_of("!tests/scratch/**", "/work"),
            [SeatbeltRule::AllowSubpath("/work/tests/scratch".to_owned())],
            "negated subtree becomes subpath allow"
        );
        assert_eq!(
            rules_of("crates/foo/tests/**", "/work"),
            [
                SeatbeltRule::DenyAncestorUnlink("/work/crates".to_owned()),
                SeatbeltRule::DenyAncestorUnlink("/work/crates/foo".to_owned()),
                SeatbeltRule::DenySubpath("/work/crates/foo/tests".to_owned()),
            ],
            "nested anchored subtree denies ancestor directory unlinks"
        );
        assert_eq!(
            rules_of("*.lock", "/work (1).v2"),
            [SeatbeltRule::DenyRegex(
                "^/work \\(1\\)\\.v2/(.*/)?[^/]*\\.lock$".to_owned()
            )],
            "unanchored file glob becomes ERE regex with escaped root"
        );
        assert_eq!(
            rules_of("tests/*.txt", "/work"),
            [
                SeatbeltRule::DenyAncestorUnlink("/work/tests".to_owned()),
                SeatbeltRule::DenyRegex("^/work/tests/[^/]*\\.txt$".to_owned()),
            ],
            "anchored wildcard denies literal ancestor unlink and matches children"
        );
        assert_eq!(
            rules_of("crates/*/tests/**", "/work"),
            [
                SeatbeltRule::DenyAncestorUnlink("/work/crates".to_owned()),
                SeatbeltRule::DenyRegex("^/work/crates/[^/]*/tests(/.*)?$".to_owned()),
            ],
            "wildcard subtree covers directory and descendants"
        );
        assert_eq!(
            rules_of("**/*_test.rs", "/work"),
            [SeatbeltRule::DenyRegex(
                "^/work/(.*/)?[^/]*_test\\.rs$".to_owned()
            )],
            "double-star prefix matches root and nested directories"
        );
    }
}
