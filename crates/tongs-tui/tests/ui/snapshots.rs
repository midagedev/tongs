//! Every screen at four sizes in both palettes. A snapshot has three parts: the text a person would read (scrollback
//! and screen, one plane for both palettes because the palette must not change a single character), and for each
//! palette the styles of the visible screen as runs. The text plane is asserted equal across palettes; the style
//! planes are what differ.

use super::scenes;
use super::support::Term;
use std::fmt::Write as _;
use tongs_tui::{
    Color, Config, Depth, Keys, Motion, Msg, Palette, Role, Show, ShowKey, Theme, Tint, Ui, UiEvent,
};

pub(crate) const SIZES: [(u16, u16); 4] = [(100, 30), (80, 24), (40, 12), (20, 3)];

pub(crate) struct Played {
    pub(crate) term: Term,
    pub(crate) bytes: Vec<u8>,
}

/// Plays on a terminal that speaks the keyboard protocol: every scene's snapshot takes the key names that go with it
/// (`⇧⏎ newline` in the hint row).
pub(crate) fn play(msgs: &[Msg], cols: u16, rows: u16, theme: Theme, depth: Depth) -> Played {
    run(
        msgs,
        cols,
        rows,
        theme,
        depth,
        Motion::Full,
        Keys::Disambiguated,
    )
}

/// Plays in the dark truecolour palette with the given motion.
pub(crate) fn play_with(msgs: &[Msg], cols: u16, rows: u16, motion: Motion) -> Played {
    run(
        msgs,
        cols,
        rows,
        Theme::Dark,
        Depth::TrueColor,
        motion,
        Keys::Disambiguated,
    )
}

/// Plays in the dark truecolour palette on a terminal whose keys are `keys`.
fn play_keys(msgs: &[Msg], cols: u16, rows: u16, keys: Keys) -> Played {
    run(
        msgs,
        cols,
        rows,
        Theme::Dark,
        Depth::TrueColor,
        Motion::Full,
        keys,
    )
}

fn run(
    msgs: &[Msg],
    cols: u16,
    rows: u16,
    theme: Theme,
    depth: Depth,
    motion: Motion,
    keys: Keys,
) -> Played {
    let mut ui = Ui::new(Config {
        cols,
        rows,
        theme,
        depth,
        motion,
        keys,
    });
    let mut term = Term::new(cols, rows);
    let mut bytes = tongs_tui::setup(tongs_tui::Keys::Legacy);
    term.feed(&bytes);
    for msg in msgs {
        ui.apply(msg.clone());
        let frame = ui.render();
        term.feed(&frame);
        bytes.extend(frame);
    }
    Played { term, bytes }
}

fn text_plane(term: &mut Term) -> String {
    let (x, y) = term.cursor();
    let mut out = term.all_lines().join("\n");
    write!(
        out,
        "\n--\ncursor ({x}, {y}){}",
        if term.cursor_hidden() { " hidden" } else { "" }
    )
    .unwrap_or_default();
    out
}

fn role_of(palette: Palette, fg: Color) -> Option<&'static str> {
    let roles = [
        (Role::Accent, "accent"),
        (Role::Hot, "hot"),
        (Role::Dim, "ash"),
        (Role::Faint, "faint"),
        (Role::Cold, "cold"),
        (Role::Ok, "ok"),
        (Role::Warn, "warn"),
        (Role::Error, "error"),
        (Role::Code, "code"),
        (Role::Link, "link"),
        (Role::Keyword, "keyword"),
        (Role::Type, "type"),
        (Role::String, "string"),
        (Role::Number, "number"),
        (Role::Comment, "comment"),
        (Role::Function, "function"),
    ];
    roles
        .iter()
        .find(|(role, _)| palette.style(*role).fg == fg)
        .map(|(_, name)| *name)
}

fn tint_of(palette: Palette, bg: Color) -> Option<&'static str> {
    let tints = [
        (Tint::Code, "bg:code"),
        (Tint::DiffAdd, "bg:add"),
        (Tint::DiffAddWord, "bg:add_word"),
        (Tint::DiffDel, "bg:del"),
        (Tint::DiffDelWord, "bg:del_word"),
        (Tint::Selected, "bg:selected"),
        (Tint::Badge, "bg:badge"),
    ];
    tints
        .iter()
        .find(|(tint, _)| palette.tint(*tint) == bg)
        .map(|(_, name)| *name)
}

