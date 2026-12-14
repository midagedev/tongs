//! What the commands say in the transcript: `/help`'s table, `/model`'s answer and the refusals. Roles only, the way
//! the key hints are drawn: what is typed in the text tone, what it means in ash.

use std::iter;

use super::{Name, Offer, ShellWhy, Why, completed};
use crate::cards::wrap_pieces;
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
use crate::width::{clean, display_width, wrap_words};

/// A row of `/help` that is a rule of the line, not a command: what the escape does.
const ESCAPE: (&str, &str) = ("//WORD", "send /WORD as a message, not as a command");

/// The rows' indent, in columns.
const INDENT: u16 = 2;

/// The columns between a usage and what it says.
const GAP: u16 = 2;

/// The fewest columns a help text may have beside its usage; narrower than that, the text goes under the usage.
const MIN_HELP: u16 = 18;

/// `/help`'s rows for a transcript `width` columns wide: the table, one command a row with its help in a second
/// column, and the escape under it. The help wraps inside its column, so it is read whole at any width; where the
/// column would be narrower than [`MIN_HELP`] each help goes under its usage instead.
pub(crate) fn help_rows(width: u16, palette: Palette) -> Vec<Line> {
    let entries: Vec<(String, &str)> = Name::ALL
        .iter()
        .map(|name| (name.usage(), name.help()))
        .chain(iter::once((ESCAPE.0.to_owned(), ESCAPE.1)))
        .collect();
    let first = entries
        .iter()
        .map(|(usage, _)| display_width(usage))
        .max()
        .unwrap_or(0);
    let beside = width.saturating_sub(INDENT + first + GAP);
    let mut rows = Vec::new();
    for (usage, help) in &entries {
        if beside >= MIN_HELP {
            let mut says = wrap_words(help, beside).into_iter();
            let mut row = Line::new();
            row.push_text(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
            row.push_text(usage, palette.style(Role::Text));
            let pad = first.saturating_sub(display_width(usage)) + GAP;
            row.push_text(&" ".repeat(usize::from(pad)), Style::DEFAULT);
            row.push_text(&says.next().unwrap_or_default(), palette.style(Role::Dim));
            rows.push(row);
            for more in says {
                let mut row = Line::new();
                let lead = INDENT + first + GAP;
                row.push_text(&" ".repeat(usize::from(lead)), Style::DEFAULT);
                row.push_text(&more, palette.style(Role::Dim));
                rows.push(row);
            }
        } else {
            let mut row = Line::new();
            row.push_text(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
            row.push_text(usage, palette.style(Role::Text));
            rows.push(row);
            for more in wrap_words(help, width.saturating_sub(2 * INDENT)) {
                let mut row = Line::new();
                row.push_text(&" ".repeat(usize::from(2 * INDENT)), Style::DEFAULT);
                row.push_text(&more, palette.style(Role::Dim));
                rows.push(row);
            }
        }
    }
    rows
}

/// `/model`'s answer: the model and engine in use, the engine of the config file the chat was started on (`chosen`) when
/// it was started on one, and the engines the file names when it names more than one.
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
    // Indented as `/help`'s rows are: both are answers, set in from the refusals' grammar.
    wrap_pieces(&pieces, width.saturating_sub(INDENT))
        .into_iter()
        .map(|row| {
            let mut line = Line::styled(&" ".repeat(usize::from(INDENT)), Style::DEFAULT);
            line.append(&row);
            line
        })
        .collect()
}

/// `/model`'s menu: the model and engine in use as the title, one option row an engine of the config file, the cursor on
/// the option `cursor` and the engine the chat is on (`chosen`, when it was started on one) marked `✓` when the cursor is
/// elsewhere.
pub(crate) fn engine_menu(
    (model, engine, chosen): (&str, &str, Option<&str>),
    engines: &[Engine],
    cursor: usize,
    width: u16,
    palette: Palette,
) -> Rows {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    let mut title = Line::styled("  ", Style::DEFAULT);
    title.push_text("model", ash);
    title.push_text(&format!(" {}", clean(model)), text.bold());
    title.push_text(" · ", faint);
    title.push_text("engine ", ash);
    title.push_text(&clean(engine), text);
    if let Some(chosen) = chosen {
        title.push_text(&format!(" (config: {})", clean(chosen)), ash);
    }
    let in_force = chosen.and_then(|chosen| engines.iter().position(|e| e.name == chosen));
    let options = engines
        .iter()
        .enumerate()
        .map(|(index, engine)| {
            option_row(
                Mark::of(index, cursor, in_force),
                &engine.name,
                0,
                None,
                "",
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

/// The row that says where the chat stands on an engine of the config: `lead` (`now on`, `already on`), the engine's
/// name in the config file, then its served model and kind. Indented as `/model`'s rows are.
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

/// `/mcp`'s answer: one card a server of the config file, as the host read it when the command was typed. A card is its
/// name, how it stands and its counts, then under it what the person needs to read whole: why a start failed or a server
/// exited, and each tool the chat does not offer with why. Nothing is cut: every row wraps.
pub(crate) fn mcp_rows(listing: &McpListing, width: u16, palette: Palette) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    let bad = palette.style(Role::Error);
    let ok = palette.style(Role::Ok);
    let mut rows = Vec::new();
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

/// `/memory`'s answer: the text the host read of the two notes files, a row a line, set in as the other answers are, each
/// line wrapped and cleaned (a note is a person's or a model's text). Nothing is cut.
pub(crate) fn memory_rows(text: &str, width: u16, palette: Palette) -> Vec<Line> {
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

/// Narrow-width threshold below which `/skills` stacks each skill's description on a second indented line.
const SKILLS_WIDE: u16 = 56;

/// Appends `pieces` wrapped to `width` minus `INDENT + extra` into `rows`.
fn push_wrapped(rows: &mut Vec<Line>, width: u16, pieces: &[(String, Style)], extra: u16) {
    let lead = INDENT + extra;
    for row in wrap_pieces(pieces, width.saturating_sub(lead)) {
        let mut line = Line::styled(&" ".repeat(usize::from(lead)), Style::DEFAULT);
        line.append(&row);
        rows.push(line);
    }
}

/// `/skills`'s answer: loaded skills (name, source, description cut to width), then any unlisted, skipped malformed
/// and shadowed skills; or why skills are off / that none were found.
pub(crate) fn skills_rows(listing: &SkillListing, width: u16, palette: Palette) -> Vec<Line> {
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

/// Narrow-width threshold below which `/hooks` stacks each hook's command and failure mark onto indented lines.
const HOOKS_WIDE: u16 = 60;

/// `/hooks`'s answer: configured hooks (name, event in words, matcher, command cut with an ellipsis, and any
/// `failed last run` mark), or why hooks are off / that none are configured.
pub(crate) fn hooks_rows(listing: &HookListing, width: u16, palette: Palette) -> Vec<Line> {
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

/// Wide `/hooks` layout: aligned columns (`name`, optional `project`, `event`, optional `matcher`, `command` cut with
/// `…`) with any `failed last run` badge preserved at the right.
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
        .map(|m| display_width(&clean(m)))
        .max()
        .unwrap_or(0);
    let badge = "  failed last run";
    let badge_w = display_width(badge);
    for hook in hooks {
        let name = flat(&hook.name);
        let event = flat(&hook.event);
        let cmd = flat(&hook.command);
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
            let m = hook.matcher.as_deref().map(flat).unwrap_or_default();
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

/// Narrow `/hooks` layout (`width < 60`, e.g. 40 columns): stacked rows per hook so name, optional `project` badge,
/// event, matcher, command (cut with `…`), and `failed last run` each stay legible.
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
        let cmd = flat(&hook.command);
        let mut head = Line::styled(&pad1, Style::DEFAULT);
        head.push_text(&name, text);
        if hook.project {
            head.push_text(" · ", faint);
            head.push_text("project", ash);
        }
        head.push_text(" · ", faint);
        head.push_text(&event, ash);
        let matcher_on_head = hook.matcher.as_deref().map(flat).filter(|m| !m.is_empty());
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

/// Loaded skills section of `/skills`: aligned columns on wide screens, stacked rows on narrow screens.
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

/// Trailing unlisted, skipped and shadowed sections of `/skills`.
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

/// `/stats`'s answer: a row a model request of the last run, then the session's totals. A part the engine did not
/// report, or the figure of which was not measured, is not on the row: no zero stands for it. Every row wraps.
pub(crate) fn stats_rows(card: &StatsCard, width: u16, palette: Palette) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    let mut rows = Vec::new();
    let mut put = |pieces: &[(String, Style)], extra: u16| {
        let lead = INDENT + extra;
        for row in wrap_pieces(pieces, width.saturating_sub(lead)) {
            let mut line = Line::styled(&" ".repeat(usize::from(lead)), Style::DEFAULT);
            line.append(&row);
            rows.push(line);
        }
    };
    let counts = |reused: Option<Tokens>,
                  computed: Option<Tokens>,
                  completion: Option<Tokens>,
                  figures: Figures,
                  wait: &str,
                  wall_ms: u64| {
        let mut parts: Vec<String> = Vec::new();
        parts.extend(reused.map(|n| format!("reused {}", format_tokens(n))));
        parts.extend(computed.map(|n| format!("computed {}", format_tokens(n))));
        parts.extend(completion.map(|n| format!("wrote {}", format_tokens(n))));
        parts.extend(figures.parts_with(wait));
        parts.push(format!("wall {}", wait_words(wall_ms)));
        let mut pieces: Vec<(String, Style)> = Vec::new();
        for (at, part) in parts.into_iter().enumerate() {
            if at > 0 {
                pieces.push(("·".to_owned(), faint));
            }
            pieces.push((part, ash));
        }
        pieces
    };
    let plural = |n: usize| if n == 1 { "request" } else { "requests" };
    if card.last_run.is_empty() {
        put(
            &[(
                "no model request has been answered in this session yet".to_owned(),
                ash,
            )],
            0,
        );
    } else {
        put(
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
            let mut pieces = vec![((at + 1).to_string(), faint)];
            pieces.extend(counts(
                request.reused,
                request.computed,
                request.completion,
                request.figures,
                "first token",
                request.wall_ms,
            ));
            put(&pieces, INDENT);
        }
    }
    let session = &card.session;
    put(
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
    put(
        &counts(
            session.reused,
            session.computed,
            session.completion,
            session.figures,
            "first token median",
            session.wall_ms,
        ),
        INDENT,
    );
    rows
}

/// The first row of a card: name, state, and the counts that mean something in that state.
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
            // A session that was made before the server listed all of them says how many it has.
            if card.in_session != card.tools {
                pieces.push(("·".to_owned(), faint));
                pieces.push((format!("this session has {}", card.in_session), ash));
            }
        }
        McpState::Failed { .. } | McpState::Cancelled => {}
    }
    pieces
}

/// `text` on one line: a server's words may hold line breaks (its stderr's last lines), which a row must not.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One form of the hint row's left side.
pub(crate) struct Form {
    /// The form, with the row's two-column margin.
    pub(crate) line: Line,
    /// Whether the status line may stand beside it: true for every form of a list of names, which is cut to fit the status
    /// line and not the other way round; false for the cut-down forms of one name or of a near-name hint, which the status
    /// line must not cost more of.
    pub(crate) beside_status: bool,
}

/// The hint row's left side while the composer is a `/` and letters, longest form first: the commands those letters
/// start (cut whole from the end, and the cut says `…`), the one it is with its help and the Tab that writes it out, or
/// the nearest name to a word that starts none. What is shown is what is true: `tab` is named only when Tab would
/// change the composer's `text`, and a near name is never a promise Tab keeps.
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
                // The name, with Tab when Tab writes something, is the core: the status line may stand beside that.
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
                    // Every form of the list stands beside the status line: the list is what is cut, and the longest one
                    // that fits beside the whole status line is drawn (`draw_completion` tries the gauge longest first
                    // and, for each, the lists longest first), so the status line never gives up a piece of itself to the
                    // completion row.
                    Form {
                        line,
                        beside_status: true,
                    }
                })
                .collect(),
        },
        // A shell line says what Enter does with it, in the words that are true whether a turn runs (it waits for the
        // turn) or not: it runs as a command, without the model and without an approval card.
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

/// The refusal of a word that names no command: its reason and next step, in the refusal grammar's two parts.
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

/// The refusal of a `!` line that cannot run: what is wrong, and what the person does.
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

/// The refusal of a command given arguments it does not take.
pub(crate) fn malformed_refusal(command: Name, why: Why) -> (String, String) {
    (why.says(command), format!("usage: {}", command.usage()))
}

/// The engines' names, as `/model` lists them.
fn names(engines: &[Engine]) -> String {
    engines
        .iter()
        .map(|engine| engine.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The refusal of `/model NAME` for a word that names no engine of the config file: the engines there are, or, with
/// none, how an engine is named.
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

/// The refusal of `/set` typed with nothing after it: it says what the command takes and which keys the screen has.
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

/// The refusal of a command that needs the chat idle, typed while a turn runs.
pub(crate) fn busy_refusal(command: Name) -> (String, String) {
    (
        format!("/{} needs no turn running", command.word()),
        "the line stays here: Esc stops the turn, then Enter runs it".to_owned(),
    )
}

/// `/theme`'s listing: the active palette and every curated scheme with a colour swatch.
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

/// The one-row confirmation after `/theme NAME` changes the palette.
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

/// The refusal of `/theme NAME` for an unknown palette name.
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

/// Interactive `/theme` picker menu: one option row a curated scheme, built by [`option_row`] like every menu's, with
/// the scheme's live swatches as the row's middle segment; the cursor's row is the selected one. The title says only what
/// is in force, `theme <scheme> (<dark|light>)`; the keys are the hint row's ([`crate::menu::how_to`]).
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
            // Each swatch is the role's colour in the scheme it previews, on the band when its row is the selected one.
            let mut swatches = Line::new();
            for role in [
                Role::Accent,
                Role::Code,
                Role::Ok,
                Role::Warn,
                Role::Error,
                Role::Keyword,
            ] {
                let style = if mark == Mark::Cursor {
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

/// Live single-row syntax, diff, and cache-warmth preview rendered in `palette` beneath the `/theme` picker.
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
    line.push_text("94% warm", palette.style(Role::Accent).bold());
    line.truncated(width)
}

/// Renders up to `budget` inline popup rows for `/` command completion above the status rule.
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
