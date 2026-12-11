//! The `@` file mention and the search through the prompt history, through [`reduce`], with no terminal.

use super::super::*;
use super::{enter, event, screen, state, type_text};
use crate::composer::HISTORY_LIMIT;
use crate::event::{Cut, FileListing};

fn text(s: &State) -> &str {
    s.composer.text()
}

fn key(s: &mut State, key: Key) -> Vec<Effect> {
    reduce(s, Msg::Key(key))
}

fn tab(s: &mut State) -> Vec<Effect> {
    key(s, Key::plain(KeyCode::Tab))
}

fn listing(files: &[&str], cut: Cut) -> UiEvent {
    UiEvent::FilesListed {
        listing: FileListing {
            files: files.iter().map(|f| (*f).to_owned()).collect(),
            cut,
            left_out: 0,
        },
    }
}

/// The hint row: the last row of the screen.
fn hint(s: &State) -> String {
    let (rows, _) = screen(s);
    rows.last()
        .cloned()
        .unwrap_or_default()
        .trim_end()
        .to_owned()
}

/// A state whose work folder has been walked once, with `files`, and whose composer holds `typed`.
fn listed(files: &[&str], typed: &str) -> State {
    let mut s = state(60, 14);
    type_text(&mut s, typed);
    event(&mut s, listing(files, Cut::Whole));
    s
}

#[test]
fn the_first_at_asks_the_host_for_the_files_and_a_second_asks_nothing_while_the_walk_is_out() {
    let mut s = state(60, 14);
    assert_eq!(
        key(&mut s, Key::char('h')),
        [],
        "a letter that is no mention asks nothing: the walk is not paid for by a chat that never types @"
    );
    assert_eq!(key(&mut s, Key::char(' ')), [], "nor does a space");
    assert_eq!(
        key(&mut s, Key::char('@')),
        [Effect::ListFiles],
        "the first @ at a word start asks for the walk"
    );
    assert_eq!(
        hint(&s),
        "  looking at the files…",
        "and the row says the walk is out"
    );
    assert_eq!(
        key(&mut s, Key::char('s')),
        [],
        "typing on narrows the same mention and asks nothing"
    );
    key(&mut s, Key::plain(KeyCode::Backspace));
    key(&mut s, Key::plain(KeyCode::Backspace));
    assert_eq!(
        key(&mut s, Key::char('@')),
        [],
        "a new @ while the first walk is still out waits for it: at most one walk is out"
    );
}

#[test]
fn the_row_offers_the_best_match_and_tab_writes_the_path_in_place_of_the_word() {
    let mut s = listed(&["src/main.rs", "src/lib.rs", "docs/main.md"], "read @ma");
    assert_eq!(
        hint(&s),
        "  src/main.rs  tab insert  1/2",
        "the shorter path of the two matches is first, with its place and what Tab does"
    );
    assert_eq!(tab(&mut s), [], "Tab writes and asks the host for nothing");
    assert_eq!(
        text(&s),
        "read src/main.rs",
        "the @ and what followed it are replaced by the path: the composer shows exactly what will be sent"
    );
    assert_eq!(
        hint(&s).trim(),
        "⏎ send  ⇧⏎ newline  ^T tree  ^O sessions",
        "the row is the key hints again once the word is written"
    );
    let sent = enter(&mut s);
    assert_eq!(
        sent,
        [Effect::Submit {
            text: "read src/main.rs".to_owned()
        }],
        "Enter then sends the text as the composer shows it"
    );
}

#[test]
fn enter_on_an_open_row_sends_the_draft_as_typed_and_never_writes_the_path() {
    let mut s = listed(&["src/main.rs"], "see @mai");
    assert!(
        hint(&s).starts_with("  src/main.rs  tab insert"),
        "the row is open over the word: {:?}",
        hint(&s)
    );
    assert!(
        s.sends(Key::plain(KeyCode::Enter)),
        "Enter is a send with the row open, and the host that asks is told so"
    );
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "see @mai".to_owned()
        }],
        "what is sent is what the composer showed, the word as typed: Enter never writes the path"
    );
}

