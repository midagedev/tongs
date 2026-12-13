//! Zero-dependency fuzzy subsequence matcher with path/word-boundary scoring and styled highlight helpers.
//!
//! Used by `@` file mentions, interactive overlays (tree/session filtering), and inline popups. Deterministic by
//! construction: equal scores break cleanly by caller rules (path length then bytes), never by walk order or hashing.

use crate::style::Style;
use crate::text::Line;

/// Maximum starting occurrences evaluated for the first query character so pathological inputs stay linear.
const MAX_STARTS: usize = 16;

/// A fuzzy match result: higher `score` ranks earlier, and `positions` holds sorted 0-based character indices into the
/// matched candidate string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FuzzyMatch {
    /// Higher is better.
    pub(crate) score: i32,
    /// Sorted character indices in the candidate that matched the query.
    pub(crate) positions: Vec<usize>,
}

/// Whether candidate character `idx` begins a word or path segment: index 0, immediately after a separator (`/`, `_`,
/// `-`, `.`, space), or a camelCase rise.
fn is_boundary(orig: &[char], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let Some(&prev) = orig.get(idx - 1) else {
        return false;
    };
    if matches!(prev, '/' | '_' | '-' | '.' | ' ') {
        return true;
    }
    orig.get(idx)
        .is_some_and(|&cur| prev.is_lowercase() && cur.is_uppercase())
}

/// Computes the character index immediately after the last `/` in `orig` (0 when there is no `/`).
fn filename_start(orig: &[char]) -> usize {
    orig.iter()
        .rposition(|&c| c == '/')
        .map_or(0, |slash| slash + 1)
}

/// Backward scan: returns the rightmost index in `entries` where each character of `wanted` can sit while still
/// allowing the remaining query characters to match after it. `None` when `wanted` is not a subsequence.
fn rightmost_bounds(wanted: &[char], entries: &[(usize, char)]) -> Option<Vec<usize>> {
    let mut bounds = vec![0usize; wanted.len()];
    let mut scan = entries.len();
    for (k, &want) in wanted.iter().enumerate().rev() {
        let found = entries
            .get(..scan)?
            .iter()
            .rposition(|&(_, lc)| lc == want)?;
        if let Some(slot) = bounds.get_mut(k) {
            *slot = found;
        }
        scan = found;
    }
    Some(bounds)
}

/// Local preference score for choosing an occurrence of a non-consecutive character inside `(prev + 1)..=limit`.
fn local_rank(orig: &[char], orig_idx: usize, name_start: usize) -> u8 {
    if orig_idx == name_start {
        30
    } else if orig_idx >= name_start && is_boundary(orig, orig_idx) {
        22
    } else if orig_idx >= name_start {
        12
    } else if is_boundary(orig, orig_idx) {
        10
    } else {
        0
    }
}

/// Scores a sorted list of matched candidate character indices.
fn score_positions(orig: &[char], positions: &[usize], name_start: usize) -> i32 {
    let Some(&first) = positions.first() else {
        return 0;
    };
    let mut score = i32::try_from(positions.len()).unwrap_or(i32::MAX / 16) * 10;
    if first == name_start {
        score += 26;
    } else if is_boundary(orig, first) {
        score += 12;
    }
    if first >= name_start {
        let offset = i32::try_from((first - name_start).min(16)).unwrap_or(16);
        score += 20 - offset;
    }
    let mut prev = first;
    for &pos in positions.iter().skip(1) {
        if pos == prev + 1 {
            score += 16;
        } else {
            let gap = i32::try_from(pos.saturating_sub(prev + 1).min(12)).unwrap_or(12);
            score -= gap * 2;
            if pos == name_start {
                score += 14;
            }
            if is_boundary(orig, pos) {
                score += 12;
            }
        }
        prev = pos;
    }
    score
}

