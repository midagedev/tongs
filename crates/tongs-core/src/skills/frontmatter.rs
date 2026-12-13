//! Hand-written YAML front-matter reader for Agent Skills `SKILL.md` files: reads only `name` and
//! `description` between `---` fences and ignores every other key, with no YAML crate.

use std::fmt;

/// Parsed front matter and Markdown body of a `SKILL.md` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Parsed {
    /// The `name` field, trimmed.
    pub(crate) name: String,
    /// The `description` field, normalized into a single paragraph.
    pub(crate) description: String,
    /// The Markdown body after the closing `---` fence.
    pub(crate) body: String,
}

/// Why a `SKILL.md` file's front matter could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FrontMatterError {
    /// The file does not begin with a `---` fence line.
    MissingOpeningFence,
    /// The opening `---` fence has no closing `---` (or `...`) fence.
    MissingClosingFence,
    /// A quoted value on `key` has no closing quote.
    UnclosedQuote { key: &'static str },
    /// The `name` key is missing or empty.
    MissingName,
    /// The `description` key is missing or empty.
    MissingDescription,
}

impl fmt::Display for FrontMatterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingOpeningFence => f.write_str("missing opening `---` front matter fence"),
            Self::MissingClosingFence => f.write_str("missing closing `---` front matter fence"),
            Self::UnclosedQuote { key } => write!(f, "unclosed quote in `{key}`"),
            Self::MissingName => f.write_str("missing `name` in front matter"),
            Self::MissingDescription => f.write_str("missing `description` in front matter"),
        }
    }
}

/// Parses `SKILL.md` text into `name`, `description` and the Markdown body after the closing fence.
///
/// Handles plain single-line and multi-line scalars, double-quoted (`"..."`) and single-quoted
/// (`'...'`) strings, and folded (`>`, `>-`, `>+`) or literal (`|`, `|-`, `|+`) block scalars.
/// Unknown front-matter keys (including nested mappings and lists) are skipped.
///
/// # Errors
///
/// [`FrontMatterError`] when fences are missing, a quote is unclosed, or `name` or `description`
/// is absent or blank.
pub(crate) fn parse(input: &str) -> Result<Parsed, FrontMatterError> {
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut lines = split_lines(text);
    let Some((first_line, _)) = lines.first() else {
        return Err(FrontMatterError::MissingOpeningFence);
    };
    if first_line.trim_end() != "---" {
        return Err(FrontMatterError::MissingOpeningFence);
    }
    let Some(close_idx) = lines
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(idx, (line, _))| {
            let trimmed = line.trim_end();
            (trimmed == "---" || trimmed == "...").then_some(idx)
        })
    else {
        return Err(FrontMatterError::MissingClosingFence);
    };

    let body_start = lines.get(close_idx).map_or(text.len(), |(_, end)| *end);
    let body = text
        .get(body_start..)
        .unwrap_or("")
        .trim_start_matches(['\r', '\n'])
        .to_owned();

    let header: Vec<&str> = lines.drain(1..close_idx).map(|(line, _)| line).collect();

    let mut name: Option<String> = None;
    let mut description: Option<String> = None;

    let mut idx = 0;
    while let Some(&line) = header.get(idx) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            idx += 1;
            continue;
        }
        // Only top-level keys (column 0) are read; indented continuation lines belong to the
        // preceding key and are consumed by its value reader or skipped for unknown keys.
        if line.starts_with([' ', '\t']) {
            idx += 1;
            continue;
        }
        let Some((raw_key, raw_rest)) = line.split_once(':') else {
            idx += 1;
            continue;
        };
        let key = raw_key.trim();
        // A YAML key separator is `:` followed by whitespace or end-of-line.
        if !raw_rest.is_empty() && !raw_rest.starts_with([' ', '\t']) {
            idx += 1;
            continue;
        }
        let target = match key {
            "name" => Some("name"),
            "description" => Some("description"),
            _ => None,
        };
        idx += 1;
        let cont_start = idx;
        while let Some(&next) = header.get(idx) {
            if next.trim().is_empty() || next.starts_with([' ', '\t']) {
                idx += 1;
            } else {
                break;
            }
        }
        let Some(field) = target else {
            continue;
        };
        let continuation = header.get(cont_start..idx).unwrap_or(&[]);
        let value = parse_value(field, raw_rest, continuation)?;
        match field {
            "name" => name = Some(value.trim().to_owned()),
            "description" => description = Some(normalize_paragraph(&value)),
            _ => {}
        }
    }

    let name = name
        .filter(|value| !value.is_empty())
        .ok_or(FrontMatterError::MissingName)?;
    let description = description
        .filter(|value| !value.is_empty())
        .ok_or(FrontMatterError::MissingDescription)?;

    Ok(Parsed {
        name,
        description,
        body,
    })
}

