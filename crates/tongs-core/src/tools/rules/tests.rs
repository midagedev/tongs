//! The rule grammar, the faults and their columns, and the operator rule (never an allow match, always a deny match).

use proptest::prelude::*;

use super::*;
use crate::mcp::McpToolName;

/// The word list a rule's source parses to, for a shell rule.
fn shell_pattern(rule: &Rule) -> &Pattern {
    match &rule.shape {
        Shape::Shell(pattern) => pattern,
        Shape::Tool(_) | Shape::Server(_) => panic!("{} is not a shell rule", rule.source),
    }
}

/// Whether the allow rule `text` admits `command`.
fn allows(text: &str, command: &str) -> bool {
    let rule = Rule::allow(text, &BUILTIN).expect("the rule parses");
    Rule::allowed_command(shell_pattern(&rule), command)
}

/// Whether the deny rule `text` catches `command`.
fn denies(text: &str, command: &str) -> bool {
    let rule = Rule::deny(text, &BUILTIN).expect("the rule parses");
    Rule::denied_command(shell_pattern(&rule), command)
}

fn mcp_plan(server: &str, tool: &str) -> Plan {
    let server = ServerName::new(server).expect("a server name");
    let own = McpToolName::new(&server, tool).expect("a tool name");
    let registered = ToolName::new(&format!("mcp__{server}__{own}")).expect("a registered name");
    Plan::new(registered, "{}", vec![Effect::Mcp { server, tool: own }])
}

#[test]
fn every_builtin_name_parses_as_a_rule_and_only_shell_needs_a_pattern_to_allow() {
    for name in BUILTIN {
        assert!(Rule::deny(name, &BUILTIN).is_ok(), "{name} is a deny rule");
        let allow = Rule::allow(name, &BUILTIN);
        if name == "shell" {
            assert_eq!(
                allow.expect_err("a bare shell allow").name(),
                "rule_shell_needs_pattern"
            );
        } else {
            assert!(allow.is_ok(), "{name} is an allow rule");
        }
    }
}

#[test]
fn a_tool_the_host_registered_is_a_rule_only_when_the_host_names_it_as_known() {
    assert!(Rule::deny("fetch", &["fetch"]).is_ok());
    let error = Rule::deny("fetch", &BUILTIN).expect_err("not known here");
    assert_eq!(error.name(), "rule_unknown_tool");
    assert!(
        error.to_string().contains("read, list, grep"),
        "the next step lists the names that are known: {error}"
    );
    let listed = vec!["fetch".to_owned(), "reed".to_owned()];
    let bad = Rules::parse(&listed, &[], &["fetch"]).expect_err("the second rule is a typo");
    assert_eq!(
        (bad.sense, bad.index),
        (Sense::Allow, 1),
        "the index names the rule in its list"
    );
}

#[test]
fn the_faults_name_themselves_and_the_column_where_they_are() {
    // (rule, deny?, name, column counting from 1)
    let table: [(&str, Sense, &str, usize); 17] = [
        ("", Sense::Allow, "rule_empty", 1),
        (" read", Sense::Allow, "rule_padded", 1),
        ("read ", Sense::Allow, "rule_padded", 5),
        ("reed", Sense::Allow, "rule_unknown_tool", 1),
        ("Read", Sense::Deny, "rule_unknown_tool", 1),
        ("shell", Sense::Allow, "rule_shell_needs_pattern", 1),
        ("read(x)", Sense::Allow, "rule_pattern_on_other_tool", 5),
        ("grepp(x)", Sense::Allow, "rule_unknown_tool", 1),
        ("mcp__Bad__tool", Sense::Allow, "rule_bad_mcp_name", 6),
        ("mcp__srv__*x", Sense::Deny, "rule_bad_mcp_name", 11),
        (
            "shell(git status",
            Sense::Allow,
            "rule_unclosed_pattern",
            16,
        ),
        ("shell(git) x", Sense::Allow, "rule_unclosed_pattern", 12),
        ("shell()", Sense::Allow, "rule_empty_pattern", 7),
        ("shell(git  status)", Sense::Allow, "rule_bad_word", 11),
        (
            "shell(git * status)",
            Sense::Allow,
            "rule_star_not_last",
            11,
        ),
        ("shell(gi* status)", Sense::Deny, "rule_star_not_last", 9),
        (
            "shell(git; ls)",
            Sense::Allow,
            "rule_operator_in_pattern",
            10,
        ),
    ];
    for (text, sense, name, column) in table {
        let error = Rule::parse(text, sense, &BUILTIN).expect_err(text);
        assert_eq!(
            (error.name(), error.column()),
            (name, column),
            "{text:?} is {name} at column {column}: {error}"
        );
    }
}