#[test]
fn only_tab_writes_the_path_and_the_enter_after_it_sends_what_was_written() {
    let mut s = listed(&["src/main.rs"], "@mai");
    assert_eq!(tab(&mut s), [], "Tab writes and sends nothing");
    assert_eq!(text(&s), "src/main.rs", "the path is written");
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "src/main.rs".to_owned()
        }],
        "Enter then sends the text as the composer shows it"
    );
}

#[test]
fn enter_sends_where_the_row_has_nothing_to_write() {
    let mut s = listed(&["src/main.rs"], "ping @nobody");
    assert_eq!(
        hint(&s),
        "  no file matches @nobody",
        "a query no file holds says so"
    );
    assert!(s.sends(Key::plain(KeyCode::Enter)), "so Enter is a send");
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "ping @nobody".to_owned()
        }],
        "the message goes as typed: an @ that names no file is plain text"
    );
}

#[test]
fn a_path_with_spaces_is_written_in_quotes() {
    let mut s = listed(&["my docs/read me.md"], "@read");
    tab(&mut s);
    assert_eq!(
        text(&s),
        "\"my docs/read me.md\"",
        "the path is quoted whole"
    );
}

#[test]
fn a_cjk_path_is_offered_and_written_whole() {
    let mut s = listed(&["문서/설명.md", "docs/a.md"], "@설");
    assert!(
        hint(&s).starts_with("  문서/설명.md  tab insert  1/1"),
        "the wide path is in the row: {:?}",
        hint(&s)
    );
    tab(&mut s);
    assert_eq!(text(&s), "문서/설명.md");
    assert_eq!(
        s.composer.caret_byte(),
        text(&s).len(),
        "the caret is after the path"
    );
}

#[test]
fn esc_closes_the_row_and_leaves_what_was_typed() {
    let mut s = listed(&["src/main.rs"], "see @mai");
    assert!(hint(&s).contains("src/main.rs"), "the row is open");
    assert_eq!(
        key(&mut s, Key::plain(KeyCode::Esc)),
        [],
        "Esc is not a stop while no turn runs"
    );
    assert_eq!(text(&s), "see @mai", "the text is as typed");
    assert!(
        !hint(&s).contains("src/main.rs"),
        "the row is closed: {:?}",
        hint(&s)
    );
    assert_eq!(tab(&mut s), [], "Tab has nothing to write on a closed row");
    assert_eq!(text(&s), "see @mai", "and writes nothing");
    type_text(&mut s, "n");
    assert!(
        hint(&s).contains("src/main.rs"),
        "one more letter opens the row again: {:?}",
        hint(&s)
    );
}

#[test]
fn esc_while_a_turn_runs_stops_it_and_does_not_close_the_row() {
    let mut s = state(60, 14);
    type_text(&mut s, "go");
    enter(&mut s);
    event(&mut s, UiEvent::TurnStarted);
    type_text(&mut s, "@ma");
    event(&mut s, listing(&["src/main.rs"], Cut::Whole));
    assert!(
        hint(&s).contains("src/main.rs"),
        "the row is open under a running turn"
    );
    assert_eq!(
        key(&mut s, Key::plain(KeyCode::Esc)),
        [Effect::Interrupt],
        "Esc keeps its meaning while a turn runs: it stops the turn"
    );
}

#[test]
fn ctrl_n_and_ctrl_p_move_the_pick_and_stop_at_the_ends() {
    let mut s = listed(&["a.rs", "ab.rs", "abc.rs"], "@a");
    assert!(
        hint(&s).starts_with("  a.rs  tab insert  1/3"),
        "{:?}",
        hint(&s)
    );
    key(&mut s, Key::ctrl('n'));
    assert!(
        hint(&s).starts_with("  ab.rs  tab insert  2/3"),
        "{:?}",
        hint(&s)
    );
    key(&mut s, Key::ctrl('n'));
    key(&mut s, Key::ctrl('n'));
    assert!(
        hint(&s).starts_with("  abc.rs  tab insert  3/3"),
        "the pick stops at the last: {:?}",
        hint(&s)
    );
    key(&mut s, Key::ctrl('p'));
    tab(&mut s);
    assert_eq!(text(&s), "ab.rs", "Tab writes the match the pick is on");
    let mut none = listed(&["a.rs"], "@zz");
    assert_eq!(
        key(&mut none, Key::ctrl('n')),
        [Effect::Bell],
        "a pick with no match to move among rings the bell"
    );
}

