use super::scenes;
use serde_json::Value;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use tongs_tui::{
    Config, Depth, Key, KeyCode, Keys, McpCard, McpListing, McpState, Motion, Msg, SkippedTool,
    Theme, Ui, UiEvent,
};

// WHY: what no scene sends. The test below holds that every event with a text in it is in a scene or here.
const NOT_IN_A_SCENE: [&str; 41] = [
    r#"{"event":"told","title":"the work folder is your home","text":"it is wide"}"#,
    r#"{"event":"sandbox_is","shown":{"state":"unconfined","reason":"no bwrap"}}"#,
    r#"{"event":"sandbox_is","shown":{"state":"refused","reason":"no bwrap"}}"#,
    r#"{"event":"edited","edited":{"edited":"kept","reason":"no editor","next_step":"set EDITOR"}}"#,
    r#"{"event":"edited","edited":{"edited":"text","text":"from the editor"}}"#,
    r#"{"event":"mcp_listed","listing":{"listing":"off","flag":"--no-mcp"}}"#,
    r#"{"event":"todo_refused","reason":"no such item","next_step":"/todo lists them"}"#,
    r#"{"event":"history_read","entries":["an earlier message"]}"#,
    r#"{"event":"history_failed"}"#,
    r#"{"event":"upkeep_started"}"#,
    r#"{"event":"text_dropped","bytes":1}"#,
    r#"{"event":"wait_ended"}"#,
    r#"{"event":"scheme_is","scheme":"forge"}"#,
    r#"{"event":"speed","figures":{"decode":null,"prompt_milli":null,"prompt_sample":false,"first_token_ms":9}}"#,
    r#"{"event":"stats_listed","card":{"last_run":[{"figures":{"decode":null,"prompt_milli":null,"prompt_sample":false,"first_token_ms":9},"wall_ms":9}],"session":{"requests":1,"figures":{"decode":null,"prompt_milli":null,"prompt_sample":false,"first_token_ms":9},"wall_ms":9}}}"#,
    r#"{"event":"memory_listed","text":"a note\nanother"}"#,
    r#"{"event":"config_listed","text":"show.meter  true  (file)\nshow.speed  tokens"}"#,
    r#"{"event":"set_done","text":"show.meter is true"}"#,
    r#"{"event":"set_refused","reason":"no such key","next_step":"/config lists them"}"#,
    r#"{"event":"skills","skills":[{"name":"tidy","description":"tidies the crate"}]}"#,
    r#"{"event":"skills_listed","listing":{"off":"a flag","loaded":[{"name":"tidy","source":"home","description":"tidies"}],"unlisted":[{"name":"a","source":"b"}],"skipped":[{"name":"a","source":"b","reason":"c"}],"shadowed":[{"name":"a","source":"b","by":"c"}]}}"#,
    r#"{"event":"skills_listed","listing":{"loaded":[{"name":"tidy","source":"home","description":"tidies"}],"unlisted":[{"name":"a","source":"b"}],"skipped":[{"name":"a","source":"b","reason":"c"}],"shadowed":[{"name":"a","source":"b","by":"c"}]}}"#,
    r#"{"event":"hooks_listed","listing":{"hooks":[{"name":"guard","event":"pre_tool","matcher":"shell","command":"./guard.sh"}],"untrusted_project":{"path":"/w/.tongs/hooks.toml","short_hash":"ab12","hooks":[{"name":"guard","event":"pre_tool","matcher":"shell","command":"./guard.sh"}]}}}"#,
    r#"{"event":"hooks_listed","listing":{"off":"a flag"}}"#,
    r#"{"event":"files_failed","reason":"no such folder"}"#,
    r#"{"event":"note","id":"cache","reason":"the server forgot","next_step":"nothing to do"}"#,
    r#"{"event":"info","text":"the folder is trusted"}"#,
    r#"{"event":"letter","text":"a letter from another window"}"#,
    r#"{"event":"text_delta","text":"| a | b |\n|---|---|\n| one | two |\n\n```rust\nlet a = 1;\n```\n\n> quoted\n\n[a link](https://example.com/a) and `code`\n\n"}"#,
    r##"{"event":"text_delta","text":"# a title\n\n1. one\n2. two\n\n"}"##,
    r#"{"event":"tool_rewritten","id":1,"hook":"guard","command":"ls"}"#,
    r#"{"event":"tool_filtered","id":1,"filter":{"hook":"guard","original_bytes":9,"filtered_bytes":3}}"#,
    r#"{"event":"cache_break","line":"the system text changed"}"#,
    r#"{"event":"noted","text":"a note"}"#,
    r#"{"event":"checked","line":"stop check test (cargo test) failed: exit 101 in 3.2 s"}"#,
    r#"{"event":"hooked","line":"hook guard: said no","kind":"action"}"#,
    r#"{"event":"jobs","jobs":[{"number":1,"command":"sleep 9","pid":4,"log":"/s/logs/1.log","ran_ms":4,"last":"a line"},{"number":2,"command":"sleep 9","pid":4,"log":"/s/logs/2.log","ran_ms":4,"last":"a line","end":{"words":"exit 0"}}]}"#,
    r#"{"event":"job_tail","number":1,"lines":["one","two"]}"#,
    r#"{"event":"workspace_info","git_branch":"main","project_file":"AGENTS.md"}"#,
    r#"{"event":"starts_with","facts":{"version":"1.2.3","address":"127.0.0.1:8080","window":262144,"mode":"ask","writes":{"state":"confined","added":0}}}"#,
    r#"{"event":"opened","model":"qwen","engine":"bloomery","folder":"~/w","held":"empty"}"#,
];