#[test]
fn a_rule_over_the_limit_is_refused_by_length_and_the_error_cuts_its_text() {
    let long = format!("shell({})", "a".repeat(RULE_MAX_CHARS));
    let error = Rule::allow(&long, &BUILTIN).expect_err("too long");
    assert_eq!(error.name(), "rule_too_long");
    assert!(
        error.to_string().chars().count() < 200,
        "the text an error carries is cut: {error}"
    );
    let escaped = Rule::allow("read\n", &BUILTIN).expect_err("a newline is not a name");
    assert!(
        escaped.shown().contains("\\n") && !escaped.to_string().contains('\n'),
        "a control character is escaped, never printed raw: {escaped}"
    );
}

#[test]
fn a_command_pattern_is_whole_words_and_a_final_star_is_a_literal_prefix() {
    assert!(allows("shell(git status)", "git status"));
    assert!(
        allows("shell(git status)", "  git   status "),
        "spaces between words do not matter"
    );
    assert!(
        !allows("shell(git status)", "git status -s"),
        "no star: the words are the whole command"
    );
    assert!(!allows("shell(git status)", "git statuses"));
    assert!(allows("shell(git status *)", "git status"));
    assert!(allows("shell(git status *)", "git status -s --branch"));
    assert!(
        !allows("shell(git status *)", "git statuses"),
        "a prefix of words, not of letters"
    );
    assert!(!allows("shell(git status *)", "git"));
    assert!(allows("shell(*)", "anything at all"));
    assert!(
        !allows("shell(git *)", "echo git status"),
        "the program is the first word"
    );
}

#[test]
fn a_deny_rule_reads_the_parts_between_operators() {
    assert!(denies("shell(rm *)", "rm -rf build"));
    assert!(denies("shell(rm *)", "echo done; rm -rf build"));
    assert!(denies("shell(rm *)", "make && rm -rf build"));
    assert!(denies("shell(rm *)", "echo $(rm -rf build)"));
    assert!(
        denies("shell(rm *)", "echo 'x | rm y'"),
        "a quoted operator still splits: it over-approximates"
    );
    assert!(!denies("shell(rm *)", "echo rm"));
    assert!(
        !denies("shell(git push)", "git push origin main"),
        "no star: the words are the whole part"
    );
    assert!(denies("shell(git push)", "git push; ls"));
}

#[test]
fn an_mcp_wildcard_matches_the_server_and_a_server_with_double_underscores_does_not_leak() {
    let tool = Rule::allow("mcp__srv__lookup", &BUILTIN).expect("a tool rule");
    let wild = Rule::allow("mcp__srv__*", &BUILTIN).expect("a server rule");
    assert!(tool.matches(&mcp_plan("srv", "lookup")));
    assert!(!tool.matches(&mcp_plan("srv", "other")));
    assert!(wild.matches(&mcp_plan("srv", "lookup")));
    assert!(wild.matches(&mcp_plan("srv", "other")));
    // `mcp__srv__x__y` is the tool `y` of server `srv__x`, never a tool of `srv`.
    assert!(!wild.matches(&mcp_plan("srv__x", "y")));
    assert!(
        Rule::allow("mcp__srv__x__*", &BUILTIN)
            .expect("rule")
            .matches(&mcp_plan("srv__x", "y"))
    );
}

