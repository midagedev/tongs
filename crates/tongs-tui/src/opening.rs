use crate::art::Ink;
use crate::event::{CommandWrites, Held, StartFacts};
use crate::gleed::Pose;
use crate::meter::format_tokens;
use crate::permission::mode_word;
use crate::style::{Palette, Role, Style};
use crate::text::{Line, first_fitting};
use crate::width::{clean, display_width};

// PIN(2027-01-02): design values, not timings. 64 columns hold the wordmark, the version and the short words for where a
// command may write; of 24 rows the drawing and its two blank ones leave fourteen. Below either, the small drawing stands.
const COLS: u16 = 64;
const ROWS: u16 = 24;

const DRAWN: usize = 8;
const LEAD: &str = "  ";
const GAP: &str = "   ";
const LABEL_COLS: usize = 8;
const BETWEEN: &str = " ∙ ";

// PIN(2027-01-02): design value. Less of an address or a file name than this says nothing.
const PIECE_MIN_COLS: u16 = 8;

const WORDMARK: [&str; 3] = [
    "▄██▄▄ ▄█▀▀█▄ ██▀▀█▄ ▄█▀▀▀▀ ▄█▀▀▀▀",
    " ██   ██  ██ ██  ██ ██ ▀██  ▀▀▀█▄",
    " ▀█▄▄ ▀█▄▄█▀ ██  ██ ▀█▄▄██ ▄▄▄▄█▀",
];

pub(crate) struct Serves<'a> {
    pub(crate) model: &'a str,
    pub(crate) engine: &'a str,
    pub(crate) folder: &'a str,
    pub(crate) branch: Option<&'a str>,
    pub(crate) project: Option<&'a str>,
}

pub(crate) const fn fits(cols: u16, rows: u16) -> bool {
    cols >= COLS && rows >= ROWS
}

const fn flame(pose: Pose) -> [&'static str; DRAWN] {
    match pose {
        Pose::Idle => [
            "          ▖ ",
            "       ▗▄█  ",
            "     ▄▟███▙ ",
            "  ▗▟███████ ",
            "▗▟████▀█▀██▌",
            "██████ █ ███",
            "▜██████████▛",
            " ▀▜██████▛▀ ",
        ],
        Pose::Waiting => [
            "         ▙  ",
            "       ▗▄█  ",
            "     ▄▟███▙ ",
            "  ▗▟███████ ",
            "▗▟████▛█▛██▌",
            "██████▌█▌███",
            "▜██████████▛",
            " ▀▜██████▛▀ ",
        ],
        Pose::Done => [
            "          ▖ ",
            "       ▗▄█  ",
            "     ▄▟███▙ ",
            "  ▗▟███████ ",
            "▗▟█████████▌",
            "██████▄█▄███",
            "▜██████████▛",
            " ▀▜██████▛▀ ",
        ],
        Pose::Failed => [
            "       ▝▄   ",
            "       ▗▄█  ",
            "     ▄▟███▙ ",
            "  ▗▟███████ ",
            "▗▟█████████▌",
            "██████▄█▄███",
            "▜██████████▛",
            " ▀▜██████▛▀ ",
        ],
    }
}

const fn ink(pose: Pose) -> Ink {
    match pose {
        Pose::Idle | Pose::Waiting | Pose::Done => Ink::Ember,
        Pose::Failed => Ink::Plain,
    }
}

fn fact(label: &str, pieces: &[Line], room: u16, palette: Palette) -> Line {
    let mut line = Line::styled(&format!("{label:<LABEL_COLS$}"), palette.style(Role::Faint));
    let mut pieces = pieces.iter().filter(|piece| !piece.is_empty());
    if let Some(first) = pieces.next() {
        line.append(&first.truncated(room.saturating_sub(line.width())));
    }
    for piece in pieces {
        let gap = Line::styled(BETWEEN, palette.style(Role::Faint));
        let left = room.saturating_sub(line.width() + gap.width());
        if left < PIECE_MIN_COLS.min(piece.width()) {
            break;
        }
        line.append(&gap);
        line.append(&piece.truncated(left));
    }
    line
}

