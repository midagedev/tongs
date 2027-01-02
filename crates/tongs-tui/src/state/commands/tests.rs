mod shell;

use crate::event::{Engine, Held, Stop, Tokens, UiEvent};
use crate::msg::{Effect, Key, KeyCode, Msg};
use crate::state::tests::{
    committed, delta, enter, event, screen, state, tree_with_prompts, type_text,
};
use crate::state::{State, commit, reduce};
use crate::text::Line;

fn opened_state(cols: u16, rows: u16) -> State {
    let mut s = state(cols, rows);
    event(
        &mut s,
        UiEvent::Opened {
            model: "qwen-27b".to_owned(),
            engine: "bloomery".to_owned(),
            folder: "~/work".to_owned(),
            held: Held::Empty,
        },
    );
    committed(&mut s);
    s
}

fn run_line(s: &mut State, line: &str) -> Vec<Effect> {
    type_text(s, line);
    enter(s)
}

#[test]
fn a_command_line_is_run_and_never_sent_to_the_model_and_is_echoed_as_typed_in_the_dim_tone() {
    let mut s = opened_state(100, 24);
    assert_eq!(
        run_line(&mut s, "/help"),
        [],
        "/help asks nothing of the chat: no prompt is sent"
    );
    let lines = commit(&mut s);
    let rows: Vec<String> = lines.iter().map(Line::plain).collect();
    for name in crate::slash::Name::ALL {
        assert!(
            rows.iter().any(|row| row.contains(&name.usage())),
            "/help lists {}: {rows:?}",
            name.usage()
        );
    }
    assert_eq!(
        rows.first().map(String::as_str),
        Some("› /help"),
        "the command is echoed as typed above its card: {rows:?}"
    );
    assert_eq!(
        rows.iter().filter(|row| row.starts_with('›')).count(),
        1,
        "and nowhere else: {rows:?}"
    );
    let dim = s.palette.style(crate::style::Role::Dim);
    assert!(
        lines.first().is_some_and(|echo| {
            echo.spans()
                .iter()
                .any(|span| span.text() == "/help" && span.style() == dim)
        }),
        "the echo is dim, not the tinted row a message gets: {:?}",
        lines.first()
    );
    assert!(!s.is_running(), "no turn started");
    assert!(s.composer.is_empty(), "the line was taken");
}

#[test]
fn help_rows_are_two_aligned_columns_and_survive_a_narrow_terminal() {
    let mut s = opened_state(80, 24);
    run_line(&mut s, "/help");
    let rows = committed(&mut s);
    let table: Vec<&String> = rows.iter().filter(|row| row.starts_with("  /")).collect();
    assert_eq!(
        table.len(),
        crate::slash::Name::ALL.len() + 1,
        "one row for each command and one for the escape: {rows:?}"
    );
    let column = |row: &str| {
        let usage = row
            .trim_start()
            .split("  ")
            .next()
            .unwrap_or("")
            .chars()
            .count();
        2 + usage
            + row.trim_start()[usage..]
                .chars()
                .take_while(|c| *c == ' ')
                .count()
    };
    let columns: Vec<usize> = table.iter().map(|row| column(row)).collect();
    assert!(
        columns.windows(2).all(|pair| pair.first() == pair.get(1)),
        "every help starts in the same column: {columns:?} in {rows:?}"
    );
    assert!(
        table.len() + crate::slash::Group::ALL.len() + 3 >= rows.len(),
        "every command is one row at 80 columns: {rows:?}"
    );
    for group in crate::slash::Group::ALL {
        assert!(
            rows.iter().any(|row| row == group.title()),
            "{group:?} is a heading: {rows:?}"
        );
    }
    let keys: Vec<usize> = crate::slash::Name::ALL
        .iter()
        .filter_map(|name| {
            let key = name.key()?;
            let row = table
                .iter()
                .find(|row| row.contains(&format!("/{} ", name.word())))?;
            row.ends_with(&format!("  {key}"))
                .then(|| row.chars().count() - key.chars().count())
        })
        .collect();
    assert_eq!(keys.len(), 6, "every shortcut ends its row: {rows:?}");
    assert!(
        keys.windows(2).all(|pair| pair.first() == pair.get(1)),
        "in one column: {keys:?} in {rows:?}"
    );
    let mut narrow = opened_state(40, 24);
    run_line(&mut narrow, "/help");
    let rows = committed(&mut narrow);
    assert!(
        rows.iter().all(|row| row.chars().count() <= 40),
        "no row is wider than the terminal: {rows:?}"
    );
    let text = rows.join(" ");
    for name in crate::slash::Name::ALL {
        for word in name.help().split(' ').chain(name.key()) {
            assert!(
                text.contains(word),
                "/{} help `{}` is read whole at 40 columns, word {word:?} is missing: {rows:?}",
                name.word(),
                name.help()
            );
        }
    }
}

#[test]
fn a_command_beside_a_running_turn_answers_in_the_transcript_and_does_not_end_the_turn() {
    let mut s = opened_state(100, 24);
    run_line(&mut s, "go");
    committed(&mut s);
    event(&mut s, delta("Hello"));
    assert_eq!(
        run_line(&mut s, "/help"),
        [],
        "a command is never queued behind the turn"
    );
    assert!(s.is_running(), "the turn it was typed beside goes on");
    event(&mut s, delta(" world.\n\n"));
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let rows = committed(&mut s);
    let help = rows.iter().position(|row| row.contains("/sessions"));
    let answer = rows.iter().position(|row| row == "Hello world.");
    assert!(
        help.is_some() && answer.is_some() && help < answer,
        "the rows are where they were asked and the answer's open block finishes whole below them: {rows:?}"
    );
}

