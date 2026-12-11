//! The owner of the MCP servers, on the outcomes that need no process: a start that failed or was cancelled. A running
//! server is a process, so what it adds (its tools, its card, its shutdown) is read in `tests/chat_pty.rs` and
//! `tests/cli.rs` against the fake server.

use std::io;

use tongs_core::tools::{BUILTIN, Rules};

use super::*;

fn name(text: &str) -> ServerName {
    ServerName::new(text).expect("a server name")
}

/// The failure of a start whose program is not there.
fn spawn_failed(server: &str) -> McpError {
    McpError::Spawn {
        server: name(server),
        command: "/no/such/program".to_owned(),
        kind: io::ErrorKind::NotFound,
    }
}

fn entry(server: &str, outcome: Outcome) -> Entry {
    Entry {
        name: name(server),
        outcome,
    }
}

/// `files` failed to start and `notes` was cancelled.
fn two_that_did_not_start() -> Servers {
    Servers::listed(vec![
        entry("files", Outcome::Failed(spawn_failed("files"))),
        entry("notes", Outcome::Cancelled),
    ])
}

#[test]
fn a_server_that_did_not_start_is_one_named_row_and_the_rows_follow_the_order_of_the_names() {
    assert_eq!(
        two_that_did_not_start().start_rows(),
        [
            "mcp_start_failed: files: the command `/no/such/program` was not found — it is the command of `mcpServers.files` in the config file: install it, give its full path, or remove the server",
            "mcp_start_failed: notes: mcp_start_cancelled: starting notes was cancelled — nothing of it is left running",
        ],
        "a failure says its server and the core's own error, name and way out included; a cancel says the same by name"
    );
}

#[test]
fn a_process_that_started_none_says_nothing_at_the_start() {
    assert!(
        Servers::listed(Vec::new()).start_rows().is_empty(),
        "no server listed: no row"
    );
    assert!(
        Servers::off(Off::NoMcp).start_rows().is_empty(),
        "--no-mcp starts none and says nothing"
    );
    assert!(
        Servers::off(Off::NoTools).start_rows().is_empty(),
        "--no-tools starts none and says nothing"
    );
}

#[test]
fn the_tool_list_is_the_one_gathered_when_the_servers_started_and_a_failed_server_has_none() {
    assert!(
        two_that_did_not_start().tools().next().is_none(),
        "a failed or cancelled server offers no tool"
    );
}

#[test]
fn the_listing_says_each_server_by_state_and_a_flag_by_its_name() {
    assert_eq!(
        Servers::off(Off::NoMcp).listing(&SessionTools::Made),
        McpListing::Off {
            flag: "--no-mcp".to_owned()
        }
    );
    assert_eq!(
        Servers::off(Off::NoTools).listing(&SessionTools::Made),
        McpListing::Off {
            flag: "--no-tools".to_owned()
        }
    );
    assert_eq!(
        Servers::listed(Vec::new()).listing(&SessionTools::Made),
        McpListing::Servers(Vec::new()),
        "none listed is an empty list, which the UI words with where they are configured"
    );
    let McpListing::Servers(cards) = two_that_did_not_start().listing(&SessionTools::Made) else {
        panic!("two servers are listed");
    };
    let states: Vec<(&str, &McpState)> = cards
        .iter()
        .map(|card| (card.name.as_str(), &card.state))
        .collect();
    assert_eq!(
        states,
        [
            (
                "files",
                &McpState::Failed {
                    why: spawn_failed("files").to_string()
                }
            ),
            ("notes", &McpState::Cancelled),
        ],
        "each card says how its server stands, a failure with the core's words"
    );
    assert!(
        cards
            .iter()
            .all(|card| card.tools == 0 && card.skipped.is_empty() && card.list_changed == 0),
        "a server that is not running has no tools to count"
    );
}

#[test]
fn a_tool_named_by_two_servers_heads_is_never_given_to_one_of_them() {
    let servers = Servers::listed(vec![
        entry("a", Outcome::Cancelled),
        entry("a__b", Outcome::Failed(spawn_failed("a__b"))),
    ]);
    // 2026-12-11: the header holds the joined name only. `mcp__a__b__read` is the tool `b__read` of `a` and the tool `read`
    // of `a__b`; the owner used to be the longer head, which a row then named as the server that had lost the tool when it
    // may have been the other. Both are named now, each with how it stands.
    assert_eq!(
        servers.owner_of("mcp__a__b__read"),
        Owner::Several(vec![
            (&name("a"), Standing::Cancelled),
            (&name("a__b"), Standing::Failed),
        ]),
        "`a__b` and `a` both head it, and the order of the names is the config file's"
    );
    assert!(
        matches!(
            servers.owner_of("mcp__a__read"),
            Owner::Listed { name, how: Standing::Cancelled } if name.as_str() == "a"
        ),
        "one head only: that server"
    );
    assert_eq!(
        servers.owner_of("mcp__other__read"),
        Owner::NotListed,
        "a server the file does not list"
    );
    let rows = rows_for(&servers, &["mcp__a__b__read"]);
    assert_eq!(rows.len(), 1, "one row for the one name: {rows:?}");
    assert!(
        rows[0].contains("the servers a (its start was cancelled), a__b (it failed to start)")
            && rows[0].contains("(mcp__a__b__read)")
            && rows[0].contains("cannot say whose"),
        "the row names each server it may be of, with its standing: {}",
        rows[0]
    );
}

