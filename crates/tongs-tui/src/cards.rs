//! The transcript's furniture: the lines that are not the model's prose. The header, the prompt echo, the fork rule,
//! the resume card, what a move's first request re-read, a finished tool call, a collapsed reasoning and the mark of a
//! stopped answer. Each is a pure
//! function of its facts and a width; at every width it shrinks in whole pieces and keeps what a person needs (the
//! exit code, the turn number).

use crate::event::{MoveKind, Price, Tokens, ToolOutcome};
use crate::meter::{at_most, format_tokens};
use crate::status::elapsed;
use crate::style::{EMBER_HEAT, Palette, Role, Style};
use crate::text::Line;
use crate::width::{clean, display_width, wrap_words};

/// The wordmark.
const WORDMARK: &str = "tongs";
/// Ticks from the header's arrival to its commit: the opening's last letter is the ember by then (the wordmark's last
/// starts on tick 11 and ignites for seven), and the one-row header's well before.
pub(crate) const HEADER_TICKS: u64 = 18;
/// The heat of a letter over the ticks after it starts: up through the scale to white heat, back down to the ember.
const IGNITION: [u8; 7] = [1, 2, 3, 5, 6, 6, 5];

/// The session's header: `tongs  <model> · <engine> · <folder>`. The wordmark heats letter by letter `tick` ticks
/// after the header arrived (`None`: settled, the ember); the rest is there from the first frame. Pieces drop from
/// the right as the row narrows; the wordmark stays.
pub(crate) fn header(
    model: &str,
    engine: &str,
    folder: &str,
    tick: Option<u64>,
    width: u16,
    palette: Palette,
) -> Line {
    let mut line = Line::new();
    for (i, letter) in WORDMARK.chars().enumerate() {
        let level = ignition(tick, u64::try_from(i).unwrap_or(0));
        line.push_text(letter.encode_utf8(&mut [0; 4]), palette.heat(level).bold());
    }
    push_served(&mut line, "  ", model, engine, folder, width, palette);
    line.truncated(width)
}

/// Adds what serves the session to `line`: `<model> · <engine> · <folder>` after `lead`. Pieces drop from the right
/// as the row narrows.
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
        let gap = if first { lead } else { " · " };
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

/// The narrowest terminal that gets the opening's drawing; a narrower one gets the one-row [`header`].
pub(crate) const SPLASH_COLS: u16 = 40;
/// The opening's rows: a row the sparks fly in, three of the drawing, a blank one.
const SPLASH_ROWS: usize = 5;
/// The tongs: two handles that cross at the rivet, and the jaws.
const TONGS: [&str; 3] = [" ─────╲ ╱──", "       ╳", " ─────╱ ╲──"];
/// The billet the jaws hold: its row of the drawing, its first column, its cells.
const BILLET: (usize, usize, &str) = (2, 9, "████");
/// The billet's heat over the ticks: cold in the jaws, up to white heat, down to the ember.
const BILLET_HEAT: [u8; 14] = [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 6, 6, 5, 5];
/// The wordmark's first column, and under it the row that says what serves the session.
const WORD_COL: usize = 16;
/// The wordmark's letters, each two rows of half blocks.
const LETTERS: [[&str; 2]; 5] = [
    ["▀█▀", " █ "],
    ["█▀█", "█▄█"],
    ["█▄ █", "█ ▀█"],
    ["█▀▀", "█▄█"],
    ["█▀", "▄█"],
];
/// The tick the wordmark's first letter starts to heat on, as the billet reaches white heat; each next letter starts a
/// tick later.
const WORD_START: u64 = 7;
/// The sparks: the tick each is seen on, its row, its column, its heat.
const SPARKS: [(u64, usize, usize, u8); 12] = [
    (8, 1, 13, 6),
    (9, 0, 14, 6),
    (9, 3, 13, 5),
    (10, 0, 16, 6),
    (10, 1, 14, 5),
    (10, 3, 14, 5),
    (11, 0, 18, 5),
    (11, 0, 13, 5),
    (12, 0, 20, 3),
    (12, 0, 12, 3),
    (13, 0, 22, 2),
    (14, 0, 23, 1),
];