/// The shell inputs the security review tabled (2026-12-11): a command, the rule, whether the allow rule matches. `A1` is
/// `shell(git status *)`, `A2` is `shell(git status)`.
#[test]
fn the_reviews_table_of_shell_inputs_against_the_allow_rules() {
    const A1: &str = "shell(git status *)";
    const A2: &str = "shell(git status)";
    let table: &[(&str, &str, bool)] = &[
        // An operator anywhere: it asks.
        ("git status; rm -rf x", A1, false),
        ("git status && x", A1, false),
        ("git status || x", A1, false),
        ("git status | x", A1, false),
        ("git status &", A1, false),
        ("git status\nrm x", A1, false),
        ("git status\trm x", A1, false),
        ("git status\rrm x", A1, false),
        ("git status\0", A1, false),
        ("git status \u{1b}[31m", A1, false),
        ("git status $(x)", A1, false),
        ("git status `x`", A1, false),
        ("git status $X", A1, false),
        ("git status ${X}", A1, false),
        ("git status <(x)", A1, false),
        ("git status >(x)", A1, false),
        ("git status > f", A1, false),
        ("git status >> f", A1, false),
        ("git status 2> f", A1, false),
        ("git status < f", A1, false),
        ("git status <<EOF", A1, false),
        ("{ git status; }", A1, false),
        ("{ git status }", A1, false),
        ("( git status )", A1, false),
        // The first word is not the program: it asks.
        ("FOO=bar git status", A1, false),
        ("PATH=/tmp git status", A1, false),
        ("LD_PRELOAD=x git status", A1, false),
        ("/tmp/git status", A1, false),
        ("./git status", A1, false),
        ("/usr/bin/git status", A1, false),
        ("command git status", A1, false),
        ("exec git status", A1, false),
        ("env git status", A1, false),
        ("xargs git status", A1, false),
        ("eval git status", A1, false),
        ("git -c core.pager=x status", A1, false),
        // Quoting and escaping change the word `sh` reads: it asks.
        ("g'i't status", A2, false),
        ("\"git\" status", A2, false),
        ("\\git status", A2, false),
        // `sh` splits at the ASCII space alone: a word that holds another blank is one word, and it asks.
        ("git\u{a0}status", A2, false),
        ("git\u{2003}status", A2, false),
        ("git\u{3000}status", A2, false),
        ("git\u{2028}status", A2, false),
        ("git\u{85}status", A2, false),
        ("git status\u{a0}", A1, false),
        ("git status \u{a0}--short", A1, false),
        // A character that is not what it looks like: it asks, even in the part of the command the pattern leaves open.
        ("git status \u{200b}x", A1, false),
        ("git status \u{202e}x", A1, false),
        ("git status \u{feff}", A1, false),
        ("git status \u{2066}x", A1, false),
        ("git status \u{e0041}", A1, false),
        // What the grammar allows: the arguments of an open pattern are anything plain, and a closed one is its words.
        ("git status --output=/etc/x", A1, true),
        ("git status *", A1, true),
        ("git status ~", A1, true),
        ("git status {a,b}", A1, true),
        ("git status 'a b'", A1, true),
        ("git status #x", A1, true),
        ("git status !", A1, true),
        ("git status a=b", A1, true),
        ("git  status ", A1, true),
        ("git  status ", A2, true),
        ("git status", A2, true),
        ("git status --short", A2, false),
        ("git status é한☃", A1, true),
    ];
    for (command, rule, want) in table {
        assert_eq!(
            allows(rule, command),
            *want,
            "allow {rule} against {command:?}"
        );
    }
}