/// What each role looks like in a palette at each colour depth: the one place the two themes and the fallbacks differ.
fn legend(theme: Theme) -> String {
    let mut out = String::new();
    for depth in [Depth::TrueColor, Depth::Ansi256, Depth::Ansi16] {
        let palette = Palette::new(theme, depth);
        write!(out, "{depth:?}:").unwrap_or_default();
        for (role, name) in [
            (Role::Accent, "accent"),
            (Role::Hot, "hot"),
            (Role::Dim, "ash"),
            (Role::Faint, "faint"),
            (Role::Cold, "cold"),
            (Role::Ok, "ok"),
            (Role::Warn, "warn"),
            (Role::Error, "error"),
            (Role::Code, "code"),
            (Role::Link, "link"),
        ] {
            write!(out, " {name}={:?}", palette.style(role).fg).unwrap_or_default();
        }
        out.push('\n');
    }
    out
}

fn from_vt(color: vt100::Color) -> Color {
    match color {
        vt100::Color::Default => Color::Default,
        vt100::Color::Idx(i) if i < 16 => Color::Ansi(i),
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

pub(crate) fn style_plane(term: &Term, palette: Palette, cols: u16, rows: u16) -> String {
    let mut out = String::new();
    for y in 0..rows {
        let mut runs: Vec<(u16, u16, String)> = Vec::new();
        // The tints painted on this row, in the order of its cells.
        let mut painted: Vec<&'static str> = Vec::new();
        for x in 0..cols {
            let Some(cell) = term.screen().cell(y, x) else {
                continue;
            };
            let bg = from_vt_bg(cell.bgcolor());
            // PIN(2026-12-13): what a painted cell must be, in place of the earlier "no cell may have a painted
            // background". Source: docs/design.md §11.4 and the `tongs-tui` crate docs. Surfaces became the default with
            // the TUI merge of 2026-12-13, so a painted background is now allowed, and means one of two things: the row
            // is selected (`Tint::Selected`), or it is a block of content (`Tint::Code` for a code card, `Tint::DiffAdd`
            // and `Tint::DiffDel` for a diff row with their `Word` tints for the changed words in it, and `Tint::Badge`
            // for the person's message). The checks: a background is painted only at TrueColor with `show.surfaces` on,
            // each is one of those tints, and a changed-word tint stands only on a row that holds its line's tint (the
            // word is part of the line). This test reads the colours, not which row they are on, so a live row painted
            // with one of those tints passes it.
            if bg != Color::Default {
                assert_eq!(
                    palette.depth(),
                    Depth::TrueColor,
                    "background tint only allowed at TrueColor (row {y}, col {x})"
                );
                assert!(
                    palette.surfaces(),
                    "background tint only allowed when surfaces are enabled (row {y}, col {x})"
                );
                let Some(tint) = tint_of(palette, bg) else {
                    panic!(
                        "background {bg:?} at ({x}, {y}) is not one of the palette's surface tints"
                    );
                };
                painted.push(tint);
            }
            let fg = from_vt(cell.fgcolor());
            let mut parts: Vec<String> = Vec::new();
            if fg != Color::Default {
                parts.push(role_of(palette, fg).map_or_else(|| format!("{fg:?}"), str::to_owned));
            }
            if bg != Color::Default {
                parts
                    .push(tint_of(palette, bg).map_or_else(|| format!("bg:{bg:?}"), str::to_owned));
            }
            for (on, name) in [
                (cell.bold(), "bold"),
                (cell.dim(), "dim"),
                (cell.italic(), "italic"),
                (cell.underline(), "underline"),
                (cell.inverse(), "inverse"),
            ] {
                if on {
                    parts.push(name.to_owned());
                }
            }
            if parts.is_empty() || !cell.has_contents() && !cell.is_wide_continuation() {
                continue;
            }
            let desc = parts.join("+");
            match runs.last_mut() {
                Some((_, end, last)) if *end == x && *last == desc => *end = x + 1,
                _ => runs.push((x, x + 1, desc)),
            }
        }
        for (word, line) in [("bg:add_word", "bg:add"), ("bg:del_word", "bg:del")] {
            assert!(
                !painted.contains(&word) || painted.contains(&line),
                "row {y}: a changed word ({word}) is painted on a row with no {line} cell: the word is part of its line"
            );
        }
        if !runs.is_empty() {
            write!(out, "{y:>2}:").unwrap_or_default();
            for (a, b, desc) in runs {
                write!(out, " [{a}..{b}) {desc}").unwrap_or_default();
            }
            out.push('\n');
        }
    }
    out
}

fn from_vt_bg(color: vt100::Color) -> Color {
    from_vt(color)
}

#[test]
fn every_screen_at_every_size_in_both_palettes() {
    for (name, msgs) in scenes::all() {
        for (cols, rows) in SIZES {
            let mut dark = play(&msgs, cols, rows, Theme::Dark, Depth::TrueColor);
            let mut light = play(&msgs, cols, rows, Theme::Light, Depth::TrueColor);
            let text = text_plane(&mut dark.term);
            assert_eq!(
                text,
                text_plane(&mut light.term),
                "{name} {cols}x{rows}: the palette must not change a character or the cursor"
            );
            let snapshot = format!(
                "{text}\n\n== styles, dark ==\n{}{}\n== styles, light ==\n{}{}",
                legend(Theme::Dark),
                style_plane(
                    &dark.term,
                    Palette::new(Theme::Dark, Depth::TrueColor),
                    cols,
                    rows
                ),
                legend(Theme::Light),
                style_plane(
                    &light.term,
                    Palette::new(Theme::Light, Depth::TrueColor),
                    cols,
                    rows
                )
            );
            insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
                insta::assert_snapshot!(format!("{name}_{cols}x{rows}"), snapshot);
            });
        }
    }
}