#[test]
fn an_unknown_hooks_action_is_said_in_words_and_ends_with_its_name() {
    let mut s = opened_state(100, 24);
    run_line(&mut s, "/hooks bogus");
    let rows = commit(&mut s)
        .iter()
        .map(|line| line.plain().trim_end().to_owned())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        rows.contains("`/hooks bogus` is not a hooks command")
            && rows.trim_end().ends_with("(unknown_hooks_action)")
            && !rows.contains("unknown_hooks_action:")
            && !rows.contains("refused: unknown_hooks_action"),
        "words first, the name last: {rows}"
    );
}

#[test]
fn sessions_and_tree_are_what_their_keys_are() {
    let mut by_key = state(100, 24);
    let mut by_command = state(100, 24);
    assert_eq!(
        run_line(&mut by_command, "/sessions"),
        reduce(&mut by_key, Msg::Key(Key::ctrl('o'))),
        "/sessions asks what ctrl+o asks"
    );
    reduce(&mut by_key, Msg::Key(Key::ctrl('t')));
    assert_eq!(
        run_line(&mut by_command, "/tree"),
        [Effect::OpenTree],
        "/tree asks the host for the tree, which decides as it does for ctrl+t"
    );
    assert!(
        !by_command.tree_open(),
        "the UI opens nothing by itself: the host's decision comes first"
    );
    reduce(&mut by_command, Msg::Key(Key::ctrl('t')));
    assert!(
        by_command.tree_open() && by_key.tree_open(),
        "the key the host lets through opens the tree overlay"
    );
    assert_eq!(
        by_command.tree_selection(),
        by_key.tree_selection(),
        "at the same node"
    );
}

#[test]
fn a_command_that_needs_the_chat_idle_is_refused_by_name_while_a_turn_runs() {
    for (line, name) in [
        ("/sessions", "sessions"),
        ("/new", "new"),
        ("/compact", "compact"),
    ] {
        let mut s = opened_state(100, 24);
        run_line(&mut s, "go");
        committed(&mut s);
        assert_eq!(
            run_line(&mut s, line),
            [],
            "{line} asks nothing of the chat while a turn runs"
        );
        assert!(s.is_running(), "{line} does not end the turn it refuses");
        let rows = committed(&mut s);
        assert!(
            rows.iter()
                .any(|row| row.starts_with(&format!("refused: /{name} needs no turn running"))),
            "{line} is refused by name, in the refusal grammar: {rows:?}"
        );
    }
    let mut s = opened_state(100, 24);
    run_line(&mut s, "go");
    assert_eq!(
        reduce(&mut s, Msg::Key(Key::ctrl('o'))),
        [Effect::Bell],
        "the key keeps its bell: only the command names its refusal"
    );
}

#[test]
fn new_asks_the_chat_for_a_new_session_when_idle() {
    let mut s = opened_state(100, 24);
    assert_eq!(
        run_line(&mut s, "/new"),
        [Effect::NewSession],
        "an idle chat is asked for a new session"
    );
    assert_eq!(
        committed(&mut s),
        Vec::<String>::new(),
        "and says nothing yet: the chat writes the row when it has made the session (RE-PIN(2026-12-16, review fix); the row was written at once, before the make that can fail)"
    );
}

#[test]
fn quit_is_what_ctrl_d_is_and_works_beside_a_running_turn() {
    let mut s = opened_state(100, 24);
    assert_eq!(run_line(&mut s, "/quit"), [Effect::Quit], "idle");
    let mut s = opened_state(100, 24);
    run_line(&mut s, "go");
    assert_eq!(
        run_line(&mut s, "/quit"),
        [Effect::Quit],
        "the chat stops the turn and ends, as ctrl+d does"
    );
}

#[test]
fn model_names_what_serves_the_chat_and_the_engines_only_when_there_are_several() {
    let mut s = opened_state(100, 24);
    assert_eq!(
        run_line(&mut s, "/model"),
        [],
        "it asks nothing of the chat"
    );
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row == "  model qwen-27b · engine bloomery"),
        "the model and the engine in use"
    );
    event(
        &mut s,
        UiEvent::Engines {
            engines: engines(&["local"]),
            chosen: None,
        },
    );
    run_line(&mut s, "/model");
    assert!(
        committed(&mut s)
            .iter()
            .all(|row| !row.contains("engines in the config")),
        "one engine in the config is not a list"
    );
    event(
        &mut s,
        UiEvent::Engines {
            engines: engines(&["fast", "local"]),
            chosen: None,
        },
    );
    assert!(
        names_the_engines(
            &model_answer(&mut s),
            "  model qwen-27b · engine bloomery",
            &["fast", "local"]
        ),
        "several engines are named"
    );
}

fn engines(names: &[&str]) -> Vec<Engine> {
    names.iter().map(|name| Engine::named(name)).collect()
}

fn switching_state() -> State {
    let mut s = opened_state(140, 24);
    event(
        &mut s,
        UiEvent::Engines {
            engines: engines(&["fast", "local"]),
            chosen: Some("local".to_owned()),
        },
    );
    s
}