/// The heat of a thing that starts to ignite on tick `start`: cold before, the ember after (and when settled).
fn ignition(tick: Option<u64>, start: u64) -> u8 {
    tick.map_or(EMBER_HEAT, |tick| match tick.checked_sub(start) {
        None => 0,
        Some(step) => usize::try_from(step)
            .ok()
            .and_then(|step| IGNITION.get(step).copied())
            .unwrap_or(EMBER_HEAT),
    })
}

/// The session's opening on a terminal of [`SPLASH_COLS`] or more: tongs that hold a billet, the wordmark beside
/// them and under it what serves the session (`<model> · <engine> · <folder>`, pieces dropping from the right).
///
/// `tick` ticks after it arrived (`None`: settled): the tongs come in from the left, the billet heats from cold iron
/// to white heat and throws a few sparks, the heat runs through the wordmark letter by letter, and all of it cools
/// to the ember. Every frame has the settled rows' number; a spark or a cell not yet drawn is a blank cell.
pub(crate) fn splash(
    model: &str,
    engine: &str,
    folder: &str,
    tick: Option<u64>,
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
    // A column of the tongs and the billet is drawn from the tick that reaches it: two columns a tick.
    let drawn =
        |col: usize| tick.is_none_or(|tick| u64::try_from(col).unwrap_or(u64::MAX) <= tick * 2 + 1);
    let steel = palette.style(Role::Cold);
    for (index, row) in TONGS.iter().enumerate() {
        for (col, cell) in row.chars().enumerate() {
            if cell != ' ' && drawn(col) {
                put(index + 1, col, cell, steel);
            }
        }
    }
    let (billet_row, billet_col, billet) = BILLET;
    let billet_heat = tick.map_or(EMBER_HEAT, |tick| {
        usize::try_from(tick)
            .ok()
            .and_then(|tick| BILLET_HEAT.get(tick).copied())
            .unwrap_or(EMBER_HEAT)
    });
    for (offset, cell) in billet.chars().enumerate() {
        if drawn(billet_col + offset) {
            put(
                billet_row,
                billet_col + offset,
                cell,
                palette.heat(billet_heat),
            );
        }
    }
    let mut col = WORD_COL;
    for (letter, rows) in (0u64..).zip(LETTERS) {
        let style = palette.heat(ignition(tick, WORD_START + letter)).bold();
        let mut wide = 0;
        for (index, row) in rows.iter().enumerate() {
            for (offset, cell) in row.chars().enumerate() {
                if cell != ' ' {
                    put(index + 1, col + offset, cell, style);
                }
                wide = wide.max(offset + 1);
            }
        }
        col += wide + 1;
    }
    for (at, row, col, heat) in SPARKS {
        if tick == Some(at) {
            put(row, col, '·', palette.heat(heat));
        }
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
    if let Some(served) = lines.get_mut(3) {
        let pad = WORD_COL.saturating_sub(usize::from(served.width()));
        let mut lead = " ".repeat(pad);
        if lead.is_empty() {
            lead.push(' ');
        }
        push_served(served, &lead, model, engine, folder, width, palette);
    }
    lines.iter().map(|line| line.truncated(width)).collect()
}

/// The prompt a person sent, echoed above the answer: `› ` on the first row, an indent on the rest. Newlines are kept;
/// long rows wrap by words.
pub(crate) fn prompt_echo(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    let avail = width.saturating_sub(2).max(1);
    let mut out = Vec::new();
    for source in text.trim_end().split('\n') {
        for row in wrap_words(&clean(source), avail) {
            let first = out.is_empty();
            let mut line = Line::styled(
                if first { "› " } else { "  " },
                palette.style(Role::Accent).bold(),
            );
            line.push_text(&row, palette.style(Role::Text));
            out.push(line);
        }
    }
    out
}

/// Fills rows with styled pieces, word by word: the style of a word is its piece's, the spaces between are plain, a
/// word longer than a row is cut by cells.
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

/// A refusal in the transcript: its grammar, wrapped (a refusal is read, never cut).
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

/// What the second row of the fork rule says beside the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForkNote {
    /// The engine kept this much of the shared prefix warm (the core's fork event); `None` when the core has no reuse
    /// fact, and the rule says nothing of it.
    Kept(Option<Tokens>),
    /// The new branch shares this much with the old path (known from the tree when the person edits a turn); `None`
    /// when no count covers it, and the rule says nothing of it.
    Shares(Option<Tokens>),
}