#[test]
fn a_walk_that_failed_says_why_and_the_next_mention_tries_again() {
    let mut s = state(60, 14);
    type_text(&mut s, "@a");
    event(
        &mut s,
        UiEvent::FilesFailed {
            reason: "list: permission denied\u{1b}]0;x\u{7}".to_owned(),
        },
    );
    let row = hint(&s);
    assert!(
        row.starts_with("  files: list: permission denied"),
        "{row:?}"
    );
    assert!(
        !row.contains('\u{1b}'),
        "the reason is neutralised: {row:?}"
    );
    assert_eq!(
        enter(&mut s).len(),
        1,
        "Enter still sends: a failed list never blocks a message"
    );
    type_text(&mut s, "@b");
    let effects = event(
        &mut s,
        UiEvent::Note {
            reason: "x".to_owned(),
            next_step: "y".to_owned(),
        },
    );
    assert_eq!(effects, [], "a note asks nothing");
}

#[test]
fn a_list_that_was_cut_or_had_names_left_out_says_so() {
    let mut s = state(100, 14);
    type_text(&mut s, "@m");
    event(
        &mut s,
        UiEvent::FilesListed {
            listing: FileListing {
                files: vec!["main.rs".to_owned(), "bad\"name.rs".to_owned()],
                cut: Cut::Cut,
                left_out: 1,
            },
        },
    );
    assert!(
        hint(&s).starts_with("  main.rs  tab insert  1/1  · list cut · 2 left out"),
        "the row says the list is cut and how many names were left out: {:?}",
        hint(&s)
    );
}

#[test]
fn a_new_mention_refreshes_the_list_and_the_old_one_answers_meanwhile() {
    let mut s = listed(&["old.rs"], "@r");
    event(
        &mut s,
        UiEvent::Note {
            reason: "x".to_owned(),
            next_step: "y".to_owned(),
        },
    );
    key(&mut s, Key::plain(KeyCode::Esc));
    key(&mut s, Key::ctrl('u'));
    let asked = type_text_effects(&mut s, "@r");
    assert_eq!(asked, [Effect::ListFiles], "a new @ walks again");
    assert!(
        hint(&s).starts_with("  old.rs  tab insert"),
        "the list of the first walk answers while the second is out: {:?}",
        hint(&s)
    );
    event(&mut s, listing(&["old.rs", "new.rs"], Cut::Whole));
    // PIN(2026-12-11, round tongs104, S2/S3): this said `new.rs  tab insert  1/2`. The pick now follows the path it was
    // on (`old.rs`) to wherever it stands in the new list; `new.rs` sorts first by bytes, so `old.rs` is second. FAIL-first:
    // mutant `s2_pick_always_first` fails here.
    assert!(
        hint(&s).starts_with("  old.rs  tab insert  2/2"),
        "the refreshed list answers once it arrives, and the pick stays on the path it was on, now second: {:?}",
        hint(&s)
    );
}

fn type_text_effects(s: &mut State, text: &str) -> Vec<Effect> {
    text.chars()
        .flat_map(|c| reduce(s, Msg::Key(Key::char(c))))
        .collect()
}

#[test]
fn an_answer_with_no_walk_out_changes_nothing() {
    let mut s = listed(&["a.rs"], "@a");
    key(&mut s, Key::ctrl('n'));
    let before = hint(&s);
    event(&mut s, listing(&["zzz.rs"], Cut::Whole));
    assert_eq!(
        hint(&s),
        before,
        "a stray answer changes neither the list nor the pick"
    );
}

#[test]
fn the_mention_is_off_where_the_composer_does_not_take_keys() {
    let mut s = state(60, 14);
    type_text(&mut s, "@a");
    event(&mut s, listing(&["a.rs"], Cut::Whole));
    assert!(hint(&s).contains("a.rs"));
    let lent = key(&mut s, Key::ctrl('g'));
    assert!(matches!(lent.as_slice(), [Effect::OpenEditor { .. }]));
    assert!(
        !hint(&s).contains("a.rs"),
        "a composer lent to the editor shows no mention row: {:?}",
        hint(&s)
    );
}

