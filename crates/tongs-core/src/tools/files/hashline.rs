//! Content-hashed line anchors (`hashline`, 2026) for reliable local-LLM file editing.
//!
//! Small local models (8B–35B) often stall on verbatim whitespace reproduction in `str_replace`-style edits, while
//! bare line numbers go stale after earlier edits. Annotating each line with a short content hash (`42:a3f9|...`) lets
//! a model target spans by `(line, hash)` anchor without copying whole blocks, while rejecting stale edits atomically
//! whenever the underlying line changed.
//!
//! Pure, zero-dependency, deterministic, and independent of the existing `read`/`edit` wire format until opt-in A/B
//! testing measures its effect on local models (`docs/ideas.md`).

use std::fmt::{self, Write as _};
use std::num::NonZeroUsize;

use crate::sort;

/// Number of lowercase hexadecimal characters in a line tag's hash suffix (`16`-bit folded FNV-1a).
// PIN(2026-12-14): design value [d]; 4 hex digits encode 16 bits (1-in-65,536 collision rate per line) in a compact tag.
pub const HASH_DIGITS: usize = 4;

/// A 1-based line anchor `(line, hash)` matching the `LINE:HHHH` prefix emitted by [`annotate`].
///
/// The line number is [`NonZeroUsize`], making a 0-based anchor unrepresentable by type (R8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Anchor {
    /// 1-based line number (`>= 1`).
    line: NonZeroUsize,
    /// 16-bit content hash of the line (without trailing `\r` or `\n`).
    hash: u16,
}

impl Anchor {
    /// Constructs a 1-based line anchor from a non-zero line number and its 16-bit content hash.
    #[must_use]
    pub const fn new(line: NonZeroUsize, hash: u16) -> Self {
        Self { line, hash }
    }

    /// 1-based line number.
    #[must_use]
    pub const fn line(self) -> NonZeroUsize {
        self.line
    }

    /// 16-bit content hash of the line (without trailing `\r` or `\n`).
    #[must_use]
    pub const fn hash(self) -> u16 {
        self.hash
    }

    /// Parses an anchor formatted as `LINE:HHHH` (1-based decimal line number and 4 hex digits).
    ///
    /// # Errors
    ///
    /// [`HashlineError::BadAnchor`] when the string is not `LINE:HHHH` with `line >= 1`.
    pub fn parse(raw: &str) -> Result<Self, HashlineError> {
        let trimmed = raw.trim();
        let Some((line_str, hash_str)) = trimmed.split_once(':') else {
            return Err(HashlineError::BadAnchor {
                given: raw.to_owned(),
            });
        };
        let line_valid = !line_str.is_empty() && line_str.bytes().all(|b| b.is_ascii_digit());
        let hash_valid =
            hash_str.len() == HASH_DIGITS && hash_str.bytes().all(|b| b.is_ascii_hexdigit());
        if !line_valid || !hash_valid {
            return Err(HashlineError::BadAnchor {
                given: raw.to_owned(),
            });
        }
        let Ok(line) = line_str.parse::<NonZeroUsize>() else {
            return Err(HashlineError::BadAnchor {
                given: raw.to_owned(),
            });
        };
        let Ok(hash) = u16::from_str_radix(hash_str, 16) else {
            return Err(HashlineError::BadAnchor {
                given: raw.to_owned(),
            });
        };
        Ok(Self { line, hash })
    }
}

impl fmt::Display for Anchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{:04x}", self.line, self.hash)
    }
}

/// One anchor-verified edit operation over a text file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HashlineOp {
    /// Replace inclusive line span `start..=end` with `replacement` (split on `\n`; empty replaces with zero lines).
    Replace {
        /// First line to replace (inclusive).
        start: Anchor,
        /// Last line to replace (inclusive, `end.line >= start.line`).
        end: Anchor,
        /// Replacement text (lines separated by `\n`).
        replacement: String,
    },
    /// Insert `text` immediately after `anchor`.
    InsertAfter {
        /// Existing line after which the new lines are inserted.
        anchor: Anchor,
        /// Text to insert (lines separated by `\n`).
        text: String,
    },
    /// Delete inclusive line span `start..=end`.
    Delete {
        /// First line to delete (inclusive).
        start: Anchor,
        /// Last line to delete (inclusive, `end.line >= start.line`).
        end: Anchor,
    },
}

