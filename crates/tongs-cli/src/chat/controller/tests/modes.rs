use std::sync::Arc;

use tongs_core::ids::SessionId;
use tongs_core::journal::JournalError;
use tongs_core::tools::{AllPermit, ApprovalMode, ModeSeat, Recorded};

use super::super::job::{Job, Move, Out, Reads, Request, Then};
use super::*;

fn shift_tab() -> Key {
    Key {
        code: KeyCode::Tab,
        mods: Mods {
            shift: true,
            ctrl: false,
            alt: false,
        },
    }
}

fn opened(permit: AllPermit, recorded: Recorded) -> (Rig, Arc<ModeSeat>) {
    let seat = Arc::new(ModeSeat::new(permit));
    (opened_on(&seat, recorded), seat)
}

fn opened_on(seat: &Arc<ModeSeat>, recorded: Recorded) -> Rig {
    let mut rig = Rig::new();
    rig.chat.modes(Arc::clone(seat));
    let mut opening = opening(Began::New);
    opening.replay = Replay {
        mode: recorded,
        ..Replay::default()
    };
    rig.chat.open(opening);
    drop(rig.prompts());
    rig
}

fn says_mode(text: &str, word: &str) -> bool {
    let said = match word {
        "all" => "  mode all · ".to_owned(),
        word => format!("  {word} · "),
    };
    text.lines().any(|line| line.contains(&said))
}

#[test]
fn the_mode_is_shown_when_the_chat_opens_and_shift_tab_moves_the_seat_through_the_cycle() {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    let text = rig.draw();
    assert!(
        says_mode(&text, "ask"),
        "the opening says the mode:\n{text}"
    );
    for (word, mode) in [
        ("edits", ApprovalMode::Edits),
        ("plan", ApprovalMode::Plan),
        ("ask", ApprovalMode::Ask),
        ("edits", ApprovalMode::Edits),
    ] {
        rig.key(shift_tab());
        land_records(&mut rig, || Ok(()));
        let text = rig.draw();
        assert_eq!(seat.get(), mode, "the seat is where the key moved it");
        assert!(says_mode(&text, word), "the screen says {word}:\n{text}");
    }
}

#[test]
fn shift_tab_leaves_all_for_ask_and_the_cycle_never_enters_it() {
    let (mut rig, seat) = opened(AllPermit::Granted, Recorded::Never);
    rig.typed("/mode all");
    rig.key(Key::plain(KeyCode::Enter));
    land_records(&mut rig, || Ok(()));
    let text = rig.draw();
    assert_eq!(seat.get(), ApprovalMode::All);
    assert!(says_mode(&text, "all"), "{text}");
    land_records(&mut rig, || Ok(()));
    rig.key(shift_tab());
    land_records(&mut rig, || Ok(()));
    assert_eq!(
        seat.get(),
        ApprovalMode::Ask,
        "the cycle leaves all for ask"
    );
    for _ in 0..6 {
        rig.key(shift_tab());
        land_records(&mut rig, || Ok(()));
        assert_ne!(seat.get(), ApprovalMode::All, "no press enters all");
    }
}

#[test]
fn mode_all_without_the_permit_is_a_named_row_and_the_seat_is_unchanged() {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    rig.typed("/mode all");
    rig.key(Key::plain(KeyCode::Enter));
    let text = rig.draw();
    assert_eq!(seat.get(), ApprovalMode::Ask);
    // RE-PIN(2026-12-16): the row was `refused: mode_all_withheld: mode all is not allowed in this chat — start the
    // chat with --allow-all to be able to choose it`, led by an id. It keeps `refused:` (the choice was refused) and is
    // a plain sentence. FAIL-first: red against that row (it holds `refused: mode_all_withheld`).
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains(
            "refused: mode all is not allowed in this chat — start the chat with --allow-all to choose it"
        ) && !flat.contains("mode_all_withheld"),
        "the refusal says what was refused and the way out, and leads with no id:\n{text}"
    );
    assert!(
        says_mode(&text, "ask"),
        "the status line is as it was:\n{text}"
    );
}

#[test]
fn mode_names_the_seat_took_are_all_four_and_each_shows() {
    let (mut rig, seat) = opened(AllPermit::Granted, Recorded::Never);
    for (word, mode) in [
        ("plan", ApprovalMode::Plan),
        ("edits", ApprovalMode::Edits),
        ("all", ApprovalMode::All),
        ("ask", ApprovalMode::Ask),
    ] {
        rig.typed(&format!("/mode {word}"));
        rig.key(Key::plain(KeyCode::Enter));
        land_records(&mut rig, || Ok(()));
        let text = rig.draw();
        assert_eq!(seat.get(), mode);
        assert!(says_mode(&text, word), "{word}:\n{text}");
    }
}

