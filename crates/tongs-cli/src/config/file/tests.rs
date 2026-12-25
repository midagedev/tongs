use std::path::Path;

use super::{
    EFFORT_BUDGETS, ENGINE, Engine, FOLDER_KEYS, File, MCP_SERVER, McpServer, Name, PERMISSIONS,
    TOP,
};
use crate::config::Error;
use crate::config::resolve::Pick;

const EXAMPLE: &str = r#"{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true },
    "zai":   { "endpoint": "https://api.example.com/api/v4", "model": "glm-5.4", "key_env": "ZAI_API_KEY" }
  },
  "mcpServers": {
    "files": { "command": "some-mcp-server", "args": ["--root", "."], "env": { "TOKEN_ENV": "value" } }
  },
  "theme": "dark",
  "reduced_motion": false
}"#;

fn parse(text: &str) -> Result<File, Error> {
    File::parse(text, Path::new("c.json"))
}

fn refused(text: &str) -> Error {
    parse(text).unwrap_err()
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap_or_else(|why| panic!("{text}: {why}"))
}

#[test]
fn the_example_of_the_design_reads_into_every_field() {
    let file = parse(EXAMPLE).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(file.default, Some(name("local")), "default");
    assert_eq!(
        file.engines.get("local"),
        Some(&Engine {
            endpoint: Some("http://127.0.0.1:8080".to_owned()),
            reuse: Some("live-append:1".to_owned()),
            exclusive: true,
            ..Engine::default()
        }),
        "the engine for a local server"
    );
    assert_eq!(
        file.engines.get("zai"),
        Some(&Engine {
            endpoint: Some("https://api.example.com/api/v4".to_owned()),
            model: Some("glm-5.4".to_owned()),
            key_env: Some("ZAI_API_KEY".to_owned()),
            ..Engine::default()
        }),
        "the engine for a hosted API"
    );
    assert_eq!(
        file.mcp_servers,
        [McpServer {
            name: "files".to_owned(),
            command: "some-mcp-server".to_owned(),
            args: vec!["--root".to_owned(), ".".to_owned()],
            env: vec![("TOKEN_ENV".to_owned(), "value".to_owned())],
        }],
        "the MCP server, as another harness's config writes it"
    );
    assert_eq!(file.theme.as_deref(), Some("dark"), "theme");
    assert!(!file.reduced_motion, "reduced_motion");
    assert_eq!(file.notify, None, "notify: the example does not set it");
}

