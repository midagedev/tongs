//! Compact `CommonMark` + GFM subset parser for terminal markdown rendering.
//!
//! Emits the exact event stream (`Start`, `End`, `Text`, `Code`, `SoftBreak`, `HardBreak`, `Rule`, `TaskListMarker`)
//! with byte offsets into the source slice so [`super::Renderer`] keeps exact streaming commit boundaries (`src_end`)
//! without pulling in `pulldown-cmark`'s HTML5 entity table and pointer-relocation tables.

use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Alignment {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HeadingLevel {
    H1,
    H2,
    H3,
    H4,
    H5,
    H6,
}

pub(super) enum CodeBlockKind<'a> {
    Indented,
    Fenced(&'a str),
}

pub(super) enum Tag<'a> {
    Paragraph,
    Heading(HeadingLevel),
    CodeBlock(CodeBlockKind<'a>),
    Table(Vec<Alignment>),
    TableHead,
    TableRow,
    TableCell,
    BlockQuote,
    List(Option<u64>),
    Item,
    Emphasis,
    Strong,
    Strikethrough,
    Link { dest_url: String },
    Image,
}

#[derive(Clone, Copy)]
pub(super) enum TagEnd {
    Paragraph,
    Heading,
    CodeBlock,
    Table,
    TableHead,
    TableRow,
    TableCell,
    BlockQuote,
    List,
    Item,
    Emphasis,
    Strong,
    Strikethrough,
    Link,
    Image,
}

pub(super) enum Event<'a> {
    Start(Tag<'a>),
    End(TagEnd),
    Text(Cow<'a, str>),
    Code(Cow<'a, str>),
    SoftBreak,
    HardBreak,
    Rule,
    TaskListMarker(bool),
}

/// One source line with its byte range in the original document.
#[derive(Clone, Copy)]
struct SrcLine<'a> {
    /// Line text without trailing `\r` or `\n`.
    text: &'a str,
    /// Raw line including its original trailing newline (if any), for exact code-block slices.
    raw: &'a str,
    /// Byte offset of `text` in the root document.
    start: usize,
    /// Byte offset immediately after `raw` in the root document.
    end: usize,
}

impl SrcLine<'_> {
    fn strip_prefix_bytes(self, n: usize) -> Self {
        let clamped = n.min(self.text.len());
        Self {
            text: self.text.get(clamped..).unwrap_or(""),
            raw: self.raw.get(clamped..).unwrap_or(""),
            start: self.start + clamped,
            end: self.end,
        }
    }
}

/// Parses `src` and invokes `emit(event, start, end)` with byte offsets in `src`.
pub(super) fn parse<'a>(src: &'a str, emit: &mut impl FnMut(Event<'a>, usize, usize)) {
    let mut lines = Vec::new();
    let mut offset = 0usize;
    for raw in src.split_inclusive('\n') {
        let text = raw.trim_end_matches('\n').trim_end_matches('\r');
        let end = offset + raw.len();
        lines.push(SrcLine {
            text,
            raw,
            start: offset,
            end,
        });
        offset = end;
    }
    parse_blocks(&lines, None, emit);
}

/// Count leading ASCII spaces (up to `max`).
fn leading_spaces(s: &str, max: usize) -> usize {
    s.bytes().take(max).take_while(|&b| b == b' ').count()
}

/// Leading spaces with tabs expanded (4-space tab stop) up to checking indentation.
fn indent_width(s: &str) -> usize {
    let mut col = 0usize;
    for b in s.bytes() {
        match b {
            b' ' => col += 1,
            b'\t' => col += 4 - (col % 4),
            _ => break,
        }
    }
    col
}

/// Strip up to `cols` columns of leading spaces/tabs, returning byte count consumed.
fn strip_indent_bytes(s: &str, cols: usize) -> usize {
    let mut col = 0usize;
    let mut bytes = 0usize;
    for b in s.bytes() {
        if col >= cols {
            break;
        }
        match b {
            b' ' => {
                col += 1;
                bytes += 1;
            }
            b'\t' => {
                col += 4 - (col % 4);
                bytes += 1;
            }
            _ => break,
        }
    }
    bytes
}

struct FenceOpen<'a> {
    indent: usize,
    mark: u8,
    run: usize,
    info: &'a str,
}

fn parse_fence_open(line: &str) -> Option<FenceOpen<'_>> {
    let indent = leading_spaces(line, 4);
    if indent >= 4 {
        return None;
    }
    let rest = line.get(indent..)?;
    let mark = *rest.as_bytes().first()?;
    if mark != b'`' && mark != b'~' {
        return None;
    }
    let run = rest.bytes().take_while(|&b| b == mark).count();
    if run < 3 {
        return None;
    }
    let after = rest.get(run..)?;
    if mark == b'`' && after.contains('`') {
        return None;
    }
    Some(FenceOpen {
        indent,
        mark,
        run,
        info: after.trim(),
    })
}

fn is_fence_close(line: &str, mark: u8, min_run: usize) -> bool {
    let indent = leading_spaces(line, 4);
    if indent >= 4 {
        return false;
    }
    let Some(rest) = line.get(indent..) else {
        return false;
    };
    let run = rest.bytes().take_while(|&b| b == mark).count();
    run >= min_run && rest.get(run..).is_some_and(|tail| tail.trim().is_empty())
}

fn parse_atx_heading(line: SrcLine<'_>) -> Option<(HeadingLevel, &str, usize)> {
    let indent = leading_spaces(line.text, 4);
    if indent >= 4 {
        return None;
    }
    let rest = line.text.get(indent..)?;
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    let level = match hashes {
        1 => HeadingLevel::H1,
        2 => HeadingLevel::H2,
        3 => HeadingLevel::H3,
        4 => HeadingLevel::H4,
        5 => HeadingLevel::H5,
        6 => HeadingLevel::H6,
        _ => return None,
    };
    let after = rest.get(hashes..)?;
    if !after.is_empty() && !matches!(after.as_bytes().first(), Some(b' ' | b'\t')) {
        return None;
    }
    let trimmed_start = after.trim_start_matches([' ', '\t']);
    let content_start = line.start + indent + hashes + (after.len() - trimmed_start.len());
    let mut content = trimmed_start.trim_end_matches([' ', '\t']);
    // Optional closing `#` sequence preceded by space/tab (or whole content is `#`s).
    let without_hashes = content.trim_end_matches('#');
    if without_hashes.is_empty() || without_hashes.ends_with(' ') || without_hashes.ends_with('\t')
    {
        content = without_hashes.trim_end_matches([' ', '\t']);
    }
    Some((level, content, content_start))
}