/// Splits `text` into `(line_without_eol, byte_offset_after_eol)` pairs.
fn split_lines(text: &str) -> Vec<(&str, usize)> {
    let mut out = Vec::new();
    let mut offset = 0;
    for chunk in text.split_inclusive('\n') {
        let next = offset + chunk.len();
        let line = chunk.trim_end_matches(['\r', '\n']);
        out.push((line, next));
        offset = next;
    }
    out
}

/// Collapses runs of whitespace and line breaks into single spaces for a one-paragraph description.
pub(crate) fn normalize_paragraph(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut need_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !out.is_empty() {
                need_space = true;
            }
        } else {
            if need_space {
                out.push(' ');
                need_space = false;
            }
            out.push(ch);
        }
    }
    out
}

/// Reads the scalar value of `key` from the rest of its `key:` line and any indented/blank
/// continuation lines.
fn parse_value(
    key: &'static str,
    raw_rest: &str,
    continuation: &[&str],
) -> Result<String, FrontMatterError> {
    let rest = raw_rest.trim_start_matches([' ', '\t']);
    if let Some(style) = parse_block_header(rest) {
        return Ok(parse_block_scalar(style, continuation));
    }
    if rest.starts_with('"') {
        return parse_double_quoted(key, rest, continuation);
    }
    if rest.starts_with('\'') {
        return parse_single_quoted(key, rest, continuation);
    }
    Ok(parse_plain(rest, continuation))
}

/// Block scalar style: folded (`>`) or literal (`|`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockStyle {
    Folded,
    Literal,
}

/// Recognizes YAML block scalar indicators (`>`, `>-`, `>+`, `|`, `|-`, `|+`, with optional
/// indentation digit and trailing `# comment`).
fn parse_block_header(rest: &str) -> Option<BlockStyle> {
    let mut chars = rest.chars();
    let style = match chars.next()? {
        '>' => BlockStyle::Folded,
        '|' => BlockStyle::Literal,
        _ => return None,
    };
    let tail = chars.as_str();
    // Optional chomping (`-`/`+`) and indent digit (`1`..=`9`) before optional space + `# comment`.
    let mut seen_chomp = false;
    let mut seen_indent = false;
    let mut after = tail;
    while let Some(ch) = after.chars().next() {
        if matches!(ch, '-' | '+') && !seen_chomp {
            seen_chomp = true;
            after = &after[ch.len_utf8()..];
        } else if ('1'..='9').contains(&ch) && !seen_indent {
            seen_indent = true;
            after = &after[ch.len_utf8()..];
        } else {
            break;
        }
    }
    let after = after.trim_start_matches([' ', '\t']);
    if after.is_empty() || after.starts_with('#') {
        Some(style)
    } else {
        None
    }
}