/// A thought shown whole (`show.thinking` `full`) at 100 and 60 columns: while the model thinks (the head row
/// `· thinking…` and the newest of its rows under it) and after the thought ended (its last rows in the scrollback under
/// `· thought for 3s`, between the tool rows).
#[test]
fn a_thought_shown_whole_at_100_and_60_columns() {
    for cols in [100u16, 60] {
        for (name, msgs) in [
            ("thinking", scenes::thinking()),
            ("thinking_open", scenes::thinking_all()),
            ("thought_done", scenes::thought_done()),
        ] {
            let mut played = play(&msgs, cols, 30, Theme::Dark, Depth::TrueColor);
            let snapshot = format!(
                "{}\n\n== styles, dark ==\n{}",
                text_plane(&mut played.term),
                style_plane(
                    &played.term,
                    Palette::new(Theme::Dark, Depth::TrueColor),
                    cols,
                    30
                )
            );
            insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
                insta::assert_snapshot!(format!("{name}_full_{cols}x30"), snapshot);
            });
        }
    }
}

fn sgr_params(bytes: &[u8]) -> Vec<Vec<u32>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes.get(i) == Some(&0x1b) && bytes.get(i + 1) == Some(&b'[') {
            let mut j = i + 2;
            while bytes
                .get(j)
                .is_some_and(|b| b.is_ascii_digit() || *b == b';' || *b == b'?')
            {
                j += 1;
            }
            if bytes.get(j) == Some(&b'm') {
                let body = std::str::from_utf8(bytes.get(i + 2..j).unwrap_or(&[])).unwrap_or("");
                out.push(body.split(';').map(|p| p.parse().unwrap_or(0)).collect());
            }
            i = j;
        }
        i += 1;
    }
    out
}

#[test]
fn no_screen_paints_a_background_outside_truecolour_surfaces_and_each_depth_uses_only_its_colours()
{
    for (name, msgs) in scenes::all() {
        for (depth, allowed_extended) in [
            (Depth::TrueColor, Some(2u32)),
            (Depth::Ansi256, Some(5)),
            (Depth::Ansi16, None),
        ] {
            let played = play(&msgs, 80, 24, Theme::Dark, depth);
            for params in sgr_params(&played.bytes) {
                let mut it = params.iter().copied().peekable();
                while let Some(p) = it.next() {
                    if p == 48 {
                        assert_eq!(
                            depth,
                            Depth::TrueColor,
                            "{name} {depth:?}: SGR {params:?} sets a background outside TrueColor"
                        );
                        let mode = it.next();
                        assert_eq!(
                            mode,
                            Some(2),
                            "{name} {depth:?}: SGR {params:?} background must be 24-bit RGB"
                        );
                        for _ in 0..3 {
                            it.next();
                        }
                        continue;
                    }
                    assert!(
                        !(40..=49).contains(&p) && !(100..=107).contains(&p),
                        "{name} {depth:?}: SGR {params:?} sets a non-surface background"
                    );
                    if p == 38 {
                        let mode = it.next();
                        assert_eq!(
                            mode, allowed_extended,
                            "{name} {depth:?}: SGR {params:?} uses an extended colour the depth does not allow"
                        );
                        for _ in 0..if mode == Some(2) { 3 } else { 1 } {
                            it.next();
                        }
                    }
                }
            }
        }
        // TrueColor with show.surfaces = false must paint zero backgrounds anywhere. A scene that sets the whole show
        // (`thinking_line`) replaces the one set here, so it is not a screen with the surfaces off.
        if msgs
            .iter()
            .any(|msg| matches!(msg, Msg::Event(UiEvent::ShowIs { .. })))
        {
            continue;
        }
        let transparent = Show::default()
            .set(ShowKey::Surfaces, "false")
            .unwrap_or_default();
        let mut with_off = Vec::with_capacity(msgs.len() + 1);
        with_off.push(Msg::Event(UiEvent::ShowIs { show: transparent }));
        with_off.extend(msgs);
        let played = play(&with_off, 80, 24, Theme::Dark, Depth::TrueColor);
        for params in sgr_params(&played.bytes) {
            let mut it = params.iter().copied().peekable();
            while let Some(p) = it.next() {
                assert!(
                    !(40..=49).contains(&p) && !(100..=107).contains(&p),
                    "{name} surfaces=false: SGR {params:?} painted a background"
                );
                if p == 38 {
                    let mode = it.next();
                    for _ in 0..if mode == Some(2) { 3 } else { 1 } {
                        it.next();
                    }
                }
            }
        }
    }
}