fn is_thematic_break(line: &str) -> bool {
    let indent = leading_spaces(line, 4);
    if indent >= 4 {
        return false;
    }
    let Some(rest) = line.get(indent..) else {
        return false;
    };
    let Some(&mark) = rest.as_bytes().first() else {
        return false;
    };
    if !matches!(mark, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for b in rest.bytes() {
        if b == mark {
            count += 1;
        } else if !matches!(b, b' ' | b'\t') {
            return false;
        }
    }
    count >= 3
}

fn parse_setext_underline(line: &str) -> Option<HeadingLevel> {
    let indent = leading_spaces(line, 4);
    if indent >= 4 {
        return None;
    }
    let trimmed = line.get(indent..)?.trim_end_matches([' ', '\t']);
    let &mark = trimmed.as_bytes().first()?;
    if !matches!(mark, b'=' | b'-') || !trimmed.bytes().all(|b| b == mark) {
        return None;
    }
    Some(if mark == b'=' {
        HeadingLevel::H1
    } else {
        HeadingLevel::H2
    })
}

fn strip_blockquote(line: SrcLine<'_>) -> Option<SrcLine<'_>> {
    let indent = leading_spaces(line.text, 4);
    if indent >= 4 {
        return None;
    }
    let rest = line.text.get(indent..)?;
    if !rest.starts_with('>') {
        return None;
    }
    let extra = usize::from(rest.as_bytes().get(1) == Some(&b' '));
    Some(line.strip_prefix_bytes(indent + 1 + extra))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Unordered(u8),
    Ordered(u8),
}

struct ListMarker {
    kind: ListKind,
    start_num: Option<u64>,
    content_indent: usize,
    content_bytes: usize,
}

fn parse_list_marker(line: &str) -> Option<ListMarker> {
    let indent = leading_spaces(line, 4);
    if indent >= 4 {
        return None;
    }
    let rest = line.get(indent..)?;
    let &first = rest.as_bytes().first()?;
    if matches!(first, b'-' | b'*' | b'+') {
        if is_thematic_break(line) {
            return None;
        }
        let after = rest.get(1..)?;
        if !after.is_empty() && !matches!(after.as_bytes().first(), Some(b' ' | b'\t')) {
            return None;
        }
        let spaces = leading_spaces(after, 4);
        let consumed = indent + 1 + if after.is_empty() { 0 } else { spaces.max(1) };
        return Some(ListMarker {
            kind: ListKind::Unordered(first),
            start_num: None,
            content_indent: indent + 1 + spaces.max(1),
            content_bytes: consumed.min(line.len()),
        });
    }
    if first.is_ascii_digit() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        let delim = *rest.as_bytes().get(digits)?;
        if delim != b'.' && delim != b')' {
            return None;
        }
        let after = rest.get(digits + 1..)?;
        if !after.is_empty() && !matches!(after.as_bytes().first(), Some(b' ' | b'\t')) {
            return None;
        }
        let start_num = rest.get(..digits)?.parse::<u64>().ok()?;
        let spaces = leading_spaces(after, 4);
        let consumed = indent + digits + 1 + if after.is_empty() { 0 } else { spaces.max(1) };
        return Some(ListMarker {
            kind: ListKind::Ordered(delim),
            start_num: Some(start_num),
            content_indent: indent + digits + 1 + spaces.max(1),
            content_bytes: consumed.min(line.len()),
        });
    }
    None
}

/// Splits a GFM table row into cell slices `(cell_text, cell_start_offset)`, handling `\|` escapes.
fn split_table_cells(line: SrcLine<'_>) -> Vec<(&str, usize)> {
    let trimmed = line.text.trim();
    let lead = line.text.len() - line.text.trim_start().len();
    let bytes = trimmed.as_bytes();
    let start_i = usize::from(bytes.first() == Some(&b'|'));
    let end_i = if bytes.len() > start_i
        && bytes.last() == Some(&b'|')
        && !ends_with_odd_backslashes(trimmed.get(..bytes.len() - 1).unwrap_or(""))
    {
        bytes.len() - 1
    } else {
        bytes.len()
    };
    let mut cells = Vec::new();
    let mut cell_start = start_i;
    let mut i = start_i;
    let mut in_code: Option<usize> = None;
    while i < end_i {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'`' {
            let run = bytes
                .get(i..end_i)
                .map_or(0, |s| s.iter().take_while(|&&c| c == b'`').count());
            match in_code {
                None => in_code = Some(run),
                Some(open) if open == run => in_code = None,
                Some(_) => {}
            }
            i += run;
            continue;
        }
        if in_code.is_none() && b == b'\\' && i + 1 < end_i {
            i += 2;
            continue;
        }
        if b == b'|' && in_code.is_none() {
            let raw_cell = trimmed.get(cell_start..i).unwrap_or("");
            let trimmed_cell = raw_cell.trim();
            let cell_lead = raw_cell.len() - raw_cell.trim_start().len();
            cells.push((trimmed_cell, line.start + lead + cell_start + cell_lead));
            cell_start = i + 1;
        }
        i += 1;
    }
    let raw_cell = trimmed.get(cell_start..end_i).unwrap_or("");
    let trimmed_cell = raw_cell.trim();
    let cell_lead = raw_cell.len() - raw_cell.trim_start().len();
    cells.push((trimmed_cell, line.start + lead + cell_start + cell_lead));
    cells
}

fn ends_with_odd_backslashes(s: &str) -> bool {
    s.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

fn parse_table_separator(line: SrcLine<'_>) -> Option<Vec<Alignment>> {
    if !line.text.contains('-') {
        return None;
    }
    let trimmed = line.text.trim();
    if !trimmed.contains('|') && !trimmed.starts_with('-') && !trimmed.starts_with(':') {
        return None;
    }
    let cells = split_table_cells(line);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for (cell, _) in cells {
        if cell.is_empty() {
            return None;
        }
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let after_left = cell.strip_prefix(':').unwrap_or(cell);
        let inner = after_left.strip_suffix(':').unwrap_or(after_left);
        if inner.is_empty() || !inner.bytes().all(|b| b == b'-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => Alignment::Center,
            (true, false) => Alignment::Left,
            (false, true) => Alignment::Right,
            (false, false) => Alignment::None,
        });
    }
    Some(aligns)
}

/// `CommonMark` §5.2: an empty list item cannot interrupt a paragraph, and an ordered list
/// may interrupt a paragraph only when its start number is `1`.
fn list_marker_interrupts_paragraph(line: &str) -> bool {
    let Some(marker) = parse_list_marker(line) else {
        return false;
    };
    let rest = line.get(marker.content_bytes..).unwrap_or("");
    if rest.trim().is_empty() {
        return false;
    }
    match marker.kind {
        ListKind::Unordered(_) => true,
        ListKind::Ordered(_) => marker.start_num == Some(1),
    }
}

fn starts_block_interrupting_paragraph(lines: &[SrcLine<'_>], idx: usize) -> bool {
    let Some(&line) = lines.get(idx) else {
        return false;
    };
    if line.text.trim().is_empty() {
        return true;
    }
    if parse_fence_open(line.text).is_some()
        || parse_atx_heading(line).is_some()
        || is_thematic_break(line.text)
        || strip_blockquote(line).is_some()
        || list_marker_interrupts_paragraph(line.text)
    {
        return true;
    }
    if line.text.contains('|')
        && let Some(&next) = lines.get(idx + 1)
        && let Some(aligns) = parse_table_separator(next)
        && split_table_cells(line).len() == aligns.len()
    {
        return true;
    }
    false
}

/// Optional GFM task list marker (`[ ] ` / `[x] ` / `[X] `) belonging to the first paragraph of a list item.
#[derive(Clone, Copy)]
struct PendingTask {
    done: bool,
    start: usize,
    end: usize,
}

fn parse_blocks<'a>(
    lines: &[SrcLine<'a>],
    mut pending_task: Option<PendingTask>,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) {
    let mut i = 0usize;
    while let Some(&line) = lines.get(i) {
        if line.text.trim().is_empty() {
            i += 1;
            continue;
        }
        if let Some(fence) = parse_fence_open(line.text) {
            i = parse_fenced_code(lines, i, &fence, emit);
            continue;
        }
        if let Some((level, content, content_start)) = parse_atx_heading(line) {
            emit(Event::Start(Tag::Heading(level)), line.start, line.end);
            parse_inlines(content, content_start, emit);
            emit(Event::End(TagEnd::Heading), line.start, line.end);
            i += 1;
            continue;
        }
        if is_thematic_break(line.text) {
            emit(Event::Rule, line.start, line.end);
            i += 1;
            continue;
        }
        if strip_blockquote(line).is_some() {
            i = parse_blockquote(lines, i, emit);
            continue;
        }
        if let Some(marker) = parse_list_marker(line.text) {
            i = parse_list(lines, i, &marker, emit);
            continue;
        }
        if line.text.contains('|')
            && let Some(&next) = lines.get(i + 1)
            && let Some(aligns) = parse_table_separator(next)
            && split_table_cells(line).len() == aligns.len()
        {
            i = parse_table(lines, i, aligns, emit);
            continue;
        }
        if indent_width(line.text) >= 4 {
            i = parse_indented_code(lines, i, emit);
            continue;
        }
        i = parse_paragraph(lines, i, pending_task.take(), emit);
    }
}

fn parse_fenced_code<'a>(
    lines: &[SrcLine<'a>],
    open_idx: usize,
    fence: &FenceOpen<'a>,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) -> usize {
    let open_line = lines.get(open_idx).copied();
    let block_start = open_line.map_or(0, |l| l.start);
    let mut block_end = open_line.map_or(0, |l| l.end);
    emit(
        Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(fence.info))),
        block_start,
        block_end,
    );
    let mut i = open_idx + 1;
    while let Some(&line) = lines.get(i) {
        block_end = line.end;
        if is_fence_close(line.text, fence.mark, fence.run) {
            i += 1;
            break;
        }
        let strip = leading_spaces(line.text, fence.indent);
        let stripped = line.strip_prefix_bytes(strip);
        emit(
            Event::Text(Cow::Borrowed(stripped.raw)),
            stripped.start,
            stripped.end,
        );
        i += 1;
    }
    emit(Event::End(TagEnd::CodeBlock), block_start, block_end);
    i
}

