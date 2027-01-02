use std::sync::Arc;

use crate::art::Art;
use crate::event::{
    Cost, Held, KeptTurn, MoveKind, Price, Reason, Tail, Tokens, ToolOutcome, UiImage,
};
use crate::gleed::{self, GLEED_COLS, Pose};
use crate::link;
use crate::mcp_call::{shown_name, shown_target};
use crate::meter::{at_most, format_tokens, push_estimate};
use crate::status::elapsed;
use crate::stop_check::stop_check_rows;
use crate::style::{EMBER_HEAT, Palette, Role, Style, Tint};
use crate::text::{Line, Span, first_fitting};
use crate::width::{clean, display_width, exact, truncate_boundary, wrap_words};

const WORDMARK: &str = "tongs";
const SERVED_GAP: &str = " ∙ ";
pub(crate) fn header(
    model: &str,
    engine: &str,
    folder: &str,
    width: u16,
    palette: Palette,
) -> Line {
    let mut line = Line::styled(WORDMARK, palette.heat(EMBER_HEAT).bold());
    push_served(&mut line, "  ", model, engine, folder, width, palette);
    line.truncated(width)
}

fn push_served(
    line: &mut Line,
    lead: &str,
    model: &str,
    engine: &str,
    folder: &str,
    width: u16,
    palette: Palette,
) {
    let pieces = [
        (clean(model), palette.style(Role::Text)),
        (clean(engine), palette.style(Role::Dim)),
        (clean(folder), palette.style(Role::Dim)),
    ];
    let mut room = width.saturating_sub(line.width());
    let mut first = true;
    for (text, style) in &pieces {
        if text.is_empty() {
            continue;
        }
        let gap = if first { lead } else { SERVED_GAP };
        let need = display_width(gap) + display_width(text);
        if need > room {
            break;
        }
        line.push_text(gap, palette.style(Role::Faint));
        line.push_text(text, *style);
        room -= need;
        first = false;
    }
}

pub(crate) const SPLASH_COLS: u16 = GLEED_COLS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    Drawing,
    Header,
}

pub(crate) const fn opening_form(width: u16) -> Opening {
    if width >= SPLASH_COLS {
        Opening::Drawing
    } else {
        Opening::Header
    }
}

const SPLASH_ROWS: usize = 6;
const GLEED_AT: (usize, usize) = (1, 1);
const GLEED_GAP: usize = 3;
const WORD_COL: usize = GLEED_AT.1 + gleed::LIT_COLS + GLEED_GAP;
const WORD_ROW: usize = 2;
const SERVED_ROW: usize = WORD_ROW + 2;
const LETTERS: [Art<2>; 5] = [
    Art::new(["▗▟▙▖", " ▐▐ "], ["eeee", " eE "]),
    Art::new(["▗▛▜▖", "▝▙▟▘"], ["eeee", "eeee"]),
    Art::new(["▗▛▜▖", "▐▐▐▐"], ["eeee", "eEeE"]),
    Art::new(["▗▛▘ ", "▝▙▟▘"], ["eee ", "eeee"]),
    Art::new(["▐▛▘", "▗▟▐"], ["eee", "eeE"]),
];
pub(crate) fn splash(
    model: &str,
    engine: &str,
    folder: &str,
    held: Held,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let mut grid: Vec<Vec<(char, Style)>> = vec![Vec::new(); SPLASH_ROWS];
    let mut put = |row: usize, col: usize, cell: char, style: Style| {
        if let Some(cells) = grid.get_mut(row) {
            if cells.len() <= col {
                cells.resize(col + 1, (' ', Style::DEFAULT));
            }
            if let Some(slot) = cells.get_mut(col) {
                *slot = (cell, style);
            }
        }
    };
    let (gleed_row, gleed_col) = GLEED_AT;
    for cell in Pose::of(held).art().drawn() {
        put(
            gleed_row + cell.row,
            gleed_col + cell.col,
            cell.glyph,
            cell.ink.style(palette),
        );
    }
    let mut col = WORD_COL;
    for letter in &LETTERS {
        for cell in letter.drawn() {
            put(
                WORD_ROW + cell.row,
                col + cell.col,
                cell.glyph,
                cell.ink.style(palette).bold(),
            );
        }
        col += letter.width();
    }
    let mut lines: Vec<Line> = grid
        .iter()
        .map(|cells| {
            let mut line = Line::new();
            let mut run = String::new();
            let mut run_style = Style::DEFAULT;
            for (cell, style) in cells {
                if *style != run_style && !run.is_empty() {
                    line.push_text(&run, run_style);
                    run.clear();
                }
                run_style = *style;
                run.push(*cell);
            }
            if !run.is_empty() {
                line.push_text(&run, run_style);
            }
            line
        })
        .collect();
    if let Some(served) = lines.get_mut(SERVED_ROW) {
        let pad = WORD_COL.saturating_sub(usize::from(served.width()));
        let mut lead = " ".repeat(pad);
        if lead.is_empty() {
            lead.push(' ');
        }
        push_served(served, &lead, model, engine, folder, width, palette);
    }
    lines.iter().map(|line| line.truncated(width)).collect()
}

pub(crate) fn prompt_echo(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    let avail = width.saturating_sub(2).max(1);
    let mut out = Vec::new();
    for source in text.trim_end().split('\n') {
        for row in wrap_words(&clean(source), avail) {
            let first = out.is_empty();
            let mut line = Line::styled(
                if first { "› " } else { "  " },
                palette.on(Role::Accent, Tint::Badge).bold(),
            );
            line.push_text(&row, palette.on(Role::Text, Tint::Badge));
            out.push(line.with_row_tint(Tint::Badge, palette));
        }
    }
    out
}

pub(crate) fn wrap_pieces(pieces: &[(String, Style)], width: u16) -> Vec<Line> {
    let width = width.max(1);
    let mut rows: Vec<Line> = Vec::new();
    let mut row = Line::new();
    for (text, style) in pieces {
        for word in text.split(' ').filter(|word| !word.is_empty()) {
            for part in wrap_words(&clean(word), width) {
                let gap = u16::from(!row.is_empty());
                if row.width() + gap + display_width(&part) > width && !row.is_empty() {
                    rows.push(std::mem::take(&mut row));
                }
                if !row.is_empty() {
                    row.push_text(" ", Style::DEFAULT);
                }
                row.push_text(&part, *style);
            }
        }
    }
    rows.push(row);
    rows
}

pub(crate) fn refusal_rows(
    reason: &str,
    next_step: &str,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    wrap_pieces(
        &crate::status::refusal_pieces(reason, next_step, palette),
        width,
    )
}

pub(crate) fn note_rows(
    id: Option<&str>,
    reason: &str,
    next_step: &str,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    wrap_pieces(
        &crate::status::note_pieces(id, reason, next_step, palette),
        width,
    )
}

pub(crate) fn info_rows(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    let dim = palette.style(Role::Dim);
    let Some((said, next_step)) = text.split_once('\n') else {
        return wrap_pieces(&[(text.to_owned(), dim)], width);
    };
    let room = width.saturating_sub(2);
    let mut out = Vec::new();
    for (text, style) in [(said, palette.style(Role::Text)), (next_step, dim)] {
        for row in wrap_pieces(&[(text.to_owned(), style)], room) {
            let mut line = if out.is_empty() {
                Line::styled("! ", palette.style(Role::Warn))
            } else {
                Line::styled("  ", Style::DEFAULT)
            };
            line.append(&row);
            out.push(line.truncated(width));
        }
    }
    out
}

pub(crate) fn copied_row(chars: Option<usize>, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("· ", palette.style(Role::Faint));
    let said = match chars {
        Some(chars) => format!(
            "asked the terminal to copy the answer · {} characters",
            format_tokens(Tokens(u64::try_from(chars).unwrap_or(u64::MAX)))
        ),
        None => "nothing to copy yet: no answer has been written".to_owned(),
    };
    line.push_text(&said, palette.style(Role::Dim));
    line.truncated(width)
}