#[test]
fn the_text_is_the_same_at_every_colour_depth() {
    for (name, msgs) in scenes::all() {
        let mut full = play(&msgs, 80, 24, Theme::Dark, Depth::TrueColor);
        let mut low = play(&msgs, 80, 24, Theme::Light, Depth::Ansi16);
        let mut none = play(&msgs, 80, 24, Theme::Dark, Depth::NoColor);
        let text = text_plane(&mut full.term);
        assert_eq!(
            text,
            text_plane(&mut low.term),
            "{name}: colour depth must not change the text"
        );
        assert_eq!(
            text,
            text_plane(&mut none.term),
            "{name}: and no colour at all must not change it either"
        );
    }
}

/// Whether an SGR parameter list sets a foreground or a background colour, in any of the forms.
fn sets_a_colour(params: &[u32]) -> bool {
    params
        .iter()
        .any(|p| matches!(p, 30..=38 | 40..=48 | 90..=97 | 100..=107))
}

/// The colourless depth (`NO_COLOR`, a terminal with no colour) writes no colour: not the 16, not the 256, not the
/// 24-bit, in any screen at any size. Bold, underline and reverse are the marks that remain.
#[test]
fn the_colourless_depth_writes_no_colour_in_any_screen() {
    for (name, msgs) in scenes::all() {
        for (cols, rows) in SIZES {
            let played = play(&msgs, cols, rows, Theme::Dark, Depth::NoColor);
            for params in sgr_params(&played.bytes) {
                assert!(
                    !sets_a_colour(&params),
                    "{name} {cols}x{rows}: SGR {params:?} sets a colour at the colourless depth"
                );
            }
        }
    }
}

/// The screens that say something by colour at the other depths (an approval, a tool that worked and one that failed,
/// the price the meter shows, the warm and cold sessions, the tree, the openings in each of Gleed's poses, and Gleed's
/// eyes at the status rule in each of their states), at the colourless depth: the words are the same (asserted above
/// for every screen), and the styles that are left are the marks the snapshot shows. Gleed's body is cells filled by
/// reverse video, so the opening's snapshot is where "the shape still reads with no colour" is pinned: its `inverse`
/// runs are the body, in the terminal's own foreground. Its eyes at the rule set no colour and no mark there, so their
/// snapshots show the glyphs alone: the flicker, which is the ember's colour when there is colour, and the still eyes.
const WITHOUT_COLOUR: [&str; 14] = [
    "approval",
    "tool_outcomes",
    "meter_good",
    "sessions",
    "tree_overlay",
    "header",
    "header_warm",
    "header_cold",
    "header_unknown",
    "gleed_working",
    "gleed_waiting",
    "gleed_failed",
    "gleed_idle",
    "gleed_done",
];

#[test]
fn without_colour_the_screens_that_lean_on_it_keep_their_meaning_in_words_and_marks() {
    let mut shown = 0;
    for (name, msgs) in scenes::all() {
        if !WITHOUT_COLOUR.contains(&name) {
            continue;
        }
        shown += 1;
        let mut played = play(&msgs, 80, 24, Theme::Dark, Depth::NoColor);
        let snapshot = format!(
            "{}\n\n== styles, no colour ==\n{}",
            text_plane(&mut played.term),
            style_plane(
                &played.term,
                Palette::new(Theme::Dark, Depth::NoColor),
                80,
                24
            )
        );
        insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
            insta::assert_snapshot!(format!("nocolor_{name}_80x24"), snapshot);
        });
    }
    assert_eq!(shown, WITHOUT_COLOUR.len(), "every named screen is a scene");
}