// --- the prompt history --------------------------------------------------------------------------------------------

/// `line` typed and sent, and its turn ended, so the next line is a new message and not a queued one.
fn sent(s: &mut State, line: &str) {
    type_text(s, line);
    enter(s);
    event(s, UiEvent::TurnEnded { stop: Stop::Done });
}

#[test]
fn a_sent_line_is_handed_to_the_host_once_and_a_repeat_or_a_refusal_is_not() {
    let mut s = state(60, 14);
    sent(&mut s, "first");
    sent(&mut s, "first");
    sent(&mut s, "second");
    type_text(&mut s, "/nonsense");
    enter(&mut s);
    assert_eq!(
        s.take_remembered(),
        ["first", "second"],
        "the line the history gained, oldest first: a repeat of the last entry adds nothing and a refused line is not sent"
    );
    assert!(
        s.take_remembered().is_empty(),
        "and the host takes each line once"
    );
    key(&mut s, Key::ctrl('u'));
    sent(&mut s, "/help");
    assert_eq!(
        s.take_remembered(),
        ["/help"],
        "a command that ran is a line the history recalls"
    );
}

#[test]
fn a_shell_line_that_ran_is_a_line_the_history_hands_to_the_host_and_up_recalls_as_typed() {
    let mut s = state(60, 14);
    sent(&mut s, "!ls -l");
    assert_eq!(
        s.take_remembered(),
        ["!ls -l"],
        "the line as typed, its `!` included: it is run again by sending it again"
    );
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(s.composer.text(), "!ls -l", "Up brings the command back");
}

#[test]
fn earlier_chats_prompts_are_older_than_this_chats_and_up_walks_through_both() {
    let mut s = state(60, 14);
    sent(&mut s, "mine");
    event(
        &mut s,
        UiEvent::HistoryRead {
            entries: vec!["old one".to_owned(), "old two".to_owned()],
        },
    );
    type_text(&mut s, "dra");
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(text(&s), "mine", "this chat's own prompt is the newest");
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(text(&s), "old two", "then the project's earlier ones");
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(text(&s), "old one");
    for _ in 0..3 {
        key(&mut s, Key::plain(KeyCode::Down));
    }
    assert_eq!(
        text(&s),
        "dra",
        "walking back past the newest brings the draft back: a recall never loses it"
    );
}

#[test]
fn up_while_the_earlier_prompts_are_being_read_says_so_and_the_key_is_not_applied_when_they_land() {
    let mut s = state(60, 14);
    event(&mut s, UiEvent::HistoryReading);
    assert_eq!(
        key(&mut s, Key::plain(KeyCode::Up)),
        [],
        "Up finds nothing to recall yet: no bell, no text"
    );
    assert_eq!(
        hint(&s),
        "  reading earlier prompts…",
        "the row says the prompts are being read"
    );
    event(
        &mut s,
        UiEvent::HistoryRead {
            entries: vec!["old one".to_owned(), "old two".to_owned()],
        },
    );
    assert_eq!(text(&s), "", "the Up is not applied when the read lands");
    assert!(
        !hint(&s).contains("reading earlier prompts"),
        "the row is gone: {:?}",
        hint(&s)
    );
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(text(&s), "old two", "a new Up recalls the newest");
}

#[test]
fn ctrl_r_while_the_earlier_prompts_are_being_read_says_so_instead_of_ringing_the_bell() {
    let mut s = state(60, 14);
    event(&mut s, UiEvent::HistoryReading);
    assert_eq!(
        key(&mut s, Key::ctrl('r')),
        [],
        "the history is not empty, only not read: no bell"
    );
    assert_eq!(hint(&s), "  reading earlier prompts…");
    event(
        &mut s,
        UiEvent::HistoryRead {
            entries: vec!["old".to_owned()],
        },
    );
    key(&mut s, Key::ctrl('r'));
    assert!(s.composer.is_searching(), "once read, Ctrl-R searches");
}