/// Named error returned when a hashline edit cannot be applied atomically (R3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HashlineError {
    /// Anchor string was not `LINE:HHHH` with a 1-based line number and 4 hex digits.
    BadAnchor {
        /// The anchor as given.
        given: String,
    },
    /// Anchor line number exceeds the file's line count.
    LineOutOfRange {
        /// Requested 1-based line number.
        line: usize,
        /// Total lines in the file.
        total: usize,
    },
    /// Anchor hash did not match the current content of `line` (stale context).
    HashMismatch {
        /// 1-based line number whose content changed.
        line: usize,
        /// Hash supplied by the caller.
        expected: u16,
        /// Current hash of that line.
        actual: u16,
    },
    /// A span had `end.line < start.line`.
    ReversedRange {
        /// Start line.
        start: usize,
        /// End line.
        end: usize,
    },
    /// Two operations in one batch overlap or touch the same insertion boundary.
    OverlappingEdits {
        /// End line of the earlier operation.
        first_end: usize,
        /// Start line of the conflicting operation.
        next_start: usize,
    },
}

impl fmt::Display for HashlineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadAnchor { given } => write!(
                f,
                "bad_anchor: `{given}` is not a line anchor — pass `LINE:HHHH` (for example `42:a3f9`)"
            ),
            Self::LineOutOfRange { line, total } => write!(
                f,
                "line_out_of_range: line {line} does not exist (file has {total} lines) — re-read the file"
            ),
            Self::HashMismatch {
                line,
                expected,
                actual,
            } => write!(
                f,
                "hash_mismatch: line {line} hash is `{actual:04x}`, not `{expected:04x}` — re-read the file before editing"
            ),
            Self::ReversedRange { start, end } => write!(
                f,
                "reversed_range: start line {start} is after end line {end} — pass start <= end"
            ),
            Self::OverlappingEdits {
                first_end,
                next_start,
            } => write!(
                f,
                "overlapping_edits: edit ending at line {first_end} overlaps edit starting at line {next_start} — send disjoint spans"
            ),
        }
    }
}

impl std::error::Error for HashlineError {}

/// Deterministic 16-bit content hash (folded 32-bit FNV-1a) of a single line without its trailing `\r` or `\n`.
#[must_use]
pub fn line_hash(line: &str) -> u16 {
    let clean = line.trim_end_matches(['\r', '\n']);
    let mut hash = 0x811c_9dc5_u32;
    for &byte in clean.as_bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let folded = (hash >> 16) ^ (hash & 0xffff);
    u16::try_from(folded).unwrap_or(0)
}

/// Formats a single `LINE:HHHH` anchor tag for `line` at 1-based `line_number`.
#[must_use]
pub fn format_tag(line_number: usize, line: &str) -> String {
    format!("{line_number}:{:04x}", line_hash(line))
}

/// Annotates every line of `text` with `LINE:HHHH|<line>`, numbered starting at `start_line` (1-based).
#[must_use]
pub fn annotate(text: &str, start_line: usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(text.len().saturating_add(text.len() / 4));
    for (offset, line) in split_lines_preserving_empty(text).iter().enumerate() {
        if offset > 0 {
            out.push('\n');
        }
        let num = start_line.saturating_add(offset);
        let hash = line_hash(line);
        // R4 reason: writing to a `String` is infallible (`std::fmt::Write` for `String` never fails).
        if write!(out, "{num}:{hash:04x}|{line}").is_err() {
            break;
        }
    }
    out
}

/// Normalized validated operation indexed in 0-based line coordinates.
struct ValidOp<'a> {
    /// 0-based inclusive start line (for `InsertAfter`, `anchor_idx + 1`).
    start_idx: usize,
    /// 0-based exclusive end line (for `InsertAfter`, equals `start_idx`).
    end_excl: usize,
    /// Original 1-based line used for overlap error reporting.
    start_line: usize,
    end_line: usize,
    replacement: Option<&'a str>,
}