#[test]
fn model_with_the_name_of_an_engine_of_the_config_asks_the_host_to_switch_and_the_chat_waits_in_its_phase()
 {
    let mut s = switching_state();
    assert_eq!(
        run_line(&mut s, "/model fast"),
        [Effect::SwitchEngine {
            name: "fast".to_owned()
        }],
        "the host connects and moves the session: the UI asks and changes nothing it shows yet"
    );
    assert!(s.is_running(), "the chat is in the phase of the switch");
    assert_eq!(s.composer.text(), "", "the line ran: it left the composer");
    let drawn = screen(&s).0.join("\n");
    assert!(
        drawn.contains("connecting to fast"),
        "the live row names the engine being connected to: {drawn}"
    );
    assert!(
        drawn.contains("esc stop"),
        "and the status says how to stop it: {drawn}"
    );
    event(
        &mut s,
        UiEvent::EngineSwitched {
            name: "fast".to_owned(),
            model: "qwen-7b".to_owned(),
            engine: "llama-server".to_owned(),
        },
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    assert!(!s.is_running(), "the host's end ends the phase");
    let rows = committed(&mut s).join(" ");
    assert!(
        rows.contains("now on fast · qwen-7b on llama-server"),
        "one row says where the chat stands: {rows:?}"
    );
    let rows = model_answer(&mut s);
    assert!(
        names_the_engines(&rows, "  model", &["fast", "local"])
            && rows
                .iter()
                .any(|row| row.trim_end() == "  ▸ fast   qwen-7b  in use"),
        "`/model` names the new model at the engine of the config it is on: {rows:?}"
    );
}

#[test]
fn model_with_the_engine_already_in_use_says_so_and_asks_nothing() {
    let mut s = switching_state();
    assert_eq!(
        run_line(&mut s, "/model local"),
        [],
        "nothing to connect to"
    );
    let rows = committed(&mut s).join(" ");
    assert!(
        rows.contains("already on local · qwen-27b on bloomery"),
        "{rows:?}"
    );
    assert!(!s.is_running(), "the chat did not enter a phase");
}

#[test]
fn model_with_a_name_while_a_turn_runs_is_refused_by_name_and_the_line_stays() {
    let mut s = switching_state();
    type_text(&mut s, "why does it fail?");
    enter(&mut s);
    assert!(s.is_running());
    type_text(&mut s, "/model fast");
    assert_eq!(
        enter(&mut s),
        [],
        "refused: it asks nothing and sends nothing"
    );
    let rows = committed(&mut s).join(" ");
    assert!(
        rows.contains("refused: /model needs no turn running"),
        "the session cannot move under a run: {rows:?}"
    );
    assert_eq!(s.composer.text(), "/model fast", "the line stays as typed");
}

#[test]
fn escape_during_the_connection_stops_it_and_what_was_typed_meanwhile_goes_after_it_ends() {
    let mut s = switching_state();
    run_line(&mut s, "/model fast");
    assert_eq!(
        press(&mut s, KeyCode::Esc),
        [Effect::Interrupt],
        "Esc asks the host to cancel the connection"
    );
    let mut s = switching_state();
    run_line(&mut s, "/model fast");
    assert_eq!(
        run_line(&mut s, "hello"),
        [],
        "a message typed while it connects is queued, as behind a turn"
    );
    event(
        &mut s,
        UiEvent::EngineSwitched {
            name: "fast".to_owned(),
            model: "qwen-7b".to_owned(),
            engine: "llama-server".to_owned(),
        },
    );
    assert_eq!(
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done }),
        [Effect::Submit {
            text: "hello".to_owned()
        }],
        "it is sent when the switch ends, to the engine the switch ended on"
    );
}

#[test]
fn model_with_a_word_that_is_no_engine_of_the_config_never_prints_a_command_for_it() {
    let mut s = opened_state(140, 24);
    event(
        &mut s,
        UiEvent::Engines {
            engines: engines(&["fast", "local"]),
            chosen: None,
        },
    );
    run_line(&mut s, "/model qwen3-14b");
    let rows = committed(&mut s).join(" ");
    assert!(
        rows.contains("refused: /model qwen3-14b: not an engine of the config")
            && rows.contains("the engines are fast, local")
            && !rows.contains("--engine"),
        "the names there are, and no command for a word that names none: {rows:?}"
    );
    let mut s = opened_state(180, 24);
    run_line(&mut s, "/model qwen3-14b");
    let rows = committed(&mut s).join(" ");
    assert!(
        rows.contains("not an engine of the config")
            && rows.contains("`tongs chat --endpoint URL`")
            && rows.contains("under `engines` in the config file")
            && !rows.contains("--engine"),
        "with no engines, how one is named: {rows:?}"
    );
}

#[test]
fn a_word_that_names_no_command_is_refused_with_the_nearest_name_and_never_sent() {
    let mut s = opened_state(120, 24);
    assert_eq!(
        run_line(&mut s, "/sesions"),
        [],
        "an unknown command asks nothing and sends nothing"
    );
    let rows = committed(&mut s).join(" ");
    assert!(
        rows.contains("refused: unknown command /sesions")
            && rows.contains("did you mean /sessions?"),
        "{rows:?}"
    );
    reduce(&mut s, Msg::Key(Key::ctrl('c')));
    assert_eq!(
        run_line(&mut s, "/new now"),
        [],
        "arguments a command does not take are refused, not ignored"
    );
    assert!(
        committed(&mut s)
            .join(" ")
            .contains("refused: /new takes no argument"),
        "by name"
    );
}