#[test]
fn a_chat_with_no_seat_shows_no_mode_and_shift_tab_rings_the_bell() {
    let mut rig = Rig::new();
    rig.chat.open(opening(Began::New));
    drop(rig.prompts());
    let text = rig.draw();
    assert!(
        !text.lines().any(|line| line.contains("mode ")),
        "no mode on screen:\n{text}"
    );
    rig.key(shift_tab());
    let actions = rig.chat.actions();
    assert!(
        rang(&actions),
        "the bell rang and nothing else: {actions:?}"
    );
    rig.typed("/mode plan");
    rig.key(Key::plain(KeyCode::Enter));
    let text = rig.draw();
    assert!(
        text.contains("no permission modes"),
        "the command says why it did nothing:\n{text}"
    );
}

#[test]
fn a_session_left_in_plan_comes_back_in_plan_with_a_row_whether_or_not_all_is_permitted() {
    for permit in [AllPermit::Withheld, AllPermit::Granted] {
        let (mut rig, seat) = opened(permit, Recorded::Was(ApprovalMode::Plan));
        let text = rig.draw();
        assert_eq!(seat.get(), ApprovalMode::Plan, "{permit:?}");
        assert!(says_mode(&text, "plan"), "{permit:?}:\n{text}");
        assert!(!text.contains("mode_downgraded"), "{permit:?}:\n{text}");
        // RE-PIN(2026-12-16): the row was `refused: mode_restored: …`; it says what the chat did, not what it
        // refused, so it is drawn as information without the id. The sentence is the same.
        assert!(
            text.contains("this session was left in mode plan and is in it again")
                && !text.contains("refused:")
                && !text.contains("mode_restored"),
            "{permit:?}: the restore is said, so the person is not surprised by the gate:\n{text}"
        );
    }
}

#[test]
fn a_session_left_in_ask_or_with_no_record_is_restored_with_no_row() {
    for recorded in [Recorded::Never, Recorded::Was(ApprovalMode::Ask)] {
        let (mut rig, seat) = opened(AllPermit::Withheld, recorded);
        let text = rig.draw();
        assert_eq!(seat.get(), ApprovalMode::Ask, "{recorded:?}");
        assert!(
            !text.contains("is in it again") && !text.contains("mode_downgraded"),
            "{recorded:?}: nothing to say of the mode every session starts in:\n{text}"
        );
    }
}

#[test]
fn a_session_left_in_all_is_in_ask_with_a_row_where_all_is_withheld_and_in_all_where_it_is_permitted()
 {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Was(ApprovalMode::All));
    let text = rig.draw();
    assert_eq!(seat.get(), ApprovalMode::Ask);
    assert!(
        text.contains("mode_downgraded") && says_mode(&text, "ask"),
        "the downgrade is a row and the screen says ask:\n{text}"
    );
    let (mut rig, seat) = opened(AllPermit::Granted, Recorded::Was(ApprovalMode::All));
    let text = rig.draw();
    assert_eq!(seat.get(), ApprovalMode::All);
    assert!(
        says_mode(&text, "all")
            && !text.contains("mode_downgraded")
            && text.contains("this session was left in mode all and is in it again")
            && !text.contains("refused:"),
        "a chat that permits all keeps it, and says it did:\n{text}"
    );
}

#[test]
fn a_session_that_recorded_no_mode_goes_on_in_the_mode_the_chat_is_in() {
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    assert!(seat.set(ApprovalMode::Edits).is_ok());
    let mut rig = opened_on(&seat, Recorded::Never);
    let text = rig.draw();
    assert_eq!(seat.get(), ApprovalMode::Edits);
    assert!(says_mode(&text, "edits"), "{text}");
}

fn land_records(rig: &mut Rig, result: impl Fn() -> Result<(), SessionError>) -> Vec<ApprovalMode> {
    let mut written = Vec::new();
    loop {
        let actions = rig.chat.actions();
        let asked: Vec<ApprovalMode> = actions
            .iter()
            .filter_map(|action| match action {
                Action::RecordMode { mode, .. } => Some(*mode),
                Action::Prompt { .. }
                | Action::Resume { .. }
                | Action::Shell { .. }
                | Action::Connect { .. }
                | Action::Compact { .. }
                | Action::Branch { .. }
                | Action::Switch { .. }
                | Action::Refresh { .. }
                | Action::List { .. }
                | Action::Open { .. }
                | Action::New
                | Action::Files
                | Action::Memory
                | Action::Server { .. }
                | Action::EditTodo { .. }
                | Action::ReadBranch
                | Action::ReadHistory
                | Action::Remember { .. }
                | Action::Bytes(_)
                | Action::Tell(_)
                | Action::Jobs(_)
                | Action::Edit { .. } => None,
            })
            .collect();
        let refreshes = actions
            .iter()
            .filter(|action| matches!(action, Action::Refresh { .. }))
            .count();
        for _ in 0..refreshes {
            rig.chat.refreshed(Ok(Refreshed::default()));
        }
        if asked.is_empty() && refreshes == 0 {
            return written;
        }
        for mode in asked {
            written.push(mode);
            rig.chat.move_done(result());
        }
    }
}