// WHY: a card that follows the typed command's echo (`› /help`) says what the card is, in words; the command is not said
// twice. A card with no echo directly above it (a turn wrote rows in between) keeps the command to tie it to its ask.
pub(crate) fn card_head(
    word: &str,
    about: &str,
    echoed: bool,
    width: u16,
    palette: Palette,
) -> Line {
    let words = Line::styled(&truncate_boundary(about, width), palette.style(Role::Dim));
    if echoed {
        return words;
    }
    let name = Line::styled(&format!("/{word}"), palette.style(Role::Text).bold());
    let mut full = name.clone();
    full.push_text(" · ", palette.style(Role::Faint));
    full.push_text(about, palette.style(Role::Dim));
    first_fitting([full, name], width)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForkNote {
    Kept(Option<Tokens>),
    Shares(Option<Tokens>),
}

pub(crate) fn fork_rows(from_turn: u32, note: ForkNote, width: u16, palette: Palette) -> Vec<Line> {
    let span = usize::from(width);
    let mut rule = Line::new();
    if span >= 3 {
        rule.push_text("──", palette.style(Role::Faint));
        rule.push_text("┬", palette.style(Role::Accent).bold());
        rule.push_text(&"─".repeat(span - 3), palette.style(Role::Faint));
    } else {
        rule.push_text("┬", palette.style(Role::Accent).bold());
    }
    let note = match note {
        ForkNote::Kept(Some(kept)) => Some(format!("{} cached", format_tokens(kept))),
        ForkNote::Kept(None) | ForkNote::Shares(None) => None,
        ForkNote::Shares(Some(shared)) => Some(format!("shares {} tokens", format_tokens(shared))),
    };
    let forms = [
        (format!("branch from turn {from_turn}"), note),
        (format!("branch from turn {from_turn}"), None),
        (format!("branch @{from_turn}"), None),
        (format!("@{from_turn}"), None),
    ];
    let lead = "  ╰─ ";
    let fits = |words: &str, note: Option<&String>| {
        let note_w = note.map_or(0, |note| 3 + display_width(note));
        display_width(lead) + display_width(words) + note_w <= width
    };
    let mut branch = Line::styled(lead, palette.style(Role::Accent).bold());
    if let Some((words, note)) = forms
        .iter()
        .find(|(words, note)| fits(words, note.as_ref()))
    {
        branch.push_text(words, palette.style(Role::Accent).bold());
        if let Some(note) = note {
            branch.push_text(" · ", palette.style(Role::Faint));
            branch.push_text(note, palette.style(Role::Dim));
        }
    }
    vec![rule.truncated(width), branch.truncated(width)]
}

pub(crate) fn compaction_rows(
    turns: u32,
    summary: Option<Tokens>,
    read: Option<Tokens>,
    kept: KeptTurn,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let span = usize::from(width);
    let mut rule = Line::new();
    if span >= 3 {
        rule.push_text("──", palette.style(Role::Faint));
        rule.push_text("┴", palette.style(Role::Accent).bold());
        rule.push_text(&"─".repeat(span - 3), palette.style(Role::Faint));
    } else {
        rule.push_text("┴", palette.style(Role::Accent).bold());
    }
    let unit = if turns == 1 { "turn" } else { "turns" };
    let words = format!("compacted {turns} {unit}");
    let summary = summary.map(|tokens| format!("{} summary", format_tokens(tokens)));
    let read = read.map(|tokens| format!("read {}", format_tokens(tokens)));
    let forms = [
        (words.clone(), summary.clone(), read),
        (words.clone(), summary, None),
        (words, None, None),
        ("compacted".to_owned(), None, None),
    ];
    let lead = "  ╰─ ";
    let size = |(words, summary, read): &(String, Option<String>, Option<String>)| {
        display_width(lead)
            + display_width(words)
            + [summary, read]
                .into_iter()
                .flatten()
                .fold(0u16, |sum, note| {
                    sum.saturating_add(3 + display_width(note))
                })
    };
    let mut branch = Line::styled(lead, palette.style(Role::Accent).bold());
    if let Some((words, summary, read)) = forms.iter().find(|form| size(form) <= width) {
        branch.push_text(words, palette.style(Role::Accent).bold());
        for note in [summary, read].into_iter().flatten() {
            branch.push_text(" · ", palette.style(Role::Faint));
            branch.push_text(note, palette.style(Role::Dim));
        }
    }
    let mut rows = vec![rule.truncated(width), branch.truncated(width)];
    match kept {
        KeptTurn::Answered => {}
        KeptTurn::Unfinished => rows.extend(unfinished_row(width, palette)),
    }
    rows
}

fn unfinished_row(width: u16, palette: Palette) -> Option<Line> {
    const INDENT: &str = "     ";
    const FORMS: [(Option<&str>, &str); 4] = [
        (
            Some("the last turn has no answer yet"),
            "send a message to go on",
        ),
        (Some("no answer yet"), "send a message to go on"),
        (None, "send a message to go on"),
        (None, "send a message"),
    ];
    let size = |(fact, step): &(Option<&str>, &str)| {
        display_width(INDENT) + fact.map_or(0, |fact| display_width(fact) + 3) + display_width(step)
    };
    let (fact, step) = FORMS.iter().find(|form| size(form) <= width)?;
    let mut row = Line::styled(INDENT, palette.style(Role::Faint));
    if let Some(fact) = fact {
        row.push_text(fact, palette.style(Role::Dim));
        row.push_text(" · ", palette.style(Role::Faint));
    }
    row.push_text(step, palette.style(Role::Dim));
    Some(row.truncated(width))
}

pub(crate) fn stopped_line(
    after_ms: u64,
    cut: Option<&str>,
    partial: bool,
    width: u16,
    palette: Palette,
) -> Line {
    let verb = if cut.is_some() {
        "cut short"
    } else {
        "stopped"
    };
    let fact = if after_ms < 1_000 {
        verb.to_owned()
    } else {
        format!("{verb} after {}", elapsed(after_ms))
    };
    let why = cut.map(clean);
    let notes: &[&str] = if partial {
        &["the answer above is partial", "partial"]
    } else {
        &[]
    };
    let mut forms: Vec<Vec<String>> = Vec::new();
    if let Some(why) = &why {
        for note in notes {
            forms.push(vec![fact.clone(), why.clone(), (*note).to_owned()]);
        }
    }
    for note in notes {
        forms.push(vec![fact.clone(), (*note).to_owned()]);
    }
    if let (Some(why), true) = (&why, notes.is_empty()) {
        forms.push(vec![fact.clone(), why.clone()]);
    }
    forms.push(vec![fact]);
    let width_of = |form: &[String]| {
        let seps = u16::try_from(form.len().saturating_sub(1)).unwrap_or(u16::MAX);
        let widths = form.iter().map(|piece| display_width(piece));
        widths.fold(3 * seps, u16::saturating_add)
    };
    let shortest = vec![verb.to_owned()];
    let pieces = forms
        .iter()
        .find(|form| width_of(form) + 2 <= width)
        .unwrap_or(&shortest);
    let mut line = Line::styled("◌ ", palette.style(Role::Cold));
    for (i, piece) in pieces.iter().enumerate() {
        if i == 0 {
            line.push_text(piece, palette.style(Role::Text).bold());
        } else {
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(piece, palette.style(Role::Dim));
        }
    }
    line.truncated(width)
}

pub(crate) fn switched_line(
    turn: u32,
    label: &str,
    price: Price,
    width: u16,
    palette: Palette,
) -> Line {
    let label = clean(label);
    let priced = match price.cost() {
        Cost::Warm(Tail::Nothing) => Some((
            "cached: nothing to reload".to_owned(),
            "cached".to_owned(),
            Role::Accent,
        )),
        Cost::Warm(Tail::Reads(reread)) => {
            let tokens = at_most(reread.tokens);
            Some((
                format!("cached: next turn reloads {tokens}"),
                format!("cached, reloads {tokens}"),
                Role::Accent,
            ))
        }
        Cost::Cold(reread) => {
            let tokens = at_most(reread.tokens);
            let secs = reread
                .seconds
                .map_or(String::new(), |s| format!(" ~ {s} s"));
            Some((
                format!("next turn reloads {tokens}{secs}"),
                format!("reloads {tokens}"),
                Role::Cold,
            ))
        }
        Cost::Unknown => None,
    };
    let price_long = priced.as_ref().map(|(long, _, _)| long.as_str());
    let price_short = priced.as_ref().map(|(_, short, _)| short.as_str());
    let price_role = priced.as_ref().map_or(Role::Dim, |(_, _, role)| *role);
    let head = format!("switched to turn {turn}");
    let forms: [(&str, Option<&str>, Option<&str>); 4] = [
        (&head, Some(&label), price_long),
        (&head, Some(&label), price_short),
        (&head, None, price_short),
        (&head, None, None),
    ];
    let build = |(head, label, price): (&str, Option<&str>, Option<&str>)| {
        let mut line = Line::styled("↪ ", palette.style(Role::Accent));
        line.push_text(head, palette.style(Role::Text));
        if let Some(label) = label {
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(label, palette.style(Role::Text).bold());
        }
        if let Some(price) = price {
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(price, palette.style(price_role));
        }
        line
    };
    forms
        .into_iter()
        .map(build)
        .find(|line| line.width() <= width)
        .unwrap_or_else(|| build((&head, None, None)).truncated(width))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MoveRead {
    pub(crate) what: MoveKind,
    pub(crate) reread: Tokens,
    pub(crate) quoted: Option<Tokens>,
}

pub(crate) fn move_read_row(read: MoveRead, width: u16, palette: Palette) -> Line {
    let word = match read.what {
        MoveKind::Switch => "the switch",
        MoveKind::Branch => "the branch",
        MoveKind::Retry => "the retry",
        MoveKind::Resume => "the resume",
    };
    let count = format_tokens(read.reread);
    let quote = read.quoted.map(|quoted| {
        if quoted.0 == 0 {
            "quoted cached".to_owned()
        } else {
            format!("quoted {}", at_most(quoted))
        }
    });
    let build = |word: Option<&str>, quote: Option<&str>| {
        let mut line = Line::styled("↪ ", palette.style(Role::Accent));
        if let Some(word) = word {
            line.push_text(word, palette.style(Role::Text));
            line.push_text(" ", palette.style(Role::Text));
        }
        line.push_text("reloaded ", palette.style(Role::Dim));
        line.push_text(&count, palette.style(Role::Cold));
        if let Some(quote) = quote {
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(quote, palette.style(Role::Dim));
        }
        line
    };
    [
        (Some(word), quote.as_deref()),
        (Some(word), None),
        (None, None),
    ]
    .into_iter()
    .map(|(word, quote)| build(word, quote))
    .find(|line| line.width() <= width)
    .unwrap_or_else(|| build(None, None).truncated(width))
}

pub(crate) fn note_row(text: &str, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("· ", palette.style(Role::Faint));
    line.push_text("note: ", palette.style(Role::Dim));
    let room = width.saturating_sub(line.width());
    if room > 0 {
        line.push_text(
            &truncate_boundary(&clean(text), room),
            palette.style(Role::Dim),
        );
    }
    line.truncated(width)
}

pub(crate) fn hook_note_row(text: &str, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("· ", palette.style(Role::Faint));
    let room = width.saturating_sub(line.width());
    if room > 0 {
        line.push_text(
            &truncate_boundary(&clean(text), room),
            palette.style(Role::Dim),
        );
    }
    line.truncated(width)
}

fn prefixed_rows(
    lead: &str,
    lead_style: Style,
    text: &str,
    text_style: Style,
    width: u16,
) -> Vec<Line> {
    let room = width.saturating_sub(2).max(1);
    let pieces = wrap_pieces(&[(clean(text), text_style)], room);
    pieces
        .into_iter()
        .enumerate()
        .map(|(at, piece)| {
            let mut line = if at == 0 {
                Line::styled(lead, lead_style)
            } else {
                Line::styled("  ", Style::DEFAULT)
            };
            line.append(&piece);
            line.truncated(width)
        })
        .collect()
}

pub(crate) fn dim_rows(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    prefixed_rows(
        "· ",
        palette.style(Role::Faint),
        text,
        palette.style(Role::Dim),
        width,
    )
}

pub(crate) fn hook_action_rows(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    prefixed_rows(
        "· ",
        palette.style(Role::Accent),
        text,
        palette.style(Role::Text),
        width,
    )
}

pub(crate) fn hook_failed_rows(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    prefixed_rows(
        "! ",
        palette.style(Role::Error).bold(),
        text,
        palette.style(Role::Error),
        width,
    )
}

// PIN(2026-12-13): design value. Three rows hold the longest line a check writes in the usual case (a page, the browser
// that opened it and its verdict, about 80 characters) from 40 columns up; more rows would push the answer off a short
// terminal, and a line that does not fit in three ends in `…`.
const CHECK_ROWS: usize = 3;

const NOTE_LEAD: u16 = 8;

pub(crate) fn check_rows(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    if let Some(rows) = stop_check_rows(text, CHECK_ROWS, width, palette) {
        return rows;
    }
    let dim = palette.style(Role::Dim);
    let room = width.saturating_sub(NOTE_LEAD).max(1);
    let mut pieces = wrap_pieces(&[(text.to_owned(), dim)], room);
    if pieces.len() > CHECK_ROWS {
        let rest = pieces
            .split_off(CHECK_ROWS - 1)
            .iter()
            .map(Line::plain)
            .collect::<Vec<_>>()
            .join(" ");
        pieces.push(Line::styled(&rest, dim).truncated(room));
    }
    pieces
        .into_iter()
        .enumerate()
        .map(|(at, piece)| {
            let mut line = if at == 0 {
                let mut head = Line::styled("· ", palette.style(Role::Faint));
                head.push_text("note: ", dim);
                head
            } else {
                Line::styled(&" ".repeat(usize::from(NOTE_LEAD)), Style::DEFAULT)
            };
            line.append(&piece);
            line.truncated(width)
        })
        .collect()
}

pub(crate) fn resume_card(
    turns: u32,
    warm: Option<Tokens>,
    will_reread: Option<Tokens>,
    seconds: Option<u32>,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let mut head = Line::styled("↺ ", palette.style(Role::Accent));
    head.push_text(
        &format!(
            "resumed · {turns} {}",
            if turns == 1 { "turn" } else { "turns" }
        ),
        palette.style(Role::Text),
    );
    // WHY: with no reuse rule every resume had no state to report, so the row said so every time; a state the engine did
    // not state is not said (the price in the session list and the tree is left out the same way).
    let (Some(kept), Some(will_reread)) = (warm, will_reread) else {
        return vec![head.truncated(width)];
    };
    let price = Price {
        reread: Some(will_reread),
        kept: Some(kept),
        seconds,
    };
    let reread = at_most(will_reread);
    let (label, role, reload) = match price.cost() {
        Cost::Warm(Tail::Nothing) => ("cached", Role::Accent, "nothing to reload".to_owned()),
        Cost::Warm(Tail::Reads(_)) => ("cached", Role::Accent, format!("reload {reread}")),
        Cost::Cold(_) => ("not cached", Role::Cold, format!("reload {reread}")),
        Cost::Unknown => return vec![head.truncated(width)],
    };
    let kept = format_tokens(kept);
    let secs = seconds.map_or(String::new(), |s| format!(" (~ {s} s)"));
    let forms = [
        format!(" · {kept} tokens ready, {reload}{secs}"),
        format!(" · {kept} tokens ready, {reload}"),
        format!(" · {kept} ready, {reload}"),
    ];
    let form = forms
        .iter()
        .find(|form| display_width(label) + display_width(form) + 2 <= width)
        // WHY: where both numbers do not fit, the word alone: one number without the other says less than the word.
        .map_or("", String::as_str);
    let mut line = Line::styled("  ", palette.style(Role::Text));
    line.push_text(label, palette.style(role));
    line.push_text(form, palette.style(Role::Dim));
    vec![head.truncated(width), line.truncated(width)]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ToolEnd {
    Outcome(ToolOutcome),
    FailedAsSaidBelow,
    Unknown,
}

impl ToolEnd {
    pub(crate) fn above(outcome: ToolOutcome, reason: Option<&Line>) -> ToolEnd {
        match &outcome {
            ToolOutcome::Failed { name }
                if failed_by_name(name) && reason.is_some_and(|row| row.plain().contains(name)) =>
            {
                ToolEnd::FailedAsSaidBelow
            }
            ToolOutcome::Failed { .. }
            | ToolOutcome::Done { .. }
            | ToolOutcome::Rejected
            | ToolOutcome::DeniedByRule
            | ToolOutcome::DeniedByHook { .. }
            | ToolOutcome::PlanMode
            | ToolOutcome::NeedsApproval
            | ToolOutcome::Frozen
            | ToolOutcome::Cancelled
            | ToolOutcome::Interrupted
            | ToolOutcome::NotRun => ToolEnd::Outcome(outcome),
        }
    }
}

const FAILED_BY_NAME: &str = "failed: ";

fn failed_by_name(name: &str) -> bool {
    !name.is_empty() && failed_words(name).starts_with(FAILED_BY_NAME)
}

pub(crate) fn failed_words(name: &str) -> String {
    match name {
        "todo_text_too_long" => "item too long".to_owned(),
        "todo_too_many_items" => "too many items".to_owned(),
        "todo_text_empty" => "empty item".to_owned(),
        "todo_text_not_one_line" => "item not one line".to_owned(),
        "todo_two_doing" => "two items doing".to_owned(),
        "todo_no_such_item" => "no such item".to_owned(),
        other => format!("{FAILED_BY_NAME}{}", clean(other)),
    }
}

// WHY: wider than the cell that can be left, so the cut puts its `…` there.
const NO_ROOM: &str = "  ";

pub(crate) fn called(name: &Line, target: Option<&Line>, room: u16, palette: Palette) -> Line {
    let mut line = name.clone();
    let Some(target) = target.filter(|target| !target.is_empty()) else {
        return line.truncated(room);
    };
    let left = room.saturating_sub(line.width());
    if left >= 2 {
        line.push_text(" ", palette.style(Role::Text));
        line.append(&target.truncated(left - 1));
    } else {
        line.push_text(NO_ROOM, palette.style(Role::Code));
    }
    line.truncated(room)
}

fn target_line(tool: &str, target: &str, palette: Palette) -> Line {
    let href = link::of_tool(tool, target);
    Line::from(
        Span::new(&shown_target(tool, target), palette.style(Role::Code)).with_arc_href(href),
    )
}

fn tool_end_marks(end: &ToolEnd) -> (&'static str, Role, String) {
    match end {
        ToolEnd::Outcome(ToolOutcome::Done {
            exit: None | Some(0),
        }) => ("✓ ", Role::Ok, String::new()),
        ToolEnd::Outcome(ToolOutcome::Done { exit: Some(code) }) => {
            ("✗ ", Role::Error, format!("exit {code}"))
        }
        ToolEnd::Outcome(ToolOutcome::Failed { name }) => ("! ", Role::Error, failed_words(name)),
        ToolEnd::FailedAsSaidBelow => ("! ", Role::Error, "failed".to_owned()),
        ToolEnd::Outcome(ToolOutcome::Rejected) => ("⊘ ", Role::Warn, "rejected".to_owned()),
        ToolEnd::Outcome(ToolOutcome::DeniedByRule) => {
            ("⊘ ", Role::Warn, "denied by rule".to_owned())
        }
        ToolEnd::Outcome(ToolOutcome::DeniedByHook { hook, reason }) => {
            let words = denied_by_hook_words(hook, reason.as_deref());
            ("⊘ ", Role::Warn, words)
        }
        ToolEnd::Outcome(ToolOutcome::PlanMode) => ("⊘ ", Role::Cold, "plan mode".to_owned()),
        ToolEnd::Outcome(ToolOutcome::NeedsApproval) => {
            ("⊘ ", Role::Warn, "needs approval".to_owned())
        }
        ToolEnd::Outcome(ToolOutcome::Frozen) => ("⊘ ", Role::Warn, "frozen".to_owned()),
        ToolEnd::Outcome(ToolOutcome::Cancelled) => ("◌ ", Role::Dim, "cancelled".to_owned()),
        ToolEnd::Outcome(ToolOutcome::Interrupted) => ("◐ ", Role::Cold, "interrupted".to_owned()),
        ToolEnd::Outcome(ToolOutcome::NotRun) => ("○ ", Role::Dim, "not run".to_owned()),
        ToolEnd::Unknown => ("? ", Role::Dim, "not seen starting".to_owned()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Took {
    Measured(u64),
    Clock(u64),
    None,
}

impl Took {
    pub(crate) fn words(self) -> String {
        match self {
            Took::Measured(0) => "<1 ms".to_owned(),
            Took::Measured(ms) if ms < 1_000 => format!("{ms} ms"),
            Took::Measured(ms) | Took::Clock(ms) if ms >= 1_000 => elapsed(ms),
            Took::Measured(_) | Took::Clock(_) | Took::None => String::new(),
        }
    }
}

fn image_words(images: &[UiImage]) -> String {
    let Some(first) = images.first() else {
        return String::new();
    };
    let more = images.len().saturating_sub(1);
    let mut words = format!(
        "{} {}x{} · {}",
        clean(&first.media),
        first.width,
        first.height,
        clean(&first.size)
    );
    if more > 0 {
        words = format!("{words} (+{more} more)");
    }
    words
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HookTags<'a> {
    pub(crate) rewritten: Option<&'a str>,
    pub(crate) filtered: Option<&'a str>,
}

impl HookTags<'_> {
    pub(crate) fn note(self) -> Option<String> {
        let mut out = String::new();
        if let Some(hook) = self.rewritten.map(clean).filter(|s| !s.is_empty()) {
            out.push_str(" · rewritten by hook ");
            out.push_str(&hook);
        }
        if let Some(hook) = self.filtered.map(clean).filter(|s| !s.is_empty()) {
            out.push_str(" · filtered by ");
            out.push_str(&hook);
        }
        (!out.is_empty()).then_some(out)
    }
}
pub(crate) fn tool_done(
    name: &str,
    command: Option<&str>,
    end: &ToolEnd,
    took: Took,
    images: &[UiImage],
    width: u16,
    palette: Palette,
) -> Line {
    let extra = image_words(images);
    tool_done_extra(
        name,
        command,
        end,
        took,
        &extra,
        HookTags::default(),
        width,
        palette,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches tool_done with inline hook tags"
)]
pub(crate) fn tool_done_annotated(
    name: &str,
    command: Option<&str>,
    end: &ToolEnd,
    took: Took,
    images: &[UiImage],
    tags: HookTags<'_>,
    width: u16,
    palette: Palette,
) -> Line {
    let extra = image_words(images);
    tool_done_extra(name, command, end, took, &extra, tags, width, palette)
}

pub(crate) fn tool_done_read(
    name: &str,
    command: Option<&str>,
    lines: usize,
    took: Took,
    width: u16,
    palette: Palette,
) -> Line {
    let count = if lines == 1 {
        "1 line".to_owned()
    } else {
        format!("{lines} lines")
    };
    tool_done_extra(
        name,
        command,
        &ToolEnd::Outcome(ToolOutcome::Done { exit: None }),
        took,
        &count,
        HookTags::default(),
        width,
        palette,
    )
}

pub(crate) fn denied_by_hook_words(hook: &str, reason: Option<&str>) -> String {
    let hook = clean(hook);
    let reason = reason.map(clean).filter(|s| !s.is_empty());
    match (hook.is_empty(), reason) {
        (true, None) => "denied by hook".to_owned(),
        (true, Some(why)) => format!("denied by hook: {why}"),
        (false, None) => format!("denied by hook {hook}"),
        (false, Some(why)) => format!("denied by hook {hook}: {why}"),
    }
}

fn tool_denied_by_hook(
    name: &str,
    command: Option<&str>,
    hook: &str,
    reason: Option<&str>,
    width: u16,
    palette: Palette,
) -> Line {
    let hook_clean = clean(hook);
    let full_denial = denied_by_hook_words(hook, reason);
    let min_denial = if hook_clean.is_empty() {
        "denied by hook".to_owned()
    } else {
        format!("denied by hook {hook_clean}")
    };
    let sep = " · ";
    let sep_w = display_width(sep);
    let full_tail_w = sep_w + display_width(&full_denial);
    let min_tail_w = sep_w + display_width(&min_denial);

    let mut line = Line::styled("⊘ ", palette.style(Role::Warn));
    let name_line = Line::styled(&clean(&shown_name(name)), palette.style(Role::Text).bold());
    let target = command.map(|command| {
        Line::styled(
            &clean(&shown_target(name, command)),
            palette.style(Role::Code),
        )
    });
    let taken = line.width() + name_line.width() + 1;
    let room_with_full = width.saturating_sub(taken + full_tail_w);
    let room_with_min = width.saturating_sub(taken + min_tail_w);
    let wanted = target.as_ref().map_or(0, Line::width);
    let target_room = if wanted <= room_with_full || room_with_full >= 4 {
        room_with_full
    } else {
        room_with_min
    };
    let room = (name_line.width() + 1 + target_room).min(width.saturating_sub(line.width()));
    line.append(&called(&name_line, target.as_ref(), room, palette));

    let rem = width.saturating_sub(line.width());
    if rem > sep_w {
        line.push_text(sep, palette.style(Role::Faint));
        let denial_room = width.saturating_sub(line.width());
        let chosen = if display_width(&full_denial) <= denial_room {
            &full_denial
        } else if display_width(&min_denial) <= denial_room
            && denial_room < display_width(&min_denial) + 4
        {
            &min_denial
        } else {
            &full_denial
        };
        let denial_line = Line::styled(chosen, palette.style(Role::Warn)).truncated(denial_room);
        line.append(&denial_line);
    }
    line.truncated(width)
}

fn tail_line(role: Role, outcome: &str, time: &str, palette: Palette) -> Line {
    let dim = palette.style(Role::Dim);
    let outcome_style = if role == Role::Ok {
        dim
    } else {
        palette.style(role)
    };
    let mut tail = Line::styled(outcome, outcome_style);
    tail.push_text(time, dim);
    tail
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal row layout helper shared across tool_done variants"
)]
fn tool_done_extra(
    name: &str,
    command: Option<&str>,
    end: &ToolEnd,
    took: Took,
    extra_ok: &str,
    tags: HookTags<'_>,
    width: u16,
    palette: Palette,
) -> Line {
    if let ToolEnd::Outcome(ToolOutcome::DeniedByHook { hook, reason }) = end {
        return tool_denied_by_hook(name, command, hook, reason.as_deref(), width, palette);
    }
    let (glyph, role, mut words) = tool_end_marks(end);
    if role == Role::Ok && words.is_empty() && !extra_ok.is_empty() {
        extra_ok.clone_into(&mut words);
    }
    let hook_note = tags.note();
    let outcome = match (words.is_empty(), &hook_note) {
        (true, None) => String::new(),
        (false, None) => format!("  {words}"),
        (true, Some(note)) => note.clone(),
        (false, Some(note)) => format!("  {words}{note}"),
    };
    let time = took.words();
    let time = if time.is_empty() {
        time
    } else {
        format!("  {time}")
    };
    let glyph_w = display_width(glyph);
    let shown_as = shown_name(name);
    let fits = glyph_w + display_width(&shown_as) + display_width(&outcome) + display_width(&time)
        <= width;
    let time = if fits { time } else { String::new() };
    let tail = tail_line(role, &outcome, &time, palette);
    let mut line = Line::styled(glyph, palette.style(role));
    line.append(&called(
        &Line::styled(&shown_as, palette.style(Role::Text).bold()),
        command
            .map(|command| target_line(name, command, palette))
            .as_ref(),
        width.saturating_sub(glyph_w + tail.width()),
        palette,
    ));
    line.append(&tail);
    line
}

#[expect(
    clippy::too_many_arguments,
    reason = "tool_done_sized accepts an optional post_tool filter tag beside change size"
)]
pub(crate) fn tool_done_sized(
    name: &str,
    command: Option<&str>,
    size: Option<&str>,
    end: &ToolEnd,
    took: Took,
    tags: HookTags<'_>,
    width: u16,
    palette: Palette,
) -> Line {
    let denied = matches!(end, ToolEnd::Outcome(ToolOutcome::DeniedByHook { .. }));
    let Some(size) = size.filter(|s| !s.is_empty() && !denied) else {
        return tool_done_annotated(name, command, end, took, &[], tags, width, palette);
    };
    let (glyph, role, words) = tool_end_marks(end);
    let hook_note = tags.note();
    let outcome = match (words.is_empty(), &hook_note) {
        (true, None) => String::new(),
        (false, None) => format!("  {words}"),
        (true, Some(note)) => note.clone(),
        (false, Some(note)) => format!("  {words}{note}"),
    };
    let time = took.words();
    let time = if time.is_empty() {
        time
    } else {
        format!("  {time}")
    };
    let size_part = format!(" {size}");
    let glyph_w = display_width(glyph);
    let shown_as = shown_name(name);
    let name_w = display_width(&shown_as);
    let size_w = display_width(&size_part);
    let outcome_w = display_width(&outcome);
    let time_w = display_width(&time);
    let (kept_size, time) = if glyph_w + name_w + size_w + outcome_w + time_w <= width {
        (size_part.as_str(), time)
    } else if glyph_w + name_w + size_w + outcome_w <= width {
        (size_part.as_str(), String::new())
    } else {
        ("", String::new())
    };
    let tail = tail_line(role, &outcome, &time, palette);
    let reserved = glyph_w + display_width(kept_size) + tail.width();
    let mut line = Line::styled(glyph, palette.style(role));
    line.append(&called(
        &Line::styled(&shown_as, palette.style(Role::Text).bold()),
        command
            .map(|command| target_line(name, command, palette))
            .as_ref(),
        width.saturating_sub(reserved),
        palette,
    ));
    if !kept_size.is_empty() {
        line.push_text(kept_size, palette.style(Role::Dim));
    }
    line.append(&tail);
    line
}

const FOLD_MIN_TARGET_ROOM: u16 = 4;

pub(crate) fn split_read_range(target: &str) -> (&str, Option<&str>) {
    let Some((path, rest)) = target.rsplit_once(':') else {
        return (target, None);
    };
    if path.is_empty() {
        return (target, None);
    }
    let Some((start, end)) = rest.split_once('–') else {
        return (target, None);
    };
    if !start.is_empty()
        && start.bytes().all(|b| b.is_ascii_digit())
        && end.bytes().all(|b| b.is_ascii_digit())
    {
        let suffix = target.get(path.len()..).unwrap_or_default();
        (path, Some(suffix))
    } else {
        (target, None)
    }
}

pub(crate) fn apply_read_range(target: &str, first: usize, last: usize) -> String {
    let (path, _) = split_read_range(target);
    format!("{path}:{first}–{last}")
}

pub(crate) fn is_open_ended_read_range(target: &str) -> bool {
    split_read_range(target)
        .1
        .is_some_and(|suffix| suffix.ends_with('–'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    text: String,
    href: Option<Arc<str>>,
}

impl Target {
    fn span(&self, palette: Palette) -> Span {
        Span::new(&self.text, palette.style(Role::Text)).with_arc_href(self.href.clone())
    }
}

fn unique_path_suffixes(tool: &str, raw: &[String]) -> Vec<Target> {
    let mut unique: Vec<(String, Option<String>)> = Vec::new();
    let mut hrefs = Vec::new();
    for entry in raw {
        let cleaned = clean(&exact(entry));
        let (path_part, range_part) = split_read_range(&cleaned);
        let normalized = if path_part == "/" {
            "/".to_owned()
        } else {
            path_part.trim_end_matches('/').to_owned()
        };
        if normalized.is_empty() {
            continue;
        }
        let key = (normalized, range_part.map(str::to_owned));
        if !unique.contains(&key) {
            unique.push(key);
            hrefs.push(link::of_tool(tool, entry));
        }
    }
    let segs: Vec<Vec<&str>> = unique
        .iter()
        .map(|(path, _)| {
            let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            if parts.is_empty() {
                vec![path.as_str()]
            } else {
                parts
            }
        })
        .collect();
    let mut out = Vec::with_capacity(unique.len());
    for (i, parts) in segs.iter().enumerate() {
        let mut keep = parts.len();
        for k in 1..=parts.len() {
            let suffix = parts.get(parts.len() - k..).unwrap_or(parts.as_slice());
            let collides = segs
                .iter()
                .enumerate()
                .any(|(j, other)| j != i && other != parts && other.ends_with(suffix));
            if !collides {
                keep = k;
                break;
            }
        }
        let chosen = parts.get(parts.len() - keep..).unwrap_or(parts.as_slice());
        let mut rendered = if chosen == ["/"] {
            "/".to_owned()
        } else {
            chosen.join("/")
        };
        if let Some((_, Some(range))) = unique.get(i) {
            rendered.push_str(range);
        }
        out.push(Target {
            text: rendered,
            href: hrefs.get(i).cloned().flatten(),
        });
    }
    out
}

fn parse_quoted_grep(target: &str) -> Option<(&str, Option<&str>)> {
    let rest = target.strip_prefix('"')?;
    let mut escaped = false;
    let mut close = None;
    for (idx, ch) in rest.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            close = Some(idx + 1);
            break;
        }
    }
    let end = close? + 1;
    let pattern = target.get(..end)?;
    let tail = target.get(end..).unwrap_or("").trim();
    if tail.is_empty() {
        return Some((pattern, None));
    }
    let after_in = tail.strip_prefix("in ")?.trim();
    let folder = after_in.split_whitespace().next().filter(|f| !f.is_empty());
    Some((pattern, folder))
}

fn grep_fold_targets(raw: &[String]) -> (Vec<Target>, Option<String>) {
    let cleaned: Vec<String> = raw
        .iter()
        .map(|entry| clean(&exact(entry)))
        .filter(|entry| !entry.is_empty())
        .collect();
    if cleaned.is_empty() {
        return (Vec::new(), None);
    }
    let parsed: Vec<(&str, Option<&str>)> = cleaned
        .iter()
        .filter_map(|entry| parse_quoted_grep(entry))
        .collect();
    if parsed.len() == cleaned.len() {
        let mut patterns: Vec<String> = Vec::new();
        for (pattern, _) in &parsed {
            if !patterns.iter().any(|seen| seen == pattern) {
                patterns.push((*pattern).to_owned());
            }
        }
        let first_folder = parsed.first().and_then(|(_, folder)| *folder);
        let shared = first_folder
            .filter(|folder| !folder.is_empty() && *folder != ".")
            .filter(|folder| {
                parsed
                    .iter()
                    .all(|(_, other)| other.as_deref() == Some(*folder))
            })
            .map(str::to_owned);
        let patterns = patterns
            .into_iter()
            .map(|text| Target { text, href: None })
            .collect();
        return (patterns, shared);
    }
    (unique_path_suffixes("grep", raw), None)
}

fn build_fold_line(
    prefix: &Line,
    targets: &[Target],
    dropped: usize,
    shared_in: Option<&str>,
    time: &str,
    palette: Palette,
) -> Line {
    let mut line = prefix.clone();
    if !targets.is_empty() {
        line.push_text("  ", Style::DEFAULT);
        for (idx, target) in targets.iter().enumerate() {
            if idx > 0 {
                line.push_text(" · ", palette.style(Role::Faint));
            }
            line.push(target.span(palette));
        }
        if dropped > 0 {
            line.push_text(&format!(" +{dropped}"), palette.style(Role::Dim));
        }
        if let Some(folder) = shared_in {
            line.push_text(" in ", palette.style(Role::Dim));
            line.push_text(folder, palette.style(Role::Text));
        }
    }
    if !time.is_empty() {
        line.push_text(time, palette.style(Role::Dim));
    }
    line
}

pub(crate) fn fold_row(
    tool: &str,
    targets: &[String],
    calls: u32,
    took_ms: u64,
    indent: u16,
    width: u16,
    palette: Palette,
) -> Line {
    let mut prefix = Line::new();
    if indent > 0 {
        prefix.push_known(" ".repeat(usize::from(indent)), Style::DEFAULT);
    }
    prefix.push_text("✓ ", palette.style(Role::Ok));
    prefix.push_text(&clean(tool), palette.style(Role::Text).bold());
    prefix.push_text(&format!(" ×{calls}"), palette.style(Role::Dim));

    let time = if took_ms >= 1_000 {
        format!("  {}", elapsed(took_ms))
    } else {
        String::new()
    };
    let (shown, shared_in) = if tool == "grep" {
        grep_fold_targets(targets)
    } else {
        (unique_path_suffixes(tool, targets), None)
    };
    if shown.is_empty() {
        let with_time = build_fold_line(&prefix, &[], 0, None, &time, palette);
        if with_time.width() <= width {
            return with_time;
        }
        return prefix.truncated(width);
    }

    let total = shown.len();
    for folder in [shared_in.as_deref(), None] {
        if folder.is_none() && shared_in.is_none() && total == 0 {
            break;
        }
        for keep in (1..=total).rev() {
            let kept = shown.get(..keep).unwrap_or(&[]);
            let line = build_fold_line(&prefix, kept, total - keep, folder, &time, palette);
            if line.width() <= width {
                return line;
            }
        }
        if shared_in.is_none() {
            break;
        }
    }

    let first = shown
        .first()
        .map_or_else(Line::new, |target| Line::from(target.span(palette)));
    let dropped = total.saturating_sub(1);
    let plus = if dropped > 0 {
        format!(" +{dropped}")
    } else {
        String::new()
    };
    let plus_w = display_width(&plus);
    let time_w = display_width(&time);

    let fixed_with_time = prefix
        .width()
        .saturating_add(2)
        .saturating_add(plus_w)
        .saturating_add(time_w);
    if !time.is_empty() && width >= fixed_with_time.saturating_add(FOLD_MIN_TARGET_ROOM) {
        let room = width - fixed_with_time;
        let mut line = prefix;
        line.push_text("  ", Style::DEFAULT);
        line.append(&first.truncated(room));
        if !plus.is_empty() {
            line.push_text(&plus, palette.style(Role::Dim));
        }
        line.push_text(&time, palette.style(Role::Dim));
        return line;
    }

    let no_time_whole = build_fold_line(
        &prefix,
        shown.get(..1).unwrap_or(&[]),
        dropped,
        None,
        "",
        palette,
    );
    if no_time_whole.width() <= width {
        return no_time_whole;
    }
    let fixed_no_time = prefix.width().saturating_add(2).saturating_add(plus_w);
    if width >= fixed_no_time.saturating_add(2) {
        let room = width - fixed_no_time;
        let mut line = prefix;
        line.push_text("  ", Style::DEFAULT);
        line.append(&first.truncated(room));
        if !plus.is_empty() {
            line.push_text(&plus, palette.style(Role::Dim));
        }
        return line;
    }
    if width >= prefix.width().saturating_add(4) {
        let room = width - prefix.width() - 2;
        let mut line = prefix;
        line.push_text("  ", Style::DEFAULT);
        line.append(&first.truncated(room));
        return line;
    }
    prefix.truncated(width)
}

pub(crate) fn reason_rows(reason: &Reason, width: u16, palette: Palette) -> Vec<Line> {
    if let Reason::Said { line: said } = reason
        && said.trim_end().contains('\n')
    {
        return said
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let mut row = Line::styled("  ", Style::DEFAULT);
                let text = clean(&line.replace('\t', "    "));
                row.push_text(text.trim_end(), palette.style(Role::Dim));
                row.truncated(width)
            })
            .collect();
    }
    vec![tool_reason(reason.forms(), width, palette)]
}