/// Matches `query` as a case-insensitive subsequence of `candidate` and returns the highest-scoring alignment.
///
/// An empty query matches any candidate with score 0 and empty positions.
pub(crate) fn match_score(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    let wanted: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if wanted.is_empty() {
        return Some(FuzzyMatch {
            score: 0,
            positions: Vec::new(),
        });
    }
    let orig: Vec<char> = candidate.chars().collect();
    let mut entries: Vec<(usize, char)> = Vec::with_capacity(orig.len());
    for (idx, &ch) in orig.iter().enumerate() {
        for lc in ch.to_lowercase() {
            entries.push((idx, lc));
        }
    }
    let bounds = rightmost_bounds(&wanted, &entries)?;
    let name_start = filename_start(&orig);
    let first_want = *wanted.first()?;
    let first_limit = *bounds.first()?;

    let mut best_score = i32::MIN;
    let mut best_positions = Vec::new();
    let mut tried = 0usize;

    for (start_entry, &(start_orig, lc)) in entries.iter().enumerate().take(first_limit + 1) {
        if lc != first_want {
            continue;
        }
        if tried >= MAX_STARTS {
            break;
        }
        tried += 1;
        let mut chosen = Vec::with_capacity(wanted.len());
        chosen.push(start_orig);
        let mut prev_entry = start_entry;
        let mut ok = true;
        for (k, &want) in wanted.iter().enumerate().skip(1) {
            let Some(&limit) = bounds.get(k) else {
                ok = false;
                break;
            };
            let next_entry = if entries.get(prev_entry + 1).is_some_and(|&(_, c)| c == want) {
                prev_entry + 1
            } else {
                let mut best_j = None;
                let mut best_rank = 0u8;
                for (offset, &(orig_idx, c)) in entries
                    .get((prev_entry + 1)..=limit)
                    .unwrap_or(&[])
                    .iter()
                    .enumerate()
                {
                    if c != want {
                        continue;
                    }
                    let j = prev_entry + 1 + offset;
                    let rank = local_rank(&orig, orig_idx, name_start);
                    if best_j.is_none() || rank > best_rank {
                        best_j = Some(j);
                        best_rank = rank;
                    }
                }
                let Some(found) = best_j else {
                    ok = false;
                    break;
                };
                found
            };
            prev_entry = next_entry;
            if let Some(&(orig_idx, _)) = entries.get(next_entry)
                && chosen.last().copied() != Some(orig_idx)
            {
                chosen.push(orig_idx);
            }
        }
        if !ok {
            continue;
        }
        let score = score_positions(&orig, &chosen, name_start);
        if score > best_score {
            best_score = score;
            best_positions = chosen;
        }
    }

    (best_score != i32::MIN).then_some(FuzzyMatch {
        score: best_score,
        positions: best_positions,
    })
}

/// Appends `text` to `line`, painting characters at `positions` (sorted char indices) in `hit` and all other
/// characters in `base`. Contiguous runs share one span.
pub(crate) fn push_highlighted(
    line: &mut Line,
    text: &str,
    positions: &[usize],
    base: Style,
    hit: Style,
) {
    let mut pos_iter = positions.iter().copied().peekable();
    let mut run_start = 0usize;
    let mut run_style: Option<Style> = None;
    for (char_idx, (byte_idx, _)) in text.char_indices().enumerate() {
        while pos_iter.peek().is_some_and(|&p| p < char_idx) {
            pos_iter.next();
        }
        let is_hit = pos_iter.peek() == Some(&char_idx);
        let style = if is_hit { hit } else { base };
        match run_style {
            Some(prev) if prev == style => {}
            Some(prev) => {
                if let Some(chunk) = text.get(run_start..byte_idx) {
                    line.push_text(chunk, prev);
                }
                run_start = byte_idx;
                run_style = Some(style);
            }
            None => {
                run_start = byte_idx;
                run_style = Some(style);
            }
        }
    }
    if let (Some(style), Some(chunk)) = (run_style, text.get(run_start..)) {
        line.push_text(chunk, style);
    }
}

