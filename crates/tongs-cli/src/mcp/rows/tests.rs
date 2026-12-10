use super::*;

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