#[test]
fn a_key_that_finds_nothing_with_no_read_out_or_a_failed_one_shows_no_reading_row() {
    // No read was asked (history off): Up on an empty composer does what it did.
    let mut s = state(60, 14);
    key(&mut s, Key::plain(KeyCode::Up));
    assert!(
        !hint(&s).contains("reading"),
        "nothing is read: {:?}",
        hint(&s)
    );
    assert_eq!(
        key(&mut s, Key::ctrl('r')),
        [Effect::Bell],
        "and Ctrl-R rings"
    );
    // A read that failed is no longer out.
    let mut s = state(60, 14);
    event(&mut s, UiEvent::HistoryReading);
    event(&mut s, UiEvent::HistoryFailed);
    key(&mut s, Key::plain(KeyCode::Up));
    assert!(
        !hint(&s).contains("reading"),
        "a failed read is not being read: {:?}",
        hint(&s)
    );
    assert_eq!(key(&mut s, Key::ctrl('r')), [Effect::Bell]);
}

#[test]
fn history_read_keeps_a_walk_pointing_at_the_same_entry() {
    let mut s = state(60, 14);
    sent(&mut s, "mine");
    sent(&mut s, "newer");
    key(&mut s, Key::plain(KeyCode::Up));
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(text(&s), "mine");
    event(
        &mut s,
        UiEvent::HistoryRead {
            entries: vec!["old".to_owned()],
        },
    );
    assert_eq!(
        text(&s),
        "mine",
        "an entry read while one is recalled leaves the text"
    );
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(text(&s), "old", "and Up goes on from it to the older entry");
    key(&mut s, Key::plain(KeyCode::Down));
    key(&mut s, Key::plain(KeyCode::Down));
    assert_eq!(text(&s), "newer", "Down goes back the way it came");
}

#[test]
fn history_read_is_bounded_dedupes_and_drops_the_oldest() {
    let mut s = state(60, 14);
    sent(&mut s, "x");
    let entries: Vec<String> = (0..HISTORY_LIMIT + 10)
        .map(|n| format!("p{n}"))
        .chain(["x".to_owned(), "x".to_owned()])
        .collect();
    event(&mut s, UiEvent::HistoryRead { entries });
    let mut walked = 0;
    let mut last = String::new();
    while key(&mut s, Key::plain(KeyCode::Up)).is_empty() && text(&s) != last {
        last = text(&s).to_owned();
        walked += 1;
        if walked > HISTORY_LIMIT + 20 {
            break;
        }
    }
    assert_eq!(
        walked, HISTORY_LIMIT,
        "the history holds its limit: the oldest read are gone"
    );
    assert_eq!(
        text(&s),
        "p11",
        "the newest of the entries read that fit are the ones kept ('x' twice read, once kept, joined to this chat's own)"
    );
}

fn search_state() -> State {
    let mut s = state(60, 14);
    for line in [
        "fix the parser",
        "run cargo test",
        "fix the lexer",
        "write docs",
    ] {
        sent(&mut s, line);
    }
    s
}

#[test]
fn ctrl_r_opens_a_search_that_shows_the_newest_match_and_steps_older() {
    let mut s = search_state();
    type_text(&mut s, "draft");
    assert_eq!(key(&mut s, Key::ctrl('r')), [], "Ctrl-R opens the search");
    assert!(s.composer.is_searching());
    assert_eq!(
        text(&s),
        "draft",
        "the text is as it was until a match replaces it"
    );
    assert!(
        hint(&s).starts_with("  search  type to look through earlier prompts"),
        "{:?}",
        hint(&s)
    );
    type_text(&mut s, "FIX");
    assert_eq!(
        text(&s),
        "fix the lexer",
        "the newest entry that holds the query, case ignored"
    );
    assert!(
        hint(&s).starts_with("  search FIX  1/2  ^R older  ⏎ take  esc back"),
        "{:?}",
        hint(&s)
    );
    key(&mut s, Key::ctrl('r'));
    assert_eq!(
        text(&s),
        "fix the parser",
        "Ctrl-R again steps to the next older match"
    );
    assert!(hint(&s).contains("2/2"), "{:?}", hint(&s));
    key(&mut s, Key::ctrl('r'));
    assert_eq!(
        text(&s),
        "fix the parser",
        "there is no older match: it stays"
    );
}