/// Appends a file `path` to `line`, styling the directory prefix with `dir`, the filename with `file`, and every
/// matched character index in `positions` with `hit`.
pub(crate) fn push_path_highlighted(
    line: &mut Line,
    path: &str,
    positions: &[usize],
    dir: Style,
    file: Style,
    hit: Style,
) {
    let name_start = path
        .rfind('/')
        .map_or(0, |byte| path.get(..=byte).map_or(0, |s| s.chars().count()));
    let mut pos_iter = positions.iter().copied().peekable();
    let mut run_start = 0usize;
    let mut run_style: Option<Style> = None;
    for (char_idx, (byte_idx, _)) in path.char_indices().enumerate() {
        while pos_iter.peek().is_some_and(|&p| p < char_idx) {
            pos_iter.next();
        }
        let style = if pos_iter.peek() == Some(&char_idx) {
            hit
        } else if char_idx < name_start {
            dir
        } else {
            file
        };
        match run_style {
            Some(prev) if prev == style => {}
            Some(prev) => {
                if let Some(chunk) = path.get(run_start..byte_idx) {
                    line.push_text(chunk, prev);
                }
                run_start = byte_idx;
                run_style = Some(style);
            }
            None => {
                run_start = byte_idx;
                run_style = Some(style);
            }
        }
    }
    if let (Some(style), Some(chunk)) = (run_style, path.get(run_start..)) {
        line.push_text(chunk, style);
    }
}

/// Explicit state machine for an overlay's live `/` fuzzy filter (`tree` and `sessions`).
///
/// While [`ListFilter::Off`], no query, ranked hit list, or filter cursor exists; transitioning to
/// [`ListFilter::On`] owns all three together and maintains `cursor` within `hits` on every transition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ListFilter {
    /// Normal unfiltered browsing.
    #[default]
    Off,
    /// Active `/` filter with its query, ranked matching item indices, and clamped cursor.
    On(ActiveFilter),
}

/// Active overlay filter state owned inside [`ListFilter::On`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActiveFilter {
    query: String,
    hits: Vec<usize>,
    cursor: usize,
}

impl ActiveFilter {
    /// Current query text.
    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    /// Ranked item indices matching [`ActiveFilter::query`].
    pub(crate) fn hits(&self) -> &[usize] {
        &self.hits
    }

    /// Highlighted position inside [`ActiveFilter::hits`].
    pub(crate) const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Underlying item index currently highlighted, if at least one item matched.
    pub(crate) fn selected(&self) -> Option<usize> {
        self.hits.get(self.cursor).copied()
    }

    fn rebuild(
        &mut self,
        len: usize,
        fallback_selected: usize,
        score: impl Fn(&str, usize) -> Option<i32>,
    ) {
        if self.query.is_empty() {
            self.hits = (0..len).collect();
            self.cursor = fallback_selected.min(self.hits.len().saturating_sub(1));
            return;
        }
        let mut scored: Vec<(std::cmp::Reverse<i32>, usize)> = (0..len)
            .filter_map(|idx| Some((std::cmp::Reverse(score(&self.query, idx)?), idx)))
            .collect();
        crate::sort::ord(&mut scored);
        self.hits = scored.into_iter().map(|(_, idx)| idx).collect();
        self.cursor = 0;
    }

    fn step(&mut self, down: bool) {
        let last = self.hits.len().saturating_sub(1);
        self.cursor = if down {
            (self.cursor + 1).min(last)
        } else {
            self.cursor.saturating_sub(1)
        };
    }
}

/// Outcome of forwarding a vertical movement step to [`ListFilter::step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum FilterStep {
    /// The filter is active and moved its own cursor.
    Moved,
    /// The filter is off; the caller should move its normal list selection.
    Inactive,
}

impl ListFilter {
    /// Whether the `/` filter is currently active.
    pub(crate) const fn is_on(&self) -> bool {
        matches!(self, Self::On(_))
    }

    /// Borrows the active filter state when open.
    pub(crate) const fn active(&self) -> Option<&ActiveFilter> {
        match self {
            Self::Off => None,
            Self::On(active) => Some(active),
        }
    }

    /// Current non-empty query string, if filtering and the user has typed at least one character.
    pub(crate) fn non_empty_query(&self) -> Option<&str> {
        self.active()
            .map(ActiveFilter::query)
            .filter(|q| !q.is_empty())
    }

