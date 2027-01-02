use super::snapshots::play;
use tongs_tui::{Depth, Key, KeyCode, Msg, Theme};

// WHY: two spaces, a tab and a space at the end: what a row that puts words together would change or hide.
const COMMAND: &str = "rm -rf \\\"Client  A\\\"\\tb ";
const SHOWN: &str = "rm -rf \"Client  A\"␉b␠";

fn shown(events: &[String], keys: &[Key]) -> String {
    let event = |line: &String| {
        let line = line.replacen('{', r#"{"msg":"event","#, 1);
        serde_json::from_str(&line).unwrap_or_else(|why| panic!("{line}: {why}"))
    };
    let mut msgs: Vec<Msg> = events.iter().map(event).collect();
    msgs.extend(keys.iter().map(|key| Msg::Key(*key)));
    let mut played = play(&msgs, 80, 24, Theme::Dark, Depth::TrueColor);
    played.term.all_lines().join("\n")
}

fn started(name: &str, command: &str) -> String {
    format!(r#"{{"event":"tool_started","id":1,"name":"{name}","command":"{command}"}}"#)
}

fn finished() -> String {
    r#"{"event":"tool_finished","id":1,"outcome":{"outcome":"done","exit":0},"took_ms":4}"#
        .to_owned()
}

fn asked(ask: &str) -> String {
    format!(
        r#"{{"event":"approval_requested","id":1,"tool":"shell","ask":{ask},"always":"this exact command"}}"#
    )
}

#[test]
fn every_place_that_shows_a_command_shows_each_space_and_tab_of_it() {
    let turn = r#"{"event":"turn_started"}"#.to_owned();
    let job = format!(
        r#"{{"event":"jobs","jobs":[{{"number":1,"command":"{COMMAND}","pid":4,"log":"/s/1.log","ran_ms":4}}]}}"#
    );
    let hook =
        format!(r#"{{"name":"guard","event":"pre_tool","matcher":"shell","command":"{COMMAND}"}}"#);
    let hooks = format!(
        r#"{{"event":"hooks_listed","listing":{{"hooks":[],"untrusted_project":{{"path":"/w","short_hash":"ab","hooks":[{hook}]}}}}}}"#
    );
    let ran = format!(
        r#"{{"event":"shell_ran","command":"{COMMAND}","end":{{"end":"exited","code":0}},"output":"ok"}}"#
    );
    let ask = asked(&format!(
        r#"{{"kind":"command","command":"{COMMAND}","folder":null}}"#
    ));
    let inspect = [Key::ctrl('x')];
    let opened = [Key::ctrl('x'), Key::plain(KeyCode::Enter)];
    let whole = [Key::char('v')];
    let cases: [(&str, Vec<String>, &[Key]); 11] = [
        (
            "running",
            vec![turn.clone(), started("shell", COMMAND)],
            &[],
        ),
        (
            "done",
            vec![turn.clone(), started("shell", COMMAND), finished()],
            &[],
        ),
        (
            "a later line",
            vec![
                turn.clone(),
                started("shell", &format!("ls\\n{COMMAND}")),
                finished(),
            ],
            &[],
        ),
        (
            "an MCP call",
            vec![
                turn.clone(),
                started(
                    "mcp__a__b",
                    &format!(
                        r#"{{\"q\":\"{}\"}}"#,
                        COMMAND.replace('\\', r"\\").replace('"', "\\\"")
                    ),
                ),
                finished(),
            ],
            &[],
        ),
        ("the card", vec![turn.clone(), ask.clone()], &[]),
        ("the whole card", vec![turn.clone(), ask], &whole),
        (
            "the inspector's list",
            vec![turn.clone(), started("shell", COMMAND), finished()],
            &inspect,
        ),
        (
            "the inspector's text",
            vec![
                turn.clone(),
                started("shell", &format!("ls\\n{COMMAND}")),
                finished(),
            ],
            &opened,
        ),
        ("a command of the person's", vec![ran], &[]),
        ("a job", vec![turn, job], &[]),
        ("a hook to trust", vec![hooks], &[]),
    ];
    for (place, events, keys) in cases {
        let screen = shown(&events, keys);
        let wanted = if place == "an MCP call" {
            SHOWN.replace('␉', "\\t")
        } else {
            SHOWN.to_owned()
        };
        assert!(screen.contains(&wanted), "{place}:\n{screen}");
    }
}

#[test]
fn a_blank_that_is_no_plain_space_and_a_letter_that_draws_nothing_are_shown_by_their_numbers() {
    let turn = r#"{"event":"turn_started"}"#.to_owned();
    let ask = asked(
        r#"{"kind":"command","command":"rm -rf \"Client\u00a0A\" no\u200btes\u3000x","folder":"~/Client\u00a0B"}"#,
    );
    for keys in [&[][..], &[Key::char('v')]] {
        let screen = shown(&[turn.clone(), ask.clone()], keys);
        for wanted in [
            r#"rm -rf "Client\u{a0}A" no\u{200b}tes\u{3000}x"#,
            r"~/Client\u{a0}B",
        ] {
            assert!(screen.contains(wanted), "{wanted}:\n{screen}");
        }
    }
}

#[test]
fn a_hooks_reason_in_korean_wraps_with_no_sign() {
    let reason = "이 명령은 작업 폴더 밖의 파일을 지우므로 먼저 확인해 주세요 ".repeat(4);
    let ask = format!(
        r#"{{"event":"approval_requested","id":1,"tool":"shell","ask":{{"kind":"command","command":"ls","folder":null}},"guard":"{}"}}"#,
        reason.trim()
    );
    let turn = r#"{"event":"turn_started"}"#.to_owned();
    for lead in ["", "a"] {
        let ask = ask.replace("이 명령은", &format!("{lead}이 명령은"));
        let screen = shown(&[turn.clone(), ask], &[Key::char('v')]);
        assert!(screen.contains("확인해"), "the reason is there:\n{screen}");
        assert!(!screen.contains('\u{2420}'), "{screen}");
    }
}