/// The fork rule, two rows: a faint rule with a branch point, and the branch curling off it with the turn it starts
/// from. `──┬──────` then `  ╰─ branch from turn 2 · 12k kept warm`. Both rows shrink in whole pieces.
pub(crate) fn fork_rows(from_turn: u32, note: ForkNote, width: u16, palette: Palette) -> Vec<Line> {
    let span = usize::from(width.min(72));
    let mut rule = Line::new();
    if span >= 3 {
        rule.push_text("──", palette.style(Role::Faint));
        rule.push_text("┬", palette.style(Role::Accent).bold());
        rule.push_text(&"─".repeat(span - 3), palette.style(Role::Faint));
    } else {
        rule.push_text("┬", palette.style(Role::Accent).bold());
    }
    let note = match note {
        ForkNote::Kept(Some(kept)) => Some(format!("{} kept warm", format_tokens(kept))),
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

/// The mark under an answer the turn did not finish: the words above it are what streamed, kept as they are. `cut`
/// names what cut it short when it was not the person (`cut short after 3s · length limit · the answer above is
/// partial`); calm either way, never an error's colour. `partial` is false when no answer text streamed, and the
/// mark then says nothing about one.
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
    // Under a second the clock has nothing honest to say ("after 0s"): the fact stands alone.
    let fact = if after_ms < 1_000 {
        verb.to_owned()
    } else {
        format!("{verb} after {}", elapsed(after_ms))
    };
    let why = cut.map(clean);
    // What the text above is, when there is text above: long, then short, then left out.
    let notes: &[&str] = if partial {
        &["the answer above is partial", "partial"]
    } else {
        &[]
    };
    // That the text above is partial outranks what cut it; the time goes last.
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
        form.iter().map(|piece| display_width(piece)).sum::<u16>() + 3 * seps
    };
    let shortest = vec![verb.to_owned()];
    let pieces = forms
        .iter()
        .find(|form| width_of(form) + 2 <= width)
        .unwrap_or(&shortest);
    // The fact in body text, the explanation after it quieter: legible at a glance.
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

/// The mark left when the conversation moves to another node: where it went and what its next turn will re-read
/// (`↪ switched to turn 4 · fix parser · next turn re-reads up to 14k ≈ 7 s`). It shrinks by pieces: the price's words, then
/// the label, then all but the turn.
pub(crate) fn switched_line(
    turn: u32,
    label: &str,
    price: Price,
    width: u16,
    palette: Palette,
) -> Line {
    let label = clean(label);
    let (price_long, price_short, price_role) = match price.reread {
        Some(Tokens(0)) => (
            "warm: nothing to re-read".to_owned(),
            "warm".to_owned(),
            Role::Accent,
        ),
        Some(reread) => {
            let tokens = at_most(reread);
            let secs = price.seconds.map_or(String::new(), |s| format!(" ≈ {s} s"));
            (
                format!("next turn re-reads {tokens}{secs}"),
                format!("re-reads {tokens}"),
                Role::Cold,
            )
        }
        None => ("price unknown".to_owned(), "price ?".to_owned(), Role::Dim),
    };
    let head = format!("switched to turn {turn}");
    let forms: [(&str, Option<&str>, Option<&str>); 4] = [
        (&head, Some(&label), Some(&price_long)),
        (&head, Some(&label), Some(&price_short)),
        (&head, None, Some(&price_short)),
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

/// What a move's first request re-read, held for the row under the turn's meter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MoveRead {
    /// The move.
    pub(crate) what: MoveKind,
    /// Tokens the request re-read, as the engine counted them.
    pub(crate) reread: Tokens,
    /// The bound the screen quoted for the move; `None` when it quoted none.
    pub(crate) quoted: Option<Tokens>,
}

/// The row under a turn's meter after a move: what the move's first request re-read, as the engine counted it, beside
/// the bound the screen quoted for the move (`↪ the switch re-read 21 · quoted up to 874`). The count is a fact and the
/// quote a bound it may fall under, so the row sets them side by side and judges neither. It shrinks in whole pieces:
/// the quote goes first, then the move's word; the count stays.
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
            "quoted warm".to_owned()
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
        line.push_text("re-read ", palette.style(Role::Dim));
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

/// The card shown when a session is opened again: what was restored and whether the engine is warm.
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
    let (Some(warm), Some(will_reread)) = (warm, will_reread) else {
        // No reuse fact: say so, and no number.
        let mut line = Line::styled("  ", palette.style(Role::Text));
        line.push_text("engine state unknown", palette.style(Role::Dim));
        return vec![head.truncated(width), line.truncated(width)];
    };
    let reread = at_most(will_reread);
    let secs = seconds.map_or(String::new(), |s| format!(" (≈ {s} s)"));
    let (state, role, forms): (&str, Role, Vec<String>) = if warm.0 > 0 && will_reread.0 == 0 {
        (
            "engine warm",
            Role::Accent,
            // Nothing to re-read is exact, so what is kept is the whole prompt: no bound to say.
            vec![
                format!(" · {} tokens kept", format_tokens(warm)),
                format!(" · {} kept", format_tokens(warm)),
            ],
        )
    } else {
        let kept_part = if warm.0 > 0 {
            format!(" · {} kept", format_tokens(warm))
        } else {
            String::new()
        };
        (
            "engine cold",
            Role::Cold,
            vec![
                format!(" · will re-read {reread} tokens{secs}{kept_part}"),
                format!(" · will re-read {reread} tokens{secs}"),
                format!(" · re-read {reread}{secs}"),
                format!(" · re-read {reread}"),
            ],
        )
    };
    let mut line = Line::styled("  ", palette.style(Role::Text));
    let short = if role == Role::Accent { "warm" } else { "cold" };
    let fits = |label: &str, form: &str| display_width(label) + display_width(form) + 2 <= width;
    let (label, form) = forms
        .iter()
        .map(|form| (state, form.as_str()))
        .chain(forms.iter().map(|form| (short, form.as_str())))
        .find(|(label, form)| fits(label, form))
        .unwrap_or((short, ""));
    line.push_text(label, palette.style(role));
    line.push_text(form, palette.style(Role::Dim));
    vec![head.truncated(width), line.truncated(width)]
}

/// How a tool call ended, as the row draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ToolEnd {
    /// The core said how.
    Outcome(ToolOutcome),
    /// The core reported a finish for a call the UI never saw start.
    Unknown,
}

