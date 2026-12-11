//! The overlay and its breadcrumb skip a context note (spec tongs147): a note is tongs's word, not a step a person took.
//! Built from entries alone: no session, no engine.

use tongs_core::entry::NoteKind;

use super::images::Path;
use super::{labels, shown};

/// `shown` of the entries of `path`: the nodes as `(id, parent, label)`, and the active node's id.
fn overlay(path: &Path) -> (Vec<(u64, Option<u64>, String)>, u64) {
    let shown = shown(&path.view(), &[]);
    (labels(&shown), shown.snapshot.active.0)
}

#[test]
fn a_note_is_no_node_whichever_run_wrote_it_and_each_turn_is_still_one_node_under_the_one_before() {
    // What a chat that went to `tongs run` and back writes: the place note with the first message, the unattended note
    // with the run's, the attended note with the chat's after it.
    let mut path = Path::new();
    path.note(NoteKind::Place);
    path.user();
    path.answer(true);
    path.note(NoteKind::Unattended);
    path.user();
    path.answer(true);
    path.note(NoteKind::Attended);
    path.user();
    path.answer(true);
    let (nodes, active) = overlay(&path);
    let [root, one, two, three] = nodes.as_slice() else {
        panic!("the root and one node a turn, no node for a note: {nodes:?}");
    };
    assert_eq!(
        (one.1, two.1, three.1),
        (Some(root.0), Some(one.0), Some(two.0)),
        "each turn hangs off the one before it, a note between them or not: {nodes:?}"
    );
    assert!(
        nodes.iter().all(|(_, _, label)| !label.starts_with("note")),
        "no label says a note: {nodes:?}"
    );
    assert_eq!(active, three.0, "the conversation is at the last turn");
}

#[test]
fn a_limit_note_inside_a_turn_leaves_the_turn_one_node_and_no_call_a_node_of_its_own() {
    // The last turn of a run that reached its limit: the answer's call, the tool's result, the limit note, the answer.
    let mut path = Path::new();
    path.user();
    path.call();
    path.reply();
    path.note(NoteKind::Limit);
    path.answer(true);
    let (nodes, active) = overlay(&path);
    let [root, turn] = nodes.as_slice() else {
        panic!("the root and the one turn, which ends at its last answer: {nodes:?}");
    };
    assert_eq!(
        turn.1,
        Some(root.0),
        "the turn hangs off the root: {nodes:?}"
    );
    assert_eq!(active, turn.0, "the conversation is at that turn");
}

#[test]
fn a_head_that_is_a_note_is_shown_at_the_nearest_node_above_it() {
    // A run that wrote its notes and stopped before its request: the path ends at a note, which is no node.
    let mut path = Path::new();
    path.user();
    path.answer(true);
    path.note(NoteKind::Unattended);
    let (nodes, active) = overlay(&path);
    let [_, turn] = nodes.as_slice() else {
        panic!("the root and the one turn: {nodes:?}");
    };
    assert_eq!(
        active, turn.0,
        "the active node is the turn the note follows"
    );

    let mut at_start = Path::new();
    at_start.note(NoteKind::Place);
    let (nodes, active) = overlay(&at_start);
    let [root] = nodes.as_slice() else {
        panic!("only the root: {nodes:?}");
    };
    assert_eq!(
        active, root.0,
        "a session whose head is its first note is at its start"
    );
}