#[test]
fn text_that_is_not_a_command_line_is_sent_as_typed_and_the_escape_drops_one_slash() {
    for (typed, sent) in [
        ("/usr/bin is on the path", "/usr/bin is on the path"),
        ("//help", "/help"),
        ("//etc is wrong", "/etc is wrong"),
        ("// a comment", "// a comment"),
    ] {
        let mut s = opened_state(100, 24);
        assert_eq!(
            run_line(&mut s, typed),
            [Effect::Submit {
                text: sent.to_owned()
            }],
            "{typed:?} is for the model as {sent:?}"
        );
    }
}

#[test]
fn a_paste_never_runs_a_command_and_enter_decides() {
    let mut s = opened_state(100, 24);
    assert_eq!(
        reduce(
            &mut s,
            Msg::Paste {
                text: "/quit".to_owned()
            }
        ),
        [],
        "a paste alone runs nothing"
    );
    assert_eq!(s.composer.text(), "/quit", "it is in the composer as text");
    assert_eq!(
        enter(&mut s),
        [Effect::Quit],
        "Enter runs the one-line command"
    );
    let mut s = opened_state(100, 24);
    reduce(
        &mut s,
        Msg::Paste {
            text: "/quit\nand then more".to_owned(),
        },
    );
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "/quit\nand then more".to_owned()
        }],
        "a pasted draft of several lines is a message, whatever its first line is"
    );
    let mut s = opened_state(100, 24);
    reduce(
        &mut s,
        Msg::Paste {
            text: "/help\n".to_owned(),
        },
    );
    assert_eq!(
        enter(&mut s),
        [],
        "a pasted command's closing line break does not make it a message"
    );
}

#[test]
fn an_edit_of_an_earlier_message_is_always_a_message() {
    let mut s = state(80, 20);
    event(
        &mut s,
        UiEvent::TreeChanged {
            tree: tree_with_prompts(),
        },
    );
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
    reduce(&mut s, Msg::Key(Key::char('e')));
    s.composer.clear();
    let effects = run_line(&mut s, "/quit");
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Edit { text, .. }] if text == "/quit"
        ),
        "the branch says what was typed, a command word or not: {effects:?}"
    );
}

#[test]
fn only_an_enter_over_a_command_line_runs_a_command() {
    let enter_key = Key::plain(KeyCode::Enter);
    let mut s = state(100, 24);
    assert!(!s.runs_command(enter_key), "an empty composer runs nothing");
    for (text, runs) in [
        ("/quit", true),
        ("/sesions", true),
        ("/new now", true),
        ("hello", false),
        ("//quit", false),
        ("/usr/bin", false),
    ] {
        s.composer.clear();
        s.composer.insert(text);
        assert_eq!(
            s.runs_command(enter_key),
            runs,
            "{text:?}: whether Enter would run or refuse a command line, not send a message"
        );
    }
    s.composer.clear();
    s.composer.insert("/quit");
    assert!(
        !s.runs_command(Key::char('x')),
        "a key that is not Enter runs nothing"
    );
}