fn tool_reason<'a>(forms: impl IntoIterator<Item = &'a str>, width: u16, palette: Palette) -> Line {
    let dim = palette.style(Role::Dim);
    first_fitting(
        forms
            .into_iter()
            .filter(|form| !form.trim().is_empty())
            .map(|form| {
                let mut row = Line::styled("  ", Style::DEFAULT);
                row.push_text(&clean(form.trim()), dim);
                row
            }),
        width,
    )
}

pub(crate) fn reasoning_done(
    first_line: &str,
    lines: usize,
    took_ms: u64,
    estimate: Option<Tokens>,
    width: u16,
    palette: Palette,
) -> Line {
    let dim = palette.style(Role::Dim).italic();
    let mut line = Line::styled("· ", palette.style(Role::Faint));
    line.push_text(&thought_words(took_ms), dim);
    push_estimate(&mut line, estimate, width.saturating_sub(1), dim, palette);
    line.push_text(": ", dim);
    line.push_text(first_line.trim(), dim);
    if lines > 1 {
        line.push_text(&format!(" (+{} more)", lines - 1), palette.style(Role::Dim));
    }
    line.truncated(width)
}

fn thought_words(took_ms: u64) -> String {
    if took_ms < 1_000 {
        "thought".to_owned()
    } else {
        format!("thought for {}", elapsed(took_ms))
    }
}