fn journal_refuses() -> Result<(), SessionError> {
    Err(SessionError::Journal(JournalError::Unsettled {
        session: SessionId::from_bytes([3; 16]),
    }))
}

#[test]
fn a_switch_is_asked_of_the_journal_at_once_and_what_is_typed_meanwhile_waits_for_it() {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    rig.key(shift_tab());
    let actions = rig.chat.actions();
    assert!(
        matches!(
            actions.as_slice(),
            [Action::RecordMode {
                mode: ApprovalMode::Edits,
                ..
            }]
        ),
        "the switch to edits is a record asked for the moment the key is pressed: {actions:?}"
    );
    assert_eq!(seat.get(), ApprovalMode::Edits);
    rig.typed("hello");
    let text = rig.draw();
    assert!(
        !text.contains("hello"),
        "what is typed while the record is out waits for it, and is not sent into a session that is held:\n{text}"
    );
    rig.chat.move_done(Ok(()));
    let text = rig.draw();
    assert!(
        text.contains("hello") && !text.contains("mode_not_recorded"),
        "when the record lands what waited is the composer's:\n{text}"
    );
}

fn runs(actions: &[Action], line: &str) -> bool {
    actions
        .iter()
        .any(|action| matches!(action, Action::Shell { command, .. } if command == line))
}

#[test]
fn a_command_typed_behind_a_record_that_is_out_is_a_draft_and_runs_from_an_enter_pressed_on_the_screen_that_shows_it()
 {
    let (mut rig, _seat) = opened(AllPermit::Withheld, Recorded::Never);
    rig.key(shift_tab());
    drop(rig.chat.actions());
    command(&mut rig, "!echo person > person.txt");
    assert!(
        !rig.draw().contains("echo person"),
        "the line waits for the record, undrawn"
    );
    rig.chat.move_done(Ok(()));
    let actions = rig.chat.actions();
    assert!(
        !runs(&actions, "echo person > person.txt"),
        "the Enter that waited behind the record runs nothing: {actions:?}"
    );
    let text = rig.draw();
    assert!(
        text.contains("!echo person > person.txt"),
        "the line is the composer's when the record lands:\n{text}"
    );
    rig.key(Key::plain(KeyCode::Enter));
    let actions = rig.chat.actions();
    assert!(
        runs(&actions, "echo person > person.txt"),
        "an Enter pressed on the screen that shows the line runs it: {actions:?}"
    );
}

#[test]
fn a_switch_made_while_a_run_holds_the_session_is_recorded_when_the_run_ends_and_not_before() {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    drop(rig.send("go"));
    rig.key(shift_tab());
    assert_eq!(
        seat.get(),
        ApprovalMode::Edits,
        "the switch applies at once"
    );
    let actions = rig.chat.actions();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::RecordMode { .. })),
        "a run holds the session, so nothing is written under it: {actions:?}"
    );
    rig.end(Stop::EndTurn);
    assert_eq!(
        land_records(&mut rig, || Ok(())),
        [ApprovalMode::Edits],
        "the run's end settles the debt: this is the one case a chat's end used to write the mode for"
    );
}

#[test]
fn a_switch_pressed_while_a_record_is_out_waits_and_is_recorded_after_it() {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    rig.key(shift_tab());
    rig.key(shift_tab());
    assert_eq!(
        seat.get(),
        ApprovalMode::Edits,
        "the second press waits for the first record, which holds the input"
    );
    assert_eq!(
        land_records(&mut rig, || Ok(())),
        [ApprovalMode::Edits, ApprovalMode::Plan],
        "each switch is recorded, in order, the second after the first has landed"
    );
    assert_eq!(seat.get(), ApprovalMode::Plan);
}

#[test]
fn a_record_the_journal_refuses_is_a_named_row_and_the_switch_holds() {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    rig.key(shift_tab());
    assert_eq!(
        land_records(&mut rig, journal_refuses),
        [ApprovalMode::Edits]
    );
    let text = rig.draw();
    assert_eq!(
        seat.get(),
        ApprovalMode::Edits,
        "the switch holds for this chat"
    );
    assert!(says_mode(&text, "edits"), "{text}");
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        one_line.contains("the switch to mode edits could not be written")
            && one_line.contains("(mode_not_recorded)")
            && one_line.contains("a reopen of this session may start in the mode it had before"),
        "the row names the failure and what it means for a reopen:\n{text}"
    );
    rig.key(shift_tab());
    assert_eq!(
        land_records(&mut rig, || Ok(())),
        [ApprovalMode::Plan],
        "the next switch is tried again: a refusal is not remembered as a debt"
    );
}