#[test]
fn a_session_that_opens_in_place_of_this_one_leaves_nothing_of_the_last_on_the_status_row() {
    let mut s = opened_state(100, 24);
    run_line(&mut s, "go");
    event(&mut s, delta("the last answer\n\n"));
    event(
        &mut s,
        UiEvent::Usage {
            reused: Some(Tokens(8_800)),
            reread: Some(Tokens(1_200)),
            verdict: None,
        },
    );
    event(
        &mut s,
        UiEvent::SessionTitled {
            title: "old title".to_owned(),
        },
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    assert!(
        matches!(
            reduce(&mut s, Msg::Key(Key::ctrl('y'))).as_slice(),
            [Effect::Copy { .. }]
        ),
        "the last answer can be copied before another session opens"
    );
    event(
        &mut s,
        UiEvent::Opened {
            model: "qwen-27b".to_owned(),
            engine: "bloomery".to_owned(),
            folder: "~/work".to_owned(),
            held: Held::Empty,
        },
    );
    assert!(
        s.last_usage.is_none() && s.context.is_none() && s.title.is_none(),
        "the gauge, the context and the title are the old session's, so they go"
    );
    assert_eq!(
        reduce(&mut s, Msg::Key(Key::ctrl('y'))),
        [Effect::Bell],
        "and so is the last answer: a new session has none to copy"
    );
}

fn hint_row(s: &State) -> String {
    screen(s).0.last().cloned().unwrap_or_default()
}

fn tab(s: &mut State) -> Vec<Effect> {
    reduce(s, Msg::Key(Key::plain(KeyCode::Tab)))
}

#[test]
fn one_name_the_letters_start_is_named_with_its_help_and_the_tab_that_writes_it() {
    let mut s = opened_state(100, 24);
    type_text(&mut s, "/ses");
    let row = hint_row(&s);
    assert!(
        row.starts_with("  tab complete  enter run  esc close"),
        "the popup shows the name and what it does, so the row names its keys: Tab, Enter and Esc: {row:?}"
    );
    assert!(
        !row.contains("send"),
        "the command hint replaces the keys', it is not a second row: {row:?}"
    );
    assert_eq!(tab(&mut s), [], "Tab asks nothing of the chat");
    assert_eq!(
        s.composer.text(),
        "/sessions",
        "Tab writes out the one name the letters offer"
    );
    let row = hint_row(&s);
    assert!(
        row.starts_with("  enter run  esc close") && !row.contains("tab complete"),
        "once it is written out Tab has nothing left to do, and the row stops offering it: {row:?}"
    );
}

#[test]
fn tab_adds_the_space_an_argument_follows_after() {
    let mut s = opened_state(100, 24);
    type_text(&mut s, "/model");
    tab(&mut s);
    assert_eq!(
        s.composer.text(),
        "/model ",
        "a command that takes an argument is written out with the space to type it after"
    );
    assert_eq!(
        s.offer(),
        None,
        "and with the space after it the row has nothing to offer"
    );
}

#[test]
fn a_bare_slash_lists_every_name_and_tab_chooses_none_of_them() {
    // RE-PIN(2026-12-12): 110 columns, was 100. The twelve names are 93 columns, and the row keeps the model name at its
    // right end; at 100 columns the list was cut after `/stats` with an ellipsis (FAIL-first: this test, at 100, against
    // the table that holds `/memory` and `/stats` both). The check itself, every name in the table's order, is unchanged.
    // RE-PIN(2026-12-12): 130 columns, was 110, for `/config` and `/set`: the fourteen names are 108 columns, and the row keeps
    // the model name at its right end. FAIL-first: this test, at 110, against the table that holds both.
    // RE-PIN(2026-12-13): 186 columns, was 176 (for `/todo` and `/thinking`) and 165 (for `/skills`): with all three,
    // the nineteen names are 142 columns, and the row keeps the model name at its right end. The check itself is unchanged.
    // RE-PIN(2026-12-14): 196 columns, was 186, for `/hooks`: the twenty names are 150 columns, and the row keeps
    // the model name at its right end. The check itself is unchanged.
    // RE-PIN(2026-12-14): 206 columns, was 196, for `/server`: the twenty-one names are 159 columns, and the row keeps
    // the model name at its right end. The check itself is unchanged.
    // PIN(2026-12-16): 12 rows, was 24: from 14 rows the popup lists the names and the row names the popup's keys; the list
    // in the row is what a screen too short for the popup shows. `/quit` moved to second place in the table.
    // RE-PIN(2026-12-18): `/jobs` after `/todo`; 206 columns still hold the twenty-two names and the model name.
    let mut s = opened_state(206, 12);
    type_text(&mut s, "/");
    assert!(
        hint_row(&s).starts_with(
            "  /help  /quit  /new  /sessions  /tree  /edit  /compact  /model  /mode  /mcp  /memory  /todo  /jobs  /skills  /hooks  /stats  /server  /config  /set  /theme  /thinking  /inspect"
        ),
        "every command, in the table's order: {:?}",
        hint_row(&s)
    );
    assert_eq!(tab(&mut s), [], "Tab with several names asks nothing");
    assert_eq!(
        s.composer.text(),
        "/",
        "and writes nothing: that is a choice"
    );
}

#[test]
fn the_names_are_cut_whole_with_an_ellipsis_inside_a_narrow_row() {
    let mut s = opened_state(40, 12);
    type_text(&mut s, "/");
    let row = hint_row(&s);
    assert!(
        row.chars().count() <= 40 && row.contains('…'),
        "the row says it is cut and stays inside the width: {row:?}"
    );
    // RE-PIN(2026-12-11): this pinned ` /help /sessions /tree /new …` (four names, 34 cells) and a row that ended in
    // the `…`, which was the list taking the columns of the status line's model name: the status line stood beside the
    // list only when it was whole or less one name, so at 40 columns the model name was dropped for one more command.
    // The list is what is cut now and the status line is whole (`qwen-27b`, 8 cells): a form of the list and its
    // two-cell gap must fit beside it, so 34 + 2 + 8 = 44 > 40 refuses the four names and 28 + 2 + 8 = 38 <= 40 takes
    // three and the `…`. The names are still cut whole from the end, never mid-word.
    assert!(
        row.starts_with("  /help  /quit  /new  …") && row.trim_end().ends_with("qwen-27b"),
        "names are cut whole from the end, never mid-word, and the model name stays: {row:?}"
    );
    let mut s = opened_state(40, 12);
    type_text(&mut s, "/ses");
    let row = hint_row(&s);
    assert!(
        row.chars().count() <= 40 && row.starts_with("  /sessions  tab complete"),
        "the name and Tab come before its help when the row is short: {row:?}"
    );
}

#[test]
fn a_word_no_command_starts_shows_the_nearest_name_and_tab_leaves_it_alone() {
    let mut s = opened_state(100, 24);
    type_text(&mut s, "/sesions");
    assert!(
        hint_row(&s).starts_with("  did you mean /sessions"),
        "the nearest name within two edits: {:?}",
        hint_row(&s)
    );
    assert_eq!(tab(&mut s), [], "Tab asks nothing");
    assert_eq!(
        s.composer.text(),
        "/sesions",
        "a suggestion is never written into the composer"
    );
}

#[test]
fn the_hint_row_is_the_keys_hint_for_text_that_offers_no_command() {
    for text in ["hello", "/usr/bin", "/xyzzy", "/help now", "/help "] {
        let mut s = opened_state(100, 24);
        type_text(&mut s, text);
        let row = hint_row(&s);
        assert!(
            row.starts_with("  enter send"),
            "{text:?} offers no command, so the row is the keys': {row:?}"
        );
    }
}

#[test]
fn an_edit_s_text_is_never_offered_a_command() {
    let mut s = state(80, 20);
    event(
        &mut s,
        UiEvent::TreeChanged {
            tree: tree_with_prompts(),
        },
    );
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    reduce(&mut s, Msg::Key(Key::plain(KeyCode::Up)));
    reduce(&mut s, Msg::Key(Key::char('e')));
    s.composer.clear();
    type_text(&mut s, "/ses");
    assert!(
        hint_row(&s).starts_with("  enter send as a branch"),
        "the edit's hint stays: {:?}",
        hint_row(&s)
    );
    assert_eq!(tab(&mut s), [], "and Tab does not complete in an edit");
    assert_eq!(
        s.composer.text(),
        "/ses",
        "the edit's text is left as typed"
    );
}

#[test]
fn the_status_line_stays_beside_the_hint_where_both_fit() {
    let mut s = opened_state(100, 24);
    event(
        &mut s,
        UiEvent::Context {
            used: Tokens(44_000),
            window: Some(Tokens(131_072)),
            images: 0,
        },
    );
    type_text(&mut s, "/sesions");
    let row = hint_row(&s);
    assert!(
        row.starts_with("  did you mean /sessions") && row.contains("44k/131k ctx"),
        "the near name on the left and the gauge on the right: {row:?}"
    );
    s.composer.clear();
    type_text(&mut s, "/ses");
    let row = hint_row(&s);
    assert!(
        row.starts_with("  tab complete  enter run  esc close") && row.contains("44k/131k ctx"),
        "the popup's keys on the left and the gauge on the right: {row:?}"
    );
}

// RE-PIN(2026-12-16, review fix): the row said `esc close` beside a running turn, where Esc stops the turn and leaves the list
// open; it says `esc stop`, which is what the key does there. FAIL-first: red against the code before, whose row said
// `esc close`.
#[test]
fn a_command_beside_a_running_turn_is_offered_too() {
    let mut s = opened_state(100, 24);
    run_line(&mut s, "go");
    type_text(&mut s, "/qu");
    assert!(
        hint_row(&s).starts_with("  tab complete  enter run  esc stop"),
        "the composer is typed in while a turn runs: {:?}",
        hint_row(&s)
    );
}

fn press(s: &mut State, code: KeyCode) -> Vec<Effect> {
    reduce(s, Msg::Key(Key::plain(code)))
}

fn refusing_state(running: bool) -> State {
    let mut s = opened_state(100, 24);
    event(
        &mut s,
        UiEvent::Engines {
            engines: engines(&["fast", "local"]),
            chosen: None,
        },
    );
    if running {
        run_line(&mut s, "go");
        committed(&mut s);
    }
    s
}

#[test]
fn a_refused_line_stays_in_the_composer_exactly_as_typed_with_the_caret_at_its_end() {
    for (line, running) in [
        ("/src is where the parser lives, please read it", false),
        ("/sesions", false),
        ("/", false),
        ("/help me debug this parser", false),
        ("/new src/a.rs", false),
        ("/model a b", false),
        ("/new", true),
        ("/sessions", true),
        ("/model fast", true),
        ("/model qwen3-14b", false),
    ] {
        let mut s = refusing_state(running);
        type_text(&mut s, line);
        for _ in 0..3 {
            press(&mut s, KeyCode::Left);
        }
        assert_eq!(
            enter(&mut s),
            [],
            "{line:?} is refused: it asks nothing and sends nothing"
        );
        assert!(
            committed(&mut s)
                .iter()
                .any(|row| row.starts_with("refused: ")),
            "{line:?} is refused by name in the transcript"
        );
        assert_eq!(
            s.composer.text(),
            line,
            "{line:?} stays in the composer exactly as typed"
        );
        type_text(&mut s, "!");
        assert_eq!(
            s.composer.text(),
            format!("{line}!"),
            "{line:?}: the caret is at the end of the line, wherever it was when Enter was pressed"
        );
    }
}

#[test]
fn a_refused_line_is_not_in_the_prompt_history_and_a_line_that_runs_is_there_once() {
    let mut s = opened_state(100, 24);
    run_line(&mut s, "first");
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    run_line(&mut s, "/new now");
    assert_eq!(
        s.composer.text(),
        "/new now",
        "the refusal gave the line back"
    );
    s.composer.clear();
    press(&mut s, KeyCode::Up);
    assert_eq!(
        s.composer.text(),
        "first",
        "the history holds what was sent, and not the line that was refused"
    );
    s.composer.clear();
    type_text(&mut s, "/help");
    enter(&mut s);
    press(&mut s, KeyCode::Up);
    assert_eq!(
        s.composer.text(),
        "/help",
        "a command that ran is the newest"
    );
    press(&mut s, KeyCode::Up);
    assert_eq!(s.composer.text(), "first", "and is there once");
    press(&mut s, KeyCode::Up);
    assert_eq!(s.composer.text(), "first", "nothing is older");
}

#[test]
fn a_refused_line_given_back_is_run_by_enter_once_the_refusal_no_longer_holds() {
    let mut s = opened_state(100, 24);
    run_line(&mut s, "go");
    committed(&mut s);
    assert_eq!(run_line(&mut s, "/new"), [], "refused while the turn runs");
    event(&mut s, delta("done."));
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    assert_eq!(
        enter(&mut s),
        [Effect::NewSession],
        "the line that was kept is the command: Enter runs it now"
    );
    assert!(s.composer.is_empty(), "and it leaves the composer");
}

#[test]
fn a_near_name_is_offered_only_from_three_letters_and_the_refusal_after_enter_still_suggests() {
    for text in ["/x", "/w", "/mx", "/hx"] {
        let mut s = opened_state(100, 24);
        type_text(&mut s, text);
        let row = hint_row(&s);
        assert!(
            row.starts_with("  enter send"),
            "{text:?} is one or two letters that start no command: no guess while typing: {row:?}"
        );
    }
    let mut s = opened_state(100, 24);
    type_text(&mut s, "/nwe");
    assert!(
        hint_row(&s).starts_with("  did you mean /new"),
        "three letters are enough: {:?}",
        hint_row(&s)
    );
    let mut s = opened_state(120, 24);
    run_line(&mut s, "/w");
    assert!(
        committed(&mut s).join(" ").contains("did you mean /new?"),
        "the refusal after Enter has the whole word and still suggests"
    );
}

fn state_whose_last_message_is(prompt: &str) -> State {
    let mut s = opened_state(80, 24);
    let mut tree = tree_with_prompts();
    for node in &mut tree.nodes {
        if node.id == tree.active {
            node.prompt = Some(prompt.to_owned());
        }
    }
    event(&mut s, UiEvent::TreeChanged { tree });
    s
}

#[test]
fn a_queued_message_that_was_escaped_comes_back_to_the_composer_escaped() {
    let mut s = opened_state(100, 24);
    run_line(&mut s, "go");
    assert_eq!(
        run_line(&mut s, "//new"),
        [],
        "typed during a turn, the escaped line is queued as the message /new"
    );
    press(&mut s, KeyCode::Esc);
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert_eq!(
        s.composer.text(),
        "//new",
        "the stop returns the queue as the line that sent it"
    );
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "/new".to_owned()
        }],
        "Enter sends the message again, as it did; it never runs /new"
    );
}