fn parse_indented_code<'a>(
    lines: &[SrcLine<'a>],
    start_idx: usize,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) -> usize {
    let mut end_idx = start_idx;
    let mut last_nonblank = start_idx;
    while let Some(&line) = lines.get(end_idx) {
        if line.text.trim().is_empty() {
            end_idx += 1;
        } else if indent_width(line.text) >= 4 {
            last_nonblank = end_idx;
            end_idx += 1;
        } else {
            break;
        }
    }
    let slice = lines.get(start_idx..=last_nonblank).unwrap_or(&[]);
    let block_start = slice.first().map_or(0, |l| l.start);
    let block_end = slice.last().map_or(0, |l| l.end);
    emit(
        Event::Start(Tag::CodeBlock(CodeBlockKind::Indented)),
        block_start,
        block_end,
    );
    for &line in slice {
        let strip = strip_indent_bytes(line.text, 4);
        let stripped = line.strip_prefix_bytes(strip);
        emit(
            Event::Text(Cow::Borrowed(stripped.raw)),
            stripped.start,
            stripped.end,
        );
    }
    emit(Event::End(TagEnd::CodeBlock), block_start, block_end);
    last_nonblank + 1
}

fn parse_blockquote<'a>(
    lines: &[SrcLine<'a>],
    start_idx: usize,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) -> usize {
    let mut inner = Vec::new();
    let mut i = start_idx;
    let mut block_end = lines.get(start_idx).map_or(0, |l| l.end);
    while let Some(&line) = lines.get(i) {
        if let Some(stripped) = strip_blockquote(line) {
            inner.push(stripped);
            block_end = line.end;
            i += 1;
        } else {
            break;
        }
    }
    let block_start = lines.get(start_idx).map_or(0, |l| l.start);
    emit(Event::Start(Tag::BlockQuote), block_start, block_end);
    parse_blocks(&inner, None, emit);
    emit(Event::End(TagEnd::BlockQuote), block_start, block_end);
    i
}

fn parse_list<'a>(
    lines: &[SrcLine<'a>],
    start_idx: usize,
    first: &ListMarker,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) -> usize {
    let list_start = lines.get(start_idx).map_or(0, |l| l.start);
    let mut list_end = lines.get(start_idx).map_or(0, |l| l.end);
    emit(
        Event::Start(Tag::List(first.start_num)),
        list_start,
        list_end,
    );
    let mut i = start_idx;
    while let Some(&line) = lines.get(i) {
        let Some(marker) = parse_list_marker(line.text) else {
            break;
        };
        if marker.kind != first.kind {
            break;
        }
        let item_start = line.start;
        let mut item_end = line.end;
        let mut first_inner = line.strip_prefix_bytes(marker.content_bytes);
        let task = parse_task_prefix(first_inner);
        if let Some((pending, rest)) = task {
            first_inner = rest;
            let _ = pending;
        }
        let pending_task = task.map(|(p, _)| p);
        let mut item_lines = vec![first_inner];
        i += 1;
        while let Some(&next) = lines.get(i) {
            if next.text.trim().is_empty() {
                // Keep blank line only if a subsequent non-blank line belongs to this item.
                let mut look = i + 1;
                while lines.get(look).is_some_and(|l| l.text.trim().is_empty()) {
                    look += 1;
                }
                if let Some(&after_blank) = lines.get(look)
                    && indent_width(after_blank.text) >= marker.content_indent
                {
                    item_lines.push(next);
                    item_end = next.end;
                    i += 1;
                    continue;
                }
                break;
            }
            if indent_width(next.text) >= marker.content_indent {
                let strip = strip_indent_bytes(next.text, marker.content_indent);
                item_lines.push(next.strip_prefix_bytes(strip));
                item_end = next.end;
                i += 1;
                continue;
            }
            if parse_list_marker(next.text).is_some_and(|m| m.kind == first.kind)
                || starts_block_interrupting_paragraph(lines, i)
            {
                break;
            }
            // Lazy paragraph continuation inside list item.
            item_lines.push(next);
            item_end = next.end;
            i += 1;
        }
        list_end = item_end;
        emit(Event::Start(Tag::Item), item_start, item_end);
        parse_blocks(&item_lines, pending_task, emit);
        emit(Event::End(TagEnd::Item), item_start, item_end);

        // Skip blank lines between items if the next non-blank line continues the same list.
        let mut look = i;
        while lines.get(look).is_some_and(|l| l.text.trim().is_empty()) {
            look += 1;
        }
        if look > i
            && let Some(&after_blank) = lines.get(look)
            && parse_list_marker(after_blank.text).is_some_and(|m| m.kind == first.kind)
        {
            i = look;
        }
    }
    emit(Event::End(TagEnd::List), list_start, list_end);
    i
}

fn parse_task_prefix(line: SrcLine<'_>) -> Option<(PendingTask, SrcLine<'_>)> {
    let bytes = line.text.as_bytes();
    if bytes.len() < 4 || bytes.first() != Some(&b'[') || bytes.get(2) != Some(&b']') {
        return None;
    }
    let done = match bytes.get(1) {
        Some(b' ') => false,
        Some(b'x' | b'X') => true,
        _ => return None,
    };
    if !matches!(bytes.get(3), Some(b' ' | b'\t')) {
        return None;
    }
    let pending = PendingTask {
        done,
        start: line.start,
        end: line.start + 3,
    };
    Some((pending, line.strip_prefix_bytes(4)))
}

fn parse_table<'a>(
    lines: &[SrcLine<'a>],
    start_idx: usize,
    aligns: Vec<Alignment>,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) -> usize {
    let Some(&header_line) = lines.get(start_idx) else {
        return start_idx;
    };
    let ncols = aligns.len();
    let table_start = header_line.start;
    let mut table_end = lines.get(start_idx + 1).map_or(header_line.end, |l| l.end);
    emit(Event::Start(Tag::Table(aligns)), table_start, table_end);
    emit(
        Event::Start(Tag::TableHead),
        header_line.start,
        header_line.end,
    );
    emit_table_cells(header_line, ncols, emit);
    emit(
        Event::End(TagEnd::TableHead),
        header_line.start,
        header_line.end,
    );

    let mut i = start_idx + 2;
    while let Some(&row) = lines.get(i) {
        if row.text.trim().is_empty()
            || !row.text.contains('|')
            || parse_fence_open(row.text).is_some()
            || parse_atx_heading(row).is_some()
            || is_thematic_break(row.text)
            || strip_blockquote(row).is_some()
            || parse_list_marker(row.text).is_some()
        {
            break;
        }
        table_end = row.end;
        emit(Event::Start(Tag::TableRow), row.start, row.end);
        emit_table_cells(row, ncols, emit);
        emit(Event::End(TagEnd::TableRow), row.start, row.end);
        i += 1;
    }
    emit(Event::End(TagEnd::Table), table_start, table_end);
    i
}

fn emit_table_cells<'a>(
    line: SrcLine<'a>,
    ncols: usize,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) {
    let cells = split_table_cells(line);
    for col in 0..ncols {
        let (cell, start) = cells.get(col).copied().unwrap_or(("", line.end));
        let end = start + cell.len();
        emit(Event::Start(Tag::TableCell), start, end);
        if !cell.is_empty() {
            // Unescape `\|` inside table cells before inline parsing.
            if cell.contains(r"\|") {
                let unescaped = cell.replace(r"\|", "|");
                emit_owned_inlines(&unescaped, start, emit);
            } else {
                parse_inlines(cell, start, emit);
            }
        }
        emit(Event::End(TagEnd::TableCell), start, end);
    }
}

fn parse_paragraph<'a>(
    lines: &[SrcLine<'a>],
    start_idx: usize,
    pending_task: Option<PendingTask>,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) -> usize {
    let mut end_idx = start_idx + 1;
    let mut setext = None;
    while let Some(&next) = lines.get(end_idx) {
        if pending_task.is_none()
            && let Some(level) = parse_setext_underline(next.text)
        {
            setext = Some((level, next.end));
            end_idx += 1;
            break;
        }
        if starts_block_interrupting_paragraph(lines, end_idx) {
            break;
        }
        end_idx += 1;
    }
    let content_end = if setext.is_some() {
        end_idx - 1
    } else {
        end_idx
    };
    let para_lines = lines.get(start_idx..content_end).unwrap_or(&[]);
    let block_start = para_lines.first().map_or(0, |l| l.start);
    let block_end = setext.map_or_else(|| para_lines.last().map_or(0, |l| l.end), |(_, e)| e);
    if let Some((level, _)) = setext {
        emit(Event::Start(Tag::Heading(level)), block_start, block_end);
        emit_inline_lines(para_lines, emit);
        emit(Event::End(TagEnd::Heading), block_start, block_end);
    } else {
        emit(Event::Start(Tag::Paragraph), block_start, block_end);
        if let Some(task) = pending_task {
            emit(Event::TaskListMarker(task.done), task.start, task.end);
        }
        emit_inline_lines(para_lines, emit);
        emit(Event::End(TagEnd::Paragraph), block_start, block_end);
    }
    end_idx
}