/// The row text, for the tests of what each owner says.
fn rows_for(servers: &Servers, names: &[&str]) -> Vec<String> {
    servers.session_rows(&InSession::new(
        Vec::new(),
        Vec::new(),
        names.iter().map(|name| (*name).to_owned()).collect(),
    ))
}

#[test]
fn the_tools_of_a_reopened_session_that_are_not_here_are_one_row_a_server_with_why() {
    let servers = two_that_did_not_start();
    let rows = rows_for(
        &servers,
        &[
            "mcp__files__read",
            "read",
            "mcp__notes__add",
            "mcp__files__list",
            "mcp__gone__x",
        ],
    );
    assert_eq!(
        rows.len(),
        3,
        "one row each for files, notes and gone: {rows:?}"
    );
    assert!(
        rows[0].starts_with(
            "mcp_tools_unavailable: 2 tools of the MCP server files are not here now (mcp__files__read, mcp__files__list) — it failed to start"
        ) && rows[0].contains("a call to one fails as unknown_tool"),
        "a failed server's tools, in the header's order, and what a call does: {}",
        rows[0]
    );
    assert!(
        rows[1].starts_with(
            "mcp_tools_unavailable: 1 tool of the MCP server notes are not here now (mcp__notes__add) — its start was cancelled"
        ),
        "{}",
        rows[1]
    );
    assert!(
        rows[2].contains("(mcp__gone__x) — no server of that name is listed under mcpServers"),
        "a server the file does not list: {}",
        rows[2]
    );
    assert!(
        rows.iter()
            .all(|row| !row.contains("(read") && !row.contains(", read")),
        "a tool that is not an MCP tool's gets no row: the core answers it unknown_tool as before"
    );
}

#[test]
fn a_flag_that_started_no_server_is_the_reason_every_mcp_tool_of_the_session_is_missing() {
    let rows = rows_for(
        &Servers::off(Off::NoMcp),
        &["mcp__files__read", "mcp__notes__add"],
    );
    assert_eq!(rows.len(), 1, "no server is known to group by: {rows:?}");
    assert!(
        rows[0].contains(
            "2 MCP tools of this session are not here now (mcp__files__read, mcp__notes__add)"
        ) && rows[0].contains("started with --no-mcp"),
        "{}",
        rows[0]
    );
    let no_tools = rows_for(&Servers::off(Off::NoTools), &["mcp__files__read"]);
    assert!(
        no_tools[0].contains("started with --no-tools"),
        "the flag that was given: {}",
        no_tools[0]
    );
    assert!(
        rows_for(&Servers::off(Off::NoMcp), &["shell", "read"]).is_empty(),
        "names of the built-in tools are not this owner's to say"
    );
}

#[test]
fn a_row_lists_eight_names_and_counts_the_rest() {
    let servers = Servers::listed(vec![entry("files", Outcome::Cancelled)]);
    let names: Vec<String> = (0..10).map(|n| format!("mcp__files__t{n}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let rows = rows_for(&servers, &refs);
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0].contains("10 tools of the MCP server files")
            && rows[0].contains("mcp__files__t7 and 2 more)"),
        "eight names, then the count of the others: {}",
        rows[0]
    );
    assert!(
        !rows[0].contains("mcp__files__t8"),
        "the ninth is counted, not listed: {}",
        rows[0]
    );
}

#[tokio::test]
async fn a_program_that_is_not_there_is_a_failed_start_by_name_and_the_others_are_still_tried() {
    let listed = |name: &str, command: &str| Listed {
        name: name.to_owned(),
        command: command.to_owned(),
        args: Vec::new(),
        env: Vec::new(),
    };
    let servers = Servers::start(
        &[
            listed("one", "/no/such/program-one"),
            listed("two", "/no/such/program-two"),
        ],
        &ShellEnv::new([("PATH", "/usr/bin:/bin")]),
        Path::new("."),
        Some(Path::new("/p/config.json")),
        &CancellationToken::new(),
    )
    .await
    .expect("both names are server names");
    let rows = servers.start_rows();
    assert_eq!(rows.len(), 2, "each server's outcome is its own: {rows:?}");
    assert_eq!(
        rows[0],
        "mcp_start_failed: one: the command `/no/such/program-one` was not found — it is the command of `mcpServers.one` in /p/config.json: install it, give its full path, or remove the server"
    );
    assert_eq!(
        rows[1],
        "mcp_start_failed: two: the command `/no/such/program-two` was not found — it is the command of `mcpServers.two` in /p/config.json: install it, give its full path, or remove the server"
    );
}