#[test]
fn a_queued_message_taken_back_with_up_is_the_line_that_sent_it() {
    let mut s = opened_state(100, 24);
    run_line(&mut s, "go");
    run_line(&mut s, "//new");
    press(&mut s, KeyCode::Up);
    assert_eq!(s.composer.text(), "//new", "taken back as it was typed");
    assert_eq!(
        enter(&mut s),
        [],
        "queued again behind the running turn, and no command ran"
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    assert!(
        s.is_running(),
        "the queued message is the next turn, sent as the message /new"
    );
}

#[test]
fn a_returned_queue_and_a_draft_are_one_message_that_is_never_a_command() {
    let mut s = opened_state(100, 24);
    run_line(&mut s, "go");
    run_line(&mut s, "//new");
    type_text(&mut s, "and then");
    press(&mut s, KeyCode::Esc);
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert_eq!(
        s.composer.text(),
        "/new\nand then",
        "several lines are a message whatever the first says"
    );
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "/new\nand then".to_owned()
        }],
        "and are sent as the lines they are"
    );
}

#[test]
fn a_message_recalled_from_the_history_is_the_line_that_sent_it() {
    let mut s = opened_state(100, 24);
    assert_eq!(
        run_line(&mut s, "//new"),
        [Effect::Submit {
            text: "/new".to_owned()
        }],
        "the escaped line sends the message /new"
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    press(&mut s, KeyCode::Up);
    assert_eq!(
        s.composer.text(),
        "//new",
        "the history holds the line as it was typed"
    );
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "/new".to_owned()
        }],
        "recalled and sent again, it is the message again"
    );
}