fn emit_inline_lines<'a>(lines: &[SrcLine<'a>], emit: &mut impl FnMut(Event<'a>, usize, usize)) {
    for (idx, &line) in lines.iter().enumerate() {
        let is_last = idx + 1 == lines.len();
        let trimmed_lead = line.text.trim_start_matches([' ', '\t']);
        let lead = line.text.len() - trimmed_lead.len();
        let line_start = line.start + lead;
        if is_last {
            parse_inlines(trimmed_lead.trim_end_matches([' ', '\t']), line_start, emit);
        } else if trimmed_lead.ends_with("  ") {
            let text = trimmed_lead.trim_end_matches(' ');
            parse_inlines(text, line_start, emit);
            emit(Event::HardBreak, line_start + text.len(), line.end);
        } else if ends_with_odd_backslashes(trimmed_lead)
            && let Some(before_slash) = trimmed_lead.strip_suffix('\\')
        {
            parse_inlines(before_slash, line_start, emit);
            emit(Event::HardBreak, line_start + before_slash.len(), line.end);
        } else {
            let text = trimmed_lead.trim_end_matches([' ', '\t']);
            parse_inlines(text, line_start, emit);
            emit(Event::SoftBreak, line_start + text.len(), line.end);
        }
    }
}

/// Runs inline parsing on a temporary owned string (used only for table cells containing `\|`), converting borrowed
/// slices into owned `Cow::Owned`.
fn emit_owned_inlines<'a>(text: &str, base: usize, emit: &mut impl FnMut(Event<'a>, usize, usize)) {
    parse_inlines(text, base, &mut |ev, s, e| {
        let owned = match ev {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                Event::Text(Cow::Owned(info.to_owned()))
            }
            Event::Start(Tag::Paragraph) => Event::Start(Tag::Paragraph),
            Event::Start(Tag::Heading(l)) => Event::Start(Tag::Heading(l)),
            Event::Start(Tag::CodeBlock(CodeBlockKind::Indented)) => {
                Event::Start(Tag::CodeBlock(CodeBlockKind::Indented))
            }
            Event::Start(Tag::Table(a)) => Event::Start(Tag::Table(a)),
            Event::Start(Tag::TableHead) => Event::Start(Tag::TableHead),
            Event::Start(Tag::TableRow) => Event::Start(Tag::TableRow),
            Event::Start(Tag::TableCell) => Event::Start(Tag::TableCell),
            Event::Start(Tag::BlockQuote) => Event::Start(Tag::BlockQuote),
            Event::Start(Tag::List(n)) => Event::Start(Tag::List(n)),
            Event::Start(Tag::Item) => Event::Start(Tag::Item),
            Event::Start(Tag::Emphasis) => Event::Start(Tag::Emphasis),
            Event::Start(Tag::Strong) => Event::Start(Tag::Strong),
            Event::Start(Tag::Strikethrough) => Event::Start(Tag::Strikethrough),
            Event::Start(Tag::Link { dest_url }) => Event::Start(Tag::Link { dest_url }),
            Event::Start(Tag::Image) => Event::Start(Tag::Image),
            Event::End(t) => Event::End(t),
            Event::Text(t) => Event::Text(Cow::Owned(t.into_owned())),
            Event::Code(t) => Event::Code(Cow::Owned(t.into_owned())),
            Event::SoftBreak => Event::SoftBreak,
            Event::HardBreak => Event::HardBreak,
            Event::Rule => Event::Rule,
            Event::TaskListMarker(b) => Event::TaskListMarker(b),
        };
        emit(owned, s, e);
    });
}

fn flush_plain<'a>(
    text: &'a str,
    base: usize,
    plain_start: &mut usize,
    end: usize,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) {
    if *plain_start < end
        && let Some(slice) = text.get(*plain_start..end)
    {
        emit(
            Event::Text(Cow::Borrowed(slice)),
            base + *plain_start,
            base + end,
        );
    }
    *plain_start = end;
}

/// Inline emphasis/strikethrough wrapper resolved by the `CommonMark` §6.2 delimiter stack.
#[derive(Clone, Copy)]
enum WrapKind {
    Emphasis,
    Strong,
    Strike,
}

impl WrapKind {
    const fn start_tag(self) -> Tag<'static> {
        match self {
            Self::Emphasis => Tag::Emphasis,
            Self::Strong => Tag::Strong,
            Self::Strike => Tag::Strikethrough,
        }
    }

    const fn end_tag(self) -> TagEnd {
        match self {
            Self::Emphasis => TagEnd::Emphasis,
            Self::Strong => TagEnd::Strong,
            Self::Strike => TagEnd::Strikethrough,
        }
    }
}

#[derive(Clone, Copy)]
struct WrapSpan {
    kind: WrapKind,
    start: usize,
    end: usize,
}

/// A contiguous run of `*`, `_`, or `~` candidates stored in a doubly-linked `Vec` for O(N) `CommonMark` §6.2 matching.
struct DelimRun {
    mark: u8,
    orig: usize,
    rem_start: usize,
    rem_end: usize,
    can_open: bool,
    can_close: bool,
    active: bool,
    prev: Option<usize>,
    next: Option<usize>,
    /// Matched opening tags (pushed innermost-first; emitted in reverse so outermost opens first).
    open_wraps: Vec<WrapSpan>,
    /// Matched closing tags (pushed innermost-first; emitted in forward order).
    close_wraps: Vec<WrapSpan>,
}

impl DelimRun {
    const fn rem_len(&self) -> usize {
        self.rem_end.saturating_sub(self.rem_start)
    }
}

/// Token stream produced before `CommonMark` §6.2 emphasis resolution.
enum InlineToken<'a> {
    Text {
        slice: &'a str,
        start: usize,
        end: usize,
    },
    Entity {
        text: Cow<'static, str>,
        start: usize,
        end: usize,
    },
    Code {
        code: Cow<'a, str>,
        start: usize,
        end: usize,
    },
    Image {
        alt: &'a str,
        alt_offset: usize,
        start: usize,
        end: usize,
    },
    Link {
        label: &'a str,
        label_offset: usize,
        dest_url: String,
        start: usize,
        end: usize,
    },
    Autolink {
        url: &'a str,
        start: usize,
        end: usize,
    },
    /// Index into the side `Vec<DelimRun>` returned by [`tokenize_inlines`].
    Delim(usize),
}

const fn is_md_punctuation(ch: char) -> bool {
    ch.is_ascii_punctuation()
        || matches!(
            ch,
            '\u{00A1}'..='\u{00BF}'
                | '\u{2010}'..='\u{206F}'
                | '\u{3000}'..='\u{303F}'
                | '\u{FF01}'..='\u{FF0F}'
                | '\u{FF1A}'..='\u{FF20}'
                | '\u{FF3B}'..='\u{FF40}'
                | '\u{FF5B}'..='\u{FF65}'
        )
}

fn delim_flanking(text: &str, start: usize, end: usize, mark: u8) -> (bool, bool) {
    let run = end.saturating_sub(start);
    if mark == b'~' && (run == 0 || run > 2) {
        return (false, false);
    }
    let before = text.get(..start).and_then(|s| s.chars().next_back());
    let after = text.get(end..).and_then(|s| s.chars().next());
    let before_ws = before.is_none_or(char::is_whitespace);
    let after_ws = after.is_none_or(char::is_whitespace);
    let before_punct = before.is_some_and(is_md_punctuation);
    let after_punct = after.is_some_and(is_md_punctuation);
    let left_flanking = !after_ws && (!after_punct || before_ws || before_punct);
    let right_flanking = !before_ws && (!before_punct || after_ws || after_punct);
    match mark {
        b'_' => (
            left_flanking && (!right_flanking || before_punct),
            right_flanking && (!left_flanking || after_punct),
        ),
        _ => (left_flanking, right_flanking),
    }
}

fn push_plain_token<'a>(
    text: &'a str,
    plain_start: &mut usize,
    end: usize,
    tokens: &mut Vec<InlineToken<'a>>,
) {
    if *plain_start < end
        && let Some(slice) = text.get(*plain_start..end)
    {
        tokens.push(InlineToken::Text {
            slice,
            start: *plain_start,
            end,
        });
    }
    *plain_start = end;
}

