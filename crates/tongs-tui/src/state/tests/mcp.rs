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
    let hostile = McpListing::Servers(vec![card(
        "evil",
        McpState::Failed {
            why: "mcp_start_timeout: evil \u{1b}[2J\u{7}\u{202e}".to_owned(),
        },
        0,
        0,
    )]);
    let rows = answered(80, hostile);
    assert!(
        rows.iter()
            .all(|row| !row.chars().any(crate::width::is_terminal_hazard)),
        "a control character or an override reached the transcript as itself: {rows:?}"
    );
}
