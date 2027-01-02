use std::iter;

use super::{Group, Name, Offer, ShellWhy, Why, completed};
use crate::cards::{card_head, wrap_pieces};
use crate::esc::Keys;
use crate::event::{
    Engine, HookListing, HookRow, McpCard, McpListing, McpState, SkillListing, Tokens,
};
use crate::fuzzy::push_highlighted;
use crate::layout::{more_row, window_slice};
use crate::menu::{Mark, Rows, option_row};
use crate::meter::format_tokens;
use crate::show::ShowKey;
use crate::speed::{Figures, StatsCard, wait_words};
use crate::style::{Palette, Role, Scheme, Style, Tint};
use crate::text::Line;
use crate::width::{clean, display_width, exact, truncate_boundary, wrap_words};

const ESCAPE: (&str, &str) = ("//WORD", "send /WORD as a message, not as a command");

const INDENT: u16 = 2;

const GAP: u16 = 2;

const MIN_HELP: u16 = 18;

#[derive(Clone, Copy)]
pub(crate) enum Card {
    Help,
    Stats,
    Mcp,
    Memory,
    Config,
    Skills,
    Hooks,
}

impl Card {
    const fn name(self) -> Name {
        match self {
            Card::Help => Name::Help,
            Card::Stats => Name::Stats,
            Card::Mcp => Name::Mcp,
            Card::Memory => Name::Memory,
            Card::Config => Name::Config,
            Card::Skills => Name::Skills,
            Card::Hooks => Name::Hooks,
        }
    }

    const fn about(self) -> &'static str {
        match self {
            Card::Help => "the commands you can type",
            Card::Stats => "speed of the last run and of this session",
            Card::Mcp => "MCP servers and how each started",
            Card::Memory => "notes earlier sessions saved",
            Card::Config => "settings in force and where each came from",
            Card::Skills => "skills loaded for this session",
            Card::Hooks => "commands that run at set moments of a chat",
        }
    }

    fn head(self, echoed: bool, width: u16, palette: Palette) -> Line {
        card_head(self.name().word(), self.about(), echoed, width, palette)
    }
}

pub(crate) fn help_rows(echoed: bool, width: u16, palette: Palette) -> Vec<Line> {
    let entry = |name: &Name| Entry {
        term: name.usage(),
        says: name.help(),
        key: name.key(),
    };
    let escape = Entry {
        term: ESCAPE.0.to_owned(),
        says: ESCAPE.1,
        key: None,
    };
    let all: Vec<Entry> = Name::ALL
        .iter()
        .map(entry)
        .chain(iter::once(escape.clone()))
        .collect();
    let columns = Columns::of(&all, width);
    let mut rows = vec![Card::Help.head(echoed, width, palette)];
    for group in Group::ALL {
        rows.push(Line::styled(
            &truncate_boundary(group.title(), width),
            palette.style(Role::Accent).bold(),
        ));
        let named = Name::ALL
            .iter()
            .filter(|name| name.group() == group)
            .map(entry);
        for one in named.chain((group == Group::Other).then(|| escape.clone())) {
            rows.extend(columns.rows(&one, palette));
        }
    }
    rows
}

// WHY: the idle hint row names its keys first and in this order, and a test holds every key of that row to a row here, so
// the two lists cannot drift apart; `tongs chat --help` carries the rest.
pub(crate) const fn key_card(keys: Keys) -> [(&'static str, &'static str); 12] {
    [
        (
            "/",
            "the commands; tab writes the one that matches, esc closes the list",
        ),
        ("?", "these keys, from an empty composer"),
        ("ctrl+d", "quit, from an empty composer"),
        ("enter", "send; beside a running turn, queue the message"),
        (keys.newline().hint, "a new line in the message"),
        ("ctrl+t", "the tree of this session"),
        ("ctrl+o", "the saved sessions of this folder"),
        (
            "ctrl+c",
            "stop a running turn; clear the text; on an empty composer a second press within a second quits",
        ),
        (
            "esc",
            "stop a running turn; reject an approval; close a list, a menu or a view",
        ),
        ("shift+tab", "the next mode: ask, edits, plan"),
        ("ctrl+e", "the whole thought being written; again folds it"),
        ("ctrl+y", "copy the answer so far, or the last one"),
    ]
}

const KEYS_ABOUT: &str = "the keys (`tongs chat --help` lists them all)";

pub(crate) fn key_rows(keys: Keys, width: u16, palette: Palette) -> Vec<Line> {
    let entries: Vec<Entry> = key_card(keys)
        .iter()
        .map(|(key, what)| Entry {
            term: (*key).to_owned(),
            says: what,
            key: None,
        })
        .collect();
    let head = Line::styled(
        &truncate_boundary(KEYS_ABOUT, width),
        palette.style(Role::Dim),
    );
    let columns = Columns::of(&entries, width);
    let mut rows = vec![head];
    for entry in &entries {
        rows.extend(columns.rows(entry, palette));
    }
    rows
}

#[derive(Clone)]
struct Entry {
    term: String,
    says: &'static str,
    key: Option<&'static str>,
}

struct Columns {
    width: u16,
    term: u16,
    keyed: u16,
}

impl Columns {
    fn of(entries: &[Entry], width: u16) -> Self {
        let term = entries
            .iter()
            .map(|entry| display_width(&entry.term))
            .max()
            .unwrap_or(0);
        let keyed = entries
            .iter()
            .filter(|entry| entry.key.is_some())
            .map(|entry| display_width(entry.says))
            .max()
            .unwrap_or(0);
        Self { width, term, keyed }
    }