#[test]
fn backspace_and_typing_search_again_from_the_newest() {
    let mut s = search_state();
    key(&mut s, Key::ctrl('r'));
    type_text(&mut s, "fix");
    key(&mut s, Key::ctrl('r'));
    assert_eq!(text(&s), "fix the parser");
    type_text(&mut s, " the l");
    assert_eq!(
        text(&s),
        "fix the lexer",
        "a longer query searches again from the newest entry"
    );
    key(&mut s, Key::plain(KeyCode::Backspace));
    key(&mut s, Key::plain(KeyCode::Backspace));
    assert_eq!(text(&s), "fix the lexer", "and a shorter one does too");
    type_text(&mut s, "zzz");
    assert_eq!(
        text(&s),
        "",
        "no match shows the composer as it was (empty)"
    );
    assert!(hint(&s).contains("no match"), "{:?}", hint(&s));
    for _ in 0.."fix the zzz".len() {
        key(&mut s, Key::plain(KeyCode::Backspace));
    }
    assert!(
        hint(&s).contains("type to look through"),
        "an emptied query asks again: {:?}",
        hint(&s)
    );
}

#[test]
fn esc_restores_the_draft_exactly_with_its_caret() {
    let mut s = search_state();
    type_text(&mut s, "half a thou");
    key(&mut s, Key::plain(KeyCode::Left));
    key(&mut s, Key::plain(KeyCode::Left));
    let caret = s.composer.caret_byte();
    key(&mut s, Key::ctrl('r'));
    type_text(&mut s, "docs");
    assert_eq!(text(&s), "write docs");
    assert_eq!(
        key(&mut s, Key::plain(KeyCode::Esc)),
        [],
        "Esc closes the search"
    );
    assert!(!s.composer.is_searching());
    assert_eq!(text(&s), "half a thou", "the draft is back whole");
    assert_eq!(
        s.composer.caret_byte(),
        caret,
        "and the caret is where it was"
    );
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(
        text(&s),
        "write docs",
        "the history walk starts from the newest, the draft kept as before"
    );
    key(&mut s, Key::plain(KeyCode::Down));
    assert_eq!(text(&s), "half a thou");
}

#[test]
fn esc_during_a_walk_puts_the_walk_back_too() {
    let mut s = search_state();
    type_text(&mut s, "mine");
    key(&mut s, Key::plain(KeyCode::Up));
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(text(&s), "fix the lexer");
    key(&mut s, Key::ctrl('r'));
    type_text(&mut s, "cargo");
    key(&mut s, Key::plain(KeyCode::Esc));
    assert_eq!(
        text(&s),
        "fix the lexer",
        "the entry that was recalled is back"
    );
    key(&mut s, Key::plain(KeyCode::Up));
    assert_eq!(
        text(&s),
        "run cargo test",
        "the walk goes on from where it was"
    );
    key(&mut s, Key::plain(KeyCode::Down));
    key(&mut s, Key::plain(KeyCode::Down));
    key(&mut s, Key::plain(KeyCode::Down));
    assert_eq!(
        text(&s),
        "mine",
        "and its draft is the one typed before the walk"
    );
}

#[test]
fn enter_takes_the_match_into_the_composer_and_sends_nothing() {
    let mut s = search_state();
    type_text(&mut s, "mine");
    key(&mut s, Key::ctrl('r'));
    type_text(&mut s, "cargo");
    assert!(
        !s.sends(Key::plain(KeyCode::Enter)),
        "an Enter in the search does not send"
    );
    assert_eq!(enter(&mut s), [], "Enter takes the match and sends nothing");
    assert!(!s.composer.is_searching());
    assert_eq!(text(&s), "run cargo test");
    assert_eq!(
        s.composer.caret_byte(),
        text(&s).len(),
        "the caret is at its end"
    );
    key(&mut s, Key::plain(KeyCode::Down));
    key(&mut s, Key::plain(KeyCode::Down));
    key(&mut s, Key::plain(KeyCode::Down));
    assert_eq!(
        text(&s),
        "mine",
        "walking down past the newest returns the draft that was typed before the search"
    );
    assert!(s.sends(Key::plain(KeyCode::Enter)));
}

#[test]
fn enter_with_nothing_found_leaves_the_composer_as_it_was() {
    let mut s = search_state();
    type_text(&mut s, "mine");
    key(&mut s, Key::ctrl('r'));
    type_text(&mut s, "nothing like it");
    enter(&mut s);
    assert!(!s.composer.is_searching());
    assert_eq!(text(&s), "mine");
}