// PIN(2026-12-13): design value (the user's, 2026-12-13), not a timing: ten rows of the newest text let a watcher
pub(crate) const THOUGHT_ROWS: usize = 10;
const THOUGHT_INDENT: u16 = 2;

pub(crate) const fn thought_room(rows: u16) -> usize {
    if rows <= 6 {
        0
    } else if rows <= 12 {
        2
    } else if rows <= 24 {
        4
    } else {
        THOUGHT_ROWS
    }
}

pub(crate) fn thought_rows(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    let dim = palette.style(Role::Dim).italic();
    let room = width.saturating_sub(THOUGHT_INDENT).max(1);
    text.split('\n')
        .filter(|line| !line.trim().is_empty())
        .flat_map(|line| wrap_words(&clean(line), room))
        .map(|row| {
            let mut line = Line::styled(&" ".repeat(usize::from(THOUGHT_INDENT)), Style::DEFAULT);
            line.push_text(&row, dim);
            line
        })
        .collect()
}

pub(crate) fn thought_head(
    took_ms: u64,
    earlier: usize,
    estimate: Option<Tokens>,
    width: u16,
    palette: Palette,
) -> Line {
    let dim = palette.style(Role::Dim).italic();
    let mut line = Line::styled("· ", palette.style(Role::Faint));
    line.push_text(&thought_words(took_ms), dim);
    let end = if earlier > 0 {
        width.saturating_sub(1)
    } else {
        width
    };
    push_estimate(&mut line, estimate, end, dim, palette);
    if earlier > 0 {
        let noun = if earlier == 1 { "line" } else { "lines" };
        line.push_text(
            &format!(" (+{earlier} earlier {noun})"),
            palette.style(Role::Dim),
        );
    }
    line.truncated(width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Attrs, Color, Depth, Theme};
    use std::collections::BTreeSet;
    use unicode_width::UnicodeWidthChar;

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    fn compaction_text(
        turns: u32,
        summary: Option<u64>,
        read: Option<u64>,
        width: u16,
    ) -> Vec<String> {
        compaction_text_of(turns, summary, read, KeptTurn::Answered, width)
    }

    fn compaction_text_of(
        turns: u32,
        summary: Option<u64>,
        read: Option<u64>,
        kept: KeptTurn,
        width: u16,
    ) -> Vec<String> {
        compaction_rows(
            turns,
            summary.map(Tokens),
            read.map(Tokens),
            kept,
            width,
            palette(),
        )
        .iter()
        .map(Line::plain)
        .collect()
    }

    const VERDICT: &str = "no errors, 240 frames in 4 s";

    fn checked_line() -> String {
        format!("checked: index.html opened in Chrome 160 headless: {VERDICT}")
    }

    #[test]
    fn a_check_line_wraps_under_its_first_column_and_the_verdict_at_its_end_is_on_screen_at_every_width()
     {
        for width in [100u16, 72, 60, 40] {
            let rows = check_rows(&checked_line(), width, palette());
            let text = plain_of(&rows);
            assert!(
                text[0].starts_with("· note: checked: index.html"),
                "{width} columns: the first row is a note: {text:?}"
            );
            assert!(
                rows.len() <= CHECK_ROWS && rows.iter().all(|row| row.width() <= width),
                "{width} columns: at most {CHECK_ROWS} rows, none wider than the screen: {text:?}"
            );
            for row in &text[1..] {
                assert!(
                    row.starts_with("        ") && !row.starts_with("         "),
                    "{width} columns: a continuation starts under the text's first column: {text:?}"
                );
            }
            let words = text
                .iter()
                .map(|row| row.trim_start_matches("· note: ").trim())
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                words.ends_with(VERDICT),
                "{width} columns: the verdict is whole at the end of the rows: {text:?}"
            );
        }
        let wide = check_rows(&checked_line(), 100, palette());
        assert_eq!(
            wide.len(),
            1,
            "where the line fits it is the one row a note was"
        );
    }

    #[test]
    fn a_check_line_is_dim_on_no_band_and_a_line_that_needs_more_than_three_rows_ends_in_an_ellipsis()
     {
        let rows = check_rows(&checked_line(), 40, palette());
        for span in rows.iter().flat_map(Line::spans) {
            assert_eq!(span.style().bg, Color::Default, "no band: {span:?}");
            if !span.text().trim().is_empty() && span.text() != "· " {
                assert_eq!(span.style(), palette().style(Role::Dim), "dim: {span:?}");
            }
        }
        let long = format!(
            "failing: world.html opened in Chrome 160 headless: {}",
            "1 console error: TypeError: Cannot read properties of undefined (reading 'x') at app.js:12 "
                .repeat(3)
        );
        let rows = plain_of(&check_rows(&long, 40, palette()));
        assert_eq!(rows.len(), CHECK_ROWS, "three rows and no more: {rows:?}");
        assert!(
            rows[CHECK_ROWS - 1].ends_with('…') && rows.iter().all(|row| row.chars().count() <= 40),
            "the last row says there is more, and every row fits: {rows:?}"
        );
        let escape = plain_of(&check_rows("checked: a\u{1b}[31mb", 40, palette()));
        assert!(
            !escape[0].contains('\u{1b}'),
            "no escape sequence reaches the terminal: {escape:?}"
        );
    }

    #[test]
    fn a_reason_row_is_dim_indented_under_the_tools_name_and_cut_to_the_width_with_an_ellipsis() {
        let row = tool_reason(["cp: cannot stat 'a'"], 40, palette());
        assert_eq!(
            row.plain(),
            "  cp: cannot stat 'a'",
            "two cells in: under the name, after the glyph's two"
        );
        assert!(
            row.spans()
                .iter()
                .filter(|span| !span.text().trim().is_empty())
                .all(|span| span.style() == palette().style(Role::Dim)),
            "dim, and on no surface: {row:?}"
        );
        let cut = tool_reason(
            ["cp: cannot stat 'a': No such file or directory"],
            20,
            palette(),
        );
        assert_eq!(cut.plain(), "  cp: cannot stat '…", "cut with an ellipsis");
        assert_eq!(cut.width(), 20, "to the width and no further");
        let padded = tool_reason(["  spaced out \t"], 40, palette());
        assert_eq!(padded.plain(), "  spaced out", "the line is trimmed");
        let escape = tool_reason(["bad \u{1b}]52;c;ZWNobw==\u{7} write"], 60, palette());
        assert!(
            !escape.plain().contains('\u{1b}') && !escape.plain().contains('\u{7}'),
            "no control byte reaches the terminal: {:?}",
            escape.plain()
        );
    }

    #[test]
    fn a_reason_with_a_shorter_form_is_the_one_that_fits_and_the_shortest_cut_below() {
        let short = "sandbox: commands can write only in the work folder and $TMPDIR";
        let shorter = "sandbox: commands can write only in the work folder";
        let forms = [short, shorter];
        for (width, row) in [
            (80, format!("  {short}")),
            (65, format!("  {short}")),
            (64, format!("  {shorter}")),
            (53, format!("  {shorter}")),
            (
                50,
                "  sandbox: commands can write only in the work fo…".to_owned(),
            ),
            (30, "  sandbox: commands can write…".to_owned()),
        ] {
            assert_eq!(
                tool_reason(forms, width, palette()).plain(),
                row,
                "{width} columns: the longer form where it fits, else the shorter one where it fits, else the shorter one cut with an ellipsis"
            );
        }
        for width in [80u16, 64, 30] {
            let row = tool_reason(forms, width, palette());
            assert!(
                row.spans()
                    .iter()
                    .filter(|span| !span.text().trim().is_empty())
                    .all(|span| span.style() == palette().style(Role::Dim)),
                "{width} columns: dim, on no surface, whichever form: {row:?}"
            );
        }
        assert_eq!(
            tool_reason([short, ""], 64, palette()).plain(),
            "  sandbox: commands can write only in the work folder and $TMPD…",
            "a blank form is none: the one there is is cut"
        );
    }

    #[test]
    fn the_compaction_rows_say_what_became_of_the_turns_and_shrink_in_whole_pieces() {
        let rule = |width: usize| format!("──┴{}", "─".repeat(width - 3));
        assert_eq!(
            compaction_text(9, Some(1_200), Some(84_000), 100),
            [
                rule(100),
                "  ╰─ compacted 9 turns · 1.2k summary · read 84k".to_owned()
            ],
            "the rule runs the width, as every other rule does; the counts are the engine's"
        );
        assert_eq!(
            compaction_text(1, Some(900), Some(84_000), 100)[1],
            "  ╰─ compacted 1 turn · 900 summary · read 84k",
            "one turn is not `1 turns`"
        );
        assert_eq!(
            compaction_text(9, None, Some(84_000), 100)[1],
            "  ╰─ compacted 9 turns · read 84k"
        );
        assert_eq!(
            compaction_text(9, Some(1_200), None, 100)[1],
            "  ╰─ compacted 9 turns · 1.2k summary"
        );
        assert_eq!(
            compaction_text(9, None, None, 100)[1],
            "  ╰─ compacted 9 turns"
        );
        let widths = |width| compaction_text(9, Some(1_200), Some(84_000), width)[1].clone();
        assert_eq!(
            widths(48),
            "  ╰─ compacted 9 turns · 1.2k summary · read 84k"
        );
        assert_eq!(widths(47), "  ╰─ compacted 9 turns · 1.2k summary");
        assert_eq!(widths(37), "  ╰─ compacted 9 turns · 1.2k summary");
        assert_eq!(widths(36), "  ╰─ compacted 9 turns");
        assert_eq!(widths(22), "  ╰─ compacted 9 turns");
        assert_eq!(widths(21), "  ╰─ compacted");
        assert_eq!(widths(14), "  ╰─ compacted");
        assert_eq!(compaction_text(9, None, None, 20)[0], rule(20));
        for width in 1..=100 {
            for row in compaction_text(9, Some(1_200), Some(84_000), width) {
                assert!(
                    display_width(&row) <= width,
                    "a row never passes its width ({width}): {row:?}"
                );
            }
        }
    }

    #[test]
    fn a_compaction_that_kept_an_unfinished_turn_says_so_and_names_the_next_step_in_whole_pieces() {
        let rows =
            |width| compaction_text_of(9, Some(1_200), Some(84_000), KeptTurn::Unfinished, width);
        assert_eq!(
            rows(100)[2],
            "     the last turn has no answer yet · send a message to go on",
            "the fact, then the step, under where the row above starts its words"
        );
        assert_eq!(
            rows(100).len(),
            3,
            "the rule, what became of the turns, and this"
        );
        assert_eq!(
            compaction_text(9, Some(1_200), Some(84_000), 100).len(),
            2,
            "a kept turn with its answer adds nothing"
        );
        assert_eq!(
            rows(62)[2],
            "     the last turn has no answer yet · send a message to go on"
        );
        assert_eq!(rows(61)[2], "     no answer yet · send a message to go on");
        assert_eq!(rows(44)[2], "     no answer yet · send a message to go on");
        assert_eq!(rows(43)[2], "     send a message to go on");
        assert_eq!(rows(28)[2], "     send a message to go on");
        assert_eq!(rows(27)[2], "     send a message");
        assert_eq!(rows(19)[2], "     send a message");
        assert_eq!(
            rows(18).len(),
            2,
            "narrower than the shortest form it draws none, not half of one"
        );
        for width in 1..=100 {
            for row in rows(width) {
                assert!(
                    display_width(&row) <= width,
                    "a row never passes its width ({width}): {row:?}"
                );
            }
        }
    }

    #[test]
    fn prompt_echo_wraps_and_indents() {
        let lines: Vec<String> = prompt_echo("one two three four\nsecond", 12, palette())
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(
            lines,
            ["› one two", "  three four", "  second"],
            "words wrap inside the indent; a newline starts a row"
        );
        let wide: Vec<String> = prompt_echo("한글한글한글", 8, palette())
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(
            wide,
            ["› 한글한", "  글한글"],
            "a long word is cut by cells, never through a wide character"
        );
    }

    #[test]
    fn a_refusal_wraps_and_keeps_every_word() {
        let rows: Vec<String> = refusal_rows(
            "context_full",
            "branch from an earlier turn or compact",
            20,
            palette(),
        )
        .iter()
        .map(Line::plain)
        .collect();
        assert_eq!(
            rows,
            [
                "refused:",
                "context_full —",
                "branch from an",
                "earlier turn or",
                "compact"
            ],
            "wrapped by words at 20 columns, none cut"
        );
        let wide: Vec<String> = refusal_rows("context_full", "compact", 80, palette())
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(
            wide,
            ["refused: context_full — compact"],
            "one row when it fits"
        );
    }

    #[test]
    fn fork_rows_shrink_by_pieces() {
        let at = |w| -> Vec<String> {
            fork_rows(2, ForkNote::Kept(Some(Tokens(12_400))), w, palette())
                .iter()
                .map(Line::plain)
                .collect()
        };
        let wide = at(100);
        assert!(
            wide[0].starts_with("──┬───") && wide[0].chars().count() == 100,
            "a rule with its branch point, as wide as the screen: {:?}",
            wide[0]
        );
        assert_eq!(
            wide[1], "  ╰─ branch from turn 2 · 12k cached",
            "the branch curls off and says where it starts and what the engine kept"
        );
        assert_eq!(at(30)[1], "  ╰─ branch from turn 2", "the note goes first");
        assert_eq!(at(15)[1], "  ╰─ branch @2", "then the words");
        assert_eq!(at(9)[1], "  ╰─ @2", "then only the turn");
        assert_eq!(
            at(2)[0],
            "┬",
            "a row too narrow for the rule keeps the point"
        );
        let shared: Vec<String> =
            fork_rows(1, ForkNote::Shares(Some(Tokens(4_800))), 60, palette())
                .iter()
                .map(Line::plain)
                .collect();
        assert_eq!(
            shared[1], "  ╰─ branch from turn 1 · shares 4.8k tokens",
            "an edit the person made knows what the branch shares, not what the engine kept"
        );
        for w in 0..100 {
            for row in fork_rows(5, ForkNote::Kept(Some(Tokens(12_400))), w, palette()) {
                assert!(row.width() <= w.max(1), "width {w}: the rule must fit");
            }
        }
    }

    fn opening_at(held: Held, width: u16, palette: Palette) -> Vec<Line> {
        splash(
            "qwen3.8-27b",
            "bloomery",
            "~/src/parser",
            held,
            width,
            palette,
        )
    }

    fn plain_of(rows: &[Line]) -> Vec<String> {
        rows.iter().map(Line::plain).collect()
    }

    fn cells_of(rows: &[Line]) -> Vec<Vec<(char, Style)>> {
        rows.iter()
            .map(|row| {
                row.spans()
                    .iter()
                    .flat_map(|span| span.text().chars().map(move |glyph| (glyph, span.style())))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_opening_draws_gleed_the_wordmark_and_what_serves_the_session() {
        let rows = plain_of(&opening_at(Held::Warm, 80, palette()));
        assert_eq!(
            rows,
            [
                "",
                "     ▗",
                "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
                "  ▟ ╺╺▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
                "  ▜   ▛   qwen3.8-27b ∙ bloomery ∙ ~/src/parser",
                "",
            ],
            "a blank row, Gleed's four rows with the wordmark beside the second and third and what serves under it, a blank row"
        );
        assert_eq!(
            plain_of(&opening_at(Held::Warm, SPLASH_COLS, palette()))[SERVED_ROW],
            "  ▜   ▛   qwen3.8-27b ∙ bloomery",
            "the folder goes first on the narrowest terminal that gets the drawing, and no piece before it"
        );
        for held in [Held::Empty, Held::Warm, Held::Cold, Held::Unknown] {
            for width in SPLASH_COLS..120 {
                for row in opening_at(held, width, palette()) {
                    assert!(
                        row.width() <= width,
                        "{held:?}, width {width}: every row fits"
                    );
                }
            }
        }
    }

    #[test]
    fn gleed_stands_in_the_pose_the_engines_state_names() {
        let want = [
            (
                Held::Empty,
                [
                    "",
                    "     ▗▘",
                    "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
                    "  ▟ ▗▗▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
                    "  ▜   ▛   qwen3.8-27b ∙ bloomery ∙ ~/src/parser",
                    "",
                ],
                "a new session holds nothing: Gleed is idle",
            ),
            (
                Held::Warm,
                [
                    "",
                    "     ▗",
                    "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
                    "  ▟ ╺╺▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
                    "  ▜   ▛   qwen3.8-27b ∙ bloomery ∙ ~/src/parser",
                    "",
                ],
                "a reopened session the engine can continue at once: Gleed is done, its eyes shut",
            ),
            (
                Held::Cold,
                [
                    "",
                    "     ▐",
                    "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
                    "  ▟ ▐▐▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
                    "  ▜   ▛   qwen3.8-27b ∙ bloomery ∙ ~/src/parser",
                    "",
                ],
                "a reopened session the engine must read again: Gleed waits, its eyes narrowed",
            ),
            (
                Held::Unknown,
                [
                    "",
                    "   ▝▖",
                    "   ▗▟ ▐   ▗▟▙▖▗▛▜▖▗▛▜▖▗▛▘ ▐▛▘",
                    "  ▟ ╺╺▙    ▐▐ ▝▙▟▘▐▐▐▐▝▙▟▘▗▟▐",
                    "  ▜   ▛   qwen3.8-27b ∙ bloomery ∙ ~/src/parser",
                    "",
                ],
                "a reopened session of unknown heat: Gleed is failed, no heat claimed",
            ),
        ];
        for (held, rows, why) in want {
            assert_eq!(plain_of(&opening_at(held, 80, palette())), rows, "{why}");
        }
        let planes: Vec<Vec<String>> = want
            .iter()
            .map(|(held, _, _)| plain_of(&opening_at(*held, 80, palette())))
            .collect();
        for (index, plane) in planes.iter().enumerate() {
            for other in planes.iter().skip(index + 1) {
                assert!(
                    plane != other,
                    "colour is not what tells these apart: their plain text differs"
                );
            }
        }
    }

    #[test]
    fn gleed_is_in_the_ember_and_a_failed_one_in_the_terminals_own_ink() {
        let ember = palette().heat(EMBER_HEAT);
        let cut = |style: Style| style.add(Attrs::REVERSE);
        let gleed_cells = |held: Held| -> Vec<(char, Style)> {
            cells_of(&opening_at(held, 80, palette()))
                .into_iter()
                .skip(1)
                .take(gleed::ROWS)
                .flat_map(|row| row.into_iter().take(WORD_COL))
                .filter(|(glyph, style)| *glyph != ' ' || style.attrs.contains(Attrs::REVERSE))
                .collect()
        };
        for held in [Held::Empty, Held::Warm, Held::Cold] {
            let cells = gleed_cells(held);
            assert!(
                cells.iter().all(|(_, style)| *style == ember
                    || *style == cut(ember)
                    || *style == Style::DEFAULT),
                "{held:?}: every cell of Gleed that is drawn is the ember or the ember cut out"
            );
            assert!(
                cells.iter().any(|(_, style)| *style == cut(ember))
                    && cells
                        .iter()
                        .any(|(glyph, style)| *glyph != ' ' && *style == ember),
                "{held:?}: the body is filled with the ember and the edge is ember glyphs"
            );
        }
        let failed = gleed_cells(Held::Unknown);
        assert!(
            failed
                .iter()
                .all(|(_, style)| *style == Style::DEFAULT || *style == cut(Style::DEFAULT)),
            "unknown heat: no cell of Gleed is in the ember, which would claim a heat"
        );
        assert!(
            failed
                .iter()
                .any(|(_, style)| *style == cut(Style::DEFAULT)),
            "unknown heat: the body is still filled, in the terminal's foreground"
        );
    }

    #[test]
    fn the_wordmark_is_in_bold_ember_at_every_pose() {
        for held in [Held::Empty, Held::Warm, Held::Cold, Held::Unknown] {
            let rows = cells_of(&opening_at(held, 80, palette()));
            let word: Vec<&(char, Style)> = rows
                .iter()
                .skip(WORD_ROW)
                .take(2)
                .flat_map(|row| row.iter().skip(WORD_COL))
                .filter(|(glyph, _)| *glyph != ' ')
                .collect();
            assert!(
                !word.is_empty()
                    && word.iter().all(|(_, style)| {
                        style.fg == palette().heat(EMBER_HEAT).fg
                            && style.attrs.contains(Attrs::BOLD)
                    }),
                "{held:?}: the wordmark is the ember in bold whatever Gleed's pose is"
            );
        }
    }

    #[test]
    fn gleed_keeps_its_shape_at_every_colour_depth_and_with_no_colour() {
        let plain = |depth| {
            plain_of(&opening_at(
                Held::Cold,
                80,
                Palette::new(Theme::Dark, depth),
            ))
        };
        for depth in [Depth::Ansi256, Depth::Ansi16, Depth::NoColor] {
            assert_eq!(
                plain(depth),
                plain(Depth::TrueColor),
                "{depth:?}: the glyphs are the same at every depth"
            );
            for theme in [Theme::Dark, Theme::Light] {
                let palette = Palette::new(theme, depth);
                let rows = cells_of(&opening_at(Held::Cold, 80, palette));
                let body: Vec<(char, Style)> = rows
                    .iter()
                    .skip(1)
                    .take(gleed::ROWS)
                    .flat_map(|row| row.iter().take(WORD_COL).copied())
                    .collect();
                assert!(
                    body.iter()
                        .any(|(_, style)| style.attrs.contains(Attrs::REVERSE)),
                    "{depth:?} {theme:?}: the body is filled by reverse video, an attribute every depth draws"
                );
                if depth == Depth::NoColor {
                    assert!(
                        rows.iter()
                            .flatten()
                            .all(|(_, style)| style.fg == Color::Default),
                        "{theme:?}: with no colour no cell sets one; the shape is the glyphs and the filled cells"
                    );
                }
            }
        }
    }

    #[test]
    fn a_terminal_narrower_than_the_drawing_gets_the_one_row_header_and_no_gleed() {
        let narrow = header(
            "qwen3.8-27b",
            "bloomery",
            "~/src/parser",
            SPLASH_COLS - 1,
            palette(),
        );
        assert_eq!(
            narrow.plain(),
            "tongs  qwen3.8-27b ∙ bloomery",
            "one row, the wordmark in text and the pieces that fit"
        );
        assert!(
            narrow
                .spans()
                .iter()
                .all(|span| !span.style().attrs.contains(Attrs::REVERSE)),
            "no cell of the header is filled: Gleed is not drawn"
        );
    }

    fn literal_glyphs(source: &str) -> BTreeSet<char> {
        let code = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or_default();
        let mut glyphs = BTreeSet::new();
        for line in code.lines() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let mut in_string = false;
            let mut escaped = false;
            let mut previous = '\0';
            for c in line.chars() {
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        in_string = false;
                    }
                } else if c == '"' {
                    in_string = true;
                } else if c == '/' && previous == '/' {
                    break;
                }
                if !c.is_ascii() {
                    glyphs.insert(c);
                }
                previous = c;
            }
        }
        glyphs
    }

    fn is_narrow(glyph: char) -> bool {
        glyph.width() == Some(1) && glyph.width_cjk() == Some(1)
    }

    const STILL_AMBIGUOUS: [(&str, &str); 24] = [
        ("title.rs", "·●"),
        ("approval.rs", "·…↑↓─│╭╰"),
        ("cards.rs", "·×–─┬┴╰○◐"),
        ("command.rs", "·…"),
        ("inspect.rs", "→"),
        ("mcp_call.rs", "·"),
        ("jobs.rs", "·…↑↓"),
        ("layout.rs", "…↑"),
        ("markdown.rs", "•─▎▏"),
        ("mention.rs", "·…"),
        ("menu.rs", "↑↓"),
        ("meter.rs", "·—█"),
        ("permission.rs", "·"),
        ("sessions.rs", "·↑↓○●"),
        ("shell.rs", "·…"),
        ("slash/rows.rs", "·—…"),
        ("status.rs", "·—•…─●"),
        ("stop_check.rs", "…"),
        ("opening.rs", "▀▄█▌"),
        ("todo.rs", "·●—…"),
        ("text.rs", "…"),
        ("tree.rs", "·…↑↓─│└├○●"),
        ("view.rs", "·…←↑→▍●"),
        ("width.rs", "…"),
    ];

    fn source_files(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .expect("the source directory is readable")
            .map(|entry| entry.expect("a directory entry").path())
            .collect();
        entries.sort();
        for path in entries {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if path.is_dir() {
                if name != "tests" {
                    source_files(root, &path, out);
                }
            } else if path.extension().is_some_and(|ext| ext == "rs") && name != "tests.rs" {
                let rel = path.strip_prefix(root).expect("under the root");
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }

    #[test]
    fn no_card_draws_an_ambiguous_or_wide_glyph_it_has_not_named() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        source_files(&root, &root, &mut files);
        assert!(files.len() > 20, "the walk found the interface's source");
        for (file, _) in STILL_AMBIGUOUS {
            assert!(
                files.iter().any(|f| f == file),
                "`{file}` is named but is not a source file"
            );
        }
        for file in &files {
            let source = std::fs::read_to_string(root.join(file)).expect("a source file reads");
            let drawn = literal_glyphs(&source);
            let named: Vec<char> = STILL_AMBIGUOUS
                .iter()
                .filter(|(name, _)| name == file)
                .flat_map(|(_, glyphs)| glyphs.chars())
                .collect();
            for glyph in &drawn {
                assert!(
                    is_narrow(*glyph) || named.contains(glyph),
                    "{file}: U+{:04X} `{glyph}` is East Asian Ambiguous or Wide: a terminal set to wide ambiguous glyphs \
                     draws it two cells wide and breaks the row; draw it from the narrow set (`▖▗▘▝▚▞▙▛▜▟▐░╸╺∙`) or \
                     name it for this file in STILL_AMBIGUOUS",
                    u32::from(*glyph)
                );
            }
            for glyph in &named {
                assert!(
                    glyph.width() == Some(1) && glyph.width_cjk() == Some(2),
                    "{file}: `{glyph}` is named as Ambiguous but is not"
                );
                assert!(
                    drawn.contains(glyph),
                    "{file}: `{glyph}` is named but the file does not draw it: take it off the list"
                );
            }
        }
    }

    #[test]
    fn the_opening_draws_only_glyphs_one_cell_wide_in_every_terminal() {
        let long = "m".repeat(200);
        for held in [Held::Empty, Held::Warm, Held::Cold, Held::Unknown] {
            for width in display_width(WORDMARK)..=120 {
                for (model, engine, folder) in [
                    ("qwen3.8-27b", "bloomery", "~/src/parser"),
                    (long.as_str(), "bloomery", "~/src/parser"),
                ] {
                    let rows: Vec<Line> = match opening_form(width) {
                        Opening::Drawing => splash(model, engine, folder, held, width, palette()),
                        Opening::Header => vec![header(model, engine, folder, width, palette())],
                    };
                    for (index, row) in rows.iter().enumerate() {
                        for glyph in row.plain().chars() {
                            assert!(
                                is_narrow(glyph),
                                "{held:?}, width {width}, row {index}: U+{:04X} `{glyph}` is not one cell wide in every terminal",
                                u32::from(glyph)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_header_names_what_serves_and_keeps_the_wordmark() {
        let at = |w| header("qwen3.8-27b", "bloomery", "~/src/parser", w, palette());
        assert_eq!(
            at(80).plain(),
            "tongs  qwen3.8-27b ∙ bloomery ∙ ~/src/parser",
            "the wordmark, the model, the engine, the folder"
        );
        assert_eq!(
            at(30).plain(),
            "tongs  qwen3.8-27b ∙ bloomery",
            "the folder goes first"
        );
        assert_eq!(at(6).plain(), "tongs", "the wordmark stays");
    }

    #[test]
    fn a_stopped_answer_is_marked_in_whole_pieces() {
        let at = |w| stopped_line(2_400, None, true, w, palette()).plain();
        assert_eq!(
            at(80),
            "◌ stopped after 2s · the answer above is partial",
            "what happened and what the text above is"
        );
        assert_eq!(at(30), "◌ stopped after 2s · partial", "shorter");
        assert_eq!(at(10), "◌ stopped", "the fact alone");
        let cut = |w| stopped_line(3_100, Some("length limit"), true, w, palette()).plain();
        assert_eq!(
            cut(80),
            "◌ cut short after 3s · length limit · the answer above is partial",
            "a cut answer says what cut it, calmly"
        );
        assert_eq!(cut(50), "◌ cut short after 3s · length limit · partial");
        assert_eq!(cut(30), "◌ cut short after 3s · partial");
        assert_eq!(cut(12), "◌ cut short");
        assert_eq!(
            stopped_line(640, None, true, 80, palette()).plain(),
            "◌ stopped · the answer above is partial",
            "under a second there is no honest time to give"
        );
        assert_eq!(
            stopped_line(2_400, Some("length limit"), false, 80, palette()).plain(),
            "◌ cut short after 2s · length limit",
            "with no answer text above, nothing is said about one"
        );
    }

    #[test]
    fn a_switch_says_where_and_what_it_costs_in_whole_pieces() {
        // RE-PIN(2026-12-12): The price's "about" mark is `~` where it was `≈`, which is East Asian Ambiguous: one cell
        // in every terminal now. The words and both numbers are the same, so the pieces shrink as before.
        let cold = Price {
            reread: Some(Tokens(14_000)),
            kept: None,
            seconds: Some(7),
        };
        let at = |width| switched_line(4, "fix parser", cold, width, palette()).plain();
        assert_eq!(
            at(80),
            "↪ switched to turn 4 · fix parser · next turn reloads up to 14k ~ 7 s"
        );
        assert_eq!(
            at(54),
            "↪ switched to turn 4 · fix parser · reloads up to 14k"
        );
        assert_eq!(at(44), "↪ switched to turn 4 · reloads up to 14k");
        assert_eq!(at(22), "↪ switched to turn 4");
        assert_eq!(at(10).chars().last(), Some('…'), "cut, and says so");
        let warm = Price {
            reread: Some(Tokens(0)),
            kept: None,
            seconds: None,
        };
        assert_eq!(
            switched_line(2, "plan", warm, 80, palette()).plain(),
            "↪ switched to turn 2 · plan · cached: nothing to reload",
            "a move inside what the engine holds is free, and says so"
        );
        assert_eq!(
            switched_line(2, "plan", Price::default(), 80, palette()).plain(),
            "↪ switched to turn 2 · plan",
            "no reuse fact: no number, no claim it is free, and no word a person cannot act on"
        );
    }

    #[test]
    fn a_card_head_names_the_command_and_gives_up_its_words_before_its_name() {
        let head = |echoed, width| {
            card_head("stats", "speed of the last run", echoed, width, palette()).plain()
        };
        assert_eq!(head(false, 60), "/stats · speed of the last run");
        assert_eq!(head(false, 29), "/stats");
        assert_eq!(head(false, 4).chars().last(), Some('…'), "cut, and says so");
        assert_eq!(
            head(true, 60),
            "speed of the last run",
            "under the echo of the command the head is words alone"
        );
        assert_eq!(
            head(true, 14),
            "speed of the…",
            "and gives way at a word, not inside one"
        );
    }

    #[test]
    fn a_switch_says_warm_where_the_session_list_does_for_every_price() {
        for reread in [None, Some(0), Some(1_000), Some(5_000)] {
            for kept in [None, Some(0), Some(1_000), Some(5_000), Some(9_000)] {
                let price = Price {
                    reread: reread.map(Tokens),
                    kept: kept.map(Tokens),
                    seconds: Some(3),
                };
                let said = switched_line(2, "plan", price, 120, palette()).plain();
                assert_eq!(
                    said.contains("cached"),
                    price.held() == Held::Warm,
                    "{price:?}: the line says `{said}`, the price is {:?}",
                    price.held()
                );
            }
        }
    }

    #[test]
    fn a_move_s_first_request_says_what_it_re_read_beside_the_quote_in_whole_pieces() {
        let read = |what, reread, quoted: Option<u64>| MoveRead {
            what,
            reread: Tokens(reread),
            quoted: quoted.map(Tokens),
        };
        let switch = read(MoveKind::Switch, 21, Some(874));
        let at = |width| move_read_row(switch, width, palette()).plain();
        assert_eq!(at(80), "↪ the switch reloaded 21 · quoted up to 874");
        assert_eq!(at(43), "↪ the switch reloaded 21 · quoted up to 874");
        assert_eq!(at(42), "↪ the switch reloaded 21", "the quote goes first");
        assert_eq!(at(22), "↪ reloaded 21", "then the move's word");
        assert_eq!(at(13), "↪ reloaded 21");
        assert_eq!(at(8).chars().last(), Some('…'), "cut, and says so");
        let words: Vec<String> = [
            read(MoveKind::Branch, 3_163, None),
            read(MoveKind::Retry, 0, None),
            read(MoveKind::Resume, 12_400, Some(0)),
        ]
        .into_iter()
        .map(|read| move_read_row(read, 80, palette()).plain())
        .collect();
        assert_eq!(
            words,
            [
                "↪ the branch reloaded 3.2k",
                "↪ the retry reloaded 0",
                "↪ the resume reloaded 12k · quoted cached",
            ],
            "each move by its word; no quote says nothing of one; a zero quote is the card's \"cached\""
        );
    }

    #[test]
    fn resume_card_says_warm_or_cold() {
        // RE-PIN(2026-12-12): for the price's "about" mark, `~` where it was `≈`, one cell in every terminal.
        // 2026-12-11: the card says both numbers whatever the word, and the word is `Price::held`'s (warm while the
        // engine keeps at least what it may read again). On main the word asked only whether anything was left to
        // re-read, so a live-append:1 server (which re-reads its slack, always 1 or more) read cold with the whole
        // session in its slot.
        let card =
            |turns: u32, kept: u64, reread: u64, seconds: Option<u32>, width: u16| -> Vec<String> {
                resume_card(
                    turns,
                    Some(Tokens(kept)),
                    Some(Tokens(reread)),
                    seconds,
                    width,
                    palette(),
                )
                .iter()
                .map(Line::plain)
                .collect()
            };
        let warm = card(12, 8_800, 0, None, 60);
        assert_eq!(
            warm,
            [
                "↺ resumed · 12 turns",
                "  cached · 8.8k tokens ready, nothing to reload"
            ],
            "a warm engine says what it keeps and that nothing is read again"
        );
        let cold = card(1, 0, 14_000, Some(6), 60);
        assert_eq!(
            cold,
            [
                "↺ resumed · 1 turn",
                "  not cached · 0 tokens ready, reload up to 14k (~ 6 s)"
            ],
            "a cold engine says what it keeps, what it reads again and how long"
        );
        let slack = card(4, 2_200, 22, None, 60);
        assert_eq!(
            slack,
            [
                "↺ resumed · 4 turns",
                "  cached · 2.2k tokens ready, reload up to 22"
            ],
            "a tail read again against a long kept prefix is warm"
        );
        assert_eq!(
            card(4, 22, 22, None, 60).get(1).map(String::as_str),
            Some("  cached · 22 tokens ready, reload up to 22"),
            "kept equals the re-read bound: warm"
        );
        assert_eq!(
            card(4, 21, 22, None, 60).get(1).map(String::as_str),
            Some("  not cached · 21 tokens ready, reload up to 22"),
            "kept one under the re-read bound: cold"
        );
        assert_eq!(
            card(4, 300, 14_000, None, 60).get(1).map(String::as_str),
            Some("  not cached · 300 tokens ready, reload up to 14k"),
            "a little kept under a lot read again is cold"
        );
        let narrow = card(4, 2_200, 22, Some(1), 40);
        assert_eq!(
            narrow.get(1).map(String::as_str),
            Some("  cached · 2.2k ready, reload up to 22"),
            "at 40 cells both numbers stay: {narrow:?}"
        );
        let tighter = card(4, 2_200, 22, Some(1), 34);
        assert_eq!(
            tighter.get(1).map(String::as_str),
            Some("  cached"),
            "where both numbers do not fit the word is said alone, never one number without the other: {tighter:?}"
        );
        let unknown: Vec<String> = resume_card(3, None, None, None, 60, palette())
            .iter()
            .map(Line::plain)
            .collect();
        // RE-PIN(2026-12-16): the card read `↺ resumed · 3 turns` over `  engine state unknown` on every resume of an
        // engine with no reuse rule. FAIL-first: red against that second row.
        assert_eq!(
            unknown,
            ["↺ resumed · 3 turns"],
            "no reuse fact: the head alone, no number and no word about what is not known"
        );
    }

    #[test]
    fn tool_line_keeps_exit_and_time_when_the_command_is_cut() {
        let line = tool_done(
            "shell",
            Some("cargo test --workspace --all-features"),
            &ToolEnd::Outcome(ToolOutcome::Done { exit: Some(101) }),
            Took::Clock(3_200),
            &[],
            30,
            palette(),
        );
        assert_eq!(
            line.plain(),
            "✗ shell cargo t…  exit 101  3s",
            "the command is cut, the outcome is not"
        );
        assert!(line.width() <= 30, "and it fits");
        let done = ToolEnd::Outcome(ToolOutcome::Done { exit: None });
        let ok = tool_done("read", None, &done, Took::Clock(400), &[], 20, palette());
        assert_eq!(
            ok.plain(),
            "✓ read",
            "under a second on the UI's own clock (80 ms ticks) shows no time"
        );
        let quick = tool_done("read", None, &done, Took::Measured(12), &[], 20, palette());
        assert_eq!(
            quick.plain(),
            "✓ read  12 ms",
            "a time the core measured shows in ms"
        );
        let instant = tool_done("read", None, &done, Took::Measured(0), &[], 20, palette());
        assert_eq!(
            instant.plain(),
            "✓ read  <1 ms",
            "under a whole millisecond is less than one, never zero"
        );
        let cut = tool_done(
            "shell",
            Some("sleep 9"),
            &ToolEnd::Outcome(ToolOutcome::Interrupted),
            Took::Clock(2_000),
            &[],
            40,
            palette(),
        );
        assert_eq!(
            cut.plain(),
            "◐ shell sleep 9  interrupted  2s",
            "a call the turn outlived says so"
        );
    }

    #[test]
    fn an_mcp_call_reads_as_its_server_its_tool_and_its_arguments() {
        let done = ToolEnd::Outcome(ToolOutcome::Done { exit: None });
        let row = |arguments: &str, width: u16| {
            let took = Took::Measured(420);
            tool_done(
                "mcp__files__search",
                Some(arguments),
                &done,
                took,
                &[],
                width,
                palette(),
            )
            .plain()
        };
        assert_eq!(
            row(r#"{"query":"an unclosed bracket"}"#, 80),
            "✓ files · search an unclosed bracket  420 ms"
        );
        assert_eq!(
            row(r#"{"query":"an unclosed bracket","limit":5}"#, 80),
            "✓ files · search query: an unclosed bracket · limit: 5  420 ms"
        );
        assert_eq!(
            row(r#"{"query":"an unclosed bracket","limit":5}"#, 45),
            "✓ files · search query: an unclosed …  420 ms",
            "what does not fit is cut with a mark, never left out in silence"
        );
        assert_eq!(row("{}", 80), "✓ files · search  420 ms");
    }

    #[test]
    fn a_failed_call_colours_its_outcome_and_leaves_its_time_dim() {
        let end = ToolEnd::Outcome(ToolOutcome::Done { exit: Some(1) });
        let took = Took::Measured(840);
        let plain = tool_done("shell", Some("make"), &end, took, &[], 60, palette());
        let tags = HookTags::default();
        let sized = tool_done_sized(
            "edit",
            Some("a.rs"),
            Some("+1 -1"),
            &end,
            took,
            tags,
            60,
            palette(),
        );
        for row in [plain, sized] {
            let style = |text: &str| {
                row.spans()
                    .iter()
                    .find(|span| span.text().contains(text))
                    .map(Span::style)
            };
            assert_eq!(style("exit 1"), Some(palette().style(Role::Error)));
            assert_eq!(
                style("840 ms"),
                Some(palette().style(Role::Dim)),
                "the time of a failed call is no part of what went wrong: {row:?}"
            );
        }
    }

    #[test]
    fn only_a_call_that_ran_and_succeeded_gets_the_check() {
        let row = |outcome: ToolOutcome, took: Took| {
            let line = tool_done(
                "shell",
                Some("make"),
                &ToolEnd::Outcome(outcome),
                took,
                &[],
                60,
                palette(),
            );
            let role = line.spans().first().map(crate::text::Span::style);
            (line.plain(), role)
        };
        let cases = [
            (
                ToolOutcome::Done { exit: Some(0) },
                Took::Measured(1_500),
                "✓ shell make  1s",
                Role::Ok,
            ),
            (
                ToolOutcome::Done { exit: Some(2) },
                Took::Measured(40),
                "✗ shell make  exit 2  40 ms",
                Role::Error,
            ),
            (
                ToolOutcome::Failed {
                    name: "timeout".to_owned(),
                },
                Took::Measured(30_000),
                "! shell make  failed: timeout  30s",
                Role::Error,
            ),
            (
                ToolOutcome::Rejected,
                Took::None,
                "⊘ shell make  rejected",
                Role::Warn,
            ),
            (
                ToolOutcome::Cancelled,
                Took::Clock(2_000),
                "◌ shell make  cancelled  2s",
                Role::Dim,
            ),
            (
                ToolOutcome::Interrupted,
                Took::Clock(2_000),
                "◐ shell make  interrupted  2s",
                Role::Cold,
            ),
            (
                ToolOutcome::NotRun,
                Took::None,
                "○ shell make  not run",
                Role::Dim,
            ),
        ];
        let mut glyphs = Vec::new();
        for (outcome, took, text, role) in cases {
            let (plain, style) = row(outcome, took);
            assert_eq!(plain, text);
            assert_eq!(
                style,
                Some(palette().style(role)),
                "{text}: its glyph's colour"
            );
            glyphs.push(plain.chars().next());
        }
        let unique: std::collections::BTreeSet<_> = glyphs.iter().collect();
        assert_eq!(unique.len(), glyphs.len(), "each ending has its own glyph");
    }

    #[test]
    fn reasoning_collapses_to_its_first_line() {
        assert_eq!(
            reasoning_done("so the answer is 4", 5, 3_100, None, 60, palette()).plain(),
            "· thought for 3s: so the answer is 4 (+4 more)",
            "the first line, and how much was folded"
        );
    }

    #[test]
    fn a_thought_is_dim_italic_indented_wrapped_at_words_and_without_blank_rows() {
        let text = "First line of the thought.\n\nsecond line that is long enough to wrap on a narrow screen by words\nthird";
        let rows = thought_rows(text, 40, palette());
        let plain: Vec<String> = rows.iter().map(Line::plain).collect();
        assert_eq!(
            plain,
            [
                "  First line of the thought.",
                "  second line that is long enough to",
                "  wrap on a narrow screen by words",
                "  third"
            ],
            "two cells in, wrapped at words, the blank line drawn none: {plain:?}"
        );
        for row in &rows {
            assert!(row.width() <= 40, "{row:?}");
            for span in row
                .spans()
                .iter()
                .filter(|span| !span.text().trim().is_empty())
            {
                let style = span.style();
                assert_eq!(style.fg, palette().style(Role::Dim).fg, "dim: {row:?}");
                assert!(style.attrs.contains(Attrs::ITALIC), "italic: {row:?}");
            }
        }
        assert!(
            thought_rows(
                "한글 생각은 두 칸씩 차지하는 글자로 길게 쓰여도 글자 경계에서 잘리지 않습니다",
                20,
                palette()
            )
            .iter()
            .all(|row| row.width() <= 20),
            "wide glyphs are not cut"
        );
        assert_eq!(thought_room(7), 2, "at most two rows at 12 rows or fewer");
        assert_eq!(thought_room(6), 0, "the head row alone at 6 or fewer");
        assert_eq!(thought_room(24), 4);
        assert_eq!(thought_room(25), THOUGHT_ROWS);
        assert_eq!(
            thought_head(3_100, 0, None, 60, palette()).plain(),
            "· thought for 3s",
            "nothing left out, nothing said of it"
        );
        assert_eq!(
            thought_head(3_100, 12, None, 60, palette()).plain(),
            "· thought for 3s (+12 earlier lines)",
            "what the scrollback left out is said"
        );
        assert_eq!(
            thought_head(400, 0, None, 60, palette()).plain(),
            "· thought"
        );
    }

    #[test]
    fn fold_row_disambiguates_paths_deduplicates_and_truncates_with_plus_k() {
        let targets: Vec<String> = [
            "crates/tongs-core/src/tools/files.rs",
            "crates/tongs-core/src/tools/cx.rs",
            "crates/tongs-core/tests/tools_suite/files.rs",
            "crates/tongs-core/src/tools/files.rs",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let wide = fold_row("read", &targets, 4, 420, 0, 100, palette());
        assert_eq!(
            wide.plain(),
            "✓ read ×4  tools/files.rs · cx.rs · tools_suite/files.rs",
            "duplicate target listed once, colliding basenames disambiguated, sub-second time omitted"
        );

        let narrow = fold_row("read", &targets, 4, 1_500, 0, 40, palette());
        assert!(narrow.width() <= 40, "fits 40 cols: {}", narrow.plain());
        assert_eq!(
            narrow.plain(),
            "✓ read ×4  tools/files.rs · cx.rs +1  1s",
            "whole targets drop behind +K and total >= 1s keeps time"
        );

        let tight = fold_row("read", &targets, 4, 1_500, 0, 20, palette());
        assert!(tight.width() <= 20, "fits 20 cols: {}", tight.plain());
        assert!(
            tight.plain().starts_with("✓ read ×4  ") && tight.plain().contains('…'),
            "glyph, name and ×N stay whole while first target cuts with ellipsis: {}",
            tight.plain()
        );
    }

    #[test]
    fn fold_row_handles_quoted_grep_patterns_and_shared_folder() {
        let same: Vec<String> = [
            "\"foo\" in crates",
            "\"bar\" in crates",
            "\"foo\" in crates",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let row = fold_row("grep", &same, 3, 250, 0, 80, palette());
        assert_eq!(
            row.plain(),
            "✓ grep ×3  \"foo\" · \"bar\" in crates",
            "shared grep folder appears once after deduplicated patterns"
        );

        let diff: Vec<String> = ["\"foo\" in crates", "\"bar\" in tests"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let row = fold_row("grep", &diff, 2, 250, 0, 80, palette());
        assert_eq!(
            row.plain(),
            "✓ grep ×2  \"foo\" · \"bar\"",
            "differing folders omit the trailing in <folder>"
        );
    }

    fn link_of(line: &Line, text: &str) -> Option<String> {
        let span = line.spans().iter().find(|span| span.text() == text);
        span.unwrap_or_else(|| panic!("{text:?} in {:?}", line.plain()))
            .href()
            .map(str::to_owned)
    }

    #[test]
    fn a_file_a_tool_worked_on_is_a_link_on_its_row_and_a_command_or_a_pattern_is_none() {
        let done = ToolEnd::Outcome(ToolOutcome::Done { exit: None });
        let row = |tool: &str, target: &str, width| {
            tool_done(tool, Some(target), &done, Took::None, &[], width, palette())
        };
        assert_eq!(
            link_of(&row("edit", "docs/a b.md", 60), "docs/a b.md").as_deref(),
            Some("file:docs/a%20b.md")
        );
        assert_eq!(
            link_of(
                &row("read", "/etc/a%20b:3\u{2013}9", 60),
                "/etc/a%20b:3\u{2013}9"
            )
            .as_deref(),
            Some("file:///etc/a%2520b#L3"),
            "a tool's path is the file's name as it is, not a written address"
        );
        let cut = row("write", "docs/a_rather_long_name.md", 24);
        assert!(
            cut.spans()
                .iter()
                .any(|span| span.href() == Some("file:docs/a_rather_long_name.md")),
            "a name that was cut still leads to the whole path: {cut:?}"
        );
        for (tool, target) in [
            ("shell", "docs/a.md"),
            ("grep", "\"x\" in src"),
            ("read", "~/a.md"),
            ("mcp__x__read", "a.md"),
        ] {
            assert_eq!(link_of(&row(tool, target, 60), target), None, "{tool}");
        }
    }

    #[test]
    fn a_folded_row_links_each_short_name_to_its_whole_path() {
        let targets = [
            "src/chat/map.rs".to_owned(),
            "docs/a.md:3\u{2013}9".to_owned(),
        ];
        let row = fold_row("read", &targets, 2, 0, 0, 80, palette());
        assert_eq!(
            link_of(&row, "map.rs").as_deref(),
            Some("file:src/chat/map.rs")
        );
        assert_eq!(
            link_of(&row, "a.md:3\u{2013}9").as_deref(),
            Some("file:docs/a.md#L3")
        );
        let narrow = fold_row("read", &targets, 2, 0, 0, 18, palette());
        assert!(
            narrow
                .spans()
                .iter()
                .any(|span| span.href() == Some("file:src/chat/map.rs")),
            "{narrow:?}"
        );
    }

    #[test]
    fn note_row_cuts_work_folder_path_and_words_at_boundaries() {
        let path_note =
            "the work folder is /Users/alice/workspace/tongs/humpback; the system is macos";
        let cut_mid_segment = note_row(path_note, 54, palette());
        assert!(
            cut_mid_segment.width() <= 54,
            "fits 54 cols: {}",
            cut_mid_segment.plain()
        );
        assert_eq!(
            cut_mid_segment.plain(),
            "· note: the work folder is /Users/alice/workspace/…",
            "cuts mid-segment path at slash boundary with ellipsis"
        );
        let cut_at_slash = note_row(path_note, 56, palette());
        assert!(
            cut_at_slash.width() <= 56,
            "fits 56 cols: {}",
            cut_at_slash.plain()
        );
        assert_eq!(
            cut_at_slash.plain(),
            "· note: the work folder is /Users/alice/workspace/tongs…",
            "keeps complete segment when next character is slash"
        );

        let word_note =
            "the work folder is /work; the system is linux x86_64; commands run with sh";
        let cut_word = note_row(word_note, 66, palette());
        assert!(cut_word.width() <= 66, "fits 66 cols: {}", cut_word.plain());
        assert_eq!(
            cut_word.plain(),
            "· note: the work folder is /work; the system is linux x86_64…",
            "cuts at word boundary and trims trailing semicolon"
        );
    }

    #[test]
    fn a_row_with_no_room_for_what_was_called_says_that_it_left_it_out() {
        let target = r#"{"title":"error recovery"}"#;
        let name = "mcp__github__create_issue";
        let ends = [
            ToolEnd::Outcome(ToolOutcome::Done { exit: None }),
            ToolEnd::Outcome(ToolOutcome::Failed {
                name: "mcp_timeout".to_owned(),
            }),
            ToolEnd::Outcome(ToolOutcome::DeniedByHook {
                hook: "guard".to_owned(),
                reason: Some("not in a public repository".to_owned()),
            }),
        ];
        for width in 30..=100 {
            for end in &ends {
                for size in [None, Some("+3 −1")] {
                    let row = tool_done_sized(
                        name,
                        Some(target),
                        size,
                        end,
                        Took::Measured(1_200),
                        HookTags::default(),
                        width,
                        palette(),
                    );
                    let text = row.plain();
                    assert!(row.width() <= width, "{width} columns: {text:?}");
                    let called = text.split("denied by").next().unwrap_or("");
                    assert!(
                        called.contains("error recovery") || called.contains('…'),
                        "{width} columns: nothing says the arguments were left out: {text:?}"
                    );
                }
            }
        }
    }
}