    fn rows(&self, entry: &Entry, palette: Palette) -> Vec<Line> {
        let spaces = |cells: u16| Line::styled(&" ".repeat(usize::from(cells)), Style::DEFAULT);
        let lead = INDENT + self.term + GAP;
        let beside = self.width.saturating_sub(lead);
        let dim = palette.style(Role::Dim);
        let mut row = spaces(INDENT);
        row.push_text(&entry.term, palette.style(Role::Text));
        let (mut rows, under, room) = if beside >= MIN_HELP {
            (Vec::new(), lead, beside)
        } else {
            (
                vec![std::mem::take(&mut row)],
                2 * INDENT,
                self.width.saturating_sub(2 * INDENT),
            )
        };
        let says = wrap_words(entry.says, room);
        let last = says.len().saturating_sub(1);
        for (index, text) in says.iter().enumerate() {
            let mut line = std::mem::take(&mut row);
            line.append(&spaces(under.saturating_sub(line.width())));
            line.push_text(text, dim);
            if index == last
                && let Some(key) = entry.key
            {
                let column = under + self.keyed + GAP;
                if column + display_width(key) <= self.width {
                    line.append(&spaces(column.saturating_sub(line.width())));
                } else if line.width() + GAP + display_width(key) > self.width {
                    rows.push(std::mem::replace(&mut line, spaces(under)));
                } else {
                    line.append(&spaces(GAP));
                }
                line.push_text(key, dim);
            }
            rows.push(line);
        }
        rows
    }
}