/// Applies `ops` atomically to `original`, validating every line anchor before modifying any text.
///
/// Preserves the original file's newline convention (`\r\n` vs `\n`) and trailing newline.
///
/// # Errors
///
/// - [`HashlineError::LineOutOfRange`] when any anchor's line exceeds the file's line count;
/// - [`HashlineError::HashMismatch`] when an anchor's hash disagrees with the line's current content;
/// - [`HashlineError::ReversedRange`] when a `Replace` or `Delete` span has `end.line() < start.line()`;
/// - [`HashlineError::OverlappingEdits`] when two operations in `ops` overlap or share an insertion boundary.
pub fn apply(original: &str, ops: &[HashlineOp]) -> Result<String, HashlineError> {
    if ops.is_empty() {
        return Ok(original.to_owned());
    }
    let had_crlf = original.contains("\r\n");
    let had_trailing_nl = original.ends_with('\n');
    let lines = split_lines_preserving_empty(original);
    let total = lines.len();

    let mut validated = Vec::with_capacity(ops.len());
    for op in ops {
        match op {
            HashlineOp::Replace {
                start,
                end,
                replacement,
            } => {
                validated.push(validate_span(
                    &lines,
                    total,
                    *start,
                    *end,
                    Some(replacement.as_str()),
                )?);
            }
            HashlineOp::Delete { start, end } => {
                validated.push(validate_span(&lines, total, *start, *end, None)?);
            }
            HashlineOp::InsertAfter { anchor, text } => {
                verify_anchor(&lines, total, *anchor)?;
                let line = anchor.line.get();
                validated.push(ValidOp {
                    start_idx: line,
                    end_excl: line,
                    start_line: line,
                    end_line: line,
                    replacement: Some(text.as_str()),
                });
            }
        }
    }

    // Use crate::sort::by (docs/optimization.md: avoid slice::sort* monomorphization in tongs-core).
    sort::by(&mut validated, |a, b| {
        (a.start_idx, a.end_excl).cmp(&(b.start_idx, b.end_excl))
    });

    for pair in validated.windows(2) {
        if let [prev, next] = pair
            && (prev.end_excl > next.start_idx
                || (prev.start_idx == prev.end_excl
                    && next.start_idx == next.end_excl
                    && prev.start_idx == next.start_idx))
        {
            return Err(HashlineError::OverlappingEdits {
                first_end: prev.end_line,
                next_start: next.start_line,
            });
        }
    }

    let mut out_lines: Vec<&str> = Vec::with_capacity(lines.len());
    let mut cursor = 0_usize;
    for op in &validated {
        if let Some(unchanged) = lines.get(cursor..op.start_idx) {
            out_lines.extend_from_slice(unchanged);
        }
        if let Some(rep) = op.replacement
            && !rep.is_empty()
        {
            for rep_line in split_lines_preserving_empty(rep) {
                out_lines.push(rep_line);
            }
        }
        cursor = op.end_excl;
    }
    if let Some(tail) = lines.get(cursor..) {
        out_lines.extend_from_slice(tail);
    }

    if out_lines.is_empty() {
        return Ok(String::new());
    }
    let sep = if had_crlf { "\r\n" } else { "\n" };
    let mut result = out_lines.join(sep);
    if had_trailing_nl {
        result.push_str(sep);
    }
    Ok(result)
}

/// Validates a `Replace` or `Delete` inclusive line span (`start..=end`) and converts it to a 0-based [`ValidOp`].
fn validate_span<'a>(
    lines: &[&str],
    total: usize,
    start: Anchor,
    end: Anchor,
    replacement: Option<&'a str>,
) -> Result<ValidOp<'a>, HashlineError> {
    let start_line = start.line.get();
    let end_line = end.line.get();
    if end_line < start_line {
        return Err(HashlineError::ReversedRange {
            start: start_line,
            end: end_line,
        });
    }
    verify_anchor(lines, total, start)?;
    verify_anchor(lines, total, end)?;
    Ok(ValidOp {
        start_idx: start_line - 1,
        end_excl: end_line,
        start_line,
        end_line,
        replacement,
    })
}

/// Checks that `anchor` points to an existing line whose current content hash matches `anchor.hash`.
fn verify_anchor(lines: &[&str], total: usize, anchor: Anchor) -> Result<(), HashlineError> {
    let line_num = anchor.line.get();
    let Some(line) = lines.get(line_num - 1) else {
        return Err(HashlineError::LineOutOfRange {
            line: line_num,
            total,
        });
    };
    let actual = line_hash(line);
    if actual != anchor.hash {
        return Err(HashlineError::HashMismatch {
            line: line_num,
            expected: anchor.hash,
            actual,
        });
    }
    Ok(())
}