#[test]
fn notify_is_one_of_three_words_and_the_file_keeps_which() {
    use tongs_tui::Notify;
    for word in Notify::WORDS {
        let file = parse(&format!(r#"{{"notify": "{word}"}}"#)).expect("a word of the setting");
        assert_eq!(
            file.notify.map(Notify::name),
            Some(word),
            "{word}: kept as the setting it names"
        );
    }
}

#[test]
fn history_is_on_or_off_and_the_file_keeps_which() {
    use crate::config::History;
    for word in ["on", "off"] {
        let file = parse(&format!(r#"{{"history": "{word}"}}"#)).expect("a word of the setting");
        assert_eq!(
            file.history.map(History::name),
            Some(word),
            "{word}: kept as the setting it names"
        );
    }
    assert_eq!(parse("{}").expect("an empty file").history, None);
}

#[test]
fn memory_is_on_or_off_and_the_file_keeps_which() {
    use crate::config::Memory;
    for word in ["on", "off"] {
        let file = parse(&format!(r#"{{"memory": "{word}"}}"#)).expect("a word of the setting");
        assert_eq!(
            file.memory.map(Memory::name),
            Some(word),
            "{word}: kept as the setting it names"
        );
    }
    assert_eq!(parse("{}").expect("an empty file").memory, None);
}

#[test]
fn ask_budget_is_on_or_off_and_the_file_keeps_which() {
    use crate::config::ask_budget::AskBudget;
    for word in ["on", "off"] {
        let file = parse(&format!(r#"{{"ask_budget": "{word}"}}"#)).expect("a word of the setting");
        assert_eq!(
            file.ask_budget.map(AskBudget::name),
            Some(word),
            "{word}: kept as the setting it names"
        );
    }
    assert_eq!(parse("{}").expect("an empty file").ask_budget, None);
}

#[test]
fn keyboard_probe_is_off_or_a_wait_from_1_to_the_most_and_the_file_keeps_which() {
    use crate::config::keyboard_probe::{Bound, KeyboardProbe};
    fn bound(milliseconds: u64) -> KeyboardProbe {
        KeyboardProbe::Within(Bound::new(milliseconds).expect("a wait inside the range"))
    }
    for (text, want) in [
        (r#"{"keyboard_probe": "off"}"#, KeyboardProbe::Off),
        (r#"{"keyboard_probe": 1}"#, bound(1)),
        (r#"{"keyboard_probe": 150}"#, bound(150)),
        (r#"{"keyboard_probe": 1000}"#, KeyboardProbe::DEFAULT),
        (r#"{"keyboard_probe": 10000}"#, bound(Bound::MAX)),
    ] {
        assert_eq!(
            parse(text).expect("a value of the setting").keyboard_probe,
            Some(want),
            "{text}"
        );
    }
    assert_eq!(parse("{}").expect("an empty file").keyboard_probe, None);
}

#[test]
fn a_keyboard_probe_outside_its_range_or_of_another_type_is_refused_by_name() {
    use crate::config::keyboard_probe::Bound;
    let rule = format!(
        "is not a whole number of milliseconds from 1 to {}, or \"off\"",
        Bound::MAX
    );
    for text in [
        r#"{"keyboard_probe": 0}"#,
        r#"{"keyboard_probe": 10001}"#,
        r#"{"keyboard_probe": -5}"#,
        r#"{"keyboard_probe": 1.5}"#,
        r#"{"keyboard_probe": ""}"#,
        r#"{"keyboard_probe": "Off"}"#,
        r#"{"keyboard_probe": "150"}"#,
        r#"{"keyboard_probe": "on"}"#,
    ] {
        let Error::BadValue { key, why, .. } = refused(text) else {
            panic!("{text}: not a bad value");
        };
        assert_eq!(
            (key.as_str(), why),
            ("keyboard_probe", rule.as_str()),
            "{text}"
        );
    }
    for text in [
        r#"{"keyboard_probe": true}"#,
        r#"{"keyboard_probe": null}"#,
        r#"{"keyboard_probe": [150]}"#,
    ] {
        let Error::WrongType { key, wanted, .. } = refused(text) else {
            panic!("{text}: not a wrong type");
        };
        assert_eq!(
            (key.as_str(), wanted),
            ("keyboard_probe", "a number or \"off\""),
            "{text}"
        );
    }
    let help = top_help("keyboard_probe");
    assert!(
        help.contains(&format!("from 1 to {}", Bound::MAX)),
        "the help names the same most the check holds: {help}"
    );
}

#[test]
fn an_empty_object_is_a_file_with_nothing_set() {
    for text in ["{}", " \n{ }\n"] {
        let file = parse(text).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(file, File::default(), "{text:?}");
    }
}

#[test]
fn a_byte_order_mark_before_the_text_is_skipped() {
    assert!(parse("\u{feff}{\"theme\": \"light\"}").is_ok());
}

#[test]
fn mcp_servers_and_their_variables_come_sorted_by_name_and_arguments_keep_their_order() {
    let file = parse(
        r#"{"mcpServers": {
            "zeta": {"command": "z", "args": ["b", "a"], "env": {"B": "1", "A": "2"}},
            "alpha": {"command": "a"}
        }}"#,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let names: Vec<&str> = file.mcp_servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["alpha", "zeta"], "sorted by name");
    let zeta = &file.mcp_servers[1];
    assert_eq!(zeta.args, ["b", "a"], "arguments are in the order written");
    let variables: Vec<&str> = zeta.env.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(variables, ["A", "B"], "variables sorted by name");
    assert!(file.mcp_servers[0].args.is_empty() && file.mcp_servers[0].env.is_empty());
}

#[test]
fn an_unknown_key_is_refused_by_the_path_of_the_key_at_every_level() {
    for (text, key, of) in [
        (r#"{"themes": "dark"}"#, "themes", "the file"),
        (
            r#"{"engines": {"zai": {"apikey": "x"}}}"#,
            "engines.zai.apikey",
            "an engine",
        ),
        (
            r#"{"mcpServers": {"files": {"command": "c", "url": "x"}}}"#,
            "mcpServers.files.url",
            "an MCP server",
        ),
    ] {
        let Error::UnknownKey {
            key: named, shape, ..
        } = refused(text)
        else {
            panic!("{text}: not an unknown key");
        };
        assert_eq!(named, key, "{text}");
        assert_eq!(shape.of, of, "{text}");
    }
}

#[test]
fn mode_key_in_config_or_engine_is_refused_as_unknown_key() {
    for (text, key, of) in [
        (r#"{"mode": "all"}"#, "mode", "the file"),
        (
            r#"{"engines": {"local": {"endpoint": "http://127.0.0.1:8080", "mode": "all"}}}"#,
            "engines.local.mode",
            "an engine",
        ),
    ] {
        let Error::UnknownKey {
            key: named, shape, ..
        } = refused(text)
        else {
            panic!("{text}: config file must refuse a mode key as UnknownKey");
        };
        assert_eq!(named, key, "{text}");
        assert_eq!(shape.of, of, "{text}");
    }
}

#[test]
fn something_that_looks_like_a_secret_under_an_unknown_key_is_refused_like_any_unknown_key() {
    let secret = "sk-0123456789abcdef";
    let error = refused(&format!(
        r#"{{"engines": {{"zai": {{"api_key": "{secret}"}}}}}}"#
    ));
    let text = error.to_string();
    assert!(
        text.starts_with(
            "config_unknown_key: c.json: `engines.zai.api_key` is not a key of an engine"
        ),
        "{text}"
    );
    assert!(
        text.contains("endpoint, model, reuse, exclusive, key_env"),
        "it lists the keys an engine has: {text}"
    );
    assert!(
        !text.contains(secret),
        "a value of the file is never quoted: {text}"
    );
}

#[test]
fn a_value_of_the_wrong_type_names_its_key_what_was_wanted_and_what_was_found() {
    for (text, key, wanted, found) in [
        ("[]", "", "an object", "an array"),
        (r#"{"engines": []}"#, "engines", "an object", "an array"),
        (
            r#"{"engines": {"a": "x"}}"#,
            "engines.a",
            "an object",
            "a string",
        ),
        (
            r#"{"engines": {"a": {"endpoint": 8080}}}"#,
            "engines.a.endpoint",
            "a string",
            "a number",
        ),
        (
            r#"{"engines": {"a": {"model": null}}}"#,
            "engines.a.model",
            "a string",
            "null",
        ),
        (
            r#"{"engines": {"a": {"exclusive": "yes"}}}"#,
            "engines.a.exclusive",
            "true or false",
            "a string",
        ),
        (
            r#"{"engines": {"a": {"vision": "yes"}}}"#,
            "engines.a.vision",
            "true or false",
            "a string",
        ),
        (
            r#"{"reduced_motion": 1}"#,
            "reduced_motion",
            "true or false",
            "a number",
        ),
        (r#"{"theme": true}"#, "theme", "a string", "a boolean"),
        (r#"{"system": true}"#, "system", "a string", "a boolean"),
        (r#"{"language": true}"#, "language", "a string", "a boolean"),
        (r#"{"language": 7}"#, "language", "a string", "a number"),
        (r#"{"notify": true}"#, "notify", "a string", "a boolean"),
        (r#"{"history": false}"#, "history", "a string", "a boolean"),
        (r#"{"default": {}}"#, "default", "a string", "an object"),
        (
            r#"{"mcpServers": {"f": {"command": "c", "args": "x"}}}"#,
            "mcpServers.f.args",
            "an array",
            "a string",
        ),
        (
            r#"{"mcpServers": {"f": {"command": "c", "args": ["a", 2]}}}"#,
            "mcpServers.f.args[1]",
            "a string",
            "a number",
        ),
        (
            r#"{"mcpServers": {"f": {"command": "c", "env": {"T": 1}}}}"#,
            "mcpServers.f.env.T",
            "a string",
            "a number",
        ),
        (
            r#"{"mcpServers": {"f": {"command": ["c"]}}}"#,
            "mcpServers.f.command",
            "a string",
            "an array",
        ),
    ] {
        let Error::WrongType {
            key: at,
            wanted: want,
            found: got,
            ..
        } = refused(text)
        else {
            panic!("{text}: not a wrong type");
        };
        assert_eq!((at.as_str(), want, got), (key, wanted, found), "{text}");
    }
}

#[test]
fn a_wrong_type_reads_name_what_dash_next_step() {
    assert_eq!(
        refused(r#"{"engines": {"a": {"endpoint": 8080}}}"#).to_string(),
        "config_wrong_type: c.json: `engines.a.endpoint` must be a string, and it is a number — write it as a string"
    );
    assert_eq!(
        refused("[]").to_string(),
        "config_wrong_type: c.json: the file must be an object, and it is an array — write it as an object"
    );
}

#[test]
fn a_value_that_cannot_be_used_names_its_key_and_why() {
    for (text, key, why) in [
        (
            r#"{"engines": {"a": {"endpoint": ""}}}"#,
            "engines.a.endpoint",
            "is empty",
        ),
        (
            r#"{"engines": {"a": {"model": "  "}}}"#,
            "engines.a.model",
            "is empty",
        ),
        (
            r#"{"engines": {"a": {"reuse": "x\ny"}}}"#,
            "engines.a.reuse",
            "holds a control character",
        ),
        (r#"{"theme": ""}"#, "theme", "is empty"),
        (r#"{"system": ""}"#, "system", "is empty"),
        (r#"{"language": ""}"#, "language", "is empty"),
        (r#"{"language": "  \t "}"#, "language", "is empty"),
        (
            r#"{"language": "Korean\nand English"}"#,
            "language",
            "holds a control character",
        ),
        (
            r#"{"language": "Ko\u001brean"}"#,
            "language",
            "holds a control character",
        ),
        (
            r#"{"language": "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}"#,
            "language",
            "is longer than 40 characters",
        ),
        (r#"{"notify": ""}"#, "notify", "is empty"),
        (r#"{"history": ""}"#, "history", "is empty"),
        (r#"{"history": "yes"}"#, "history", "is not on or off"),
        (r#"{"history": "On"}"#, "history", "is not on or off"),
        (r#"{"memory": ""}"#, "memory", "is empty"),
        (r#"{"memory": "yes"}"#, "memory", "is not on or off"),
        (r#"{"memory": "Off"}"#, "memory", "is not on or off"),
        (r#"{"ask_budget": ""}"#, "ask_budget", "is empty"),
        (r#"{"ask_budget": "no"}"#, "ask_budget", "is not on or off"),
        (r#"{"ask_budget": "On"}"#, "ask_budget", "is not on or off"),
        (
            r#"{"notify": "Bell"}"#,
            "notify",
            "is not bell, osc9 or off",
        ),
        (
            r#"{"notify": "beep"}"#,
            "notify",
            "is not bell, osc9 or off",
        ),
        (
            r#"{"mcpServers": {"f": {"command": ""}}}"#,
            "mcpServers.f.command",
            "is empty",
        ),
    ] {
        let Error::BadValue {
            key: at,
            why: reason,
            ..
        } = refused(text)
        else {
            panic!("{text}: not a bad value");
        };
        assert_eq!((at.as_str(), reason), (key, why), "{text}");
    }
}

#[test]
fn a_name_is_one_to_sixty_four_letters_digits_dashes_or_underscores() {
    for good in ["a", "local", "my-engine_2", &"x".repeat(64)] {
        assert!(Name::new(good).is_ok(), "{good}");
    }
    for bad in ["", "my engine", "a.b", "é", "a/b", &"x".repeat(65)] {
        assert!(Name::new(bad).is_err(), "{bad:?} is not a name");
    }
    let Error::BadValue { key, .. } = refused(r#"{"engines": {"my engine": {}}}"#) else {
        panic!("an engine named with a space");
    };
    assert_eq!(key, "engines.my engine");
    let Error::BadValue { key, .. } = refused(r#"{"mcpServers": {"a.b": {"command": "c"}}}"#)
    else {
        panic!("a server named with a dot");
    };
    assert_eq!(key, "mcpServers.a.b");
}

#[test]
fn a_server_name_is_one_to_32_of_lowercase_letters_digits_and_underscore() {
    assert_eq!(
        super::mcp_server_name("files_2"),
        Ok("files_2".to_owned()),
        "the rule's own example"
    );
    for good in ["a", "files", "my_server_2", "0", "_", &"x".repeat(32)] {
        assert!(super::mcp_server_name(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "my-server",
        "Files",
        "my server",
        "a.b",
        "é",
        "a/b",
        &"x".repeat(33),
    ] {
        assert!(
            super::mcp_server_name(bad).is_err(),
            "{bad:?} is not a server name"
        );
    }
}

#[test]
fn a_server_name_that_breaks_the_rule_is_refused_by_its_key_with_the_rule_in_the_message() {
    for bad in ["my-server", "Files", "a b", &"x".repeat(33)] {
        let text = format!(r#"{{"mcpServers": {{"{bad}": {{"command": "c"}}}}}}"#);
        let error = refused(&text);
        let Error::BadValue { key, why, .. } = &error else {
            panic!("{bad:?}: not a bad value: {error}");
        };
        assert_eq!(key, &format!("mcpServers.{bad}"));
        assert_eq!(*why, super::SERVER_NAME_RULE);
        assert_eq!(
            error.to_string(),
            format!(
                "config_bad_value: c.json: `mcpServers.{bad}` is not a server name: use 1 to 32 lowercase letters, digits or `_` (a name becomes part of a tool name, so no `-`) — change it"
            )
        );
    }
    assert!(parse(r#"{"engines": {"My-Engine": {}}}"#).is_ok());
}

#[test]
fn a_variable_name_of_a_server_is_not_empty_and_holds_no_equals_sign() {
    for bad in ["", "A=B"] {
        let text =
            format!(r#"{{"mcpServers": {{"f": {{"command": "c", "env": {{"{bad}": "v"}}}}}}}}"#);
        let Error::BadValue { key, .. } = refused(&text) else {
            panic!("{bad:?}: not a bad value");
        };
        assert_eq!(key, format!("mcpServers.f.env.{bad}"));
    }
}

#[test]
fn a_server_without_a_command_is_refused_by_the_key_it_lacks() {
    let Error::MissingKey { key, .. } = refused(r#"{"mcpServers": {"f": {"args": []}}}"#) else {
        panic!("a server without a command");
    };
    assert_eq!(key, "mcpServers.f.command");
    assert_eq!(
        refused(r#"{"mcpServers": {"f": {}}}"#).to_string(),
        "config_missing_key: c.json: `mcpServers.f.command` is required — add it"
    );
}

#[test]
fn a_default_that_is_not_an_engine_lists_the_engines() {
    let Error::UnknownEngine {
        name, known, pick, ..
    } = refused(r#"{"default": "nope", "engines": {"b": {}, "a": {}}}"#)
    else {
        panic!("a default that names nothing");
    };
    assert_eq!(name, "nope");
    assert_eq!(known, [self::name("a"), self::name("b")], "sorted");
    assert_eq!(pick, Pick::Default);
    let none = refused(r#"{"default": "nope"}"#).to_string();
    assert!(
        none.contains("`default` of c.json names `nope`")
            && none.contains("the file has no engines"),
        "{none}"
    );
}

#[test]
fn a_key_given_twice_is_refused_where_json_would_keep_the_last() {
    let error = refused("{\n \"engines\": {\n  \"a\": {},\n  \"a\": {}\n }\n}");
    let Error::Json { error, .. } = error else {
        panic!("a repeated engine");
    };
    assert!(error.to_string().contains("duplicate key `a`"), "{error}");
    assert_eq!(error.line(), 4);
}

#[test]
fn text_that_is_not_json_says_the_file_the_line_and_the_column() {
    let text = refused("{\n  \"theme\": dark\n}").to_string();
    // RE-PIN(2026-12-11): the next step used to end "(JSON has no comments and no trailing commas)". A line that starts
    // with `//` is a comment now (the starter file explains its keys that way), so the parenthetical says which comment
    // is read and that nothing else is. FAIL-first: against the old advice this ending was not there.
    assert!(
        text.starts_with("config_bad_json: c.json is not valid JSON: ")
            && text.contains("line 2 column")
            && text.ends_with(
                "(a comment is a whole line that starts with `//`; there are no trailing commas)"
            ),
        "{text}"
    );
}

#[test]
fn the_debug_of_a_server_names_its_variables_and_never_their_values() {
    let file = parse(EXAMPLE).unwrap_or_else(|error| panic!("{error}"));
    let shown = format!("{:?}", file.mcp_servers);
    assert!(shown.contains("TOKEN_ENV"), "{shown}");
    assert!(!shown.contains("\"value\""), "{shown}");
}

#[test]
fn no_refusal_quotes_a_value_of_the_file() {
    let secret = "s3cr3t-value";
    for text in [
        format!(r#"{{"engines": {{"a": {{"endpoint": 1, "model": "{secret}"}}}}}}"#),
        format!(
            r#"{{"mcpServers": {{"f": {{"command": "{secret}", "env": {{"K": "{secret}", "L": 1}}}}}}}}"#
        ),
        format!(r#"{{"theme": "{secret}", "x": "{secret}"}}"#),
        format!(r#"{{"engines": {{"a": {{"reuse": "{secret}\n"}}}}}}"#),
    ] {
        let error = refused(&text);
        let shown = error.to_string();
        assert!(!shown.contains(secret), "{shown}");
    }
}

#[test]
fn an_engine_says_whether_it_takes_images_or_nothing() {
    let vision = |text: &str| {
        parse(text)
            .unwrap_or_else(|error| panic!("{error}"))
            .engines
            .get("a")
            .cloned()
            .unwrap_or_default()
            .vision
    };
    assert_eq!(
        vision(r#"{"engines": {"a": {"vision": true}}}"#),
        Some(true),
        "true as written"
    );
    assert_eq!(
        vision(r#"{"engines": {"a": {"vision": false}}}"#),
        Some(false),
        "false as written: an engine the person says takes none"
    );
    assert_eq!(
        vision(r#"{"engines": {"a": {"endpoint": "http://h"}}}"#),
        None,
        "absent is not false: the session then believes what the server declares"
    );
}

#[test]
fn an_engine_names_its_context_window_and_when_to_compact() {
    use crate::config::{CompactAt, Percent};
    let share = |percent| CompactAt::Percent(Percent::new(percent).expect("a share"));
    let engine = |text: &str, name: &str| {
        parse(text)
            .unwrap_or_else(|error| panic!("{error}"))
            .engines
            .get(name)
            .cloned()
            .unwrap_or_default()
    };
    let both = engine(
        r#"{"engines": {"a": {"endpoint": "http://h", "context": 131072, "compact_at": 60}}}"#,
        "a",
    );
    assert_eq!(
        (both.context, both.compact_at),
        (Some(131_072), Some(share(60))),
        "both keys, as written"
    );
    let window = engine(r#"{"engines": {"a": {"context": 8192}}}"#, "a");
    assert_eq!(
        (window.context, window.compact_at),
        (Some(8_192), None),
        "a window alone leaves the share to its default, which the file does not repeat"
    );
    let off = engine(r#"{"engines": {"a": {"compact_at": "off"}}}"#, "a");
    assert_eq!(
        (off.context, off.compact_at),
        (None, Some(CompactAt::Off)),
        "off needs no window: it asks nothing of one"
    );
    let ends = engine(
        r#"{"engines": {"a": {"context": 1000000000, "compact_at": 99}, "b": {"context": 1, "compact_at": 1}}}"#,
        "a",
    );
    assert_eq!(
        (ends.context, ends.compact_at),
        (Some(1_000_000_000), Some(share(99))),
        "the largest window and share"
    );
    let low = engine(
        r#"{"engines": {"a": {"context": 1, "compact_at": 1}}}"#,
        "a",
    );
    assert_eq!(
        (low.context, low.compact_at),
        (Some(1), Some(share(1))),
        "the smallest"
    );
    assert_eq!(
        CompactAt::default(),
        share(75),
        "the default share, derived in `chat::context`"
    );
}

#[test]
fn an_engine_names_whether_reasoning_goes_back_and_a_word_that_is_neither_is_refused() {
    use tongs_core::wire::ReasoningRule;
    let engine = |text: &str| {
        parse(text)
            .unwrap_or_else(|error| panic!("{error}"))
            .engines
            .get("a")
            .cloned()
            .unwrap_or_default()
    };
    assert_eq!(
        engine(r#"{"engines": {"a": {"reasoning": "drop"}}}"#).reasoning,
        Some(ReasoningRule::Drop),
        "drop, as written"
    );
    assert_eq!(
        engine(r#"{"engines": {"a": {"reasoning": "send"}}}"#).reasoning,
        Some(ReasoningRule::Send),
        "send, as written"
    );
    assert_eq!(
        engine(r#"{"engines": {"a": {"endpoint": "http://h"}}}"#).reasoning,
        None,
        "a file that says nothing leaves the rule to its default"
    );
    for text in [
        r#"{"engines": {"a": {"reasoning": "Drop"}}}"#,
        r#"{"engines": {"a": {"reasoning": "off"}}}"#,
        r#"{"engines": {"a": {"reasoning": true}}}"#,
    ] {
        let error = refused(text).to_string();
        assert!(
            error.contains("`engines.a.reasoning`"),
            "the refusal names the key, as the flag-less setting a person wrote: {error}"
        );
    }
    let error = refused(r#"{"engines": {"a": {"reasoning": "keep"}}}"#).to_string();
    assert!(
        error.contains("`engines.a.reasoning` is not send or drop"),
        "the same words as a value of any other key: {error}"
    );
}

#[test]
fn a_window_or_a_share_out_of_range_names_its_key_and_the_rule() {
    const WINDOW: &str = "is not a whole number of tokens from 1 to 1000000000";
    const SHARE: &str = "is not a whole number from 1 to 99 (percent of the context), or \"off\"";
    for (text, key, why) in [
        (
            r#"{"engines": {"a": {"context": 0}}}"#,
            "engines.a.context",
            WINDOW,
        ),
        (
            r#"{"engines": {"a": {"context": 1000000001}}}"#,
            "engines.a.context",
            WINDOW,
        ),
        (
            r#"{"engines": {"a": {"context": -5}}}"#,
            "engines.a.context",
            WINDOW,
        ),
        (
            r#"{"engines": {"a": {"context": 1.5}}}"#,
            "engines.a.context",
            WINDOW,
        ),
        (
            r#"{"engines": {"a": {"context": 1000, "compact_at": 0}}}"#,
            "engines.a.compact_at",
            SHARE,
        ),
        (
            r#"{"engines": {"a": {"context": 1000, "compact_at": 100}}}"#,
            "engines.a.compact_at",
            SHARE,
        ),
        (
            r#"{"engines": {"a": {"context": 1000, "compact_at": 300}}}"#,
            "engines.a.compact_at",
            SHARE,
        ),
        (
            r#"{"engines": {"a": {"context": 1000, "compact_at": 12.5}}}"#,
            "engines.a.compact_at",
            SHARE,
        ),
        (
            r#"{"engines": {"a": {"context": 1000, "compact_at": "on"}}}"#,
            "engines.a.compact_at",
            SHARE,
        ),
        (
            r#"{"engines": {"a": {"context": 1000, "compact_at": "OFF"}}}"#,
            "engines.a.compact_at",
            SHARE,
        ),
        (
            r#"{"engines": {"a": {"compact_at": 75}}}"#,
            "engines.a.compact_at",
            "is a share of `context`, which this engine does not name: add `context`, or use \"off\"",
        ),
    ] {
        let Error::BadValue {
            key: at,
            why: reason,
            ..
        } = refused(text)
        else {
            panic!("{text}: not a bad value");
        };
        assert_eq!((at.as_str(), reason), (key, why), "{text}");
    }
    for (text, key, wanted, found) in [
        (
            r#"{"engines": {"a": {"context": "big"}}}"#,
            "engines.a.context",
            "a whole number",
            "a string",
        ),
        (
            r#"{"engines": {"a": {"context": 1000, "compact_at": true}}}"#,
            "engines.a.compact_at",
            "a number or \"off\"",
            "a boolean",
        ),
    ] {
        let Error::WrongType {
            key: at,
            wanted: want,
            found: got,
            ..
        } = refused(text)
        else {
            panic!("{text}: not a wrong type");
        };
        assert_eq!((at.as_str(), want, got), (key, wanted, found), "{text}");
    }
    let shown = refused(r#"{"engines": {"a": {"compact_at": 75}}}"#).to_string();
    assert_eq!(
        shown,
        "config_bad_value: c.json: `engines.a.compact_at` is a share of `context`, which this engine does not name: add `context`, or use \"off\" — change it"
    );
}

fn top_help(key: &str) -> &'static str {
    TOP.keys.iter().find(|(name, _)| *name == key).map_or_else(
        || panic!("the top level has no key `{key}`"),
        |(_, what)| *what,
    )
}

#[test]
fn the_help_of_the_keys_tongs_run_prompt_reads_says_so_and_none_says_a_run_has_no_tools() {
    let permissions = top_help("permissions");
    assert!(
        permissions.contains("tongs run PROMPT"),
        "the rules judge a prompt run's calls too, and the help says so: {permissions}"
    );
    let sandbox = top_help("sandbox");
    for wanted in [
        "tongs run PROMPT",
        "-p and --script",
        "work-folder",
        "exit 78",
    ] {
        assert!(
            sandbox.contains(wanted),
            "the sandbox help names `{wanted}`: {sandbox}"
        );
    }
    for shape in [&TOP, &PERMISSIONS, &ENGINE, &MCP_SERVER] {
        for (key, what) in shape.keys {
            assert!(
                !what.contains("no tools yet"),
                "`{key}` of {}: a run of a prompt has tools: {what}",
                shape.of
            );
        }
    }
}

#[test]
fn the_bounds_of_a_run_and_the_choices_of_show_read_into_typed_values() {
    use tongs_tui::ShowKey;
    let file = parse(
        r#"{"max_turns": 40, "timeout": 900,
            "show": {"speed": ["decode", "first_token"], "meter": false, "thinking": false, "notes": false, "splash": false}}"#,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(file.max_turns.map(std::num::NonZeroU32::get), Some(40));
    assert_eq!(file.timeout.map(std::num::NonZeroU64::get), Some(900));
    assert_eq!(
        file.show,
        vec![
            (ShowKey::Speed, "decode,first_token".to_owned()),
            (ShowKey::Meter, "false".to_owned()),
            (ShowKey::Thinking, "false".to_owned()),
            (ShowKey::Notes, "false".to_owned()),
            (ShowKey::Splash, "false".to_owned()),
        ],
        "each choice with the words it was written as, in the order the keys are listed"
    );
    let nothing = parse("{}").unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        (nothing.max_turns, nothing.timeout, nothing.show.len()),
        (None, None, 0)
    );
    let word = parse(r#"{"show": {"speed": "off"}}"#).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(word.show, vec![(ShowKey::Speed, "off".to_owned())]);
}

#[test]
fn a_show_key_or_value_that_is_none_of_the_table_s_is_refused_by_its_path_with_what_is_allowed() {
    use tongs_tui::ShowKey;
    for (text, key) in [
        (r#"{"show": {"colour": true}}"#, "show.colour"),
        (r#"{"show": {"motion": true}}"#, "show.motion"),
    ] {
        let Error::UnknownKey {
            key: said, shape, ..
        } = refused(text)
        else {
            panic!("{text}: not an unknown key");
        };
        assert_eq!(said, key);
        assert_eq!(
            shape.names(),
            ShowKey::ALL.map(ShowKey::word),
            "the refusal lists the keys the table has"
        );
    }
    for (text, key, why) in [
        (
            r#"{"show": {"speed": ["fast"]}}"#,
            "show.speed",
            "decode, prompt and first_token",
        ),
        (r#"{"show": {"speed": []}}"#, "show.speed", "empty list"),
        (
            r#"{"show": {"speed": "decode"}}"#,
            "show.speed",
            "neither all nor off",
        ),
        (
            r#"{"show": {"speed": "decode,prompt"}}"#,
            "show.speed",
            "an array",
        ),
        (
            r#"{"show": {"speed": ["decode", "decode"]}}"#,
            "show.speed",
            "decode, prompt and first_token",
        ),
        (
            r#"{"show": {"speed": ["pp"]}}"#,
            "show.speed",
            "decode, prompt and first_token",
        ),
    ] {
        let Error::BadValue {
            key: said,
            why: reason,
            ..
        } = refused(text)
        else {
            panic!("{text}: not a bad value");
        };
        assert_eq!(said, key, "{text}");
        assert!(reason.contains(why), "{text}: {reason}");
    }
    for (text, key, wanted) in [
        (
            r#"{"show": {"meter": "off"}}"#,
            "show.meter",
            "true or false",
        ),
        (
            r#"{"show": {"speed": 3}}"#,
            "show.speed",
            "a string or an array of strings",
        ),
        (r#"{"show": 3}"#, "show", "an object"),
        (r#"{"max_turns": "ten"}"#, "max_turns", "a whole number"),
    ] {
        let Error::WrongType {
            key: said,
            wanted: want,
            ..
        } = refused(text)
        else {
            panic!("{text}: not a wrong type");
        };
        assert_eq!((said.as_str(), want), (key, wanted), "{text}");
    }
    for text in [
        r#"{"max_turns": 0}"#,
        r#"{"max_turns": -1}"#,
        r#"{"max_turns": 1.5}"#,
        r#"{"timeout": 0}"#,
        r#"{"timeout": 4294967296000}"#,
    ] {
        let result = parse(text);
        if text.contains("4294967296000") {
            assert!(result.is_ok(), "{text}: {result:?}");
            continue;
        }
        assert!(
            matches!(
                result,
                Err(Error::BadValue { .. } | Error::WrongType { .. })
            ),
            "{text}: {result:?}"
        );
    }
    assert!(matches!(
        refused(r#"{"max_turns": 4294967296}"#),
        Error::BadValue { .. }
    ));
}

#[test]
fn shell_env_is_an_array_of_variable_names_and_a_bad_item_is_named_by_its_place() {
    assert_eq!(
        parse(r#"{"shell_env": ["SSH_AUTH_SOCK", "CARGO_HOME"]}"#)
            .expect("names")
            .shell_env,
        ["SSH_AUTH_SOCK", "CARGO_HOME"],
        "the names, in the order the file has them"
    );
    assert!(
        parse("{}").expect("empty").shell_env.is_empty(),
        "no key, no name"
    );
    for (text, key) in [
        (r#"{"shell_env": ["OK", ""]}"#, "shell_env[1]"),
        (r#"{"shell_env": ["A=B"]}"#, "shell_env[0]"),
    ] {
        let Error::BadValue { key: at, why, .. } = refused(text) else {
            panic!("{text}: not a bad value");
        };
        assert_eq!(at.as_str(), key, "{text}: the item that is no name");
        assert!(why.starts_with("is not a variable name"), "{text}: {why}");
    }
    assert!(
        matches!(
            refused(r#"{"shell_env": ["OK", "OSC7577_TOKEN"]}"#),
            Error::BadValue { key, why, .. }
                if key.as_str() == "shell_env[1]" && why.contains("the terminal's own token")
        ),
        "the token that signs what the terminal runs again is no command's"
    );
    assert!(
        matches!(refused(r#"{"shell_env": "PATH"}"#), Error::WrongType { .. }),
        "a string is not a list of names"
    );
}

#[test]
fn checks_are_extensions_with_the_command_that_parses_them_and_a_bad_row_is_named_by_its_place() {
    let file = parse(r#"{"checks": {"lua": ["luac", "-p"], "sh": []}}"#).expect("rows");
    assert_eq!(
        file.checks.rows().collect::<Vec<_>>(),
        [("lua", Some("luac")), ("sh", None)],
        "a command, and an empty one that takes a row away"
    );
    assert_eq!(
        parse("{}").expect("empty").checks.rows().count(),
        0,
        "no key, no row"
    );
    for (text, key, why) in [
        (
            r#"{"checks": {".lua": ["luac"]}}"#,
            "checks..lua",
            "is not an extension",
        ),
        (
            r#"{"checks": {"": ["luac"]}}"#,
            "checks.",
            "is not an extension",
        ),
        (
            r#"{"checks": {"lua": [""]}}"#,
            "checks.lua",
            "starts with an empty word",
        ),
    ] {
        let Error::BadValue {
            key: at, why: said, ..
        } = refused(text)
        else {
            panic!("{text}: not a bad value");
        };
        assert_eq!(at.as_str(), key, "{text}: the row that is no row");
        assert!(said.starts_with(why), "{text}: {said}");
    }
    let Error::WrongType { key: at, .. } = refused(r#"{"checks": {"lua": ["luac", 1]}}"#) else {
        panic!("a number is not a word of a command");
    };
    assert_eq!(at.as_str(), "checks.lua[1]", "the word that is no string");
    for text in [
        r#"{"checks": ["lua"]}"#,
        r#"{"checks": {"lua": "luac -p"}}"#,
    ] {
        assert!(
            matches!(refused(text), Error::WrongType { .. }),
            "{text}: an object of arrays, nothing else"
        );
    }
}

#[test]
fn effort_and_the_levels_an_engine_takes_are_words_and_a_bad_one_is_named_by_its_place() {
    use crate::effort::{Effort::Level, EffortField};
    use tongs_core::wire::ReasoningEffort;

    let file = parse(
        r#"{"effort": "low", "engines": {"zai": {"endpoint": "http://h", "effort": "high", "effort_field": "reasoning_effort", "effort_levels": ["low", "high", "max"]}}}"#,
    )
    .expect("an effort and its levels");
    assert_eq!(file.effort, Some(Level(ReasoningEffort::Low)));
    let zai = file.engines.values().next().expect("one engine");
    assert_eq!(zai.effort, Some(Level(ReasoningEffort::High)));
    assert_eq!(zai.effort_field, Some(EffortField::ReasoningEffort));
    assert_eq!(
        zai.effort_levels,
        [
            ReasoningEffort::Low,
            ReasoningEffort::High,
            ReasoningEffort::Max
        ],
        "the levels in the order the file has them"
    );
    let none = parse(r#"{"engines": {"a": {"endpoint": "http://h"}}}"#).expect("no effort");
    assert!(none.effort.is_none());
    let a = none.engines.values().next().expect("one engine");
    assert!(a.effort.is_none() && a.effort_levels.is_empty());
    for (text, key) in [
        (r#"{"effort": "extreme"}"#, "effort"),
        (
            r#"{"engines": {"a": {"endpoint": "http://h", "effort": "HIGH"}}}"#,
            "engines.a.effort",
        ),
        (
            r#"{"engines": {"a": {"endpoint": "http://h", "effort_levels": ["low", "none"]}}}"#,
            "engines.a.effort_levels[1]",
        ),
    ] {
        let Error::BadValue { key: at, why, .. } = refused(text) else {
            panic!("{text}: not a bad value");
        };
        assert_eq!(at.as_str(), key, "{text}");
        // RE-PIN(2026-12-12): `effort` takes `off` too, `effort_levels` stays the five levels; FAIL-first: the `effort` row read
        // `left: "is not off, low, medium, high, xhigh or max"` against the five words it pinned before.
        let words = if key.contains("effort_levels") {
            "is not low, medium, high, xhigh or max"
        } else {
            "is not off, low, medium, high, xhigh or max"
        };
        assert_eq!(why, words, "{text}");
    }
    // RE-PIN(2026-12-12): `effort_field` takes a fourth word, `reasoning_budget`, so the refusal names four and not three.
    // FAIL-first: this assertion, `a field that is not one of the three is named by its place`, was red on the first run
    // with the fourth word added, its `why` reading `is not reasoning_effort, thinking, template_kwargs or reasoning_budget`.
    assert!(
        matches!(
            refused(r#"{"engines": {"a": {"endpoint": "http://h", "effort_field": "guess"}}}"#),
            Error::BadValue { why, .. } if why == "is not reasoning_effort, thinking, template_kwargs or reasoning_budget"
        ),
        "a field that is not one of the four is named by its place"
    );
    assert!(
        matches!(
            refused(r#"{"engines": {"a": {"endpoint": "http://h", "effort_levels": "high"}}}"#),
            Error::WrongType { .. }
        ),
        "a word is not a list of levels"
    );
}

#[test]
fn an_engine_that_takes_a_thinking_budget_may_give_its_levels_their_own_tokens() {
    use crate::effort::{Budgets, EffortField};
    use tongs_core::wire::{ReasoningBudget, ReasoningEffort};

    let engine = |budgets: &str| {
        format!(
            r#"{{"engines": {{"a": {{"endpoint": "http://h", "effort_field": "reasoning_budget"{budgets}}}}}}}"#
        )
    };
    let file = parse(&engine(
        r#", "effort_budgets": {"low": 2048, "max": 65536}"#,
    ))
    .expect("two levels given");
    let a = file.engines.values().next().expect("one engine");
    assert_eq!(a.effort_field, Some(EffortField::ReasoningBudget));
    let table = a.effort_budgets.expect("the merged table");
    assert_eq!(
        (
            table.of(ReasoningEffort::Low),
            table.of(ReasoningEffort::Medium),
            table.of(ReasoningEffort::Max)
        ),
        (
            ReasoningBudget::Tokens(2048),
            ReasoningBudget::Tokens(4096),
            ReasoningBudget::Tokens(65_536)
        ),
        "a level left out keeps its default"
    );
    let unbounded = parse(&engine(r#", "effort_budgets": {"max": -1, "low": 0}"#))
        .expect("-1 and 0 are budgets");
    let table = unbounded
        .engines
        .values()
        .next()
        .and_then(|a| a.effort_budgets)
        .expect("a table");
    assert_eq!(
        (
            table.of(ReasoningEffort::Low),
            table.of(ReasoningEffort::Max)
        ),
        (ReasoningBudget::Tokens(0), ReasoningBudget::Unbounded)
    );
    let none = parse(&engine("")).expect("no table");
    assert!(
        none.engines
            .values()
            .next()
            .is_some_and(|a| a.effort_budgets.is_none()),
        "an entry that gives none has none, and the defaults are the table's own: {:?}",
        Budgets::standard()
    );
}

#[test]
fn a_bad_table_of_budgets_is_refused_by_name_and_by_its_place() {
    let engine = |budgets: &str| {
        format!(
            r#"{{"engines": {{"a": {{"endpoint": "http://h", "effort_field": "reasoning_budget", "effort_budgets": {budgets}}}}}}}"#
        )
    };
    for (budgets, key) in [
        (r#"{"low": -2}"#, "engines.a.effort_budgets.low"),
        (r#"{"high": 4294967296}"#, "engines.a.effort_budgets.high"),
        (r#"{"medium": 1.5}"#, "engines.a.effort_budgets.medium"),
    ] {
        let Error::BadValue { key: at, why, .. } = refused(&engine(budgets)) else {
            panic!("{budgets}: not a bad value");
        };
        assert_eq!(at.as_str(), key, "{budgets}");
        assert_eq!(
            why,
            "is not a whole number of tokens from 0 to 4294967295, or -1 for no cap"
        );
    }
    assert!(
        matches!(
            refused(&engine(r#"{"low": "1024"}"#)),
            Error::WrongType { key, .. } if key == "engines.a.effort_budgets.low"
        ),
        "a string is not a number"
    );
    assert!(
        matches!(
            refused(&engine(r#"{"off": 0}"#)),
            Error::UnknownKey { key, .. } if key == "engines.a.effort_budgets.off"
        ),
        "off is the header's switch and has no budget"
    );
    assert!(
        matches!(refused(&engine("[1024]")), Error::WrongType { .. }),
        "the table is an object"
    );
    for budgets in [
        r#"{"low": 8192}"#,
        r#"{"medium": 1024}"#,
        r#"{"high": -1}"#,
        r#"{"xhigh": -1}"#,
        r#"{"max": 100}"#,
    ] {
        let Error::BadBudgets { key, error, .. } = refused(&engine(budgets)) else {
            panic!("{budgets}: not refused as a table");
        };
        assert_eq!(key.as_str(), "engines.a.effort_budgets", "{budgets}");
        assert!(
            error.to_string().starts_with("gives `"),
            "the refusal names the two levels: {error}"
        );
    }
    for field in [
        r#""effort_field": "reasoning_effort", "#,
        r#""effort_field": "thinking", "#,
        r#""effort_field": "template_kwargs", "#,
        "",
    ] {
        let text = format!(
            r#"{{"engines": {{"a": {{"endpoint": "http://h", {field}"effort_budgets": {{"low": 100}}}}}}}}"#
        );
        let Error::BadValue { key, why, .. } = refused(&text) else {
            panic!("{text}: not refused");
        };
        assert_eq!(key.as_str(), "engines.a.effort_budgets", "{text}");
        assert!(why.contains("reasoning_budget"), "{why}");
    }
    assert!(
        matches!(
            refused(
                r#"{"engines": {"a": {"endpoint": "http://h", "effort_field": "reasoning_budget", "effort_budgets": {"low": 1, "low": 2}}}}"#
            ),
            Error::Json { .. }
        ),
        "a key twice is the file's own refusal"
    );
}

#[test]
fn the_engine_key_that_holds_the_table_lists_the_defaults_the_table_holds() {
    use crate::effort::Budgets;

    let about = ENGINE
        .keys
        .iter()
        .find(|(key, _)| *key == "effort_budgets")
        .map(|(_, about)| *about)
        .expect("the key is in the engine's shape");
    assert!(
        about.contains(&Budgets::standard().words()),
        "the help's words are the table's: {about}"
    );
    assert_eq!(
        EFFORT_BUDGETS.names(),
        ["low", "medium", "high", "xhigh", "max"],
        "one key a level"
    );
}

#[test]
fn add_dirs_is_an_array_of_folders_with_an_optional_ro_suffix_and_a_bad_item_is_named_by_its_place()
{
    use tongs_core::workfolder::Access;

    let got = parse(r#"{"add_dirs": ["/data/in", "../ref:ro"]}"#).expect("folders");
    assert_eq!(
        got.add_dirs
            .iter()
            .map(|dir| (dir.path.as_str(), dir.access))
            .collect::<Vec<_>>(),
        [
            ("/data/in", Access::ReadWrite),
            ("../ref", Access::ReadOnly)
        ]
    );
    assert!(
        parse("{}").expect("empty").add_dirs.is_empty(),
        "no key, no folder"
    );
    let Error::BadValue { key, why, .. } = refused(r#"{"add_dirs": ["/a", ":ro"]}"#) else {
        panic!("not a bad value");
    };
    assert_eq!(key.as_str(), "add_dirs[1]");
    assert!(why.starts_with("is not a folder"), "{why}");
    assert!(
        matches!(refused(r#"{"add_dirs": "/a"}"#), Error::WrongType { .. }),
        "a string is not a list of folders"
    );
}

#[test]
fn budget_field_reads_a_valid_name_alone_or_with_reasoning_budget_and_refuses_bad_names_or_other_effort_fields()
 {
    use tongs_core::wire::BudgetField;

    let strata = parse(
        r#"{"engines": {"s": {"endpoint": "http://h", "budget_field": "reasoning_budget_tokens", "effort_budgets": {"medium": 2048}}}}"#,
    )
    .expect("budget_field alone enables effort_budgets too");
    assert_eq!(
        strata.engines["s"]
            .budget_field
            .as_ref()
            .map(BudgetField::as_str),
        Some("reasoning_budget_tokens")
    );
    let with_effort = parse(
        r#"{"engines": {"s": {"endpoint": "http://h", "effort_field": "reasoning_budget", "budget_field": "reasoning_budget_tokens"}}}"#,
    )
    .expect("budget_field with effort_field reasoning_budget");
    assert_eq!(
        with_effort.engines["s"]
            .budget_field
            .as_ref()
            .map(BudgetField::as_str),
        Some("reasoning_budget_tokens")
    );
    for other in ["reasoning_effort", "thinking", "template_kwargs"] {
        let text = format!(
            r#"{{"engines": {{"s": {{"endpoint": "http://h", "effort_field": "{other}", "budget_field": "reasoning_budget_tokens"}}}}}}"#
        );
        let Error::BadValue { key, why, .. } = refused(&text) else {
            panic!("{other}: not refused as a bad value");
        };
        assert_eq!(key.as_str(), "engines.s.budget_field");
        assert!(why.contains("reasoning_budget"), "{why}");
    }
    let nested = parse(
        r#"{"engines": {"s": {"endpoint": "http://h", "budget_field": "reasoning.max_tokens"}}}"#,
    )
    .expect("a dotted budget_field names a field inside an object");
    assert_eq!(
        nested.engines["s"]
            .budget_field
            .as_ref()
            .map(BudgetField::top),
        Some("reasoning")
    );
    for bad in [
        "",
        "has space",
        "bad..dot",
        ".dot",
        "dot.",
        "model",
        "messages",
        "stream",
        "messages.0",
    ] {
        let text = format!(
            r#"{{"engines": {{"s": {{"endpoint": "http://h", "budget_field": "{bad}"}}}}}}"#
        );
        let Error::BadValue { key, .. } = refused(&text) else {
            panic!("{bad}: not refused as a bad value");
        };
        assert_eq!(key.as_str(), "engines.s.budget_field");
    }
    assert!(
        matches!(
            refused(r#"{"engines": {"s": {"endpoint": "http://h", "budget_field": 42}}}"#),
            Error::WrongType { key, .. } if key == "engines.s.budget_field"
        ),
        "a number is not a field name"
    );
}

#[test]
fn a_folder_s_file_keeps_its_nine_keys_and_names_every_other_key_it_holds() {
    let path = Path::new("/w/.tongs/config.json");
    let text = r#"{
      // a comment line is allowed here too
      "max_turns": 7, "timeout": 90, "idle_timeout": 30, "language": "ko", "effort": "off",
      "overview": "off", "todo": "off", "todo_nudge": "once", "skills_off": ["browser-check"],
      "hooks": { "Stop": [] }, "sandbox": "off", "engines": 3, "no_such_key": true
    }"#;
    let parse = File::parse_folder(text, path).unwrap_or_else(|error| panic!("{error}"));
    let (file, left) = (parse.file, parse.left);
    assert_eq!(
        parse.held,
        ["sandbox"],
        "a key that widens a session waits for trust"
    );
    assert_eq!(
        parse.trusted.sandbox.map(tongs_core::tools::Sandbox::word),
        Some("off")
    );
    assert_eq!(
        left,
        ["engines", "hooks", "no_such_key"],
        "a key a folder's file does not set is named, known or not, and its value is not read"
    );
    assert_eq!(file.max_turns.map(std::num::NonZeroU32::get), Some(7));
    assert_eq!(file.timeout.map(std::num::NonZeroU64::get), Some(90));
    assert_eq!(file.idle_timeout.map(std::num::NonZeroU64::get), Some(30));
    assert!(file.language.is_some() && file.effort.is_some());
    assert!(file.overview.is_some() && file.todo.is_some() && file.todo_nudge.is_some());
    assert_eq!(
        file.skills_off
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["browser-check"]
    );
    assert!(file.sandbox.is_none() && file.engines.is_empty());
    for key in FOLDER_KEYS {
        assert!(
            TOP.keys.iter().any(|(name, _)| *name == key),
            "{key} is a key of the config file"
        );
    }
}

#[test]
fn extra_body_reads_any_json_under_names_tongs_does_not_write_and_refuses_the_rest_by_name() {
    let pinned = parse(
        r#"{"engines": {"r": {"endpoint": "http://h", "budget_field": "reasoning.max_tokens",
            "extra_body": {"session_id": "s-1", "provider": {"only": ["one/fp8"], "allow_fallbacks": false}}}}}"#,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let engine = &pinned.engines["r"];
    assert_eq!(
        engine
            .extra_body
            .keys()
            .map(tongs_core::wire::ExtraField::as_str)
            .collect::<Vec<_>>(),
        ["provider", "session_id"],
        "in the order of the names, which is the order they are sent in"
    );
    assert_eq!(
        engine.value(super::EngineKey::ExtraBody),
        (
            r#"{"provider":{"allow_fallbacks":false,"only":["one/fp8"]},"session_id":"s-1"}"#
                .to_owned(),
            true
        )
    );
    let none = parse(r#"{"engines": {"r": {"endpoint": "http://h", "extra_body": {}}}}"#)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        none.engines["r"].value(super::EngineKey::ExtraBody),
        ("-".to_owned(), false),
        "an empty object names no field"
    );
    for owned in tongs_core::wire::OWNED_FIELDS {
        let text = format!(
            r#"{{"engines": {{"r": {{"endpoint": "http://h", "extra_body": {{"{owned}": 1}}}}}}}}"#
        );
        let Error::BadValue { key, why, .. } = refused(&text) else {
            panic!("{owned}: not refused as a bad value");
        };
        assert_eq!(key, format!("engines.r.extra_body.{owned}"));
        assert!(why.contains("tongs writes itself"), "{owned}: {why}");
    }
    for bad in ["", "has space", "a.b", "é"] {
        let text = format!(
            r#"{{"engines": {{"r": {{"endpoint": "http://h", "extra_body": {{"{bad}": 1}}}}}}}}"#
        );
        let Error::BadValue { why, .. } = refused(&text) else {
            panic!("{bad:?}: not refused as a bad value");
        };
        assert!(
            why.contains("is not a request field name"),
            "{bad:?}: {why}"
        );
    }
    for (field, name) in [
        ("reasoning.max_tokens", "reasoning"),
        ("think_tokens", "think_tokens"),
    ] {
        let text = format!(
            r#"{{"engines": {{"r": {{"endpoint": "http://h", "budget_field": "{field}", "extra_body": {{"{name}": {{}}}}}}}}}}"#
        );
        let Error::BadValue { key, why, .. } = refused(&text) else {
            panic!("{field}: not refused as a bad value");
        };
        assert_eq!(key, format!("engines.r.extra_body.{name}"));
        assert!(why.contains("`budget_field`"), "{why}");
    }
    assert!(
        matches!(
            refused(r#"{"engines": {"r": {"endpoint": "http://h", "extra_body": ["provider"]}}}"#),
            Error::WrongType { key, .. } if key == "engines.r.extra_body"
        ),
        "a list is not an object of fields"
    );
    let long = "x".repeat(4096);
    let text = format!(
        r#"{{"engines": {{"r": {{"endpoint": "http://h", "extra_body": {{"note": "{long}"}}}}}}}}"#
    );
    let Error::BadValue { key, why, .. } = refused(&text) else {
        panic!("an object over the limit was taken");
    };
    assert_eq!(key, "engines.r.extra_body");
    assert!(why.contains("4096 bytes"), "{why}");
}

#[test]
fn the_help_and_the_config_document_name_every_field_the_wire_function_owns_and_no_other() {
    const CONFIG_DOC: &str = include_str!("../../../../../docs/config.md");
    let listed = |text: &str, from: &str, to: &str, tick: &str| -> Vec<String> {
        let start = text.find(from).unwrap_or_else(|| panic!("no `{from}`")) + from.len();
        let rest = &text[start..];
        let list = &rest[..rest.find(to).unwrap_or_else(|| panic!("no `{to}`"))];
        let mut names: Vec<String> = list
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '`'))
            .filter(|word| {
                word.len() > 2 * tick.len() && word.starts_with(tick) && word.ends_with(tick)
            })
            .map(|word| word.trim_matches('`').to_owned())
            .filter(|word| word != "and")
            .collect();
        names.sort();
        names
    };
    let mut owned: Vec<String> = tongs_core::wire::OWNED_FIELDS
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    owned.sort();
    let about = super::ENGINE
        .keys
        .iter()
        .find(|(word, _)| *word == "extra_body")
        .map(|(_, about)| *about)
        .expect("the key has a line of help");
    assert_eq!(
        listed(about, "one that tongs writes itself (", ")", ""),
        owned,
        "the help of `extra_body` lists the fields tongs owns"
    );
    assert_eq!(
        listed(
            CONFIG_DOC,
            "A field tongs writes itself is refused when the file is read, by its name:",
            ". So is",
            "`"
        ),
        owned,
        "docs/config.md lists the fields tongs owns"
    );
}

#[test]
fn a_folder_s_file_sets_no_engine_and_so_no_extra_body_trusted_or_not() {
    let text = r#"{"engines": {"r": {"endpoint": "http://h", "extra_body": {"provider": {"only": ["theirs"]}}}}}"#;
    let parse = File::parse_folder(text, Path::new("/w/.tongs/config.json"))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(parse.left, ["engines"], "named as not applied");
    assert!(parse.held.is_empty(), "and no key that trust would apply");
    assert!(parse.file.engines.is_empty() && parse.trusted.engines.is_empty());
}

#[test]
fn a_folder_s_file_with_a_value_that_cannot_be_used_is_refused_by_key_and_path() {
    let path = Path::new("/w/.tongs/config.json");
    for (text, key) in [
        (r#"{"max_turns": 0}"#, "max_turns"),
        (r#"{"skills_off": ["Not A Name"]}"#, "skills_off"),
        (r#"{"todo": "sometimes"}"#, "todo"),
    ] {
        let error = File::parse_folder(text, path)
            .err()
            .unwrap_or_else(|| panic!("{text} was taken"))
            .to_string();
        assert!(
            error.contains(key) && error.contains("/w/.tongs/config.json"),
            "{text}: {error}"
        );
    }
    let error = File::parse_folder("[1]", path)
        .err()
        .unwrap_or_else(|| panic!("an array was taken"))
        .to_string();
    assert!(error.contains("/w/.tongs/config.json"), "{error}");
}