/// The same table for the deny rule `shell(rm *)`: what it catches, and what it over-approximates.
#[test]
fn the_reviews_table_of_shell_inputs_against_the_deny_rule() {
    for command in [
        "rm -rf x",
        "echo a; rm x",
        "a && rm x",
        "echo $(rm x)",
        "\\rm x",
        "echo\nrm x",
        "rm\u{a0}-rf",
        // A backslash inside a word is removed by `sh`: `r\m` is `rm`.
        "r\\m x",
        "r\\m -rf /",
        "echo ok; r\\m x",
        "\\r\\m x",
    ] {
        assert!(
            denies("shell(rm *)", command),
            "deny shell(rm *) must catch {command:?}"
        );
    }
    for command in ["echo rm", "rmdir x", "r m x", "echo hi\\ there", "ls"] {
        assert!(
            !denies("shell(rm *)", command),
            "deny shell(rm *) must not catch {command:?}"
        );
    }
}

/// The ways round a deny rule that `docs/permissions.md` names. A deny rule is best effort and no sandbox: the test pins
/// that these are not caught, so a change that catches one also changes the page.
#[test]
fn the_ways_round_a_deny_rule_are_the_documented_ones() {
    for command in [
        "'rm' x",
        "\"rm\" x",
        "/bin/rm x",
        "./rm x",
        "command rm x",
        "env rm x",
        "sudo rm x",
        "xargs rm",
        "A=1 rm x",
        "time rm x",
        "! rm x",
        "{ rm x; }",
        "if true; then rm x; fi",
        "sh -c 'rm x'",
        "find . -delete",
    ] {
        assert!(
            !denies("shell(rm *)", command),
            "{command:?} is a documented way round a deny rule, not a match"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, failure_persistence: None, ..ProptestConfig::default() })]

    /// A command with an operator, a control character or a line break anywhere never matches an allow rule, whatever
    /// the pattern: it asks. The generated command is words that fit the pattern with one operator put in a random
    /// place, so a fitting command would match without it.
    #[test]
    fn an_operator_anywhere_in_a_command_never_matches_an_allow_rule(
        words in proptest::collection::vec("[a-z]{1,6}", 1..4),
        extra in "[a-z ]{0,8}",
        operator in proptest::sample::select(vec![
            ";", "&", "&&", "|", "||", "<", ">", ">>", "`", "$", "$(", "(", ")", "\\", "\n", "\r", "\t\u{7}", "\u{0}",
        ]),
        cut in 0usize..40,
    ) {
        let plain = format!("{} {extra}", words.join(" "));
        let mut at = cut.min(plain.len());
        while !plain.is_char_boundary(at) {
            at -= 1;
        }
        let command = format!("{}{operator}{}", &plain[..at], &plain[at..]);
        for pattern in [format!("shell({} *)", words[0]), "shell(*)".to_owned(), format!("shell({})", words.join(" "))] {
            prop_assert!(
                !allows(&pattern, &command),
                "{pattern} must not allow {command:?}"
            );
        }
        // The same command is seen by a deny rule on its first word (when the operator did not cut that word).
        if at >= words[0].len() {
            prop_assert!(
                denies(&format!("shell({} *)", words[0]), &command),
                "{command:?} must be denied by its program's deny rule"
            );
        }
    }

    /// A command with none of them, words that fit the pattern, matches an allow rule: the property above is not
    /// satisfied by a matcher that never matches.
    #[test]
    fn a_clean_command_that_fits_an_allow_rule_matches_it(
        words in proptest::collection::vec("[a-z0-9-]{1,6}", 1..4),
        extra in "[a-z0-9 -]{0,8}",
    ) {
        let command = format!("{} {extra}", words.join(" "));
        prop_assert!(
            allows(&format!("shell({} *)", words.join(" ")), &command),
            "{command:?} fits a rule of its own first words"
        );
        prop_assert!(allows("shell(*)", &command), "{command:?} is a command");
    }
}
