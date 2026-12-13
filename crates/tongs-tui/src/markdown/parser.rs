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
        || parse_list_marker(line.text).is_some()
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
            if starts_block_interrupting_paragraph(lines, i) {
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

fn try_inline_construct<'a>(
    text: &'a str,
    base: usize,
    i: usize,
    plain_start: &mut usize,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) -> Option<usize> {
    let bytes = text.as_bytes();
    let b = bytes.get(i).copied().unwrap_or(0);
    match b {
        b'\\' => {
            let &next = bytes.get(i + 1)?;
            if !next.is_ascii_punctuation() {
                return None;
            }
            flush_plain(text, base, plain_start, i, emit);
            if let Some(ch) = text.get(i + 1..i + 2) {
                emit(Event::Text(Cow::Borrowed(ch)), base + i, base + i + 2);
            }
            Some(i + 2)
        }
        b'`' => {
            let (code, next_i) = parse_code_span(text, i)?;
            flush_plain(text, base, plain_start, i, emit);
            emit(Event::Code(code), base + i, base + next_i);
            Some(next_i)
        }
        b'!' if bytes.get(i + 1) == Some(&b'[') => {
            let ((alt, _), alt_offset, next_i) = parse_bracket_link(text, i + 1)?;
            flush_plain(text, base, plain_start, i, emit);
            emit(Event::Start(Tag::Image), base + i, base + next_i);
            parse_inlines(alt, base + alt_offset, emit);
            emit(Event::End(TagEnd::Image), base + i, base + next_i);
            Some(next_i)
        }
        b'[' => {
            let ((label, dest_url), label_offset, next_i) = parse_bracket_link(text, i)?;
            flush_plain(text, base, plain_start, i, emit);
            emit(
                Event::Start(Tag::Link { dest_url }),
                base + i,
                base + next_i,
            );
            parse_inlines(label, base + label_offset, emit);
            emit(Event::End(TagEnd::Link), base + i, base + next_i);
            Some(next_i)
        }
        b'<' => {
            let (url, next_i) = parse_autolink(text, i)?;
            flush_plain(text, base, plain_start, i, emit);
            let dest_url = url.to_owned();
            emit(
                Event::Start(Tag::Link { dest_url }),
                base + i,
                base + next_i,
            );
            emit(
                Event::Text(Cow::Borrowed(url)),
                base + i + 1,
                base + next_i - 1,
            );
            emit(Event::End(TagEnd::Link), base + i, base + next_i);
            Some(next_i)
        }
        b'~' if bytes.get(i + 1) == Some(&b'~') => {
            let (inner, next_i) = find_delimited(text, i, b"~~", false)?;
            flush_plain(text, base, plain_start, i, emit);
            emit(Event::Start(Tag::Strikethrough), base + i, base + next_i);
            parse_inlines(inner, base + i + 2, emit);
            emit(Event::End(TagEnd::Strikethrough), base + i, base + next_i);
            Some(next_i)
        }
        b'*' | b'_' => try_emphasis(text, base, i, b, plain_start, emit),
        b'&' => {
            let (decoded, next_i) = parse_entity(text, i)?;
            flush_plain(text, base, plain_start, i, emit);
            emit(Event::Text(decoded), base + i, base + next_i);
            Some(next_i)
        }
        _ => None,
    }
}

fn parse_inlines<'a>(text: &'a str, base: usize, emit: &mut impl FnMut(Event<'a>, usize, usize)) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut plain_start = 0usize;
    while i < bytes.len() {
        if let Some(next_i) = try_inline_construct(text, base, i, &mut plain_start, emit) {
            i = next_i;
            plain_start = i;
            continue;
        }
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'`' {
            // Unmatched backtick run: skip whole run as plain text.
            while bytes.get(i) == Some(&b'`') {
                i += 1;
            }
        } else if b == b'~' && bytes.get(i + 1) == Some(&b'~') {
            i += 2;
        } else {
            i += 1;
        }
    }
    flush_plain(text, base, &mut plain_start, bytes.len(), emit);
}