#[test]
fn the_edit_of_an_escaped_message_prefills_the_message_and_sends_it_as_it_is() {
    let mut s = state_whose_last_message_is("/new");
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    press(&mut s, KeyCode::Char('e'));
    assert_eq!(
        s.composer.text(),
        "/new",
        "an edit's text is the message, and an edit's Enter always sends it"
    );
    assert!(
        matches!(enter(&mut s).as_slice(), [Effect::Edit { text, .. }] if text == "/new"),
        "the branch says what the message said; no command runs"
    );
}

#[test]
fn an_edit_that_was_sent_is_recalled_as_the_line_that_sends_it_again_and_runs_nothing() {
    let mut s = state_whose_last_message_is("/new");
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    press(&mut s, KeyCode::Char('e'));
    assert!(
        matches!(enter(&mut s).as_slice(), [Effect::Edit { text, .. }] if text == "/new"),
        "the edit sends the message as it is"
    );
    event(&mut s, UiEvent::TurnStarted);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    press(&mut s, KeyCode::Up);
    assert_eq!(
        s.composer.text(),
        "//new",
        "the history holds lines: the one that sends this message, not the message that would run as a command"
    );
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "/new".to_owned()
        }],
        "recalled and entered, it is the message again"
    );
}

#[test]
fn an_edit_a_turn_ends_leaves_its_text_as_the_line_that_sends_it() {
    let mut s = state_whose_last_message_is("/new");
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    press(&mut s, KeyCode::Char('e'));
    event(&mut s, UiEvent::TurnStarted);
    assert_eq!(
        s.composer.text(),
        "//new",
        "the edit's text is a plain draft now, and a plain draft is a line: it is written so that it sends as itself"
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "/new".to_owned()
        }],
        "its Enter sends the message and runs nothing"
    );
}

#[test]
fn an_edit_a_turn_ends_leaves_a_text_that_needed_no_escape_as_it_is() {
    let mut s = state_whose_last_message_is("add a test");
    reduce(&mut s, Msg::Key(Key::ctrl('t')));
    press(&mut s, KeyCode::Char('e'));
    press(&mut s, KeyCode::Left);
    event(&mut s, UiEvent::TurnStarted);
    assert_eq!(s.composer.text(), "add a test", "nothing is added");
    type_text(&mut s, "X");
    assert_eq!(
        s.composer.text(),
        "add a tesXt",
        "and the caret stays where the person left it"
    );
}