#[test]
fn a_chat_quit_while_the_record_is_out_ends_when_it_lands() {
    let (mut rig, _seat) = opened(AllPermit::Withheld, Recorded::Never);
    rig.key(shift_tab());
    drop(rig.chat.actions());
    let now = rig.at();
    rig.chat.wake(Wake::Signal(Exit::Terminated), now);
    assert_eq!(rig.chat.ending(), None, "the record is given its grace");
    rig.chat.move_done(Ok(()));
    assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
}

#[test]
fn a_session_opened_inside_the_chat_goes_on_in_the_mode_the_chat_is_in_and_says_nothing() {
    let (mut rig, seat) = opened(AllPermit::Granted, Recorded::Never);
    rig.key(shift_tab());
    land_records(&mut rig, || Ok(()));
    assert_eq!(seat.get(), ApprovalMode::Edits);
    rig.list();
    rig.pick(&[2], 0);
    rig.chat.opened(Ok((
        SessionId::from_bytes([2; 16]),
        Replay {
            mode: Recorded::Was(ApprovalMode::Plan),
            ..Replay::default()
        },
        Held::Empty,
    )));
    drop(rig.chat.actions());
    let text = rig.draw();
    assert_eq!(
        seat.get(),
        ApprovalMode::Edits,
        "the session left in plan does not take the person's choice back"
    );
    assert!(says_mode(&text, "edits"), "{text}");
    assert!(
        !text.contains("is in it again") && !text.contains("mode_downgraded"),
        "an opening inside the chat restores nothing, so it says nothing:\n{text}"
    );
}

fn record_in(actions: &[Action]) -> Option<(ApprovalMode, CancellationToken)> {
    actions.iter().find_map(|action| match action {
        Action::RecordMode { mode, leave } => Some((*mode, leave.clone())),
        Action::Prompt { .. }
        | Action::Resume { .. }
        | Action::Shell { .. }
        | Action::Connect { .. }
        | Action::Compact { .. }
        | Action::Branch { .. }
        | Action::Switch { .. }
        | Action::Refresh { .. }
        | Action::List { .. }
        | Action::Open { .. }
        | Action::New
        | Action::Files
        | Action::Memory
        | Action::Server { .. }
        | Action::EditTodo { .. }
        | Action::ReadBranch
        | Action::ReadHistory
        | Action::Remember { .. }
        | Action::Bytes(_)
        | Action::Tell(_)
        | Action::Jobs(_)
        | Action::Edit { .. } => None,
    })
}

fn run_with_a_switch_owed() -> (Rig, Arc<ModeSeat>, CancellationToken) {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    let token = rig.send("go");
    rig.key(shift_tab());
    assert_eq!(
        seat.get(),
        ApprovalMode::Edits,
        "the switch applies at once"
    );
    assert!(
        record_in(&rig.chat.actions()).is_none(),
        "a run holds the session: the record is owed"
    );
    (rig, seat, token)
}

#[test]
fn a_switch_made_during_a_run_is_written_before_the_chat_ends_when_the_chat_is_quit_behind_the_run()
{
    let (mut rig, seat, token) = run_with_a_switch_owed();
    rig.signal(Exit::Terminated);
    assert!(token.is_cancelled(), "the quit fires the run's token");
    assert_eq!(rig.chat.ending(), None, "the chat waits for the run");
    rig.end(Stop::Cancelled);
    assert_eq!(
        rig.chat.ending(),
        None,
        "the run has returned, and the chat waits for the record of the switch"
    );
    let (mode, leave) = record_in(&rig.chat.actions()).expect("the run's end asks for the record");
    assert_eq!(mode, ApprovalMode::Edits, "the record is the mode in force");
    assert!(
        leave.is_cancelled(),
        "behind a quit it has the grace a move has"
    );
    rig.chat.move_done(Ok(()));
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Terminated),
        "then the chat ends with the exit it was asked to"
    );
    assert_eq!(seat.get(), ApprovalMode::Edits);
    let text = rig.draw();
    assert!(
        !text.contains("mode_not_recorded"),
        "it was written: nothing to say:\n{text}"
    );
}

#[test]
fn a_quit_and_a_switch_in_either_order_leave_the_mode_in_force_written_or_said() {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    drop(rig.send("go"));
    rig.signal(Exit::Terminated);
    rig.key(shift_tab());
    assert_eq!(
        seat.get(),
        ApprovalMode::Edits,
        "a switch after the quit, while the run is cancelling, applies"
    );
    rig.end(Stop::Cancelled);
    let (mode, _) =
        record_in(&rig.chat.actions()).expect("the switch is written before the chat ends");
    assert_eq!(mode, ApprovalMode::Edits);
    assert_eq!(rig.chat.ending(), None, "behind the record");
    rig.chat.move_done(Ok(()));
    assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
}