/// A row's glyph, its role, and the outcome's words after the command.
fn tool_end_marks(end: &ToolEnd) -> (&'static str, Role, String) {
    match end {
        ToolEnd::Outcome(ToolOutcome::Done {
            exit: None | Some(0),
        }) => ("✓ ", Role::Ok, String::new()),
        ToolEnd::Outcome(ToolOutcome::Done { exit: Some(code) }) => {
            ("✗ ", Role::Error, format!("exit {code}"))
        }
        ToolEnd::Outcome(ToolOutcome::Failed { name }) => {
            ("! ", Role::Error, format!("failed: {}", clean(name)))
        }
        ToolEnd::Outcome(ToolOutcome::Rejected) => ("⊘ ", Role::Warn, "rejected".to_owned()),
        ToolEnd::Outcome(ToolOutcome::Cancelled) => ("◌ ", Role::Dim, "cancelled".to_owned()),
        ToolEnd::Outcome(ToolOutcome::Interrupted) => ("◐ ", Role::Cold, "interrupted".to_owned()),
        ToolEnd::Outcome(ToolOutcome::NotRun) => ("○ ", Role::Dim, "not run".to_owned()),
        ToolEnd::Unknown => ("? ", Role::Dim, "not seen starting".to_owned()),
    }
}

/// How long a call took. A time the core measured shows to the millisecond under a second (`12 ms`, `<1 ms`); the UI's
/// own clock moves in ticks, so it shows nothing under a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Took {
    /// Measured by the core.
    Measured(u64),
    /// Read off the UI's clock.
    Clock(u64),
    /// Not a time worth showing (the call never ran).
    None,
}