fn extra() -> Vec<Msg> {
    let mut msgs: Vec<Msg> = scenes::tool_shell_long();
    let started =
        r#"{"event":"tool_started","id":1,"name":"shell","command":"cargo test\ncargo doc"}"#;
    for event in [started].iter().chain(&NOT_IN_A_SCENE) {
        let line = event.replacen('{', r#"{"msg":"event","#, 1);
        msgs.push(serde_json::from_str(&line).unwrap_or_else(|why| panic!("{event}: {why}")));
    }
    msgs.push(Msg::Key(Key::ctrl('x')));
    msgs
}

// WHY: a list of servers has no JSON form in the log, so it is made here.
fn servers(word: &str) -> Msg {
    let card = |state: McpState| McpCard {
        name: word.to_owned(),
        state,
        tools: 3,
        in_session: 2,
        skipped: vec![SkippedTool {
            name: word.to_owned(),
            why: word.to_owned(),
        }],
        list_changed: 1,
    };
    let why = word.to_owned();
    let states = [
        McpState::Running,
        McpState::Cancelled,
        McpState::Failed { why: why.clone() },
        McpState::Exited { why },
    ];
    Msg::Event(UiEvent::McpListed {
        listing: McpListing::Servers(states.into_iter().map(card).collect()),
    })
}

fn leaves(value: &Value, path: &str, out: &mut Vec<String>) {
    match value {
        Value::String(_) => out.push(path.to_owned()),
        Value::Array(items) => {
            for (at, item) in items.iter().enumerate() {
                leaves(item, &format!("{path}/{at}"), out);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                leaves(item, &format!("{path}/{key}"), out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[derive(Clone, Copy, Debug)]
enum How {
    Instead,
    After,
}

fn longer(text: &str, word: &str, how: How) -> String {
    match how {
        How::Instead => word.to_owned(),
        How::After if text.starts_with("@@") => format!("{text}\n-{word}\n+{word}x"),
        How::After => format!("{text} {word}"),
    }
}

fn with_long_texts(msg: &Msg, word: &str, how: How) -> Msg {
    let mut value = serde_json::to_value(msg).expect("a message is JSON");
    let mut paths = Vec::new();
    leaves(&value, "", &mut paths);
    let mut msg = msg.clone();
    for path in paths {
        let Some(leaf) = value.pointer_mut(&path) else {
            continue;
        };
        let was = leaf.clone();
        *leaf = Value::String(longer(was.as_str().unwrap_or(""), word, how));
        // WHY: a word of the protocol (the name of an event, a role) takes no other text and stays.
        if let Ok(read) = serde_json::from_value(value.clone()) {
            msg = read;
        } else if let Some(leaf) = value.pointer_mut(&path) {
            *leaf = was;
        }
    }
    msg
}

fn draw(msgs: &[Msg], cols: u16) {
    let mut ui = Ui::new(Config {
        cols,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
        keys: Keys::Disambiguated,
    });
    for msg in msgs {
        let is_tick = matches!(msg, Msg::Tick { .. });
        ui.apply(msg.clone());
        if !is_tick {
            ui.render();
        }
    }
    ui.render();
    let plain = Key::plain;
    for key in [
        Key::char('v'),
        plain(KeyCode::End),
        plain(KeyCode::Esc),
        Key::ctrl('x'),
        plain(KeyCode::Enter),
        plain(KeyCode::End),
        plain(KeyCode::Esc),
        plain(KeyCode::Esc),
        Key::ctrl('t'),
        plain(KeyCode::End),
        plain(KeyCode::Esc),
    ] {
        ui.apply(Msg::Key(key));
        ui.render();
    }
    ui.finish();
}

type Scene = (&'static str, Vec<Msg>);

fn every_scene() -> Vec<Scene> {
    let mut scenes = scenes::all();
    scenes.push(("extra", extra()));
    scenes
}

#[expect(
    clippy::disallowed_methods,
    reason = "one panic must not hide the others, so each is caught and named"
)]
fn sweep(scenes: &[Scene], words: &[(&str, String)], widths: &[u16]) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some((name, msgs)) =
                    scenes.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    for (word_name, word) in words {
                        for how in [How::Instead, How::After] {
                            let long = |msg| with_long_texts(msg, word, how);
                            let mut msgs: Vec<Msg> = msgs.iter().map(long).collect();
                            if *name == "extra" {
                                msgs.push(servers(word));
                            }
                            for cols in widths {
                                let began = std::time::Instant::now();
                                if catch_unwind(AssertUnwindSafe(|| draw(&msgs, *cols))).is_err() {
                                    failed.lock().expect("no one panics with it").push(format!(
                                        "{name}, {word_name} {how:?}, {cols} columns"
                                    ));
                                }
                                let took = began.elapsed().as_millis();
                                if took >= 3_000 {
                                    println!(
                                        "slow: {name}, {word_name} {how:?}, {cols}: {took} ms"
                                    );
                                }
                            }
                        }
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().expect("no one panicked with it");
    assert!(failed.is_empty(), "{} panics: {failed:#?}", failed.len());
}

// WHY: the fewest scenes in which each text of each event is drawn at least once; the whole set is the test by hand.
fn one_of_each() -> Vec<Scene> {
    let mut seen = BTreeSet::new();
    let mut scenes = every_scene();
    scenes.reverse();
    scenes.retain(|(_, msgs)| {
        let mut is_new = false;
        for msg in msgs {
            let Ok(value) = serde_json::to_value(msg) else {
                continue;
            };
            let mut paths = Vec::new();
            leaves(&value, "", &mut paths);
            let event = value.get("event").and_then(Value::as_str).unwrap_or("");
            for path in paths {
                let kind: String = path.chars().filter(|c| !c.is_ascii_digit()).collect();
                is_new |= seen.insert(format!("{event}{kind}"));
            }
        }
        is_new
    });
    scenes
}

fn words() -> [(&'static str, String); 2] {
    [
        ("70,000 letters", "x".repeat(70_000)),
        ("35,000 wide", "한".repeat(35_000)),
    ]
}

#[test]
fn a_word_longer_than_any_count_of_columns_is_drawn_wherever_a_text_is() {
    let scenes = one_of_each();
    let [letters, wide] = words();
    sweep(&scenes, &[letters], &[80]);
    sweep(&scenes, &[wide], &[9]);
}

#[test]
#[ignore = "every scene at every width: minutes; run by hand with --release"]
fn a_long_word_is_drawn_in_every_scene() {
    sweep(&every_scene(), &words(), &[1, 9, 40, 80, 200]);
}

#[test]
#[ignore = "each text as a word of a megabyte: minutes; run by hand with --release"]
fn a_word_of_a_megabyte_is_drawn_wherever_a_text_is() {
    let words = [
        ("a megabyte", "x".repeat(1_000_000)),
        ("a wide megabyte", "한".repeat(333_333)),
    ];
    sweep(&one_of_each(), &words, &[20, 80, 200]);
}

#[test]
fn a_table_of_more_columns_than_a_count_holds_is_drawn() {
    let row = "|a".repeat(70_000);
    let text = format!("{row}|\n{}|\n{row}|\n\n", "|-".repeat(70_000));
    draw(&[Msg::Event(UiEvent::TextDelta { text })], 80);
}

#[test]
fn every_event_that_holds_a_text_is_in_the_sweep() {
    let mut seen = BTreeSet::new();
    let scenes = scenes::all();
    for msg in scenes.iter().flat_map(|(_, msgs)| msgs).chain(&extra()) {
        let value = serde_json::to_value(msg).expect("a message is JSON");
        if let Some(event) = value.get("event").and_then(Value::as_str) {
            seen.insert(event.to_owned());
        }
    }
    let source = include_str!("../../src/event.rs");
    let body = source.split("pub enum UiEvent {").nth(1).unwrap_or("");
    let body = body.split("\n}\n").next().unwrap_or("");
    let names = body.lines().filter_map(|line| {
        let name = line.strip_prefix("    ")?.trim_end_matches([' ', '{', ',']);
        name.starts_with(|c: char| c.is_ascii_uppercase())
            .then_some(name)
    });
    let missing: Vec<String> = names
        .map(|name| {
            let mut snake = String::new();
            for (at, c) in name.chars().enumerate() {
                if c.is_ascii_uppercase() && at > 0 {
                    snake.push('_');
                }
                snake.push(c.to_ascii_lowercase());
            }
            snake
        })
        .filter(|name| !seen.contains(name))
        .collect();
    assert!(missing.is_empty(), "add them to the sweep: {missing:?}");
}