fn try_non_delim_token(text: &str, i: usize) -> Option<(InlineToken<'_>, usize)> {
    let bytes = text.as_bytes();
    match bytes.get(i).copied().unwrap_or(0) {
        b'\\' if bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) => {
            let slice = text.get(i + 1..i + 2)?;
            Some((
                InlineToken::Text {
                    slice,
                    start: i,
                    end: i + 2,
                },
                i + 2,
            ))
        }
        b'`' => {
            let (code, next_i) = parse_code_span(text, i)?;
            Some((
                InlineToken::Code {
                    code,
                    start: i,
                    end: next_i,
                },
                next_i,
            ))
        }
        b'!' if bytes.get(i + 1) == Some(&b'[') => {
            let ((alt, _), alt_offset, next_i) = parse_bracket_link(text, i + 1)?;
            Some((
                InlineToken::Image {
                    alt,
                    alt_offset,
                    start: i,
                    end: next_i,
                },
                next_i,
            ))
        }
        b'[' => {
            let ((label, dest_url), label_offset, next_i) = parse_bracket_link(text, i)?;
            Some((
                InlineToken::Link {
                    label,
                    label_offset,
                    dest_url,
                    start: i,
                    end: next_i,
                },
                next_i,
            ))
        }
        b'<' => {
            let (url, next_i) = parse_autolink(text, i)?;
            Some((
                InlineToken::Autolink {
                    url,
                    start: i,
                    end: next_i,
                },
                next_i,
            ))
        }
        b'&' => {
            let (decoded, next_i) = parse_entity(text, i)?;
            Some((
                InlineToken::Entity {
                    text: decoded,
                    start: i,
                    end: next_i,
                },
                next_i,
            ))
        }
        _ => None,
    }
}

fn tokenize_inlines(text: &str) -> (Vec<InlineToken<'_>>, Vec<DelimRun>) {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut delims: Vec<DelimRun> = Vec::new();
    let mut i = 0usize;
    let mut plain_start = 0usize;
    while i < bytes.len() {
        if let Some((tok, next_i)) = try_non_delim_token(text, i) {
            push_plain_token(text, &mut plain_start, i, &mut tokens);
            tokens.push(tok);
            i = next_i;
            plain_start = i;
            continue;
        }
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'`' {
            while bytes.get(i) == Some(&b'`') {
                i += 1;
            }
        } else if matches!(b, b'*' | b'_' | b'~') {
            let run = bytes
                .get(i..)
                .map_or(0, |s| s.iter().take_while(|&&c| c == b).count());
            let (can_open, can_close) = delim_flanking(text, i, i + run, b);
            if can_open || can_close {
                push_plain_token(text, &mut plain_start, i, &mut tokens);
                let idx = delims.len();
                let prev = idx.checked_sub(1);
                if let Some(p) = prev
                    && let Some(prev_node) = delims.get_mut(p)
                {
                    prev_node.next = Some(idx);
                }
                delims.push(DelimRun {
                    mark: b,
                    orig: run,
                    rem_start: i,
                    rem_end: i + run,
                    can_open,
                    can_close,
                    active: true,
                    prev,
                    next: None,
                    open_wraps: Vec::new(),
                    close_wraps: Vec::new(),
                });
                tokens.push(InlineToken::Delim(idx));
                i += run;
                plain_start = i;
            } else {
                i += run;
            }
        } else {
            i += 1;
        }
    }
    push_plain_token(text, &mut plain_start, bytes.len(), &mut tokens);
    (tokens, delims)
}

const fn delim_bucket(mark: u8) -> usize {
    match mark {
        b'*' => 0,
        b'_' => 1,
        _ => 2,
    }
}

/// Removes delimiter node `idx` from the active doubly-linked chain so subsequent scans skip it in O(1).
fn unlink_delim(delims: &mut [DelimRun], idx: usize) {
    let Some(node) = delims.get(idx) else {
        return;
    };
    let (prev, next) = (node.prev, node.next);
    if let Some(p) = prev
        && let Some(prev_node) = delims.get_mut(p)
    {
        prev_node.next = next;
    }
    if let Some(n) = next
        && let Some(next_node) = delims.get_mut(n)
    {
        next_node.prev = prev;
    }
    if let Some(node) = delims.get_mut(idx) {
        node.prev = None;
        node.next = None;
        node.active = false;
    }
}

/// Resolves `*`, `_`, and `~`/`~~` delimiter runs in O(N) time according to `CommonMark` §6.2 and GFM §6.5 so nested
/// emphasis (`*a **b** c*`, `**a *b* c**`, `***a** b*`, `***a* b**`) and strikethrough match `pulldown-cmark`.
fn resolve_delims(delims: &mut [DelimRun]) {
    // Lowest active delimiter index already known to have no matching opener for `(mark_bucket, closer_orig % 3, closer_can_open)`.
    let mut openers_bottom: [[[Option<usize>; 2]; 3]; 3] = [[[None; 2]; 3]; 3];
    for closer_idx in 0..delims.len() {
        loop {
            let Some(closer) = delims.get(closer_idx) else {
                break;
            };
            if !closer.active || !closer.can_close || closer.rem_len() == 0 {
                break;
            }
            let mark = closer.mark;
            let closer_orig = closer.orig;
            let closer_can_open = closer.can_open;
            let closer_rem = closer.rem_len();
            let closer_prev = closer.prev;
            let mb = delim_bucket(mark);
            let mod3 = closer_orig % 3;
            let co = usize::from(closer_can_open);
            let floor = openers_bottom
                .get(mb)
                .and_then(|r| r.get(mod3))
                .and_then(|c| c.get(co))
                .copied()
                .flatten();

            let mut found = None;
            let mut cur = closer_prev;
            while let Some(j) = cur {
                if let Some(stop) = floor
                    && j <= stop
                {
                    break;
                }
                let Some(opener) = delims.get(j) else {
                    break;
                };
                if opener.active && opener.can_open && opener.mark == mark && opener.rem_len() > 0 {
                    let valid = if mark == b'~' {
                        opener.orig == closer_orig
                    } else {
                        !((opener.can_close || closer_can_open)
                            && (opener.orig + closer_orig) % 3 == 0
                            && (opener.orig % 3 != 0 || closer_orig % 3 != 0))
                    };
                    if valid {
                        found = Some((j, opener.rem_len()));
                        break;
                    }
                }
                cur = opener.prev;
            }

            let Some((opener_idx, opener_rem)) = found else {
                if let Some(slot) = openers_bottom
                    .get_mut(mb)
                    .and_then(|r| r.get_mut(mod3))
                    .and_then(|c| c.get_mut(co))
                {
                    *slot = closer_prev;
                }
                if !closer_can_open {
                    unlink_delim(delims, closer_idx);
                }
                break;
            };

            let (use_delims, kind) = if mark == b'~' {
                (closer_orig, WrapKind::Strike)
            } else if opener_rem >= 2 && closer_rem >= 2 {
                (2usize, WrapKind::Strong)
            } else {
                (1usize, WrapKind::Emphasis)
            };

            let (Some(span_start), Some(span_end)) = (
                delims
                    .get(opener_idx)
                    .map(|o| o.rem_end.saturating_sub(use_delims)),
                delims
                    .get(closer_idx)
                    .map(|c| c.rem_start.saturating_add(use_delims)),
            ) else {
                break;
            };
            let span = WrapSpan {
                kind,
                start: span_start,
                end: span_end,
            };
            let mut mid = delims.get(opener_idx).and_then(|o| o.next);
            while let Some(m) = mid {
                if m >= closer_idx {
                    break;
                }
                let next = delims.get(m).and_then(|d| d.next);
                unlink_delim(delims, m);
                mid = next;
            }
            let mut unlink_opener = false;
            if let Some(opener) = delims.get_mut(opener_idx) {
                opener.rem_end = span_start;
                opener.open_wraps.push(span);
                unlink_opener = opener.rem_len() == 0;
            }
            let mut unlink_closer = false;
            if let Some(closer) = delims.get_mut(closer_idx) {
                closer.rem_start = span_end;
                closer.close_wraps.push(span);
                unlink_closer = closer.rem_len() == 0;
            }
            if unlink_opener {
                unlink_delim(delims, opener_idx);
            }
            if unlink_closer {
                unlink_delim(delims, closer_idx);
                break;
            }
        }
    }
}