/// A terminal without the keyboard protocol sends Shift+Enter as Enter, which sends the message: its hint row names the
/// key that does add a line there (`^J`), and never `⇧⏎`. The idle screen at two sizes, the wide one with every hint and
/// the narrow one cut from the end.
#[test]
fn a_terminal_without_the_keyboard_protocol_is_told_the_newline_key_it_has() {
    let idle = scenes::idle();
    for (cols, rows) in [(80, 24), (40, 12)] {
        let mut played = play_keys(&idle, cols, rows, Keys::Legacy);
        let text = text_plane(&mut played.term);
        assert!(
            text.contains("^J newline") && !text.contains('⇧'),
            "{cols}x{rows}: the hint row names Ctrl-J and not Shift-Enter:\n{text}"
        );
        let snapshot = format!(
            "{text}\n\n== styles, dark ==\n{}",
            style_plane(
                &played.term,
                Palette::new(Theme::Dark, Depth::TrueColor),
                cols,
                rows
            )
        );
        insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
            insta::assert_snapshot!(format!("legacy_keys_idle_{cols}x{rows}"), snapshot);
        });
    }
}

/// Faint (about 2:1 against the background) is for rules, separators and glyphs; a word or a number in it is a word a
/// person cannot read. No screen draws one.
#[test]
fn no_screen_draws_a_word_in_faint() {
    for (name, msgs) in scenes::all() {
        for (cols, rows) in SIZES {
            for theme in [Theme::Dark, Theme::Light] {
                let played = play(&msgs, cols, rows, theme, Depth::TrueColor);
                let faint = Palette::new(theme, Depth::TrueColor).style(Role::Faint).fg;
                for y in 0..rows {
                    for x in 0..cols {
                        let Some(cell) = played.term.screen().cell(y, x) else {
                            continue;
                        };
                        assert!(
                            from_vt(cell.fgcolor()) != faint
                                || !cell.contents().chars().any(char::is_alphanumeric),
                            "{name} {cols}x{rows} {theme:?}: {:?} at ({x}, {y}) is faint",
                            cell.contents()
                        );
                    }
                }
            }
        }
    }
}

/// The skills start row and `/skills` answer at 100×30 and 40×12, in both palettes, with text parity and no faint words.
#[test]
fn skills_start_row_and_slash_skills_snapshots_at_100x30_and_40x12() {
    for (name, msgs) in [
        ("skills_start_row", scenes::skills_start_row()),
        ("slash_skills", scenes::slash_skills()),
    ] {
        for (cols, rows) in [(100u16, 30u16), (40, 12)] {
            let mut dark = play(&msgs, cols, rows, Theme::Dark, Depth::TrueColor);
            let mut light = play(&msgs, cols, rows, Theme::Light, Depth::TrueColor);
            let text = text_plane(&mut dark.term);
            assert_eq!(
                text,
                text_plane(&mut light.term),
                "{name} {cols}x{rows}: the palette must not change a character or the cursor"
            );
            for (theme, played) in [(Theme::Dark, &dark), (Theme::Light, &light)] {
                let faint = Palette::new(theme, Depth::TrueColor).style(Role::Faint).fg;
                for y in 0..rows {
                    for x in 0..cols {
                        let Some(cell) = played.term.screen().cell(y, x) else {
                            continue;
                        };
                        assert!(
                            from_vt(cell.fgcolor()) != faint
                                || !cell.contents().chars().any(char::is_alphanumeric),
                            "{name} {cols}x{rows} {theme:?}: {:?} at ({x}, {y}) is faint",
                            cell.contents()
                        );
                    }
                }
            }
            let snapshot = format!(
                "{text}\n\n== styles, dark ==\n{}{}\n== styles, light ==\n{}{}",
                legend(Theme::Dark),
                style_plane(
                    &dark.term,
                    Palette::new(Theme::Dark, Depth::TrueColor),
                    cols,
                    rows
                ),
                legend(Theme::Light),
                style_plane(
                    &light.term,
                    Palette::new(Theme::Light, Depth::TrueColor),
                    cols,
                    rows
                )
            );
            insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
                insta::assert_snapshot!(format!("{name}_{cols}x{rows}"), snapshot);
            });
        }
    }
}