fn writes_line(writes: CommandWrites, room: u16, palette: Palette) -> Line {
    let (long, short, role) = match writes {
        CommandWrites::Confined { added: 0 } => (
            "shell writes only here and in $TMPDIR".to_owned(),
            "shell writes only here, $TMPDIR".to_owned(),
            Role::Dim,
        ),
        CommandWrites::Confined { added } => {
            let folders = added.saturating_add(1);
            (
                format!("shell writes only in {folders} folders and $TMPDIR"),
                format!("shell: {folders} folders, $TMPDIR"),
                Role::Dim,
            )
        }
        CommandWrites::Anywhere => (
            "shell writes anywhere: no sandbox".to_owned(),
            "shell: no sandbox".to_owned(),
            Role::Warn,
        ),
        CommandWrites::Refused => (
            "shell does not run: no sandbox here".to_owned(),
            "shell does not run".to_owned(),
            Role::Warn,
        ),
        CommandWrites::NoTools => ("no tools".to_owned(), "no tools".to_owned(), Role::Dim),
    };
    first_fitting(
        [long, short].map(|text| Line::styled(&text, palette.style(role))),
        room,
    )
}

fn facts_rows(facts: &StartFacts, serves: &Serves<'_>, room: u16, palette: Palette) -> [Line; 4] {
    let dim = |text: &str| Line::styled(&clean(text), palette.style(Role::Dim));
    let window = facts
        .window
        .map(|window| dim(&format!("{} context", format_tokens(window))))
        .unwrap_or_default();
    // WHY: an engine whose kind is not known is named by its host, which the address says already.
    let engine = if facts.address.split(':').next() == Some(serves.engine) {
        Line::new()
    } else {
        dim(serves.engine)
    };
    let mut folder = Line::styled(&clean(serves.folder), palette.style(Role::Code));
    if let Some(branch) = serves.branch {
        folder.append(&dim(&format!(" ({branch})")));
    }
    let model = Line::styled(&clean(serves.model), palette.style(Role::Text));
    let mode = facts
        .mode
        .map(|mode| mode_word(mode, palette))
        .unwrap_or_default();
    let beside_mode =
        u16::try_from(LABEL_COLS).unwrap_or(0) + mode.width() + display_width(BETWEEN);
    let writes = writes_line(facts.writes, room.saturating_sub(beside_mode), palette);
    [
        fact("model", &[model, window], room, palette),
        fact("server", &[engine, dim(&facts.address)], room, palette),
        fact(
            "folder",
            &[folder, serves.project.map(dim).unwrap_or_default()],
            room,
            palette,
        ),
        fact("mode", &[mode, writes], room, palette),
    ]
}

pub(crate) fn rows(
    facts: &StartFacts,
    serves: &Serves<'_>,
    held: Held,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let pose = Pose::of(held);
    let flame_style = ink(pose).style(palette);
    let word_style = Ink::Ember.style(palette).bold();
    let drawn = flame(pose);
    let taken = drawn.first().map_or(0, |row| display_width(row))
        + display_width(LEAD)
        + display_width(GAP);
    let room = width.saturating_sub(taken);
    let mut beside: Vec<Line> = WORDMARK
        .iter()
        .map(|row| Line::styled(row, word_style))
        .collect();
    if let Some(last) = beside.last_mut() {
        last.push_text(
            &format!("  {}", clean(&facts.version)),
            palette.style(Role::Dim),
        );
    }
    beside.push(Line::new());
    beside.extend(facts_rows(facts, serves, room, palette));
    let mut out = vec![Line::new()];
    for (row, right) in drawn.into_iter().zip(&beside) {
        let mut line = Line::styled(LEAD, Style::DEFAULT);
        if right.is_empty() {
            line.push_text(row.trim_end(), flame_style);
        } else {
            line.push_text(row, flame_style);
            line.push_text(GAP, Style::DEFAULT);
            line.append(right);
        }
        out.push(line.truncated(width));
    }
    out.push(Line::new());
    out
}

#[cfg(test)]
mod tests;