#[test]
fn a_record_a_chat_that_is_ending_asked_for_and_the_journal_refused_is_said_by_name_and_the_chat_ends()
 {
    let (mut rig, _seat, _token) = run_with_a_switch_owed();
    rig.signal(Exit::Terminated);
    rig.end(Stop::Cancelled);
    drop(rig.chat.actions());
    rig.chat.move_done(journal_refuses());
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Terminated),
        "it ends all the same"
    );
    let text = rig.draw();
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        one_line.contains("the switch to mode edits could not be written")
            && one_line.contains("(mode_not_recorded)"),
        "the row is the one a refused record gets while the chat goes on:\n{text}"
    );
    assert!(
        one_line.contains("the chat ended")
            && one_line.contains("a reopen of this session may start in the mode it had before"),
        "and says the chat is over, so there is no `holds for this chat`:\n{text}"
    );
}

#[test]
fn a_record_the_chat_was_quit_behind_and_dropped_at_the_end_of_its_grace_is_said_by_name() {
    let (mut rig, _seat) = opened(AllPermit::Withheld, Recorded::Never);
    rig.key(shift_tab());
    drop(rig.chat.actions());
    rig.signal(Exit::HungUp);
    rig.chat.move_dropped();
    assert_eq!(rig.chat.ending(), Some(Exit::HungUp));
    let text = rig.draw();
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        one_line.contains("the switch to mode edits could not be written")
            && one_line.contains("(mode_not_recorded)")
            && one_line.contains("did not end within its grace"),
        "a dropped record may not be in the journal, and the row says it by the mode's name:\n{text}"
    );
}

fn read_out() -> (Rig, Arc<ModeSeat>) {
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    let mut rig = Rig::new();
    rig.chat.modes(Arc::clone(&seat));
    rig.chat.open(opening(Began::New));
    let actions = rig.chat.actions();
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::Refresh { .. })),
        "the first read is out: {actions:?}"
    );
    (rig, seat)
}

#[test]
fn a_switch_then_a_quit_while_a_tree_read_is_out_is_said_by_name_because_a_read_cannot_be_waited_behind()
 {
    let (mut rig, seat) = read_out();
    rig.key(shift_tab());
    assert_eq!(seat.get(), ApprovalMode::Edits);
    assert!(
        record_in(&rig.chat.actions()).is_none(),
        "a read holds the session's door: the record is owed"
    );
    rig.signal(Exit::Terminated);
    assert_eq!(
        rig.chat.ending(),
        Some(Exit::Terminated),
        "the chat does not wait for a read: it has no grace"
    );
    assert!(
        record_in(&rig.chat.actions()).is_none(),
        "and starts nothing beside it"
    );
    let text = rig.draw();
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        one_line.contains("the switch to mode edits could not be written")
            && one_line.contains("(mode_not_recorded)")
            && one_line.contains("a tree read was still out"),
        "the person is told the switch is not in the journal, and why:\n{text}"
    );
}

#[test]
fn a_quit_then_a_switch_while_a_tree_read_is_out_ends_at_once_and_the_late_key_changes_nothing() {
    let (mut rig, seat) = read_out();
    rig.signal(Exit::Terminated);
    assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
    rig.key(shift_tab());
    assert_eq!(
        seat.get(),
        ApprovalMode::Ask,
        "a key after the end changes nothing, so no switch is owed"
    );
    assert!(record_in(&rig.chat.actions()).is_none());
    let text = rig.draw();
    assert!(
        !text.contains("mode_not_recorded"),
        "nothing was switched, so nothing is said:\n{text}"
    );
}

#[test]
fn a_switch_owed_to_a_run_that_was_never_taken_is_written_when_the_chat_is_quit() {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    rig.typed("go");
    rig.key(Key::plain(KeyCode::Enter));
    rig.key(shift_tab());
    assert_eq!(seat.get(), ApprovalMode::Edits);
    rig.signal(Exit::Terminated);
    let actions = rig.chat.actions();
    assert!(
        !actions.iter().any(Action::runs),
        "the run that was never taken is withdrawn: {actions:?}"
    );
    assert_eq!(
        record_in(&actions).map(|(mode, _)| mode),
        Some(ApprovalMode::Edits),
        "and the switch is written before the chat ends: {actions:?}"
    );
    assert_eq!(rig.chat.ending(), None, "behind the record");
    rig.chat.move_done(Ok(()));
    assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
}