fn emit_inline_token<'a>(
    token: InlineToken<'a>,
    text: &'a str,
    base: usize,
    delims: &[DelimRun],
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) {
    match token {
        InlineToken::Text { slice, start, end } => {
            emit(Event::Text(Cow::Borrowed(slice)), base + start, base + end);
        }
        InlineToken::Entity {
            text: decoded,
            start,
            end,
        } => {
            emit(Event::Text(decoded), base + start, base + end);
        }
        InlineToken::Code { code, start, end } => {
            emit(Event::Code(code), base + start, base + end);
        }
        InlineToken::Image {
            alt,
            alt_offset,
            start,
            end,
        } => {
            emit(Event::Start(Tag::Image), base + start, base + end);
            parse_inlines(alt, base + alt_offset, emit);
            emit(Event::End(TagEnd::Image), base + start, base + end);
        }
        InlineToken::Link {
            label,
            label_offset,
            dest_url,
            start,
            end,
        } => {
            emit(
                Event::Start(Tag::Link { dest_url }),
                base + start,
                base + end,
            );
            parse_inlines(label, base + label_offset, emit);
            emit(Event::End(TagEnd::Link), base + start, base + end);
        }
        InlineToken::Autolink { url, start, end } => {
            emit(
                Event::Start(Tag::Link {
                    dest_url: url.to_owned(),
                }),
                base + start,
                base + end,
            );
            emit(
                Event::Text(Cow::Borrowed(url)),
                base + start + 1,
                base + end - 1,
            );
            emit(Event::End(TagEnd::Link), base + start, base + end);
        }
        InlineToken::Delim(idx) => {
            let Some(delim) = delims.get(idx) else {
                return;
            };
            for span in &delim.close_wraps {
                emit(
                    Event::End(span.kind.end_tag()),
                    base + span.start,
                    base + span.end,
                );
            }
            if delim.rem_start < delim.rem_end
                && let Some(slice) = text.get(delim.rem_start..delim.rem_end)
            {
                emit(
                    Event::Text(Cow::Borrowed(slice)),
                    base + delim.rem_start,
                    base + delim.rem_end,
                );
            }
            for span in delim.open_wraps.iter().rev() {
                emit(
                    Event::Start(span.kind.start_tag()),
                    base + span.start,
                    base + span.end,
                );
            }
        }
    }
}

