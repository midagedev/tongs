use super::*;
use crate::chat::controller::Entry;
use tongs_tui::title::{POP, PUSH};
use tongs_tui::{Show, ShowKey};

fn frame(rig: &mut Rig) -> Vec<u8> {
    rig.now += FRAME_MS + 1;
    rig.chat.clock(Mono(rig.now));
    rig.chat.frame(Mono(rig.now)).unwrap_or_default()
}

fn has(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle)
}

fn opened() -> Rig {
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::New));
    drop(rig.asked_of_runtime());
    rig
}

#[test]
fn the_chat_saves_the_terminals_title_and_names_itself_by_the_work_folder_before_a_prompt() {
    let mut rig = opened();
    let bytes = frame(&mut rig);
    assert!(has(&bytes, PUSH), "the terminal's own title is saved first");
    assert!(
        has(&bytes, "\x1b]2;tongs · w\x1b\\".as_bytes()),
        "the folder's last component names the chat: {:?}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(
        bytes.windows(PUSH.len()).position(|w| w == PUSH)
            < bytes.windows(4).position(|w| w == b"\x1b]2;"),
        "saved before it is set"
    );
}

#[test]
fn the_first_prompt_names_the_session_and_the_marks_follow_the_run_without_a_write_per_token() {
    let mut rig = opened();
    frame(&mut rig);
    rig.send("fix the lexer\nand then the parser");
    let bytes = frame(&mut rig);
    assert!(
        has(&bytes, "\x1b]2;● tongs · fix the lexer\x1b\\".as_bytes()),
        "working, named by the prompt's first line: {:?}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(!has(&bytes, PUSH), "the terminal's title is saved once");
    for token in ["a", "b", "c"] {
        rig.core(&delta(token));
        let bytes = frame(&mut rig);
        assert!(
            !has(&bytes, b"\x1b]2;"),
            "a token changes no title: {:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
    rig.core(&turn_ended(reported(10, 0), Verdict::NoFloor, answered()));
    rig.end(Stop::EndTurn);
    let bytes = frame(&mut rig);
    assert!(
        has(&bytes, "\x1b]2;tongs · fix the lexer\x1b\\".as_bytes()),
        "idle: no mark: {:?}",
        String::from_utf8_lossy(&bytes)
    );
}

// WHY: red against a title that read `Use the skill rex.` for a message the person typed as `/rex look at src`.
#[test]
fn a_skill_command_names_the_tab_as_typed_and_the_sentence_it_sends_reads_back_as_what_was_typed() {
    let mut rig = opened();
    frame(&mut rig);
    rig.chat.skills(
        vec![tongs_tui::SkillCommand {
            name: "rex".to_owned(),
            description: "look around".to_owned(),
        }],
        tongs_tui::SkillListing::default(),
    );
    rig.typed("/rex look at src");
    rig.key(Key::plain(KeyCode::Enter));
    let prompts = rig.prompts();
    let [(sent, _)] = prompts.as_slice() else {
        panic!("one prompt was sent: {prompts:?}")
    };
    assert_eq!(
        tongs_core::skills::typed_form(sent).as_deref(),
        Some("/rex look at src"),
        "the chat's sentence and the core's reading of it are one shape: {sent:?}"
    );
    let bytes = frame(&mut rig);
    assert!(
        has(&bytes, "\x1b]2;● tongs · /rex look at src\x1b\\".as_bytes()),
        "the tab is named by what was typed: {:?}",
        String::from_utf8_lossy(&bytes)
    );
}

#[test]
fn a_waiting_approval_marks_the_title_with_a_question_mark() {
    let mut rig = opened();
    rig.send("list the files");
    frame(&mut rig);
    let _answer = ask(&mut rig);
    let bytes = frame(&mut rig);
    assert!(
        has(&bytes, "\x1b]2;? tongs · list the files\x1b\\".as_bytes()),
        "{:?}",
        String::from_utf8_lossy(&bytes)
    );
}

#[test]
fn a_prompt_holding_an_escape_sequence_cannot_write_through_the_title() {
    let mut rig = opened();
    let mut all = frame(&mut rig);
    rig.typed("\u{1b}]2;x\u{7} injected");
    rig.key(Key::plain(KeyCode::Enter));
    drop(rig.prompts());
    rig.core(&Event::RunStarted {
        how: RunStart::Prompt,
        engine: engine(),
    });
    all.extend(frame(&mut rig));
    let opens: Vec<usize> = all
        .windows(4)
        .enumerate()
        .filter_map(|(at, w)| (w == b"\x1b]2;").then_some(at))
        .collect();
    assert_eq!(opens.len(), 2, "two titles written, nothing more opens one");
    for at in opens {
        let rest = all.get(at + 4..).unwrap_or_default();
        let end = rest
            .windows(2)
            .position(|w| w == b"\x1b\\")
            .expect("ended by ST");
        let body = rest.get(..end).unwrap_or_default();
        assert!(
            body.iter().all(|b| *b >= 0x20 && *b != 0x7f),
            "no control byte inside a title: {:?}",
            String::from_utf8_lossy(body)
        );
    }
}

#[test]
fn show_title_false_writes_no_title_byte_at_all() {
    let mut rig = Rig::new();
    let hidden = Show::default()
        .set(ShowKey::Title, "false")
        .expect("a row takes false");
    rig.chat.shown(hidden, Vec::new());
    rig.chat.open(opening(Began::New));
    drop(rig.asked_of_runtime());
    let mut all = frame(&mut rig);
    rig.send("fix the lexer");
    all.extend(frame(&mut rig));
    let _answer = ask(&mut rig);
    all.extend(frame(&mut rig));
    rig.end(Stop::EndTurn);
    all.extend(frame(&mut rig));
    assert!(!all.is_empty(), "the chat drew");
    assert!(!has(&all, b"\x1b]2;"), "no title is set");
    assert!(
        !has(&all, PUSH) && !has(&all, POP),
        "none is saved or put back"
    );
}

#[test]
fn turning_the_title_off_in_the_chat_puts_the_terminals_title_back() {
    let mut rig = opened();
    assert!(has(&frame(&mut rig), PUSH));
    rig.chat.shown(
        Show::default().set(ShowKey::Title, "false").expect("false"),
        Vec::new(),
    );
    rig.chat.pacer.mark_dirty();
    let bytes = frame(&mut rig);
    assert!(has(&bytes, POP), "{:?}", String::from_utf8_lossy(&bytes));
    assert!(frame(&mut rig).is_empty() || !has(&frame(&mut rig), b"\x1b]2;"));
}

#[test]
fn a_session_opened_later_is_named_by_its_own_first_prompt_and_not_the_last_one() {
    let mut rig = opened();
    rig.send("fix the lexer");
    rig.end(Stop::EndTurn);
    frame(&mut rig);
    assert_eq!(rig.chat.titled.first.as_deref(), Some("fix the lexer"));
    rig.chat.enter(
        session(2),
        Replay::default(),
        Began::New,
        Mono(rig.now),
        Entry::Later,
    );
    drop(rig.asked_of_runtime());
    let bytes = frame(&mut rig);
    assert!(
        has(&bytes, "\x1b]2;tongs · w\x1b\\".as_bytes()),
        "back to the folder: {:?}",
        String::from_utf8_lossy(&bytes)
    );
}
