//! `/mcp`: the command asks the host for the servers' state, and the answer is drawn in the transcript, one card a
//! server, at any width, with nothing cut.

use super::super::*;
use super::{committed, enter, event, state, type_text};
use crate::event::{McpCard, McpListing, McpState, SkippedTool};

fn card(name: &str, state: McpState, tools: usize, list_changed: u64) -> McpCard {
    McpCard {
        name: name.to_owned(),
        state,
        tools,
        in_session: tools,
        skipped: Vec::new(),
        list_changed,
    }
}

/// Four servers in four states, one of them with a tool it skipped and a reason that spans lines.
fn servers() -> McpListing {
    let mut files = card("files", McpState::Running, 17, 2);
    files.skipped = vec![SkippedTool {
        name: "Bad.Name".to_owned(),
        why: "mcp_bad_tool_name: Bad.Name is not a tool name — use lowercase letters".to_owned(),
    }];
    McpListing::Servers(vec![
        files,
        card(
            "notes",
            McpState::Failed {
                why: "mcp_spawn_failed: notes: /no/such could not be started (entity not found)\n— check the server's command".to_owned(),
            },
            0,
            0,
        ),
        card("search", McpState::Cancelled, 0, 0),
        card(
            "old",
            McpState::Exited {
                why: "mcp_server_exited: old stopped (exit code 3)".to_owned(),
            },
            4,
            0,
        ),
    ])
}

/// The rows `/mcp` answers `listing` with at `cols` columns, each as the text a person reads.
fn answered(cols: u16, listing: McpListing) -> Vec<String> {
    let mut s = state(cols, 24);
    type_text(&mut s, "/mcp");
    let effects = enter(&mut s);
    assert_eq!(
        effects,
        [Effect::ListMcp],
        "the servers' state is the host's to read, now: the command only asks"
    );
    assert!(
        s.composer.is_empty(),
        "an answered command leaves the composer"
    );
    event(&mut s, UiEvent::McpListed { listing });
    committed(&mut s)
}

#[test]
fn each_server_is_one_card_with_its_state_counts_reason_and_skipped_tools_by_name() {
    let rows = answered(120, servers());
    let text = rows.join("\n");
    for wanted in [
        "  files running · 17 tools · 1 skipped · 2 list_changed ignored",
        "    skipped Bad.Name — mcp_bad_tool_name: Bad.Name is not a tool name — use lowercase letters",
        "  notes failed",
        "    mcp_spawn_failed: notes: /no/such could not be started (entity not found) — check the server's command",
        "  search cancelled",
        "  old exited · 4 tools · 0 skipped · 0 list_changed ignored",
        "    mcp_server_exited: old stopped (exit code 3)",
    ] {
        assert!(
            rows.iter().any(|row| row.trim_end() == wanted),
            "{wanted:?} is a row of the answer:\n{text}"
        );
    }
}

#[test]
fn a_card_says_how_many_of_its_tools_the_open_session_has_only_when_that_is_not_all_of_them() {
    let mut files = card("files", McpState::Running, 17, 2);
    files.in_session = 12;
    let listing = McpListing::Servers(vec![files, card("notes", McpState::Running, 3, 0)]);
    let rows = answered(120, listing);
    let text = rows.join("\n");
    assert!(
        rows.iter().any(|row| row.trim_end()
            == "  files running · 17 tools · 0 skipped · 2 list_changed ignored · this session has 12"),
        "a session made before the server listed five of its tools has twelve of them: {text}"
    );
    assert!(
        rows.iter().any(|row| row.trim_end()
            == "  notes running · 3 tools · 0 skipped · 0 list_changed ignored"),
        "a session that has every tool says nothing of it: {text}"
    );
}

#[test]
fn every_row_fits_the_width_and_no_word_of_the_answer_is_cut_at_40_columns() {
    let rows = answered(40, servers());
    for row in &rows {
        assert!(
            crate::width::display_width(row) <= 40,
            "a row wider than the terminal: {row:?}"
        );
    }
    let words: Vec<&str> = rows.iter().flat_map(|row| row.split_whitespace()).collect();
    for wanted in [
        "files",
        "running",
        "17",
        "list_changed",
        "Bad.Name",
        "notes",
        "failed",
        "(entity",
        "found)",
        "cancelled",
        "exited",
        "(exit",
        "code",
        "3)",
    ] {
        assert!(
            words.contains(&wanted),
            "{wanted:?} is in the answer at 40 columns: {rows:?}"
        );
    }
}

#[test]
fn no_server_listed_says_so_and_where_they_are_configured_and_a_flag_that_turned_them_off_is_named()
{
    let none = answered(80, McpListing::Servers(Vec::new())).join(" ");
    assert!(
        none.contains("no MCP servers are listed")
            && none.contains("`mcpServers`")
            && none.contains("config file"),
        "{none}"
    );
    let off = answered(
        80,
        McpListing::Off {
            flag: "--no-mcp".to_owned(),
        },
    )
    .join(" ");
    assert!(
        off.contains("MCP servers are off: --no-mcp was given, so none was read or started"),
        "{off}"
    );
}

#[test]
fn what_a_server_wrote_never_reaches_the_screen_as_itself() {
    let hazard = "\u{1b}[2J\u{7}\u{202e}\u{85}";
    // Every text of a card a server can reach: why a start failed, a skipped tool's name and reason, why a server exited.
    let mut running = card("quirky", McpState::Running, 1, 0);
    running.skipped = vec![SkippedTool {
        name: format!("bad{hazard}name"),
        why: format!("mcp_bad_tool_name: bad{hazard}name is not a tool name"),
    }];
    let hostile = McpListing::Servers(vec![
        card(
            "evil",
            McpState::Failed {
                why: "mcp_start_timeout: evil \u{1b}[2J\u{7}\u{202e}".to_owned(),
            },
            0,
            0,
        ),
        running,
        card(
            "gone",
            McpState::Exited {
                why: format!("mcp_server_exited: gone {hazard}stopped"),
            },
            1,
            0,
        ),
    ]);
    let rows = answered(80, hostile);
    assert!(
        rows.iter()
            .all(|row| !row.chars().any(crate::width::is_terminal_hazard)),
        "a control character or an override reached the transcript as itself: {rows:?}"
    );
    let text = rows.join("\n");
    for wanted in [
        "evil failed",
        "skipped bad",
        "gone exited",
        "mcp_server_exited: gone",
    ] {
        assert!(
            text.contains(wanted),
            "the row {wanted:?} is still there, only its hazards are not: {text}"
        );
    }
}