fn model_answer(s: &mut State) -> Vec<String> {
    run_line(s, "/model");
    if s.menu.is_none() {
        return committed(s);
    }
    let open = screen(s).0;
    press(s, KeyCode::Esc);
    assert_eq!(
        committed(s),
        Vec::<String>::new(),
        "a dismissed menu leaves nothing in the transcript"
    );
    open
}

fn names_the_engines(rows: &[String], title: &str, engines: &[&str]) -> bool {
    rows.iter().any(|row| row == title)
        && engines.iter().all(|name| {
            rows.iter()
                .any(|row| row.trim_start_matches([' ', '▸']).split("  ").next() == Some(*name))
        })
}

#[test]
fn model_names_the_engine_of_the_config_the_chat_was_started_on_and_nothing_more_without_one() {
    let mut s = opened_state(120, 24);
    event(
        &mut s,
        UiEvent::Engines {
            engines: engines(&["fast", "local"]),
            chosen: Some("local".to_owned()),
        },
    );
    assert!(
        names_the_engines(&model_answer(&mut s), "  model", &["fast", "local"]),
        "the engines of the file, without the address line of a chat that is on none of them"
    );
    event(
        &mut s,
        UiEvent::Engines {
            engines: engines(&["local"]),
            chosen: Some("local".to_owned()),
        },
    );
    assert!(
        model_answer(&mut s)
            .iter()
            .any(|row| row == "  model qwen-27b · engine bloomery (config: local)"),
        "one engine in the file is named as the chat's own and listed no further"
    );
    event(
        &mut s,
        UiEvent::Engines {
            engines: engines(&["fast", "local"]),
            chosen: None,
        },
    );
    assert!(
        names_the_engines(
            &model_answer(&mut s),
            "  model qwen-27b · engine bloomery",
            &["fast", "local"]
        ),
        "a chat started with an address alone names no engine of the file: nothing is said of one"
    );
}

#[test]
fn an_engines_event_from_a_log_made_before_the_name_was_said_reads_with_none() {
    let old =
        r#"{"event":"engines","engines":[{"name":"fast","start":"tongs chat --engine fast"}]}"#;
    let read: UiEvent = serde_json::from_str(old).expect("an old log line still reads");
    assert!(
        matches!(&read, UiEvent::Engines { chosen: None, engines } if engines.len() == 1),
        "an absent `chosen` is none: {read:?}"
    );
    let written = serde_json::to_string(&read).expect("an event writes");
    assert!(
        !written.contains("chosen"),
        "and none is not written, so a log of a chat with no engine of the file is as it was: {written}"
    );
    let named = UiEvent::Engines {
        engines: Vec::new(),
        chosen: Some("local".to_owned()),
    };
    let round = serde_json::to_string(&named).expect("an event writes");
    assert_eq!(
        serde_json::from_str::<UiEvent>(&round).expect("and reads back"),
        named,
        "a named engine survives the log: {round}"
    );
}

#[test]
fn slash_skills_and_skill_invocation_work_in_state() {
    use crate::event::{SkillCommand, SkillListing, SkillRow};

    let mut s = opened_state(100, 30);
    event(
        &mut s,
        UiEvent::Skills {
            skills: vec![
                SkillCommand {
                    name: "commit".to_owned(),
                    description: "Draft commit messages.".to_owned(),
                },
                SkillCommand {
                    name: "help".to_owned(),
                    description: "Clashes with built-in /help.".to_owned(),
                },
            ],
        },
    );

    type_text(&mut s, "/skills");
    assert_eq!(enter(&mut s), [Effect::ListSkills]);

    event(
        &mut s,
        UiEvent::SkillsListed {
            listing: SkillListing {
                loaded: vec![SkillRow {
                    name: "commit".to_owned(),
                    source: ".tongs/skills".to_owned(),
                    description: "Draft commit messages.".to_owned(),
                    shadows_builtin: false,
                }],
                ..SkillListing::default()
            },
        },
    );
    let shown = committed(&mut s).join("\n");
    assert!(
        shown.contains("commit") && shown.contains(".tongs/skills"),
        "/skills draws the loaded skills: {shown}"
    );

    type_text(&mut s, "/commit fix typo in docs");
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "Use the skill commit. fix typo in docs".to_owned(),
        }]
    );
    let echoed = committed(&mut s).join("\n");
    assert!(
        echoed.contains("› /commit fix typo in docs") && !echoed.contains("Use the skill"),
        "transcript must echo typed slash skill instead of expanded prompt: {echoed}"
    );

    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });

    type_text(&mut s, "/commit");
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "Use the skill commit.".to_owned(),
        }]
    );
    let echoed = committed(&mut s).join("\n");
    assert!(
        echoed.contains("› /commit") && !echoed.contains("Use the skill"),
        "transcript must echo bare /commit instead of expanded prompt: {echoed}"
    );

    type_text(&mut s, "/commit");
    assert_eq!(enter(&mut s), [], "queued during running turn");
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert_eq!(
        s.composer.text(),
        "/commit",
        "cancelled queued skill returns as /commit so Enter invokes it again"
    );
    s.composer.clear();

    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    type_text(&mut s, "/help");
    assert_eq!(enter(&mut s), [], "built-in /help wins and submits nothing");

    event(&mut s, UiEvent::TurnStarted);
    type_text(&mut s, "//commit");
    assert_eq!(enter(&mut s), [], "queued during running turn");
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert_eq!(
        s.composer.text(),
        "//commit",
        "stopped turn returns escaped skill message as //commit"
    );
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "/commit".to_owned(),
        }],
        "re-sending returned //commit sends literal /commit, not the skill"
    );
}