#[test]
fn an_open_search_takes_every_key_and_a_paste_is_refused() {
    let mut s = search_state();
    key(&mut s, Key::ctrl('r'));
    assert!(
        !s.quits(Key::ctrl('d')),
        "Ctrl-D does not quit under an open search, though the text is empty"
    );
    assert_eq!(key(&mut s, Key::ctrl('d')), [], "and is not used");
    assert!(s.composer.is_searching());
    assert_eq!(
        key(&mut s, Key::ctrl('g')),
        [],
        "the editor does not open under a search"
    );
    assert_eq!(
        key(&mut s, Key::plain(KeyCode::Up)),
        [],
        "Up is not used by the search"
    );
    assert_eq!(
        reduce(
            &mut s,
            Msg::Paste {
                text: "x".to_owned()
            }
        ),
        [Effect::Bell],
        "a paste is refused with the bell: the query is typed"
    );
    assert_eq!(text(&s), "", "and the text is untouched");
    assert_eq!(
        key(&mut s, Key::ctrl('c')),
        [],
        "Ctrl-C closes the search, as Esc does"
    );
    assert!(!s.composer.is_searching());
}

#[test]
fn esc_under_a_running_turn_closes_the_search_and_does_not_stop_the_turn() {
    let mut s = search_state();
    sent(&mut s, "go");
    event(&mut s, UiEvent::TurnStarted);
    key(&mut s, Key::ctrl('r'));
    assert!(
        !s.interrupts(Key::plain(KeyCode::Esc)),
        "the host is told Esc is not a stop now"
    );
    assert_eq!(
        key(&mut s, Key::plain(KeyCode::Esc)),
        [],
        "Esc closes the search only"
    );
    assert!(
        s.interrupts(Key::plain(KeyCode::Esc)),
        "and is a stop again after"
    );
}

#[test]
fn ctrl_r_on_an_empty_history_rings_the_bell_and_opens_nothing() {
    let mut s = state(60, 14);
    assert_eq!(key(&mut s, Key::ctrl('r')), [Effect::Bell]);
    assert!(!s.composer.is_searching());
}

#[test]
fn a_change_of_the_text_by_anything_but_the_search_ends_the_search_as_esc_does_and_applies_to_the_draft()
 {
    type Change = fn(&mut State);
    let changes: [(&str, Change, &str); 2] = [
        ("insert", |s| s.composer.insert("!"), "dra!"),
        ("clear", |s| s.composer.clear(), ""),
    ];
    for (what, change, expected) in changes {
        let mut s = search_state();
        type_text(&mut s, "dra");
        key(&mut s, Key::ctrl('r'));
        type_text(&mut s, "docs");
        assert_eq!(text(&s), "write docs", "the search shows its match");
        change(&mut s);
        assert!(
            !s.composer.is_searching(),
            "{what}: an edit that is not the search's ends it"
        );
        // PIN(2026-12-11, round tongs104, S11): the old test expected the text the search showed (`write docs!`). The
        // change is now made in the draft the search covered, which is back exactly. FAIL-first: mutant
        // `s11_insert_no_guard` fails here.
        assert_eq!(
            text(&s),
            expected,
            "{what}: the draft the search covered is back exactly, and the change is made in it, not in the match"
        );
    }
}

#[test]
fn the_keys_of_the_mention_and_the_search_are_not_in_the_composers_table_so_held_keys_leave_them_out()
 {
    // A draft made of the keys typed while a session opens keeps only the keys the composer's table uses
    // (`State::edits`): Tab, Ctrl-N, Ctrl-P and Ctrl-R are none of them, as Ctrl-G is none.
    for key in [
        Key::plain(KeyCode::Tab),
        Key::ctrl('n'),
        Key::ctrl('p'),
        Key::ctrl('r'),
        Key::ctrl('g'),
    ] {
        assert_eq!(
            crate::composer::key_use(key),
            None,
            "{key:?} is not in the composer's table"
        );
        assert!(
            !State::edits(key),
            "{key:?} adds nothing to a draft of held keys"
        );
    }
}