/// Reads a YAML folded (`>`) or literal (`|`) block scalar from its indented continuation lines.
fn parse_block_scalar(style: BlockStyle, continuation: &[&str]) -> String {
    let base_indent = continuation
        .iter()
        .find_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(line.len() - line.trim_start_matches([' ', '\t']).len())
            }
        })
        .unwrap_or(0);

    // Drop trailing blank lines.
    let mut end = continuation.len();
    while end > 0
        && continuation
            .get(end - 1)
            .is_some_and(|line| line.trim().is_empty())
    {
        end -= 1;
    }
    let slice = continuation.get(..end).unwrap_or(&[]);

    let mut out = String::new();
    let mut prev_blank = false;
    for (idx, line) in slice.iter().enumerate() {
        let stripped = if line.trim().is_empty() {
            ""
        } else {
            let cut = line
                .char_indices()
                .take_while(|(byte, ch)| *byte < base_indent && matches!(ch, ' ' | '\t'))
                .last()
                .map_or(0, |(byte, ch)| byte + ch.len_utf8());
            line.get(cut..).unwrap_or("")
        };
        if idx == 0 {
            out.push_str(stripped);
            prev_blank = stripped.is_empty();
            continue;
        }
        match style {
            BlockStyle::Literal => {
                out.push('\n');
                out.push_str(stripped);
            }
            BlockStyle::Folded => {
                if stripped.is_empty() {
                    out.push('\n');
                    prev_blank = true;
                } else {
                    if !prev_blank && !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(stripped);
                    prev_blank = false;
                }
            }
        }
    }
    out
}

/// Reads a YAML double-quoted scalar, supporting escapes (`\"`, `\\`, `\n`, `\r`, `\t`, `\/`) and
/// multi-line folding.
fn parse_double_quoted(
    key: &'static str,
    first: &str,
    continuation: &[&str],
) -> Result<String, FrontMatterError> {
    let mut joined = String::from(first);
    for line in continuation {
        joined.push('\n');
        joined.push_str(line.trim_start_matches([' ', '\t']));
    }
    let mut chars = joined.chars();
    // Skip opening `"`.
    let _ = chars.next();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                let tail = chars.as_str().trim_start_matches([' ', '\t']);
                if tail.is_empty() || tail.starts_with('#') || tail.starts_with('\n') {
                    return Ok(out);
                }
                return Err(FrontMatterError::UnclosedQuote { key });
            }
            '\\' => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\n') => {}
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => return Err(FrontMatterError::UnclosedQuote { key }),
            },
            '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    Err(FrontMatterError::UnclosedQuote { key })
}

/// Reads a YAML single-quoted scalar (`''` unescapes to `'`), supporting multi-line folding.
fn parse_single_quoted(
    key: &'static str,
    first: &str,
    continuation: &[&str],
) -> Result<String, FrontMatterError> {
    let mut joined = String::from(first);
    for line in continuation {
        joined.push('\n');
        joined.push_str(line.trim_start_matches([' ', '\t']));
    }
    let mut chars = joined.chars().peekable();
    // Skip opening `'`.
    let _ = chars.next();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                if chars.peek() == Some(&'\'') {
                    let _ = chars.next();
                    out.push('\'');
                } else {
                    let rest: String = chars.collect();
                    let tail = rest.trim_start_matches([' ', '\t']);
                    if tail.is_empty() || tail.starts_with('#') || tail.starts_with('\n') {
                        return Ok(out);
                    }
                    return Err(FrontMatterError::UnclosedQuote { key });
                }
            }
            '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    Err(FrontMatterError::UnclosedQuote { key })
}

/// Strips a YAML inline comment (` # ...`) preceded by whitespace on a plain scalar line.
fn strip_plain_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    for (idx, &byte) in bytes.iter().enumerate() {
        if byte == b'#'
            && (idx == 0
                || bytes
                    .get(idx - 1)
                    .is_some_and(|b| matches!(b, b' ' | b'\t')))
        {
            return line.get(..idx).unwrap_or(line).trim_end();
        }
    }
    line.trim_end()
}