#[test]
fn a_switch_owed_while_a_move_is_out_is_written_after_the_move_the_chat_was_quit_behind() {
    let (mut rig, seat) = opened(AllPermit::Withheld, Recorded::Never);
    let leave = CancellationToken::new();
    match &mut rig.chat.out {
        Out::Live(lanes) => {
            lanes.job = Job::Move(Move {
                then: Then::Send("hello".to_owned()),
                owed: None,
                moved: None,
                leave: leave.clone(),
            });
        }
        Out::Open(_) | Out::Ended(_) => panic!("the chat is live"),
    }
    rig.key(shift_tab());
    assert_eq!(seat.get(), ApprovalMode::Edits);
    assert!(
        record_in(&rig.chat.actions()).is_none(),
        "a move holds the session: the record is owed"
    );
    rig.signal(Exit::Terminated);
    assert!(leave.is_cancelled(), "the move gets its grace");
    rig.chat.move_done(Ok(()));
    assert_eq!(
        rig.chat.ending(),
        None,
        "the move returned, and the chat waits for the record the switch owed"
    );
    let (mode, record_leave) = record_in(&rig.chat.actions()).expect("the record is asked for");
    assert_eq!(mode, ApprovalMode::Edits);
    assert!(record_leave.is_cancelled(), "with the grace of a move");
    rig.chat.move_done(Ok(()));
    assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
}

#[test]
fn a_tree_read_that_was_only_owed_to_the_run_does_not_stop_the_record_a_quitting_chat_owes() {
    let (mut rig, _seat, _token) = run_with_a_switch_owed();
    match &mut rig.chat.out {
        Out::Live(lanes) => lanes.reads = Reads::Owed(Request::plain(false, false)),
        Out::Open(_) | Out::Ended(_) => panic!("the chat is live"),
    }
    rig.signal(Exit::Terminated);
    rig.end(Stop::Cancelled);
    let actions = rig.chat.actions();
    assert_eq!(
        record_in(&actions).map(|(mode, _)| mode),
        Some(ApprovalMode::Edits),
        "the record is asked for, and the owed read is not: {actions:?}"
    );
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::Refresh { .. })),
        "a chat that is leaving reads nothing more: {actions:?}"
    );
    rig.chat.move_done(Ok(()));
    assert_eq!(rig.chat.ending(), Some(Exit::Terminated));
    let text = rig.draw();
    assert!(
        !text.contains("mode_not_recorded"),
        "it was written, so nothing is said:\n{text}"
    );
}

mod yours {
    use tongs_core::entry::{CommandEnd, CommandEntry};
    use tongs_core::run::CommandOutcome;

    use super::*;
    use crate::chat::context::Context;
    use crate::chat::engines::{Connected, Moved};

    fn engaged(mode: ApprovalMode) -> (Rig, Arc<ModeSeat>) {
        let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
        assert!(seat.set(mode).is_ok(), "{mode:?} is a mode the seat takes");
        let mut rig = opened_on(&seat, Recorded::Never);
        rig.chat.engines(
            ["fast", "zai"].map(Engine::named).to_vec(),
            Some("fast".to_owned()),
        );
        (rig, seat)
    }

    fn entry(ended: CommandEnd) -> CommandOutcome {
        CommandOutcome {
            entry: CommandEntry {
                command: "ls".to_owned(),
                ended,
                output: "a.txt\n".to_owned(),
            },
            stopped_background: false,
        }
    }

    fn moved() -> Connected {
        Connected::Moved(Box::new(Moved {
            effort: crate::effort::Settled::default(),
            cache_release: crate::config::CacheRelease::Off,
            name: "zai".to_owned(),
            engine: EngineId {
                backend: "llama-server".into(),
                served_model: ModelName::new("glm-4.6"),
                fingerprint: "unknown".into(),
            },
            served_by: "api.z.ai".to_owned(),
            address: "api.z.ai".to_owned(),
            window: None,
            context: Context::Unknown,
            reasoning: tongs_core::wire::ReasoningRule::Send,
            info: Vec::new(),
            reach: None,
        }))
    }

    fn started_shell(rig: &mut Rig) -> CancellationToken {
        rig.typed("!ls");
        rig.key(Key::plain(KeyCode::Enter));
        drop(rig.prompts());
        assert_eq!(rig.shells.len(), 1, "the line is asked of the runtime");
        rig.shells.remove(0).1
    }

    fn started_connect(rig: &mut Rig) -> CancellationToken {
        rig.typed("/model zai");
        rig.key(Key::plain(KeyCode::Enter));
        drop(rig.prompts());
        assert_eq!(rig.connects.len(), 1, "the move is asked of the runtime");
        rig.connects.remove(0).1
    }

    fn shell_returned(rig: &mut Rig, stopped: bool) {
        let ended = if stopped {
            CommandEnd::Cancelled
        } else {
            CommandEnd::Exited { code: 0 }
        };
        rig.chat.shell_done(Finish::Returned(Ok(entry(ended))));
    }

    fn connect_returned(rig: &mut Rig, stopped: bool) {
        let connected = if stopped { Connected::Stopped } else { moved() };
        rig.chat.connected(Finish::Returned(connected));
    }

    type Starts = fn(&mut Rig) -> CancellationToken;
    type Returns = fn(&mut Rig, bool);

