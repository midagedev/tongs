use super::*;
use crate::mcp::Off;

#[test]
fn the_starting_line_names_every_server_when_they_fit() {
    assert_eq!(
        starting_line(&["files", "notes"], 80),
        "tongs: starting MCP servers: files, notes (Ctrl-C cancels them)"
    );
    assert_eq!(
        starting_line(&["files"], 80),
        "tongs: starting MCP servers: files (Ctrl-C cancels them)"
    );
}

#[test]
fn the_starting_line_counts_the_names_that_do_not_fit_and_is_never_wider_than_the_terminal() {
    let names = [
        "alpha_server",
        "bravo_server",
        "charlie_server",
        "delta_server",
    ];
    for cols in [20_u16, 40, 60, 64, 70, 80, 100, 120] {
        let line = starting_line(&names, cols);
        assert!(
            line.len() < usize::from(cols),
            "{cols} columns: a line that fills the last column could wrap, and a wrapped line is not erased: {line:?}"
        );
    }
    for cols in [80_u16, 100, 120] {
        let line = starting_line(&names, cols);
        assert!(
            line.ends_with("(Ctrl-C cancels them)"),
            "{cols} columns: the way out is said where the line has room for it: {line:?}"
        );
    }
    assert_eq!(
        starting_line(&names, 80),
        "tongs: starting MCP servers: alpha_server and 3 more (Ctrl-C cancels them)",
        "the names that fit, then how many more: the first is always named"
    );
    assert_eq!(
        starting_line(&names, 100),
        "tongs: starting MCP servers: alpha_server, bravo_server and 2 more (Ctrl-C cancels them)",
        "a wider terminal names more of them"
    );
    assert_eq!(
        starting_line(&names, 120),
        "tongs: starting MCP servers: alpha_server, bravo_server, charlie_server, delta_server (Ctrl-C cancels them)",
        "and one that holds them all names all, with no count"
    );
}

#[test]
fn the_line_that_clears_the_starting_line_returns_to_its_start_and_erases_it() {
    assert_eq!(STARTING_ERASED, "\r\x1b[K");
}

#[test]
fn the_ending_line_names_the_servers_it_waits_for_and_is_never_wider_than_the_terminal() {
    assert_eq!(
        ending_line(&["files", "notes"], 80),
        "tongs: ending MCP servers: files, notes (Ctrl-C ends them at once)"
    );
    for cols in [20_u16, 40, 60, 70, 80, 120] {
        let line = ending_line(&["alpha_server", "bravo_server", "charlie_server"], cols);
        assert!(
            line.len() < usize::from(cols),
            "{cols} columns: one column short of the width, as the starting line is: {line:?}"
        );
    }
    for cols in [40_u16, 60, 80, 120] {
        let line = ending_line(&["alpha_server", "bravo_server", "charlie_server"], cols);
        assert!(
            line.starts_with("tongs: ending MCP servers: alpha_server"),
            "{cols} columns: the first server is always named where the head fits: {line:?}"
        );
    }
    assert_eq!(
        ending_line(&["alpha_server", "bravo_server", "charlie_server"], 80),
        "tongs: ending MCP servers: alpha_server and 2 more (Ctrl-C ends them at once)",
        "the names that fit, then how many more"
    );
}

fn server(name: &str) -> ServerName {
    ServerName::new(name).expect("a server name")
}

#[test]
fn the_row_of_tools_a_session_was_not_made_with_counts_them_and_names_the_way_to_a_session_that_has_them()
 {
    assert_eq!(
        not_in_session(&server("files"), 3),
        "mcp_tools_not_in_session: 3 tools of the MCP server files were not part of this session when it was made — /new starts one that has them"
    );
    assert_eq!(
        not_in_session(&server("files"), 1),
        "mcp_tools_not_in_session: 1 tool of the MCP server files was not part of this session when it was made — /new starts one that has it",
        "one tool is a singular sentence"
    );
}

#[test]
fn the_row_of_tools_listed_differently_now_names_them_and_what_the_model_reads() {
    let row = tool_changed(&server("files"), &["mcp__files__a", "mcp__files__b"]);
    assert!(
        row.starts_with("mcp_tool_changed: 2 tools of the MCP server files are listed differently now than in this session's header (mcp__files__a, mcp__files__b)")
            && row.contains("the model still reads the session's description and schema")
            && row.contains("/new starts a session that has them as they are now"),
        "{row}"
    );
    assert!(
        tool_changed(&server("files"), &["mcp__files__a"])
            .starts_with("mcp_tool_changed: 1 tool of the MCP server files is listed differently"),
        "one tool is a singular sentence"
    );
}

#[test]
fn the_rows_of_a_name_clash_say_whose_tool_was_left_out_and_whose_name_it_was() {
    let row = name_clash(&server("a__b"), &["mcp__a__b__echo"]);
    assert_eq!(
        row,
        "mcp_name_clash: 1 tool of the MCP server a__b was left out because the name each registers under is already a tool of a server that comes first in the config file (mcp__a__b__echo) — rename one of the two servers under mcpServers in the config file; the other tools of a__b are offered"
    );
    assert_eq!(
        clash_reason("mcp__a__b__echo", &server("a")),
        "mcp_name_clash: the name mcp__a__b__echo is already a tool of the MCP server a, which comes first in the config file — rename one of the two servers under mcpServers in the config file"
    );
}

#[test]
fn a_tool_name_a_journal_header_holds_is_cut_in_a_row_so_no_header_makes_a_row_of_any_size() {
    // A header is a file on the person's disk: any name in it is shown, so any length of one must be bounded. The bound is
    // `ListedText`'s: the head of at most 80 bytes of the name, with the count of what was cut.
    let long = format!("mcp__files__{}", "x".repeat(10_000));
    let servers = Servers::off(Off::NoMcp);
    let rows = unavailable(&servers, &[long, "mcp__files__short".to_owned()]);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(
        rows[0].len() < 800 && rows[0].contains("mcp__files__short"),
        "ten thousand bytes of a name are a short row, and the short name is whole: {} bytes",
        rows[0].len()
    );
    assert!(
        !rows[0].contains(&"x".repeat(200)),
        "the long name is cut: {}",
        rows[0]
    );
}