    /// Transitions `Off -> On` with an empty query covering `0..len` and cursor clamped to `initial_selected`.
    pub(crate) fn start(&mut self, len: usize, initial_selected: usize) {
        if matches!(self, Self::Off) {
            let hits: Vec<usize> = (0..len).collect();
            let cursor = initial_selected.min(hits.len().saturating_sub(1));
            *self = Self::On(ActiveFilter {
                query: String::new(),
                hits,
                cursor,
            });
        }
    }

    /// Appends a non-control character to the active query and re-ranks matches.
    pub(crate) fn push(
        &mut self,
        c: char,
        len: usize,
        fallback_selected: usize,
        score: impl Fn(&str, usize) -> Option<i32>,
    ) {
        if let Self::On(active) = self
            && !c.is_control()
        {
            active.query.push(c);
            active.rebuild(len, fallback_selected, score);
        }
    }

    /// Removes the last character from the active query and re-ranks matches.
    pub(crate) fn pop(
        &mut self,
        len: usize,
        fallback_selected: usize,
        score: impl Fn(&str, usize) -> Option<i32>,
    ) {
        if let Self::On(active) = self {
            active.query.pop();
            active.rebuild(len, fallback_selected, score);
        }
    }

    /// Re-ranks matches against updated underlying items when filtering is active; no-op when [`ListFilter::Off`].
    pub(crate) fn rebuild(
        &mut self,
        len: usize,
        fallback_selected: usize,
        score: impl Fn(&str, usize) -> Option<i32>,
    ) {
        if let Self::On(active) = self {
            active.rebuild(len, fallback_selected, score);
        }
    }

    /// Moves the filter cursor if active.
    pub(crate) fn step(&mut self, down: bool) -> FilterStep {
        match self {
            Self::On(active) => {
                active.step(down);
                FilterStep::Moved
            }
            Self::Off => FilterStep::Inactive,
        }
    }

    /// Transitions `On -> Off`, returning the underlying item index that was highlighted so the caller can keep it.
    pub(crate) fn close(&mut self) -> Option<usize> {
        match std::mem::take(self) {
            Self::On(active) => active.selected(),
            Self::Off => None,
        }
    }

    /// Resets directly to [`ListFilter::Off`], discarding any filter state.
    pub(crate) fn reset(&mut self) {
        *self = Self::Off;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Depth, Palette, Role, Theme};

    #[test]
    fn consecutive_filename_prefix_beats_scattered_match() {
        let tight = match_score("par", "src/parser.rs").expect("matches");
        let scattered = match_score("par", "src/p_a_r.rs").expect("matches");
        assert!(
            tight.score > scattered.score,
            "consecutive filename prefix ({}) beats scattered ({})",
            tight.score,
            scattered.score
        );
        assert_eq!(tight.positions, [4, 5, 6]);
    }

    #[test]
    fn word_boundaries_beat_mid_word_matches() {
        let boundary = match_score("bb", "src/foo/bar_baz.rs").expect("matches");
        let mid = match_score("bb", "src/big_crab.rs").expect("matches");
        assert!(
            boundary.score > mid.score,
            "boundary ({}) beats mid-word ({})",
            boundary.score,
            mid.score
        );
    }

    #[test]
    fn exact_filename_prefixes_tie_across_directory_depths() {
        let root = match_score("main", "main.rs").expect("matches");
        let nested = match_score("main", "a/b/c/main.rs").expect("matches");
        assert_eq!(
            root.score, nested.score,
            "same filename prefix ties so shorter path wins deterministically"
        );
    }

    #[test]
    fn unicode_paths_and_queries_match_and_highlight_safely() {
        let hit = match_score("설md", "문서/설명.md").expect("matches");
        assert_eq!(hit.positions, [3, 6, 7]);
        let pal = Palette::new(Theme::Dark, Depth::TrueColor);
        let mut line = Line::new();
        push_path_highlighted(
            &mut line,
            "문서/설명.md",
            &hit.positions,
            pal.style(Role::Dim),
            pal.style(Role::Text),
            pal.style(Role::Accent).bold(),
        );
        assert_eq!(line.plain(), "문서/설명.md");
    }
}