/// Reads a YAML plain scalar, joining any indented continuation lines with spaces.
fn parse_plain(first: &str, continuation: &[&str]) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let head = strip_plain_comment(first).trim();
    if !head.is_empty() {
        parts.push(head);
    }
    for line in continuation {
        let piece = strip_plain_comment(line.trim_start_matches([' ', '\t'])).trim();
        if !piece.is_empty() {
            parts.push(piece);
        }
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_front_matter_and_ignores_unknown_keys() {
        let doc = "\
---
name: rust-audit
description: Audit Rust code for panics and unsafe blocks. # trailing comment
license: MIT
metadata:
  author: team
  tags:
    - rust
    - quality
---

# Instructions

Check every crate.
";
        let parsed = parse(doc).expect("plain front matter parses");
        assert_eq!(parsed.name, "rust-audit", "name read cleanly");
        assert_eq!(
            parsed.description, "Audit Rust code for panics and unsafe blocks.",
            "inline comment stripped from plain description"
        );
        assert_eq!(
            parsed.body, "# Instructions\n\nCheck every crate.\n",
            "body starts cleanly after closing fence"
        );
    }

    #[test]
    fn parses_double_and_single_quoted_descriptions() {
        let double = "\
---
name: quoted-dbl
description: \"Handle colons: quotes \\\"inside\\\" and hashes #1 cleanly.\"
---
Body one.
";
        let parsed = parse(double).expect("double-quoted description parses");
        assert_eq!(
            parsed.description, "Handle colons: quotes \"inside\" and hashes #1 cleanly.",
            "double-quoted escapes and colon/hash preserved"
        );

        let single = "\
---
name: quoted-sgl
description: 'Don''t break on: colons or #hashes.'
---
Body two.
";
        let parsed = parse(single).expect("single-quoted description parses");
        assert_eq!(
            parsed.description, "Don't break on: colons or #hashes.",
            "single-quoted doubled apostrophe unescaped"
        );
    }

    #[test]
    fn parses_folded_literal_and_multiline_plain_descriptions() {
        let folded = "\
---
name: folded-skill
description: >-
  First sentence about what this skill does.
  Second sentence about when to use it.
---
Steps.
";
        let parsed = parse(folded).expect("folded block description parses");
        assert_eq!(
            parsed.description,
            "First sentence about what this skill does. Second sentence about when to use it.",
            "folded scalar joins lines with spaces"
        );

        let literal = "\
---
name: literal-skill
description: |
  Line one.
  Line two.
---
Steps.
";
        let parsed = parse(literal).expect("literal block description parses");
        assert_eq!(
            parsed.description, "Line one. Line two.",
            "literal block normalized to single paragraph"
        );

        let multiline_plain = "\
---
name: plain-multi
description:
  Use this when building
  release archives.
---
Body.
";
        let parsed = parse(multiline_plain).expect("multiline plain description parses");
        assert_eq!(
            parsed.description, "Use this when building release archives.",
            "multiline plain scalar joins indented lines"
        );
    }

    #[test]
    fn rejects_malformed_front_matter_by_name() {
        assert_eq!(
            parse("# No fence\nBody"),
            Err(FrontMatterError::MissingOpeningFence),
            "missing opening fence refused"
        );
        assert_eq!(
            parse("---\nname: a\ndescription: b\n"),
            Err(FrontMatterError::MissingClosingFence),
            "missing closing fence refused"
        );
        assert_eq!(
            parse("---\nname: a\ndescription: \"unclosed\n---\nBody"),
            Err(FrontMatterError::UnclosedQuote { key: "description" }),
            "unclosed quote refused"
        );
        assert_eq!(
            parse("---\ndescription: only desc\n---\nBody"),
            Err(FrontMatterError::MissingName),
            "missing name refused"
        );
        assert_eq!(
            parse("---\nname: only-name\n---\nBody"),
            Err(FrontMatterError::MissingDescription),
            "missing description refused"
        );
    }
}