    const KINDS: [(&str, Starts, Returns); 2] = [
        ("a shell line", started_shell, shell_returned),
        (
            "a move to another engine",
            started_connect,
            connect_returned,
        ),
    ];

    #[test]
    fn a_shell_line_and_a_move_start_in_every_mode_and_no_mode_refuses_or_changes_either() {
        for mode in [
            ApprovalMode::Ask,
            ApprovalMode::Edits,
            ApprovalMode::Plan,
            ApprovalMode::All,
        ] {
            let (mut rig, seat) = engaged(mode);
            started_shell(&mut rig);
            shell_returned(&mut rig, false);
            let text = rig.draw();
            assert!(
                text.contains("exit 0") && text.contains("a.txt"),
                "{mode:?}: the command ran and its output is on screen:\n{text}"
            );
            assert_eq!(
                seat.get(),
                mode,
                "{mode:?}: a command leaves the mode as it was"
            );
            started_connect(&mut rig);
            connect_returned(&mut rig, false);
            let text = rig.draw();
            assert!(
                text.contains("now on zai"),
                "{mode:?}: the move happened:\n{text}"
            );
            assert_eq!(
                seat.get(),
                mode,
                "{mode:?}: a move leaves the mode as it was"
            );
            for refused in ["plan_mode", "protected", "denied_by_rule", "refused"] {
                assert!(
                    !text.contains(refused),
                    "{mode:?}: nothing of the mode answers them ({refused}):\n{text}"
                );
            }
            let actions = rig.chat.actions();
            assert!(
                record_in(&actions).is_none(),
                "{mode:?}: neither writes a mode record, as the mode did not change: {actions:?}"
            );
        }
    }

    #[test]
    fn a_mode_switched_while_a_shell_line_or_a_move_is_out_is_written_when_it_ends_and_never_beside_it()
     {
        for (what, start, end) in KINDS {
            let (mut rig, seat) = engaged(ApprovalMode::Ask);
            start(&mut rig);
            rig.key(shift_tab());
            assert_eq!(
                seat.get(),
                ApprovalMode::Edits,
                "{what}: the switch applies at once"
            );
            let actions = rig.chat.actions();
            assert!(
                record_in(&actions).is_none(),
                "{what} holds the session, so nothing is written under it: {actions:?}"
            );
            end(&mut rig, false);
            assert_eq!(
                land_records(&mut rig, || Ok(())),
                [ApprovalMode::Edits],
                "{what}: its end settles the debt, once"
            );
        }
    }

    #[test]
    fn a_switch_owed_while_a_shell_line_or_a_move_is_out_is_written_before_the_chat_ends_when_it_is_quit_behind()
     {
        for (what, start, end) in KINDS {
            let (mut rig, seat) = engaged(ApprovalMode::Ask);
            let token = start(&mut rig);
            rig.key(shift_tab());
            assert!(
                record_in(&rig.chat.actions()).is_none(),
                "{what}: the record is owed"
            );
            rig.signal(Exit::Terminated);
            assert!(token.is_cancelled(), "{what}: the quit fires its token");
            assert_eq!(rig.chat.ending(), None, "{what}: the chat waits for it");
            end(&mut rig, true);
            assert_eq!(
                rig.chat.ending(),
                None,
                "{what} has returned, and the chat waits for the record of the switch"
            );
            let (mode, leave) = record_in(&rig.chat.actions())
                .unwrap_or_else(|| panic!("{what}: its end asks for the record"));
            assert_eq!(mode, ApprovalMode::Edits, "{what}: the mode in force");
            assert!(
                leave.is_cancelled(),
                "{what}: behind a quit the record has the grace a move has"
            );
            rig.chat.move_done(Ok(()));
            assert_eq!(
                rig.chat.ending(),
                Some(Exit::Terminated),
                "{what}: then the chat ends with the exit it was asked to"
            );
            assert_eq!(seat.get(), ApprovalMode::Edits);
            let text = rig.draw();
            assert!(
                !text.contains("mode_not_recorded"),
                "{what}: it was written, so nothing is said:\n{text}"
            );
        }
    }

    #[test]
    fn a_record_a_chat_quit_behind_a_shell_line_or_a_move_asked_for_and_the_journal_refused_is_said_by_name()
     {
        for (what, start, end) in KINDS {
            let (mut rig, _seat) = engaged(ApprovalMode::Ask);
            start(&mut rig);
            rig.key(shift_tab());
            rig.signal(Exit::Terminated);
            end(&mut rig, true);
            drop(rig.chat.actions());
            rig.chat.move_done(journal_refuses());
            assert_eq!(
                rig.chat.ending(),
                Some(Exit::Terminated),
                "{what}: it ends all the same"
            );
            let text = rig.draw();
            assert!(
                text.contains("mode_not_recorded"),
                "{what}: the switch that is not in the journal is said by name:\n{text}"
            );
        }
    }