impl Took {
    fn words(self) -> String {
        match self {
            // Under a whole millisecond the core's count is 0: never a "0 ms" that ran in no time.
            Took::Measured(0) => "<1 ms".to_owned(),
            Took::Measured(ms) if ms < 1_000 => format!("{ms} ms"),
            Took::Measured(ms) | Took::Clock(ms) if ms >= 1_000 => elapsed(ms),
            Took::Measured(_) | Took::Clock(_) | Took::None => String::new(),
        }
    }
}

/// A finished tool call: `✓ shell cargo test  3s`, `✗ shell cargo test  exit 101  3s`, `⊘ shell rm -rf /  rejected`.
/// Only a call that ran and succeeded gets the check; each other ending has its own glyph and colour. The command is
/// cut to fit; the outcome and the time are not.
pub(crate) fn tool_done(
    name: &str,
    command: Option<&str>,
    end: &ToolEnd,
    took: Took,
    width: u16,
    palette: Palette,
) -> Line {
    let (glyph, role, words) = tool_end_marks(end);
    let outcome = if words.is_empty() {
        String::new()
    } else {
        format!("  {words}")
    };
    let time = took.words();
    let time = if time.is_empty() {
        time
    } else {
        format!("  {time}")
    };
    let glyph_w = display_width(glyph);
    // What goes first when the row is too narrow: the command, then the time, then the end of the name.
    let tail = if glyph_w + display_width(name) + display_width(&outcome) + display_width(&time)
        <= width
    {
        format!("{outcome}{time}")
    } else {
        outcome
    };
    let name = Line::styled(name, palette.style(Role::Text).bold())
        .truncated(width.saturating_sub(glyph_w + display_width(&tail)));
    let mut line = Line::styled(glyph, palette.style(role));
    line.append(&name);
    if let Some(command) = command {
        let room = width.saturating_sub(line.width() + display_width(&tail) + 1);
        let shown = Line::styled(&clean(command), palette.style(Role::Code)).truncated(room);
        if room >= 4 && !shown.is_empty() {
            line.push_text(" ", palette.style(Role::Text));
            line.append(&shown);
        }
    }
    let tail_role = if role == Role::Ok { Role::Dim } else { role };
    line.push_text(&tail, palette.style(tail_role));
    line
}