#[tokio::test]
async fn a_name_the_client_refuses_is_named_and_starts_nothing() {
    let result = Servers::start(
        &[Listed {
            name: "Bad Name".to_owned(),
            command: "/no/such/program".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }],
        &ShellEnv::new([("PATH", "/usr/bin:/bin")]),
        Path::new("."),
        Some(Path::new("/p/config.json")),
        &CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(result, Err(McpError::BadServerName { .. })),
        "the config file's rule and the client's are one rule, so a disagreement is said by name"
    );
}

/// The rules `allow` and `deny` as the config file lists them.
fn rules(allow: &[&str], deny: &[&str]) -> Rules {
    let own = |list: &[&str]| {
        list.iter()
            .map(|rule| (*rule).to_owned())
            .collect::<Vec<_>>()
    };
    Rules::parse(&own(allow), &own(deny), &BUILTIN).expect("the rules parse")
}

#[test]
fn a_rule_for_an_mcp_tool_that_is_not_here_gets_a_row_and_a_deny_rule_says_it_protects_nothing() {
    // 2026-12-11: this listed `files` as a server that did not start; a rule for a tool of such a server has its start row
    // and no `rule_matches_no_tool` (the next test), so the rows here are for a server the file does not list.
    let servers = Servers::listed(Vec::new());
    let held = vec!["shell".to_owned(), "mcp__files__read".to_owned()];
    let rows = servers.rule_rows(
        &rules(
            &["mcp__files__read", "mcp__files__write"],
            &["mcp__files__delete", "mcp__files__read"],
        ),
        &held,
    );
    assert_eq!(
        rows,
        [
            "rule_matches_no_tool: deny rule \"mcp__files__delete\" matches no tool this chat has, so it protects nothing: the tool it was written for is not held back — check its name against /mcp, or the server's name under mcpServers in the config file",
            "rule_matches_no_tool: allow rule \"mcp__files__write\" matches no tool this chat has, so it allows nothing — check its name against /mcp, or the server's name under mcpServers in the config file",
        ],
        "a deny rule is worded as a warning; a rule for a tool the server has says nothing"
    );
}

#[test]
fn a_rule_for_a_tool_of_a_server_that_did_not_start_has_that_start_row_and_no_row_of_its_own() {
    // Review F6, 2026-12-11: an exact tool rule for `files` (failed) and for `notes` (cancelled) got `rule_matches_no_tool`
    // beside `mcp_start_failed`; the person is told once, by the start row.
    let servers = two_that_did_not_start();
    let rows = servers.rule_rows(
        &rules(
            &["mcp__files__write", "mcp__notes__read"],
            &["mcp__files__delete", "mcp__notes__*", "mcp__files__*"],
        ),
        &[],
    );
    assert!(
        rows.is_empty(),
        "the start rows say why these tools are not here: {rows:?}"
    );
    assert_eq!(servers.start_rows().len(), 2, "and they are said");
    // A name no server of the file heads is not explained by any start row.
    let rows = servers.rule_rows(&rules(&["mcp__ghost__read"], &[]), &[]);
    assert_eq!(rows.len(), 1, "{rows:?}");
}

#[test]
fn a_server_wildcard_has_a_row_only_for_a_server_the_file_does_not_list() {
    // `files` is listed (it failed to start: its own start row says so), `ghost` is not.
    let rows = two_that_did_not_start().rule_rows(
        &rules(&["mcp__ghost__*"], &["mcp__files__*", "mcp__ghost__*"]),
        &[],
    );
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows[0].starts_with("rule_matches_no_tool: deny rule \"mcp__ghost__*\" ")
            && rows[1].starts_with("rule_matches_no_tool: allow rule \"mcp__ghost__*\" "),
        "{rows:?}"
    );
    // With MCP off no server is listed: every server rule matches nothing.
    let off = Servers::off(Off::NoMcp).rule_rows(&rules(&[], &["mcp__files__*"]), &[]);
    assert_eq!(off.len(), 1, "{off:?}");
}

#[test]
fn a_rule_for_a_builtin_or_a_shell_command_is_not_judged_and_the_rows_are_bounded_and_cut() {
    let servers = Servers::listed(Vec::new());
    assert!(
        servers
            .rule_rows(
                &rules(
                    &["shell(git status *)", "read"],
                    &["shell(rm *)", "write", "shell"]
                ),
                &[]
            )
            .is_empty(),
        "a built-in tool's rule and a command rule match whatever the model calls"
    );
    let many: Vec<String> = (0..8).map(|n| format!("mcp__s{n}__*")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let rows = servers.rule_rows(&rules(&[], &many), &[]);
    assert_eq!(rows.len(), super::rows::RULE_ROWS + 1, "{rows:?}");
    assert_eq!(
        rows.last().map(String::as_str),
        Some(
            "rule_matches_no_tool: 3 more rules match no tool this chat has — check the rules in the config file against /mcp"
        )
    );
    let long = format!("mcp__a__{}", "x".repeat(56));
    let cut = servers.rule_rows(&rules(&[], &[&long]), &[]);
    assert!(
        cut[0].contains('…') && !cut[0].contains(&long),
        "a long rule's text is cut: {cut:?}"
    );
}