    #[test]
    fn a_quit_before_the_runtime_took_a_shell_line_or_a_move_withdraws_it_and_writes_the_switch_owed()
     {
        for (what, line) in [("a shell line", "!ls"), ("a move", "/model zai")] {
            let (mut rig, seat) = engaged(ApprovalMode::Ask);
            rig.typed(line);
            rig.key(Key::plain(KeyCode::Enter));
            rig.key(shift_tab());
            assert_eq!(seat.get(), ApprovalMode::Edits, "{what}");
            rig.signal(Exit::Terminated);
            let actions = rig.chat.actions();
            assert!(
                !actions
                    .iter()
                    .any(|action| matches!(action, Action::Shell { .. } | Action::Connect { .. })),
                "{what}: withdrawn, never started: {actions:?}"
            );
            assert_eq!(
                record_in(&actions).map(|(mode, _)| mode),
                Some(ApprovalMode::Edits),
                "{what}: the switch is written before the chat ends: {actions:?}"
            );
            assert_eq!(rig.chat.ending(), None, "{what}: behind the record");
            rig.chat.move_done(Ok(()));
            assert_eq!(rig.chat.ending(), Some(Exit::Terminated), "{what}");
        }
    }

    #[test]
    fn a_queued_shell_line_runs_in_whatever_mode_the_chat_is_in_when_its_turn_comes() {
        let (mut rig, seat) = engaged(ApprovalMode::Ask);
        drop(rig.send("go"));
        rig.typed("!ls");
        rig.key(Key::plain(KeyCode::Enter));
        rig.key(shift_tab());
        rig.key(shift_tab());
        assert_eq!(
            seat.get(),
            ApprovalMode::Plan,
            "the mode changed while the line waited"
        );
        rig.end(Stop::EndTurn);
        drop(rig.prompts());
        assert_eq!(
            rig.shells.len(),
            1,
            "the line goes when the turn has ended, plan mode or not"
        );
        assert_eq!(rig.shells[0].0, "ls");
    }

    #[test]
    fn start_mode_sets_the_initial_mode_on_frame_one_and_overrides_reopened_mode() {
        let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
        let mut rig = Rig::new();
        rig.chat.modes(Arc::clone(&seat));
        let mut open = opening(Began::New);
        open.start_mode = Some(ApprovalMode::All);
        rig.chat.open(open);
        let actions = rig.chat.actions();
        assert_eq!(seat.get(), ApprovalMode::All, "seat starts in mode all");
        assert_eq!(
            record_in(&actions).map(|(mode, _)| mode),
            Some(ApprovalMode::All),
            "non-default start mode queues a journal record immediately: {actions:?}"
        );
        let text = rig.draw();
        assert!(
            says_mode(&text, "all"),
            "first frame shows mode all under the input line:\n{text}"
        );

        let seat_reopen = Arc::new(ModeSeat::new(AllPermit::Withheld));
        let mut rig_reopen = Rig::new();
        rig_reopen.chat.modes(Arc::clone(&seat_reopen));
        let mut reopen = opening(Began::Reopened(tongs_tui::Held::Empty));
        reopen.replay = Replay {
            mode: Recorded::Was(ApprovalMode::All),
            ..Replay::default()
        };
        reopen.start_mode = Some(ApprovalMode::Plan);
        rig_reopen.chat.open(reopen);
        let reopen_actions = rig_reopen.chat.actions();
        assert_eq!(
            seat_reopen.get(),
            ApprovalMode::Plan,
            "--mode overrides a reopened session's recorded mode"
        );
        assert_eq!(
            record_in(&reopen_actions).map(|(mode, _)| mode),
            Some(ApprovalMode::Plan),
            "overriding a reopened session's mode records the new mode"
        );
        let text_reopen = rig_reopen.draw();
        assert!(
            says_mode(&text_reopen, "plan") && !text_reopen.contains("mode_downgraded"),
            "override shows plan without a spurious mode_downgraded row:\n{text_reopen}"
        );
    }
}

#[test]
fn the_mode_menu_offers_all_only_to_a_chat_that_was_started_with_allow_all() {
    for (permit, offered) in [(AllPermit::Withheld, false), (AllPermit::Granted, true)] {
        let (mut rig, _seat) = opened(permit, Recorded::Never);
        rig.typed("/mode");
        rig.key(Key::plain(KeyCode::Enter));
        let text = rig.draw();
        let rows = |word: &str| {
            text.lines()
                .filter(|line| {
                    line.trim_start_matches([' ', '▸', '✓'])
                        .trim_start()
                        .starts_with(word)
                })
                .count()
        };
        assert_eq!(rows("plan"), 1, "{permit:?}: the menu is open:\n{text}");
        assert_eq!(
            rows("all"),
            usize::from(offered),
            "{permit:?}: the `all` row stands for the permit the chat has:\n{text}"
        );
    }
}