pub(crate) fn model_rows(
    model: &str,
    engine: &str,
    chosen: Option<&str>,
    engines: &[Engine],
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    let mut pieces = vec![
        ("model".to_owned(), ash),
        (model.to_owned(), text),
        ("·".to_owned(), faint),
        ("engine".to_owned(), ash),
        (engine.to_owned(), text),
    ];
    if let Some(chosen) = chosen {
        pieces.push((format!("(config: {chosen})"), ash));
    }
    if engines.len() > 1 {
        pieces.push(("·".to_owned(), faint));
        pieces.push(("engines in the config:".to_owned(), ash));
        pieces.push((names(engines), text));
    }
    wrap_pieces(&pieces, width.saturating_sub(INDENT))
        .into_iter()
        .map(|row| {
            let mut line = Line::styled(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
            line.append(&row);
            line
        })
        .collect()
}

pub(crate) fn engine_menu(
    (model, engine, chosen): (&str, &str, Option<&str>),
    engines: &[Engine],
    cursor: usize,
    width: u16,
    palette: Palette,
) -> Rows {
    let in_force = chosen.and_then(|chosen| engines.iter().position(|e| e.name == chosen));
    let mut title = Line::styled("  ", Style::DEFAULT);
    title.push_text("model", palette.style(Role::Text).bold());
    if in_force.is_none() {
        title.push_text(
            &format!(" {} · engine {}", clean(model), clean(engine)),
            palette.style(Role::Dim),
        );
    }
    let name_cells = engines
        .iter()
        .map(|engine| display_width(&clean(&engine.name)))
        .max()
        .unwrap_or(0);
    let options = engines
        .iter()
        .enumerate()
        .map(|(index, engine)| {
            let served = if in_force == Some(index) {
                Some(model)
            } else {
                engine.model.as_deref()
            };
            let says: Vec<String> = [served, engine.host.as_deref()]
                .into_iter()
                .flatten()
                .map(clean)
                .collect();
            option_row(
                Mark::of(index, cursor, in_force),
                &engine.name,
                name_cells,
                None,
                &says.join(" · "),
                width,
                palette,
            )
        })
        .collect();
    Rows {
        title: title.truncated(width),
        options,
        selected: cursor.min(engines.len().saturating_sub(1)),
        footer: None,
    }
}

pub(crate) fn engine_rows(
    lead: &str,
    name: &str,
    model: &str,
    engine: &str,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    let pieces = [
        (lead.to_owned(), ash),
        (name.to_owned(), text),
        ("·".to_owned(), faint),
        (model.to_owned(), text),
        ("on".to_owned(), ash),
        (engine.to_owned(), text),
    ];
    wrap_pieces(&pieces, width.saturating_sub(INDENT))
        .into_iter()
        .map(|row| {
            let mut line = Line::styled(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
            line.append(&row);
            line
        })
        .collect()
}

pub(crate) fn mcp_rows(
    listing: &McpListing,
    echoed: bool,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    let bad = palette.style(Role::Error);
    let ok = palette.style(Role::Ok);
    let mut rows = vec![Card::Mcp.head(echoed, width, palette)];
    let mut put = |pieces: &[(String, Style)], extra: u16| {
        let lead = INDENT + extra;
        for row in wrap_pieces(pieces, width.saturating_sub(lead)) {
            let mut line = Line::styled(&" ".repeat(usize::from(lead)), Style::DEFAULT);
            line.append(&row);
            rows.push(line);
        }
    };
    match listing {
        McpListing::Off { flag } => put(
            &[
                ("MCP servers are off:".to_owned(), ash),
                (flag.clone(), text),
                ("was given, so none was read or started".to_owned(), ash),
            ],
            0,
        ),
        McpListing::Servers(cards) if cards.is_empty() => put(
            &[(
                "no MCP servers are listed: add them under `mcpServers` in the config file (`tongs config` shows where it is)"
                    .to_owned(),
                ash,
            )],
            0,
        ),
        McpListing::Servers(cards) => {
            for card in cards {
                put(&card_pieces(card, ash, text, faint, bad, ok), 0);
                match &card.state {
                    McpState::Failed { why } | McpState::Exited { why } => {
                        put(&[(flat(why), ash)], INDENT);
                    }
                    McpState::Running | McpState::Cancelled => {}
                }
                for skipped in &card.skipped {
                    put(
                        &[
                            ("skipped".to_owned(), ash),
                            (skipped.name.clone(), text),
                            ("—".to_owned(), faint),
                            (flat(&skipped.why), ash),
                        ],
                        INDENT,
                    );
                }
            }
        }
    }
    rows
}

pub(crate) fn memory_rows(text: &str, echoed: bool, width: u16, palette: Palette) -> Vec<Line> {
    let mut rows = vec![Card::Memory.head(echoed, width, palette)];
    rows.extend(text_rows(text, width, palette));
    rows
}

pub(crate) fn config_rows(text: &str, echoed: bool, width: u16, palette: Palette) -> Vec<Line> {
    let mut rows = vec![Card::Config.head(echoed, width, palette)];
    rows.extend(text_rows(text, width, palette));
    rows
}

pub(crate) fn text_rows(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    let tone = palette.style(Role::Text);
    let mut rows = Vec::new();
    for line in text.lines() {
        let words = flat(&clean(line));
        if words.is_empty() {
            rows.push(Line::new());
            continue;
        }
        for row in wrap_pieces(&[(words, tone)], width.saturating_sub(INDENT)) {
            let mut indented = Line::styled(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
            indented.append(&row);
            rows.push(indented);
        }
    }
    rows
}

const SKILLS_WIDE: u16 = 56;

fn push_wrapped(rows: &mut Vec<Line>, width: u16, pieces: &[(String, Style)], extra: u16) {
    let lead = INDENT + extra;
    for row in wrap_pieces(pieces, width.saturating_sub(lead)) {
        let mut line = Line::styled(&" ".repeat(usize::from(lead)), Style::DEFAULT);
        line.append(&row);
        rows.push(line);
    }
}

pub(crate) fn skills_rows(
    listing: &SkillListing,
    echoed: bool,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let mut rows = vec![Card::Skills.head(echoed, width, palette)];
    rows.extend(skills_body(listing, width, palette));
    rows
}

fn skills_body(listing: &SkillListing, width: u16, palette: Palette) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let mut rows = Vec::new();
    if let Some(why) = &listing.off {
        push_wrapped(
            &mut rows,
            width,
            &[("skills are off:".to_owned(), ash), (flat(why), text)],
            0,
        );
        return rows;
    }
    if listing.loaded.is_empty()
        && listing.unlisted.is_empty()
        && listing.skipped.is_empty()
        && listing.shadowed.is_empty()
    {
        push_wrapped(
            &mut rows,
            width,
            &[(
                "no skills loaded (look in .tongs/skills, .agents/skills, .claude/skills, ~/.config/tongs/skills, ~/.agents/skills, ~/.claude/skills)"
                    .to_owned(),
                ash,
            )],
            0,
        );
        return rows;
    }
    push_loaded_skills(&mut rows, &listing.loaded, width, palette);
    push_skill_notes(&mut rows, listing, width, palette);
    rows
}

const HOOKS_WIDE: u16 = 60;

pub(crate) fn hooks_rows(
    listing: &HookListing,
    echoed: bool,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let mut rows = vec![Card::Hooks.head(echoed, width, palette)];
    rows.extend(hooks_body(listing, width, palette));
    rows
}

fn hooks_body(listing: &HookListing, width: u16, palette: Palette) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let mut rows = Vec::new();
    if let Some(why) = &listing.off {
        push_wrapped(
            &mut rows,
            width,
            &[("hooks are off:".to_owned(), ash), (flat(why), text)],
            0,
        );
        return rows;
    }
    if listing.hooks.is_empty() && listing.untrusted_project.is_none() {
        push_wrapped(
            &mut rows,
            width,
            &[(
                "no hooks configured (add a \"hooks\" key in your user config file)".to_owned(),
                ash,
            )],
            0,
        );
        return rows;
    }
    if !listing.hooks.is_empty() {
        if width >= HOOKS_WIDE {
            push_hooks_wide(&mut rows, &listing.hooks, width, palette);
        } else {
            push_hooks_narrow(&mut rows, &listing.hooks, width, palette);
        }
    }
    if let Some(untrusted) = &listing.untrusted_project {
        let header = format!(
            "untrusted repository hooks in {} (sha256 {}) — run /hooks trust to review and trust:",
            flat(&untrusted.path),
            flat(&untrusted.short_hash)
        );
        push_wrapped(&mut rows, width, &[(header, ash)], 0);
        if !untrusted.hooks.is_empty() {
            if width >= HOOKS_WIDE {
                push_hooks_wide(&mut rows, &untrusted.hooks, width, palette);
            } else {
                push_hooks_narrow(&mut rows, &untrusted.hooks, width, palette);
            }
        }
    }
    rows
}

fn push_hooks_wide(rows: &mut Vec<Line>, hooks: &[HookRow], width: u16, palette: Palette) {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let code = palette.style(Role::Code);
    let bad = palette.style(Role::Error).bold();
    let name_col = hooks
        .iter()
        .map(|h| display_width(&clean(&h.name)))
        .max()
        .unwrap_or(0);
    let has_project = hooks.iter().any(|h| h.project);
    let project_col = if has_project {
        display_width("project")
    } else {
        0
    };
    let event_col = hooks
        .iter()
        .map(|h| display_width(&clean(&h.event)))
        .max()
        .unwrap_or(0);
    let matcher_col = hooks
        .iter()
        .filter_map(|h| h.matcher.as_deref())
        .map(|m| display_width(&clean(&exact(m))))
        .max()
        .unwrap_or(0);
    let badge = "  failed last run";
    let badge_w = display_width(badge);
    for hook in hooks {
        let name = flat(&hook.name);
        let event = flat(&hook.event);
        let cmd = exact(&hook.command);
        let mut row = Line::styled(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
        row.push_text(&name, text);
        let pad_name = name_col.saturating_sub(display_width(&clean(&name))) + GAP;
        row.push_text(&" ".repeat(usize::from(pad_name)), Style::DEFAULT);
        if has_project {
            let tag = if hook.project { "project" } else { "" };
            if !tag.is_empty() {
                row.push_text(tag, ash);
            }
            let pad_tag = project_col.saturating_sub(display_width(tag)) + GAP;
            row.push_text(&" ".repeat(usize::from(pad_tag)), Style::DEFAULT);
        }
        row.push_text(&event, ash);
        let pad_event = event_col.saturating_sub(display_width(&clean(&event))) + GAP;
        row.push_text(&" ".repeat(usize::from(pad_event)), Style::DEFAULT);
        if matcher_col > 0 {
            let m = hook.matcher.as_deref().map(exact).unwrap_or_default();
            if !m.is_empty() {
                row.push_text(&m, code);
            }
            let pad_m = matcher_col.saturating_sub(display_width(&clean(&m))) + GAP;
            row.push_text(&" ".repeat(usize::from(pad_m)), Style::DEFAULT);
        }
        let tail_w = if hook.failed_last_run { badge_w } else { 0 };
        let cmd_room = width.saturating_sub(row.width().saturating_add(tail_w));
        if cmd_room > 0 {
            let cut_cmd = Line::styled(&cmd, ash).truncated(cmd_room);
            row.append(&cut_cmd);
        }
        if hook.failed_last_run {
            row.push_text(badge, bad);
        }
        rows.push(row.truncated(width));
    }
}

fn push_hooks_narrow(rows: &mut Vec<Line>, hooks: &[HookRow], width: u16, palette: Palette) {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    let code = palette.style(Role::Code);
    let bad = palette.style(Role::Error).bold();
    let pad1 = " ".repeat(usize::from(INDENT));
    let pad2 = " ".repeat(usize::from(2 * INDENT));
    for hook in hooks {
        let name = flat(&hook.name);
        let event = flat(&hook.event);
        let cmd = exact(&hook.command);
        let mut head = Line::styled(&pad1, Style::DEFAULT);
        head.push_text(&name, text);
        if hook.project {
            head.push_text(" · ", faint);
            head.push_text("project", ash);
        }
        head.push_text(" · ", faint);
        head.push_text(&event, ash);
        let matcher_on_head = hook.matcher.as_deref().map(exact).filter(|m| !m.is_empty());
        let mut separate_matcher = None;
        if let Some(m) = matcher_on_head {
            if head.width() + 3 + display_width(&clean(&m)) <= width {
                head.push_text(" · ", faint);
                head.push_text(&m, code);
            } else {
                separate_matcher = Some(m);
            }
        }
        rows.push(head.truncated(width));
        if let Some(m) = separate_matcher {
            let mut mrow = Line::styled(&pad2, Style::DEFAULT);
            mrow.push_text(&m, code);
            rows.push(mrow.truncated(width));
        }
        let mut body = Line::styled(&pad2, Style::DEFAULT);
        body.push_text(&cmd, ash);
        rows.push(body.truncated(width));
        if hook.failed_last_run {
            let mut fail = Line::styled(&pad2, Style::DEFAULT);
            fail.push_text("failed last run", bad);
            rows.push(fail.truncated(width));
        }
    }
}

fn push_loaded_skills(
    rows: &mut Vec<Line>,
    loaded: &[crate::event::SkillRow],
    width: u16,
    palette: Palette,
) {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    if loaded.is_empty() {
        push_wrapped(rows, width, &[("no skills loaded".to_owned(), ash)], 0);
        return;
    }
    if width >= SKILLS_WIDE {
        let name_col = loaded
            .iter()
            .map(|skill| display_width(&clean(&skill.name)))
            .max()
            .unwrap_or(0);
        let source_col = loaded
            .iter()
            .map(|skill| display_width(&clean(&skill.source)))
            .max()
            .unwrap_or(0);
        for skill in loaded {
            let name = flat(&skill.name);
            let source = flat(&skill.source);
            let desc = flat(&skill.description);
            let mut row = Line::styled(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
            row.push_text(&name, text);
            let pad_name = name_col.saturating_sub(display_width(&clean(&name))) + GAP;
            row.push_text(&" ".repeat(usize::from(pad_name)), Style::DEFAULT);
            row.push_text(&source, ash);
            let pad_src = source_col.saturating_sub(display_width(&clean(&source))) + GAP;
            row.push_text(&" ".repeat(usize::from(pad_src)), Style::DEFAULT);
            row.push_text(&desc, ash);
            rows.push(row.truncated(width));
            if skill.shadows_builtin {
                push_wrapped(
                    rows,
                    width,
                    &[(
                        format!("built-in /{name} wins; ask the model or call the skill tool"),
                        ash,
                    )],
                    INDENT,
                );
            }
        }
    } else {
        for skill in loaded {
            let name = flat(&skill.name);
            let source = flat(&skill.source);
            let desc = flat(&skill.description);
            let mut head = Line::styled(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
            head.push_text(&name, text);
            head.push_text(" · ", faint);
            head.push_text(&source, ash);
            rows.push(head.truncated(width));
            let mut body = Line::styled(&" ".repeat(usize::from(2 * INDENT)), Style::DEFAULT);
            body.push_text(&desc, ash);
            rows.push(body.truncated(width));
            if skill.shadows_builtin {
                push_wrapped(
                    rows,
                    width,
                    &[(
                        format!("built-in /{name} wins; ask the model or call the skill tool"),
                        ash,
                    )],
                    INDENT,
                );
            }
        }
    }
}

fn push_skill_notes(rows: &mut Vec<Line>, listing: &SkillListing, width: u16, palette: Palette) {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    let bad = palette.style(Role::Error);
    if !listing.unlisted.is_empty() {
        push_wrapped(rows, width, &[("not listed (over 64):".to_owned(), ash)], 0);
        for item in &listing.unlisted {
            let mut row = Line::styled(&" ".repeat(usize::from(2 * INDENT)), Style::DEFAULT);
            row.push_text(&flat(&item.name), text);
            row.push_text(" · ", faint);
            row.push_text(&flat(&item.source), ash);
            rows.push(row.truncated(width));
        }
    }
    if !listing.skipped.is_empty() {
        push_wrapped(rows, width, &[("skipped:".to_owned(), ash)], 0);
        for item in &listing.skipped {
            push_wrapped(
                rows,
                width,
                &[
                    (flat(&item.name), text),
                    (format!("({})", flat(&item.source)), ash),
                    ("—".to_owned(), faint),
                    (flat(&item.reason), bad),
                ],
                INDENT,
            );
        }
    }
    if !listing.shadowed.is_empty() {
        push_wrapped(rows, width, &[("shadowed:".to_owned(), ash)], 0);
        for item in &listing.shadowed {
            push_wrapped(
                rows,
                width,
                &[
                    (flat(&item.name), text),
                    (format!("({})", flat(&item.source)), ash),
                    ("—".to_owned(), faint),
                    (format!("shadowed by {}", flat(&item.by)), ash),
                ],
                INDENT,
            );
        }
    }
}

pub(crate) fn stats_rows(
    card: &StatsCard,
    echoed: bool,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let plural = |n: usize| if n == 1 { "request" } else { "requests" };
    let mut rows = vec![Card::Stats.head(echoed, width, palette)];
    if card.last_run.is_empty() {
        push_wrapped(
            &mut rows,
            width,
            &[(
                "no model request has been answered in this session yet".to_owned(),
                ash,
            )],
            0,
        );
    } else {
        push_wrapped(
            &mut rows,
            width,
            &[
                ("last run".to_owned(), text),
                (
                    format!("{} {}", card.last_run.len(), plural(card.last_run.len())),
                    ash,
                ),
            ],
            0,
        );
        for (at, request) in card.last_run.iter().enumerate() {
            let counted = Counted {
                reused: request.reused,
                computed: request.computed,
                completion: request.completion,
                figures: request.figures,
            };
            let label = format!("request {}:", at + 1);
            let parts = counted.parts("first token", ("took", request.wall_ms));
            push_parts(&mut rows, width, Some(&label), &parts, palette);
        }
    }
    let session = &card.session;
    push_wrapped(
        &mut rows,
        width,
        &[
            ("session".to_owned(), text),
            (
                format!(
                    "{} {}",
                    session.requests,
                    plural(usize::try_from(session.requests).unwrap_or(usize::MAX))
                ),
                ash,
            ),
        ],
        0,
    );
    let totals = Counted {
        reused: session.reused,
        computed: session.computed,
        completion: session.completion,
        figures: session.figures,
    };
    let parts = totals.parts("first token median", ("total", session.wall_ms));
    push_parts(&mut rows, width, None, &parts, palette);
    rows
}

#[derive(Clone, Copy)]
struct Counted {
    reused: Option<Tokens>,
    computed: Option<Tokens>,
    completion: Option<Tokens>,
    figures: Figures,
}

impl Counted {
    fn parts(self, wait: &str, took: (&str, u64)) -> Vec<String> {
        let mut parts = vec![format!("{} {}", took.0, wait_words(took.1))];
        parts.extend(read_words(self.computed, self.reused));
        parts.extend(
            self.completion
                .map(|n| format!("wrote {} tokens", format_tokens(n))),
        );
        parts.extend(self.figures.parts_with(wait));
        parts
    }
}

const PARTS_LEAD: u16 = 2 * INDENT;

// WHY: a label that leaves fewer than this many cells beside it would stack one figure a row, so it stands alone instead.
const HANG_ROOM: u16 = 12;

fn push_parts(
    rows: &mut Vec<Line>,
    width: u16,
    label: Option<&str>,
    parts: &[String],
    palette: Palette,
) {
    let ash = palette.style(Role::Dim);
    let faint = palette.style(Role::Faint);
    let avail = width.saturating_sub(PARTS_LEAD).max(1);
    let label_cells = label.map_or(0, |label| display_width(label) + 1);
    let hang = if label_cells + HANG_ROOM <= avail {
        label_cells
    } else {
        0
    };
    let room = avail.saturating_sub(hang).max(1);
    let mut lines: Vec<Vec<String>> = Vec::new();
    let mut used = 0;
    for part in parts {
        let cells = display_width(part);
        if cells > room {
            lines.extend(wrap_words(part, room).into_iter().map(|piece| vec![piece]));
            used = room;
            continue;
        }
        match lines.last_mut() {
            Some(row) if used + 3 + cells <= room => {
                row.push(part.clone());
                used += 3 + cells;
            }
            _ => {
                lines.push(vec![part.clone()]);
                used = cells;
            }
        }
    }
    let lead = Line::styled(&" ".repeat(usize::from(PARTS_LEAD)), Style::DEFAULT);
    if let Some(label) = label
        && hang == 0
    {
        let mut line = lead.clone();
        line.push_text(label, palette.style(Role::Text));
        rows.push(line);
    }
    for (at, row) in lines.iter().enumerate() {
        let mut line = lead.clone();
        match (at, label) {
            (0, Some(label)) if hang > 0 => {
                line.push_text(label, palette.style(Role::Text));
                line.push_text(" ", Style::DEFAULT);
            }
            _ => line.push_text(&" ".repeat(usize::from(hang)), Style::DEFAULT),
        }
        for (i, part) in row.iter().enumerate() {
            if i > 0 {
                line.push_text(" · ", faint);
            }
            line.push_text(part, ash);
        }
        rows.push(line);
    }
}

fn read_words(computed: Option<Tokens>, reused: Option<Tokens>) -> Option<String> {
    match (computed, reused) {
        (Some(computed), Some(reused)) => Some(format!(
            "read {} new, {} reused",
            format_tokens(computed),
            format_tokens(reused)
        )),
        (Some(computed), None) => Some(format!("read {} new", format_tokens(computed))),
        (None, Some(reused)) => Some(format!("reused {}", format_tokens(reused))),
        (None, None) => None,
    }
}

fn card_pieces(
    card: &McpCard,
    ash: Style,
    text: Style,
    faint: Style,
    bad: Style,
    ok: Style,
) -> Vec<(String, Style)> {
    let mut pieces = vec![(card.name.clone(), text)];
    let (word, style) = match &card.state {
        McpState::Running => ("running", ok),
        McpState::Failed { .. } => ("failed", bad),
        McpState::Cancelled => ("cancelled", bad),
        McpState::Exited { .. } => ("exited", bad),
    };
    pieces.push((word.to_owned(), style));
    match &card.state {
        McpState::Running | McpState::Exited { .. } => {
            let tools = if card.tools == 1 { "tool" } else { "tools" };
            pieces.push(("·".to_owned(), faint));
            pieces.push((format!("{} {tools}", card.tools), ash));
            pieces.push(("·".to_owned(), faint));
            pieces.push((format!("{} skipped", card.skipped.len()), ash));
            pieces.push(("·".to_owned(), faint));
            pieces.push((format!("{} list_changed ignored", card.list_changed), ash));
            if card.in_session != card.tools {
                pieces.push(("·".to_owned(), faint));
                pieces.push((format!("this session has {}", card.in_session), ash));
            }
        }
        McpState::Failed { .. } | McpState::Cancelled => {}
    }
    pieces
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) struct Form {
    pub(crate) line: Line,
    pub(crate) beside_status: bool,
}

pub(crate) fn completion_forms(offer: &Offer, text: &str, palette: Palette) -> Vec<Form> {
    let ash = palette.style(Role::Dim);
    let bright = palette.style(Role::Text);
    let lead = || Line::styled("  ", Style::DEFAULT);
    match offer {
        Offer::Names(names) => match names.as_slice() {
            [one] => {
                let form = |help: bool, tab: bool| {
                    let mut line = lead();
                    line.push_text(&one.to_string(), bright);
                    if help {
                        line.push_text(" ", Style::DEFAULT);
                        line.push_text(one.help(), ash);
                    }
                    if tab {
                        line.push_text("  ", Style::DEFAULT);
                        line.push_text("tab", bright);
                        line.push_text(" complete", ash);
                    }
                    line
                };
                if completed(text).is_some() {
                    vec![
                        Form {
                            line: form(true, true),
                            beside_status: true,
                        },
                        Form {
                            line: form(false, true),
                            beside_status: true,
                        },
                        Form {
                            line: form(false, false),
                            beside_status: false,
                        },
                    ]
                } else {
                    vec![
                        Form {
                            line: form(true, false),
                            beside_status: true,
                        },
                        Form {
                            line: form(false, false),
                            beside_status: true,
                        },
                    ]
                }
            }
            several => (1..=several.len())
                .rev()
                .map(|shown| {
                    let mut line = lead();
                    for (place, name) in several.iter().take(shown).enumerate() {
                        if place > 0 {
                            line.push_text("  ", Style::DEFAULT);
                        }
                        line.push_text(&name.to_string(), bright);
                    }
                    if shown < several.len() {
                        line.push_text("  …", ash);
                    }
                    Form {
                        line,
                        beside_status: true,
                    }
                })
                .collect(),
        },
        Offer::Shell => [
            ("shell line", " · runs as a command, not sent to the model"),
            ("shell line", " · runs as a command"),
            ("shell line", ""),
        ]
        .into_iter()
        .enumerate()
        .map(|(place, (name, words))| {
            let mut line = lead();
            line.push_text(name, bright);
            line.push_text(words, ash);
            Form {
                line,
                beside_status: place < 2,
            }
        })
        .collect(),
        Offer::DidYouMean(near) => ["did you mean ", "mean ", ""]
            .into_iter()
            .enumerate()
            .map(|(place, words)| {
                let mut line = lead();
                line.push_text(words, ash);
                line.push_text(&near.to_string(), bright);
                Form {
                    line,
                    beside_status: place == 0,
                }
            })
            .collect(),
    }
}

pub(crate) fn unknown_refusal(name: &str, near: Option<&str>) -> (String, String) {
    if name.is_empty() {
        return (
            "a / with no command after it".to_owned(),
            "/help lists the commands; // sends a lone / as a message".to_owned(),
        );
    }
    let next = match near {
        Some(near) => format!("did you mean /{near}? //{name} sends it as a message"),
        None => format!("/help lists the commands; //{name} sends it as a message"),
    };
    (format!("unknown command /{name}"), next)
}

pub(crate) fn shell_refusal(why: ShellWhy) -> (String, String) {
    match why {
        ShellWhy::Empty => (
            "a ! with no command after it".to_owned(),
            "write the command after it (!ls); a space before the ! sends it as a message"
                .to_owned(),
        ),
        ShellWhy::ManyLines => (
            "a ! line is one line".to_owned(),
            "join the command into one line; a space before the ! sends the text as a message"
                .to_owned(),
        ),
    }
}

pub(crate) fn malformed_refusal(command: Name, why: Why) -> (String, String) {
    (why.says(command), format!("usage: {}", command.usage()))
}

fn names(engines: &[Engine]) -> String {
    engines
        .iter()
        .map(|engine| engine.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn unknown_engine_refusal(name: &str, engines: &[Engine]) -> (String, String) {
    if engines.is_empty() {
        (
            format!("/model {name}: not an engine of the config"),
            "the config names no engines: `tongs chat --endpoint URL` starts a chat on a server, and an engine is named under `engines` in the config file".to_owned(),
        )
    } else {
        (
            format!("/model {name}: not an engine of the config"),
            format!("the engines are {}", names(engines)),
        )
    }
}

pub(crate) fn set_bare_refusal() -> (String, String) {
    let keys: Vec<&str> = ShowKey::ALL.into_iter().map(ShowKey::word).collect();
    (
        "/set takes a KEY and a VALUE".to_owned(),
        format!(
            "the keys are {}; the change holds for this chat only, `tongs config set KEY VALUE` writes the file",
            keys.join(", ")
        ),
    )
}

pub(crate) fn busy_refusal(command: Name) -> (String, String) {
    (
        format!("/{} needs no turn running", command.word()),
        "the line stays here: esc stops the turn, then enter runs it".to_owned(),
    )
}

pub(crate) fn theme_rows(width: u16, palette: Palette) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let accent = palette.style(Role::Accent);
    let faint = palette.style(Role::Faint);
    let mut rows = Vec::new();
    let header_pieces = [
        ("theme".to_owned(), ash),
        (
            format!("{} ({})", palette.scheme().word(), palette.theme().word()),
            accent.bold(),
        ),
        ("·".to_owned(), faint),
        (
            format!("surfaces {}", if palette.surfaces() { "on" } else { "off" }),
            ash,
        ),
    ];
    for row in wrap_pieces(&header_pieces, width.saturating_sub(INDENT)) {
        let mut line = Line::styled(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
        line.append(&row);
        rows.push(line);
    }
    let name_col = Scheme::ALL
        .iter()
        .map(|s| display_width(s.word()))
        .max()
        .unwrap_or(0);
    for scheme in Scheme::ALL {
        let preview = palette.with_scheme(scheme);
        let active = scheme == palette.scheme();
        let mut line = Line::styled("  ", Style::DEFAULT);
        line.push_text(if active { "▸ " } else { "  " }, accent);
        line.push_text(scheme.word(), if active { text.bold() } else { text });
        let pad = name_col.saturating_sub(display_width(scheme.word())) + 2;
        line.push_text(&" ".repeat(usize::from(pad)), Style::DEFAULT);
        for role in [
            Role::Accent,
            Role::Code,
            Role::Ok,
            Role::Warn,
            Role::Error,
            Role::Keyword,
        ] {
            line.push_text("▐", preview.style(role));
        }
        line.push_text("  ", Style::DEFAULT);
        line.push_text(scheme.about(), ash);
        rows.push(line.truncated(width));
    }
    let mut hint = Line::styled("  ", Style::DEFAULT);
    hint.push_text(
        "use /theme NAME (or dark / light) · /set surfaces true|false",
        ash,
    );
    rows.push(hint.truncated(width));
    rows
}

pub(crate) fn theme_changed_rows(width: u16, palette: Palette) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let accent = palette.style(Role::Accent);
    let faint = palette.style(Role::Faint);
    let label = format!("{} ({})", palette.scheme().word(), palette.theme().word());
    let pieces = [
        ("theme".to_owned(), ash),
        (label, accent.bold()),
        ("·".to_owned(), faint),
        (
            "this chat only; `tongs config set theme NAME` writes the file".to_owned(),
            ash,
        ),
    ];
    wrap_pieces(&pieces, width.saturating_sub(INDENT))
        .into_iter()
        .map(|row| {
            let mut line = Line::styled(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
            line.append(&row);
            line
        })
        .collect()
}

pub(crate) fn unknown_theme_refusal(given: &str) -> (String, String) {
    let names: Vec<&str> = Scheme::ALL.into_iter().map(Scheme::word).collect();
    (
        format!("/theme {given}: unknown palette"),
        format!(
            "use dark, light, {}, or <name>-dark / <name>-light",
            names.join(", ")
        ),
    )
}

pub(crate) fn theme_menu(width: u16, palette: Palette, cursor: usize) -> Rows {
    let cursor = cursor.min(Scheme::ALL.len().saturating_sub(1));
    let mut title = Line::styled("  ", Style::DEFAULT);
    title.push_text("theme ", palette.style(Role::Dim));
    title.push_text(
        &format!("{} ({})", palette.scheme().word(), palette.theme().word()),
        palette.style(Role::Accent).bold(),
    );
    let name_col = Scheme::ALL
        .iter()
        .map(|s| display_width(s.word()))
        .max()
        .unwrap_or(0);
    let options = Scheme::ALL
        .into_iter()
        .enumerate()
        .map(|(idx, scheme)| {
            let preview = palette.with_scheme(scheme);
            let mark = Mark::of(idx, cursor, None);
            let mut swatches = Line::new();
            for role in [
                Role::Accent,
                Role::Code,
                Role::Ok,
                Role::Warn,
                Role::Error,
                Role::Keyword,
            ] {
                let style = if mark.picked() {
                    preview.on(role, Tint::Selected)
                } else {
                    preview.style(role)
                };
                swatches.push_text("▐", style);
            }
            option_row(
                mark,
                scheme.word(),
                name_col,
                Some(&swatches),
                scheme.about(),
                width,
                palette,
            )
        })
        .collect();
    Rows {
        title: title.truncated(width),
        options,
        selected: cursor,
        footer: Some(theme_preview_row(width, palette)),
    }
}

fn theme_preview_row(width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("  preview  ", palette.style(Role::Dim));
    let code_bg = palette.surface_style(Tint::Code);
    line.push_text(" ", code_bg);
    line.push_text("fn", palette.on(Role::Keyword, Tint::Code));
    line.push_text(" ", code_bg);
    line.push_text("ok", palette.on(Role::Function, Tint::Code));
    line.push_text("() -> ", palette.on(Role::Text, Tint::Code));
    line.push_text("\"live\"", palette.on(Role::String, Tint::Code));
    line.push_text(" ", code_bg);
    line.push_text("  ", Style::DEFAULT);
    line.push_text(" +add ", palette.on(Role::Ok, Tint::DiffAdd));
    line.push_text(" ", Style::DEFAULT);
    line.push_text(" -del ", palette.on(Role::Error, Tint::DiffDel));
    line.push_text("  ", Style::DEFAULT);
    line.push_text("94% cached", palette.style(Role::Accent).bold());
    line.truncated(width)
}

pub(crate) fn command_popup_rows(
    names: &[Name],
    typed: &str,
    picked: Option<usize>,
    budget: usize,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    if names.is_empty() || budget == 0 {
        return Vec::new();
    }
    let anchor = picked.unwrap_or(0);
    let slice = window_slice(names.len(), anchor, budget);
    let mut rows = Vec::with_capacity(budget);
    if slice.above > 0 {
        rows.push(more_row(slice.above, palette));
    }
    let usages: Vec<String> = names.iter().map(|n| n.usage()).collect();
    let col = usages.iter().map(|u| display_width(u)).max().unwrap_or(0);
    let prefix_len = typed.len();
    for idx in slice.start..slice.end {
        let Some(&name) = names.get(idx) else {
            continue;
        };
        let Some(usage) = usages.get(idx) else {
            continue;
        };
        let selected = picked == Some(idx) || names.len() == 1;
        let (lead_style, hit_style, text_style, dim_style, space_style) = if selected {
            (
                palette.on(Role::Accent, Tint::Selected).bold(),
                palette.on(Role::Accent, Tint::Selected).bold(),
                palette.on(Role::Text, Tint::Selected).bold(),
                palette.on(Role::Dim, Tint::Selected),
                palette.surface_style(Tint::Selected),
            )
        } else {
            (
                Style::DEFAULT,
                palette.style(Role::Accent).bold(),
                palette.style(Role::Text),
                palette.style(Role::Dim),
                Style::DEFAULT,
            )
        };
        let mut line = Line::styled(if selected { "  ▸ " } else { "    " }, lead_style);
        let split = prefix_len.min(usage.chars().count());
        let positions: Vec<usize> = (0..split).collect();
        push_highlighted(&mut line, usage, &positions, text_style, hit_style);
        let pad = col.saturating_sub(display_width(usage)) + 2;
        line.push_text(&" ".repeat(usize::from(pad)), space_style);
        line.push_text(name.help(), dim_style);
        if let Some(key) = name.key() {
            line.push_text(&format!("  {key}"), dim_style);
        }
        let mut line = line.truncated(width);
        if selected {
            line.pad_surface(width, Tint::Selected, palette);
        }
        rows.push(line);
    }
    if slice.below > 0 {
        rows.push(more_row(slice.below, palette));
    }
    rows
}