fn try_emphasis<'a>(
    text: &'a str,
    base: usize,
    i: usize,
    mark: u8,
    plain_start: &mut usize,
    emit: &mut impl FnMut(Event<'a>, usize, usize),
) -> Option<usize> {
    let bytes = text.as_bytes();
    let intraword_guarded = mark == b'_';
    if intraword_guarded && i > 0 && bytes.get(i - 1).is_some_and(u8::is_ascii_alphanumeric) {
        return None;
    }
    let run = bytes
        .get(i..)
        .map_or(0, |s| s.iter().take_while(|&&c| c == mark).count());
    if run >= 3 {
        let delim = if mark == b'*' { b"***" } else { b"___" };
        if let Some((inner, next_i)) = find_delimited(text, i, delim, intraword_guarded) {
            flush_plain(text, base, plain_start, i, emit);
            emit(Event::Start(Tag::Emphasis), base + i, base + next_i);
            emit(Event::Start(Tag::Strong), base + i + 1, base + next_i - 1);
            parse_inlines(inner, base + i + 3, emit);
            emit(Event::End(TagEnd::Strong), base + i + 1, base + next_i - 1);
            emit(Event::End(TagEnd::Emphasis), base + i, base + next_i);
            return Some(next_i);
        }
    }
    if run >= 2 {
        let delim = if mark == b'*' { b"**" } else { b"__" };
        if let Some((inner, next_i)) = find_delimited(text, i, delim, intraword_guarded) {
            flush_plain(text, base, plain_start, i, emit);
            emit(Event::Start(Tag::Strong), base + i, base + next_i);
            parse_inlines(inner, base + i + 2, emit);
            emit(Event::End(TagEnd::Strong), base + i, base + next_i);
            return Some(next_i);
        }
    }
    let delim = if mark == b'*' { b"*" } else { b"_" };
    let (inner, next_i) = find_delimited(text, i, delim, intraword_guarded)?;
    flush_plain(text, base, plain_start, i, emit);
    emit(Event::Start(Tag::Emphasis), base + i, base + next_i);
    parse_inlines(inner, base + i + 1, emit);
    emit(Event::End(TagEnd::Emphasis), base + i, base + next_i);
    Some(next_i)
}

fn find_delimited<'a>(
    text: &'a str,
    open: usize,
    delim: &[u8],
    intraword_guarded: bool,
) -> Option<(&'a str, usize)> {
    let bytes = text.as_bytes();
    let dlen = delim.len();
    let start = open + dlen;
    // Opening delimiter cannot be followed by whitespace.
    let first_inner = *bytes.get(start)?;
    if first_inner.is_ascii_whitespace() {
        return None;
    }
    let mut j = start;
    while j + dlen <= bytes.len() {
        let b = bytes.get(j).copied().unwrap_or(0);
        if b == b'\\' && j + 1 < bytes.len() {
            j += 2;
            continue;
        }
        if b == b'`'
            && let Some((_, after_code)) = parse_code_span(text, j)
        {
            j = after_code;
            continue;
        }
        if bytes.get(j..j + dlen) == Some(delim) && j > start {
            let prev = bytes.get(j - 1).copied().unwrap_or(b' ');
            let after = bytes.get(j + dlen).copied();
            let same_mark_after = after == delim.first().copied();
            let valid_close = !prev.is_ascii_whitespace()
                && !same_mark_after
                && (!intraword_guarded || !after.is_some_and(|c| c.is_ascii_alphanumeric()));
            if valid_close {
                return Some((text.get(start..j)?, j + dlen));
            }
        }
        j += 1;
    }
    None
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
    let named = match body {
        "amp" => return Some((Cow::Borrowed("&"), next_i)),
        "lt" => return Some((Cow::Borrowed("<"), next_i)),
        "gt" => return Some((Cow::Borrowed(">"), next_i)),
        "quot" => return Some((Cow::Borrowed("\""), next_i)),
        "apos" => return Some((Cow::Borrowed("'"), next_i)),
        "nbsp" => 0x00A0,
        "ndash" => 0x2013,
        "mdash" => 0x2014,
        "hellip" => 0x2026,
        "copy" => 0x00A9,
        "reg" => 0x00AE,
        "trade" => 0x2122,
        "times" => 0x00D7,
        "divide" => 0x00F7,
        "plusmn" => 0x00B1,
        "deg" => 0x00B0,
        "middot" => 0x00B7,
        "bull" => 0x2022,
        "lsquo" => 0x2018,
        "rsquo" => 0x2019,
        "ldquo" => 0x201C,
        "rdquo" => 0x201D,
        "larr" => 0x2190,
        "rarr" => 0x2192,
        "uarr" => 0x2191,
        "darr" => 0x2193,
        "harr" => 0x2194,
        _ => return None,
    };
    let ch = char::from_u32(named)?;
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
}