/// Reasoning, collapsed to its last line when it is done: `· thought for 3s: <last line> (+2 more)`.
pub(crate) fn reasoning_done(
    last_line: &str,
    lines: usize,
    took_ms: u64,
    width: u16,
    palette: Palette,
) -> Line {
    let dim = palette.style(Role::Dim).italic();
    let mut line = Line::styled("· ", palette.style(Role::Faint));
    let took = if took_ms < 1_000 {
        "thought: ".to_owned()
    } else {
        format!("thought for {}: ", elapsed(took_ms))
    };
    line.push_text(&took, dim);
    line.push_text(last_line.trim(), dim);
    if lines > 1 {
        line.push_text(&format!(" (+{} more)", lines - 1), palette.style(Role::Dim));
    }
    line.truncated(width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Depth, Theme};
    use crate::text::Span;

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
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
        let wide = at(72);
        assert!(
            wide[0].starts_with("──┬───") && wide[0].chars().count() == 72,
            "a rule with its branch point, as wide as the cap: {:?}",
            wide[0]
        );
        assert_eq!(
            wide[1], "  ╰─ branch from turn 2 · 12k kept warm",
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

    #[test]
    fn the_opening_draws_tongs_a_billet_and_the_wordmark_and_ends_as_it_settles() {
        let at = |w, tick| {
            splash(
                "qwen3.8-27b",
                "bloomery",
                "~/src/parser",
                tick,
                w,
                palette(),
            )
        };
        let plain = |rows: &[Line]| rows.iter().map(Line::plain).collect::<Vec<_>>();
        let settled = at(80, None);
        assert_eq!(
            plain(&settled),
            [
                "",
                " ─────╲ ╱──     ▀█▀ █▀█ █▄ █ █▀▀ █▀",
                "       ╳ ████    █  █▄█ █ ▀█ █▄█ ▄█",
                " ─────╱ ╲──     qwen3.8-27b · bloomery · ~/src/parser",
                "",
            ],
            "a row for the sparks, the tongs with the billet and the wordmark, what serves under it, a blank row"
        );
        assert_eq!(
            at(80, Some(HEADER_TICKS)),
            settled,
            "the tick the header is committed on is the settled drawing"
        );
        assert_eq!(
            plain(&at(SPLASH_COLS, None))[3],
            " ─────╱ ╲──     qwen3.8-27b · bloomery",
            "the folder goes first on the narrowest terminal that gets the drawing"
        );
        let first = at(80, Some(0));
        assert!(
            !first[2].plain().contains('╳') && first[1].plain().contains("▀█▀"),
            "the tongs come in from the left; the wordmark is there, cold, from the first frame: {:?}",
            plain(&first)
        );
        let mut sparks = 0;
        for tick in 0..=HEADER_TICKS {
            let rows = at(80, Some(tick));
            assert_eq!(
                rows.len(),
                settled.len(),
                "tick {tick}: the settled rows' number"
            );
            sparks += rows.iter().filter(|row| row.plain().contains('·')).count()
                - usize::from(rows[3].plain().contains('·'));
            for width in SPLASH_COLS..120 {
                for row in at(width, Some(tick)) {
                    assert!(
                        row.width() <= width,
                        "tick {tick}, width {width}: every row fits"
                    );
                }
            }
        }
        assert!(sparks > 0, "the billet throws sparks while it is hot");
        assert_ne!(
            at(80, Some(9))[2].spans().last().map(Span::style),
            settled[2].spans().last().map(Span::style),
            "heat is colour: the last letter is not the ember yet while the billet is white"
        );
    }

    #[test]
    fn the_header_names_what_serves_and_keeps_the_wordmark() {
        let at = |w, tick| {
            header(
                "qwen3.8-27b",
                "bloomery",
                "~/src/parser",
                tick,
                w,
                palette(),
            )
        };
        assert_eq!(
            at(80, None).plain(),
            "tongs  qwen3.8-27b · bloomery · ~/src/parser",
            "the wordmark, the model, the engine, the folder"
        );
        assert_eq!(
            at(30, None).plain(),
            "tongs  qwen3.8-27b · bloomery",
            "the folder goes first"
        );
        assert_eq!(at(6, None).plain(), "tongs", "the wordmark stays");
        let settled = at(80, None);
        assert_eq!(
            at(80, Some(HEADER_TICKS)),
            settled,
            "the last frame of the ignition is the settled header"
        );
        let cold = at(80, Some(0));
        assert_eq!(
            cold.plain(),
            settled.plain(),
            "heat is colour only: every frame has the same text"
        );
        assert_ne!(
            cold.spans()[1].style(),
            settled.spans()[1].style(),
            "the second letter is still cold on the first tick"
        );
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
        let cold = Price {
            reread: Some(Tokens(14_000)),
            seconds: Some(7),
        };
        let at = |width| switched_line(4, "fix parser", cold, width, palette()).plain();
        assert_eq!(
            at(80),
            "↪ switched to turn 4 · fix parser · next turn re-reads up to 14k ≈ 7 s"
        );
        assert_eq!(
            at(54),
            "↪ switched to turn 4 · fix parser · re-reads up to 14k"
        );
        assert_eq!(at(44), "↪ switched to turn 4 · re-reads up to 14k");
        assert_eq!(at(22), "↪ switched to turn 4");
        assert_eq!(at(10).chars().last(), Some('…'), "cut, and says so");
        let warm = Price {
            reread: Some(Tokens(0)),
            seconds: None,
        };
        assert_eq!(
            switched_line(2, "plan", warm, 80, palette()).plain(),
            "↪ switched to turn 2 · plan · warm: nothing to re-read",
            "a move inside what the engine holds is free, and says so"
        );
        assert_eq!(
            switched_line(2, "plan", Price::default(), 80, palette()).plain(),
            "↪ switched to turn 2 · plan · price unknown",
            "no reuse fact: no number, and no claim it is free"
        );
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
        assert_eq!(at(80), "↪ the switch re-read 21 · quoted up to 874");
        assert_eq!(at(42), "↪ the switch re-read 21 · quoted up to 874");
        assert_eq!(at(41), "↪ the switch re-read 21", "the quote goes first");
        assert_eq!(at(22), "↪ re-read 21", "then the move's word");
        assert_eq!(at(12), "↪ re-read 21");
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
                "↪ the branch re-read 3.2k",
                "↪ the retry re-read 0",
                "↪ the resume re-read 12k · quoted warm",
            ],
            "each move by its word; no quote says nothing of one; a zero quote is the card's \"warm\""
        );
    }

    #[test]
    fn resume_card_says_warm_or_cold() {
        let warm: Vec<String> = resume_card(
            12,
            Some(Tokens(8_800)),
            Some(Tokens(0)),
            None,
            60,
            palette(),
        )
        .iter()
        .map(Line::plain)
        .collect();
        assert_eq!(
            warm,
            ["↺ resumed · 12 turns", "  engine warm · 8.8k tokens kept"],
            "a warm engine keeps its tokens"
        );
        let cold: Vec<String> = resume_card(
            1,
            Some(Tokens(0)),
            Some(Tokens(14_000)),
            Some(6),
            60,
            palette(),
        )
        .iter()
        .map(Line::plain)
        .collect();
        assert_eq!(
            cold,
            [
                "↺ resumed · 1 turn",
                "  engine cold · will re-read up to 14k tokens (≈ 6 s)"
            ],
            "a cold engine says what it will re-read and how long"
        );
        let unknown: Vec<String> = resume_card(3, None, None, None, 60, palette())
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(
            unknown,
            ["↺ resumed · 3 turns", "  engine state unknown"],
            "no reuse fact, no number"
        );
    }

    #[test]
    fn tool_line_keeps_exit_and_time_when_the_command_is_cut() {
        let line = tool_done(
            "shell",
            Some("cargo test --workspace --all-features"),
            &ToolEnd::Outcome(ToolOutcome::Done { exit: Some(101) }),
            Took::Clock(3_200),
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
        let ok = tool_done("read", None, &done, Took::Clock(400), 20, palette());
        assert_eq!(
            ok.plain(),
            "✓ read",
            "under a second on the UI's own clock (80 ms ticks) shows no time"
        );
        let quick = tool_done("read", None, &done, Took::Measured(12), 20, palette());
        assert_eq!(
            quick.plain(),
            "✓ read  12 ms",
            "a time the core measured shows in ms"
        );
        let instant = tool_done("read", None, &done, Took::Measured(0), 20, palette());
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
    fn only_a_call_that_ran_and_succeeded_gets_the_check() {
        let row = |outcome: ToolOutcome, took: Took| {
            let line = tool_done(
                "shell",
                Some("make"),
                &ToolEnd::Outcome(outcome),
                took,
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
    fn reasoning_collapses_to_its_last_line() {
        assert_eq!(
            reasoning_done("so the answer is 4", 5, 3_100, 60, palette()).plain(),
            "· thought for 3s: so the answer is 4 (+4 more)",
            "last line, and how much was folded"
        );
    }
}