/// Splits `text` into lines stripped of `\r` without dropping interior blank lines, stripping one final trailing `\n`.
fn split_lines_preserving_empty(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let trimmed = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    trimmed
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(line: usize, text: &str) -> Anchor {
        Anchor::new(
            NonZeroUsize::new(line).expect("test line number >= 1"),
            line_hash(text),
        )
    }

    #[test]
    fn anchor_parse_and_annotate_roundtrip() {
        let src = "fn alpha() {}\nfn beta() {}\n";
        let tagged = annotate(src, 1);
        let tagged_lines: Vec<&str> = tagged.lines().collect();
        assert_eq!(tagged_lines.len(), 2, "two lines annotated: {tagged}");

        let (tag1, body1) = tagged_lines[0].split_once('|').expect("pipe separator");
        assert_eq!(body1, "fn alpha() {}", "line body preserved verbatim");
        let parsed = Anchor::parse(tag1).expect("valid anchor");
        assert_eq!(
            parsed,
            anchor(1, "fn alpha() {}"),
            "parsed anchor matches line number and content hash"
        );
        assert_eq!(parsed.to_string(), tag1, "Anchor Display matches tag");

        for bad in ["", "0:abcd", "1:abc", "1:zzzz", "1", "-1:abcd"] {
            assert!(
                matches!(Anchor::parse(bad), Err(HashlineError::BadAnchor { .. })),
                "invalid anchor `{bad}` must be rejected"
            );
        }
    }

    #[test]
    fn apply_replaces_inserts_deletes_and_preserves_line_endings() {
        let src = "line one\nline two\nline three\nline four\n";
        let a2 = anchor(2, "line two");
        let a3 = anchor(3, "line three");
        let a4 = anchor(4, "line four");

        let patched = apply(
            src,
            &[
                HashlineOp::InsertAfter {
                    anchor: a4,
                    text: "line five".to_owned(),
                },
                HashlineOp::Replace {
                    start: a2,
                    end: a3,
                    replacement: "line 2b\nline 3b".to_owned(),
                },
            ],
        )
        .expect("disjoint ops apply in sorted order");
        assert_eq!(
            patched, "line one\nline 2b\nline 3b\nline four\nline five\n",
            "out-of-order disjoint ops apply atomically with trailing newline preserved"
        );

        let crlf = "a\r\nb\r\nc\r\n";
        let del = apply(
            crlf,
            &[HashlineOp::Delete {
                start: anchor(2, "b"),
                end: anchor(2, "b"),
            }],
        )
        .expect("delete preserves CRLF");
        assert_eq!(del, "a\r\nc\r\n", "CRLF line endings preserved on delete");
    }

    #[test]
    fn apply_rejects_stale_hash_reversed_range_and_overlaps_atomically() {
        let src = "alpha\nbeta\ngamma\n";
        let good_1 = anchor(1, "alpha");
        let stale_2 = Anchor::new(
            NonZeroUsize::new(2).expect("2 >= 1"),
            line_hash("beta").wrapping_add(1),
        );
        let good_2 = anchor(2, "beta");
        let good_3 = anchor(3, "gamma");

        assert!(
            matches!(
                apply(
                    src,
                    &[HashlineOp::Delete {
                        start: good_1,
                        end: stale_2
                    }]
                ),
                Err(HashlineError::HashMismatch { line: 2, .. })
            ),
            "stale hash fails atomically with HashMismatch"
        );
        assert!(
            matches!(
                apply(
                    src,
                    &[HashlineOp::Delete {
                        start: good_3,
                        end: good_1
                    }]
                ),
                Err(HashlineError::ReversedRange { start: 3, end: 1 })
            ),
            "reversed range is rejected by name"
        );
        assert!(
            matches!(
                apply(
                    src,
                    &[
                        HashlineOp::Delete {
                            start: good_1,
                            end: good_2
                        },
                        HashlineOp::Delete {
                            start: good_2,
                            end: good_3
                        },
                    ]
                ),
                Err(HashlineError::OverlappingEdits {
                    first_end: 2,
                    next_start: 2
                })
            ),
            "overlapping edit spans are refused atomically"
        );
    }
}