fn parse_inlines<'a>(text: &'a str, base: usize, emit: &mut impl FnMut(Event<'a>, usize, usize)) {
    let bytes = text.as_bytes();
    // Fast path: zero allocations when no emphasis/strikethrough candidate characters appear on the line.
    if !bytes.iter().any(|&b| matches!(b, b'*' | b'_' | b'~')) {
        let mut i = 0usize;
        let mut plain_start = 0usize;
        while i < bytes.len() {
            if let Some((tok, next_i)) = try_non_delim_token(text, i) {
                flush_plain(text, base, &mut plain_start, i, emit);
                emit_inline_token(tok, text, base, &[], emit);
                i = next_i;
                plain_start = i;
                continue;
            }
            if bytes.get(i) == Some(&b'`') {
                while bytes.get(i) == Some(&b'`') {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        flush_plain(text, base, &mut plain_start, bytes.len(), emit);
        return;
    }

    let (tokens, mut delims) = tokenize_inlines(text);
    resolve_delims(&mut delims);
    for token in tokens {
        emit_inline_token(token, text, base, &delims, emit);
    }
}

fn parse_code_span(text: &str, open: usize) -> Option<(Cow<'_, str>, usize)> {
    let bytes = text.as_bytes();
    let run = bytes
        .get(open..)
        .map_or(0, |s| s.iter().take_while(|&&c| c == b'`').count());
    if run == 0 {
        return None;
    }
    let start = open + run;
    let mut j = start;
    while j < bytes.len() {
        if bytes.get(j) == Some(&b'`') {
            let close_run = bytes
                .get(j..)
                .map_or(0, |s| s.iter().take_while(|&&c| c == b'`').count());
            if close_run == run {
                let mut inner = text.get(start..j)?;
                if inner.len() >= 2
                    && inner.starts_with(' ')
                    && inner.ends_with(' ')
                    && !inner.bytes().all(|b| b == b' ')
                {
                    inner = inner.get(1..inner.len() - 1).unwrap_or(inner);
                }
                return Some((Cow::Borrowed(inner), j + run));
            }
            j += close_run;
        } else {
            j += 1;
        }
    }
    None
}

fn parse_bracket_link(text: &str, open_bracket: usize) -> Option<((&str, String), usize, usize)> {
    let bytes = text.as_bytes();
    let label_start = open_bracket + 1;
    let mut j = label_start;
    let mut depth = 1usize;
    while j < bytes.len() && depth > 0 {
        match bytes.get(j).copied().unwrap_or(0) {
            b'\\' if j + 1 < bytes.len() => j += 2,
            b'`' => {
                if let Some((_, after)) = parse_code_span(text, j) {
                    j = after;
                } else {
                    j += 1;
                }
            }
            b'[' => {
                depth += 1;
                j += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    if depth != 0 || bytes.get(j + 1) != Some(&b'(') {
        return None;
    }
    let label = text.get(label_start..j)?;
    let url_start = j + 2;
    let mut k = url_start;
    let mut paren_depth = 1usize;
    while k < bytes.len() && paren_depth > 0 {
        match bytes.get(k).copied().unwrap_or(0) {
            b'\\' if k + 1 < bytes.len() => k += 2,
            b'(' => {
                paren_depth += 1;
                k += 1;
            }
            b')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    break;
                }
                k += 1;
            }
            _ => k += 1,
        }
    }
    if paren_depth != 0 {
        return None;
    }
    let raw_dest = text.get(url_start..k)?.trim();
    let dest = if let Some(rest) = raw_dest.strip_prefix('<') {
        rest.split_once('>').map_or(raw_dest, |(u, _)| u)
    } else {
        raw_dest.split_whitespace().next().unwrap_or("")
    };
    Some(((label, unescape_url(dest)), label_start, k + 1))
}

fn unescape_url(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.next()
        {
            if next.is_ascii_punctuation() {
                out.push(next);
            } else {
                out.push('\\');
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_autolink(text: &str, open: usize) -> Option<(&str, usize)> {
    let rest = text.get(open + 1..)?;
    let close = rest.find('>')?;
    let inner = rest.get(..close)?;
    if inner.contains(char::is_whitespace) || inner.contains('<') {
        return None;
    }
    let lower = inner.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        Some((inner, open + 1 + close + 1))
    } else {
        None
    }
}

/// Packs an ASCII entity name (at most 8 bytes) into a zero-padded key for binary search with zero pointers or PIE relocations.
const fn entity_key(bytes: &[u8]) -> [u8; 8] {
    let (b0, r) = match bytes.split_first() {
        Some((&b, r)) => (b, r),
        None => (0, bytes),
    };
    let (b1, r) = match r.split_first() {
        Some((&b, r)) => (b, r),
        None => (0, r),
    };
    let (b2, r) = match r.split_first() {
        Some((&b, r)) => (b, r),
        None => (0, r),
    };
    let (b3, r) = match r.split_first() {
        Some((&b, r)) => (b, r),
        None => (0, r),
    };
    let (b4, r) = match r.split_first() {
        Some((&b, r)) => (b, r),
        None => (0, r),
    };
    let (b5, r) = match r.split_first() {
        Some((&b, r)) => (b, r),
        None => (0, r),
    };
    let (b6, r) = match r.split_first() {
        Some((&b, r)) => (b, r),
        None => (0, r),
    };
    let b7 = match r.split_first() {
        Some((&b, _)) => b,
        None => 0,
    };
    [b0, b1, b2, b3, b4, b5, b6, b7]
}

/// Sorted table of W3C HTML 4.01 named entities (excluding the 5 XML entities fast-pathed as borrowed strings) plus
/// common HTML5 symbols (`check`, `cross`, `star`, `starf`), using HTML5 code points for `lang`/`rang` (`U+27E8`/`U+27E9`):
/// 2,520 bytes in `.rodata` with zero pointers and zero `.rela.dyn` PIE relocations.
const NAMED_ENTITIES: [([u8; 8], u16); 252] = [
    (entity_key(b"AElig"), 0x00C6),
    (entity_key(b"Aacute"), 0x00C1),
    (entity_key(b"Acirc"), 0x00C2),
    (entity_key(b"Agrave"), 0x00C0),
    (entity_key(b"Alpha"), 0x0391),
    (entity_key(b"Aring"), 0x00C5),
    (entity_key(b"Atilde"), 0x00C3),
    (entity_key(b"Auml"), 0x00C4),
    (entity_key(b"Beta"), 0x0392),
    (entity_key(b"Ccedil"), 0x00C7),
    (entity_key(b"Chi"), 0x03A7),
    (entity_key(b"Dagger"), 0x2021),
    (entity_key(b"Delta"), 0x0394),
    (entity_key(b"ETH"), 0x00D0),
    (entity_key(b"Eacute"), 0x00C9),
    (entity_key(b"Ecirc"), 0x00CA),
    (entity_key(b"Egrave"), 0x00C8),
    (entity_key(b"Epsilon"), 0x0395),
    (entity_key(b"Eta"), 0x0397),
    (entity_key(b"Euml"), 0x00CB),
    (entity_key(b"Gamma"), 0x0393),
    (entity_key(b"Iacute"), 0x00CD),
    (entity_key(b"Icirc"), 0x00CE),
    (entity_key(b"Igrave"), 0x00CC),
    (entity_key(b"Iota"), 0x0399),
    (entity_key(b"Iuml"), 0x00CF),
    (entity_key(b"Kappa"), 0x039A),
    (entity_key(b"Lambda"), 0x039B),
    (entity_key(b"Mu"), 0x039C),
    (entity_key(b"Ntilde"), 0x00D1),
    (entity_key(b"Nu"), 0x039D),
    (entity_key(b"OElig"), 0x0152),
    (entity_key(b"Oacute"), 0x00D3),
    (entity_key(b"Ocirc"), 0x00D4),
    (entity_key(b"Ograve"), 0x00D2),
    (entity_key(b"Omega"), 0x03A9),
    (entity_key(b"Omicron"), 0x039F),
    (entity_key(b"Oslash"), 0x00D8),
    (entity_key(b"Otilde"), 0x00D5),
    (entity_key(b"Ouml"), 0x00D6),
    (entity_key(b"Phi"), 0x03A6),
    (entity_key(b"Pi"), 0x03A0),
    (entity_key(b"Prime"), 0x2033),
    (entity_key(b"Psi"), 0x03A8),
    (entity_key(b"Rho"), 0x03A1),
    (entity_key(b"Scaron"), 0x0160),
    (entity_key(b"Sigma"), 0x03A3),
    (entity_key(b"THORN"), 0x00DE),
    (entity_key(b"Tau"), 0x03A4),
    (entity_key(b"Theta"), 0x0398),
    (entity_key(b"Uacute"), 0x00DA),
    (entity_key(b"Ucirc"), 0x00DB),
    (entity_key(b"Ugrave"), 0x00D9),
    (entity_key(b"Upsilon"), 0x03A5),
    (entity_key(b"Uuml"), 0x00DC),
    (entity_key(b"Xi"), 0x039E),
    (entity_key(b"Yacute"), 0x00DD),
    (entity_key(b"Yuml"), 0x0178),
    (entity_key(b"Zeta"), 0x0396),
    (entity_key(b"aacute"), 0x00E1),
    (entity_key(b"acirc"), 0x00E2),
    (entity_key(b"acute"), 0x00B4),
    (entity_key(b"aelig"), 0x00E6),
    (entity_key(b"agrave"), 0x00E0),
    (entity_key(b"alefsym"), 0x2135),
    (entity_key(b"alpha"), 0x03B1),
    (entity_key(b"and"), 0x2227),
    (entity_key(b"ang"), 0x2220),
    (entity_key(b"aring"), 0x00E5),
    (entity_key(b"asymp"), 0x2248),
    (entity_key(b"atilde"), 0x00E3),
    (entity_key(b"auml"), 0x00E4),
    (entity_key(b"bdquo"), 0x201E),
    (entity_key(b"beta"), 0x03B2),
    (entity_key(b"brvbar"), 0x00A6),
    (entity_key(b"bull"), 0x2022),
    (entity_key(b"cap"), 0x2229),
    (entity_key(b"ccedil"), 0x00E7),
    (entity_key(b"cedil"), 0x00B8),
    (entity_key(b"cent"), 0x00A2),
    (entity_key(b"check"), 0x2713),
    (entity_key(b"chi"), 0x03C7),
    (entity_key(b"circ"), 0x02C6),
    (entity_key(b"clubs"), 0x2663),
    (entity_key(b"cong"), 0x2245),
    (entity_key(b"copy"), 0x00A9),
    (entity_key(b"crarr"), 0x21B5),
    (entity_key(b"cross"), 0x2717),
    (entity_key(b"cup"), 0x222A),
    (entity_key(b"curren"), 0x00A4),
    (entity_key(b"dArr"), 0x21D3),
    (entity_key(b"dagger"), 0x2020),
    (entity_key(b"darr"), 0x2193),
    (entity_key(b"deg"), 0x00B0),
    (entity_key(b"delta"), 0x03B4),
    (entity_key(b"diams"), 0x2666),
    (entity_key(b"divide"), 0x00F7),
    (entity_key(b"eacute"), 0x00E9),
    (entity_key(b"ecirc"), 0x00EA),
    (entity_key(b"egrave"), 0x00E8),
    (entity_key(b"empty"), 0x2205),
    (entity_key(b"emsp"), 0x2003),
    (entity_key(b"ensp"), 0x2002),
    (entity_key(b"epsilon"), 0x03B5),
    (entity_key(b"equiv"), 0x2261),
    (entity_key(b"eta"), 0x03B7),
    (entity_key(b"eth"), 0x00F0),
    (entity_key(b"euml"), 0x00EB),
    (entity_key(b"euro"), 0x20AC),
    (entity_key(b"exist"), 0x2203),
    (entity_key(b"fnof"), 0x0192),
    (entity_key(b"forall"), 0x2200),
    (entity_key(b"frac12"), 0x00BD),
    (entity_key(b"frac14"), 0x00BC),
    (entity_key(b"frac34"), 0x00BE),
    (entity_key(b"frasl"), 0x2044),
    (entity_key(b"gamma"), 0x03B3),
    (entity_key(b"ge"), 0x2265),
    (entity_key(b"hArr"), 0x21D4),
    (entity_key(b"harr"), 0x2194),
    (entity_key(b"hearts"), 0x2665),
    (entity_key(b"hellip"), 0x2026),
    (entity_key(b"iacute"), 0x00ED),
    (entity_key(b"icirc"), 0x00EE),
    (entity_key(b"iexcl"), 0x00A1),
    (entity_key(b"igrave"), 0x00EC),
    (entity_key(b"image"), 0x2111),
    (entity_key(b"infin"), 0x221E),
    (entity_key(b"int"), 0x222B),
    (entity_key(b"iota"), 0x03B9),
    (entity_key(b"iquest"), 0x00BF),
    (entity_key(b"isin"), 0x2208),
    (entity_key(b"iuml"), 0x00EF),
    (entity_key(b"kappa"), 0x03BA),
    (entity_key(b"lArr"), 0x21D0),
    (entity_key(b"lambda"), 0x03BB),
    (entity_key(b"lang"), 0x27E8),
    (entity_key(b"laquo"), 0x00AB),
    (entity_key(b"larr"), 0x2190),
    (entity_key(b"lceil"), 0x2308),
    (entity_key(b"ldquo"), 0x201C),
    (entity_key(b"le"), 0x2264),
    (entity_key(b"lfloor"), 0x230A),
    (entity_key(b"lowast"), 0x2217),
    (entity_key(b"loz"), 0x25CA),
    (entity_key(b"lrm"), 0x200E),
    (entity_key(b"lsaquo"), 0x2039),
    (entity_key(b"lsquo"), 0x2018),
    (entity_key(b"macr"), 0x00AF),
    (entity_key(b"mdash"), 0x2014),
    (entity_key(b"micro"), 0x00B5),
    (entity_key(b"middot"), 0x00B7),
    (entity_key(b"minus"), 0x2212),
    (entity_key(b"mu"), 0x03BC),
    (entity_key(b"nabla"), 0x2207),
    (entity_key(b"nbsp"), 0x00A0),
    (entity_key(b"ndash"), 0x2013),
    (entity_key(b"ne"), 0x2260),
    (entity_key(b"ni"), 0x220B),
    (entity_key(b"not"), 0x00AC),
    (entity_key(b"notin"), 0x2209),
    (entity_key(b"nsub"), 0x2284),
    (entity_key(b"ntilde"), 0x00F1),
    (entity_key(b"nu"), 0x03BD),
    (entity_key(b"oacute"), 0x00F3),
    (entity_key(b"ocirc"), 0x00F4),
    (entity_key(b"oelig"), 0x0153),
    (entity_key(b"ograve"), 0x00F2),
    (entity_key(b"oline"), 0x203E),
    (entity_key(b"omega"), 0x03C9),
    (entity_key(b"omicron"), 0x03BF),
    (entity_key(b"oplus"), 0x2295),
    (entity_key(b"or"), 0x2228),
    (entity_key(b"ordf"), 0x00AA),
    (entity_key(b"ordm"), 0x00BA),
    (entity_key(b"oslash"), 0x00F8),
    (entity_key(b"otilde"), 0x00F5),
    (entity_key(b"otimes"), 0x2297),
    (entity_key(b"ouml"), 0x00F6),
    (entity_key(b"para"), 0x00B6),
    (entity_key(b"part"), 0x2202),
    (entity_key(b"permil"), 0x2030),
    (entity_key(b"perp"), 0x22A5),
    (entity_key(b"phi"), 0x03C6),
    (entity_key(b"pi"), 0x03C0),
    (entity_key(b"piv"), 0x03D6),
    (entity_key(b"plusmn"), 0x00B1),
    (entity_key(b"pound"), 0x00A3),
    (entity_key(b"prime"), 0x2032),
    (entity_key(b"prod"), 0x220F),
    (entity_key(b"prop"), 0x221D),
    (entity_key(b"psi"), 0x03C8),
    (entity_key(b"rArr"), 0x21D2),
    (entity_key(b"radic"), 0x221A),
    (entity_key(b"rang"), 0x27E9),
    (entity_key(b"raquo"), 0x00BB),
    (entity_key(b"rarr"), 0x2192),
    (entity_key(b"rceil"), 0x2309),
    (entity_key(b"rdquo"), 0x201D),
    (entity_key(b"real"), 0x211C),
    (entity_key(b"reg"), 0x00AE),
    (entity_key(b"rfloor"), 0x230B),
    (entity_key(b"rho"), 0x03C1),
    (entity_key(b"rlm"), 0x200F),
    (entity_key(b"rsaquo"), 0x203A),
    (entity_key(b"rsquo"), 0x2019),
    (entity_key(b"sbquo"), 0x201A),
    (entity_key(b"scaron"), 0x0161),
    (entity_key(b"sdot"), 0x22C5),
    (entity_key(b"sect"), 0x00A7),
    (entity_key(b"shy"), 0x00AD),
    (entity_key(b"sigma"), 0x03C3),
    (entity_key(b"sigmaf"), 0x03C2),
    (entity_key(b"sim"), 0x223C),
    (entity_key(b"spades"), 0x2660),
    (entity_key(b"star"), 0x2606),
    (entity_key(b"starf"), 0x2605),
    (entity_key(b"sub"), 0x2282),
    (entity_key(b"sube"), 0x2286),
    (entity_key(b"sum"), 0x2211),
    (entity_key(b"sup"), 0x2283),
    (entity_key(b"sup1"), 0x00B9),
    (entity_key(b"sup2"), 0x00B2),
    (entity_key(b"sup3"), 0x00B3),
    (entity_key(b"supe"), 0x2287),
    (entity_key(b"szlig"), 0x00DF),
    (entity_key(b"tau"), 0x03C4),
    (entity_key(b"there4"), 0x2234),
    (entity_key(b"theta"), 0x03B8),
    (entity_key(b"thetasym"), 0x03D1),
    (entity_key(b"thinsp"), 0x2009),
    (entity_key(b"thorn"), 0x00FE),
    (entity_key(b"tilde"), 0x02DC),
    (entity_key(b"times"), 0x00D7),
    (entity_key(b"trade"), 0x2122),
    (entity_key(b"uArr"), 0x21D1),
    (entity_key(b"uacute"), 0x00FA),
    (entity_key(b"uarr"), 0x2191),
    (entity_key(b"ucirc"), 0x00FB),
    (entity_key(b"ugrave"), 0x00F9),
    (entity_key(b"uml"), 0x00A8),
    (entity_key(b"upsih"), 0x03D2),
    (entity_key(b"upsilon"), 0x03C5),
    (entity_key(b"uuml"), 0x00FC),
    (entity_key(b"weierp"), 0x2118),
    (entity_key(b"xi"), 0x03BE),
    (entity_key(b"yacute"), 0x00FD),
    (entity_key(b"yen"), 0x00A5),
    (entity_key(b"yuml"), 0x00FF),
    (entity_key(b"zeta"), 0x03B6),
    (entity_key(b"zwj"), 0x200D),
    (entity_key(b"zwnj"), 0x200C),
];

fn parse_entity(text: &str, open: usize) -> Option<(Cow<'static, str>, usize)> {
    let rest = text.get(open + 1..)?;
    let semi = rest.as_bytes().iter().take(16).position(|&b| b == b';')?;
    let body = rest.get(..semi)?;
    let next_i = open + 1 + semi + 1;
    if let Some(num) = body.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            if hex.is_empty() || hex.len() > 6 {
                return None;
            }
            u32::from_str_radix(hex, 16).ok()?
        } else {
            if num.is_empty() || num.len() > 7 {
                return None;
            }
            num.parse::<u32>().ok()?
        };
        let ch = if code == 0 {
            '\u{FFFD}'
        } else {
            char::from_u32(code).unwrap_or('\u{FFFD}')
        };
        return Some((Cow::Owned(ch.to_string()), next_i));
    }
    match body {
        "amp" => return Some((Cow::Borrowed("&"), next_i)),
        "lt" => return Some((Cow::Borrowed("<"), next_i)),
        "gt" => return Some((Cow::Borrowed(">"), next_i)),
        "quot" => return Some((Cow::Borrowed("\""), next_i)),
        "apos" => return Some((Cow::Borrowed("'"), next_i)),
        _ => {}
    }
    if body.is_empty() || body.len() > 8 || !body.is_ascii() {
        return None;
    }
    let key = entity_key(body.as_bytes());
    let idx = NAMED_ENTITIES
        .binary_search_by_key(&key, |&(k, _)| k)
        .ok()?;
    let &(_, cp) = NAMED_ENTITIES.get(idx)?;
    let ch = char::from_u32(u32::from(cp))?;
    Some((Cow::Owned(ch.to_string()), next_i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_events(src: &str) -> Vec<Event<'_>> {
        let mut out = Vec::new();
        parse(src, &mut |ev, _, _| out.push(ev));
        out
    }

    #[test]
    fn table_supports_left_right_center_alignment_and_backslash_in_code_cells() {
        let md = "| A | B | C |\n|:---|---:|:---:|\n| `foo\\` | bar | baz |\n";
        let events = collect_events(md);
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                Event::Start(Tag::Table(aligns))
                    if aligns == &[Alignment::Left, Alignment::Right, Alignment::Center]
            )),
            "left, right, and center alignments must all parse as a GFM table"
        );
        let codes: Vec<_> = events
            .iter()
            .filter_map(|ev| {
                if let Event::Code(c) = ev {
                    Some(c.as_ref())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            codes,
            vec!["foo\\"],
            "backslash inside table code span must not escape closing backtick"
        );
    }

    #[test]
    fn escaped_trailing_backslash_is_literal_plus_soft_break_not_hard_break() {
        let hard = collect_events("foo\\\nbar");
        assert!(
            hard.iter().any(|ev| matches!(ev, Event::HardBreak)),
            "single trailing backslash is a HardBreak"
        );

        let soft = collect_events("foo\\\\\nbar");
        assert!(
            !soft.iter().any(|ev| matches!(ev, Event::HardBreak)),
            "double trailing backslash must not become a HardBreak"
        );
        assert!(
            soft.iter().any(|ev| matches!(ev, Event::SoftBreak)),
            "double trailing backslash keeps a SoftBreak"
        );
    }

    #[test]
    fn named_entities_table_is_strictly_sorted_for_binary_search() {
        for pair in NAMED_ENTITIES.windows(2) {
            assert!(
                pair[0].0 < pair[1].0,
                "NAMED_ENTITIES must be strictly sorted: {:?} >= {:?}",
                pair[0].0,
                pair[1].0
            );
        }
        for &(key, cp) in &NAMED_ENTITIES {
            assert!(
                char::from_u32(u32::from(cp)).is_some(),
                "entity {key:?} codepoint {cp:#x} must be a valid Unicode scalar",
            );
        }
    }

    #[test]
    fn empty_unordered_plus_does_not_interrupt_paragraph() {
        let events = collect_events("intro\n+");
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, Event::Start(Tag::List(_)))),
            "empty unordered list item must not interrupt paragraph (CommonMark §5.2)"
        );
    }

    #[test]
    fn single_tilde_strikethrough_and_html5_angle_entities_match_spec() {
        let strike = collect_events("~one~ and ~~two~~ and ~a~~");
        assert_eq!(
            strike
                .iter()
                .filter(|ev| matches!(ev, Event::Start(Tag::Strikethrough)))
                .count(),
            2,
            "both single-tilde and double-tilde matched runs produce Strikethrough while mismatched ~a~~ stays literal"
        );
        let angles = collect_events("&lang;x&rang;");
        let text: String = angles
            .iter()
            .filter_map(|ev| {
                if let Event::Text(s) = ev {
                    Some(s.as_ref())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            text, "\u{27E8}x\u{27E9}",
            "&lang; and &rang; decode to HTML5 mathematical angle brackets U+27E8 / U+27E9"
        );
    }

    #[test]
    fn deeply_nested_delimiters_resolve_in_linear_time() {
        let mut src = String::new();
        for _ in 0..2_000 {
            src.push_str("*a ");
        }
        for _ in 0..2_000 {
            src.push_str("a* ");
        }
        let events = collect_events(&src);
        let starts = events
            .iter()
            .filter(|ev| matches!(ev, Event::Start(Tag::Emphasis)))
            .count();
        assert_eq!(
            starts, 2_000,
            "all 2,000 nested emphasis pairs must match cleanly via the O(N) linked delimiter stack"
        );
    }
}
