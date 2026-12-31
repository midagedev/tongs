#![cfg(test)]

mod common;

use std::sync::Arc;

use common::{PathBuilder, assistant, header, tool, user};
use tongs_core::compaction::{Kept, NoCut, cut, round_cut, unread_round_or_turn_cut};
use tongs_core::entry::{EntryBody, Origin, UserEntry};

#[test]
fn an_open_round_that_ends_with_a_note_is_cut_before_its_answer_like_any_other() {
    let mut builder = PathBuilder::new();
    let note = EntryBody::User(UserEntry {
        text: "Context from tongs, not from the user: the call could not be read; answer again."
            .into(),
        origin: Origin::Note,
        image: None,
    });
    let path: Vec<Arc<_>> = [
        header("You are terse."),
        user("<q1> read both"),
        assistant("", &["c1"]),
        tool("c1", "alpha"),
        assistant("", &["c2"]),
        tool("c2", "beta"),
        note,
    ]
    .into_iter()
    .map(|body| Arc::new(builder.path(body)))
    .collect();
    let cut = round_cut(&path).unwrap_or_else(|error| panic!("{error:?}"));
    assert_eq!(
        (cut.tail_start, cut.summarized, cut.kept),
        (path[4].id, 1, Kept::Round),
        "the round before the open one is summarized, the open round keeps its answer, results and note"
    );
}

#[test]
fn a_loop_stopped_with_its_results_unread_and_then_a_message_is_cut_before_its_last_round() {
    let mut builder = PathBuilder::new();
    let path: Vec<Arc<_>> = [
        header("You are terse."),
        user("<q1> read both"),
        assistant("", &["c1"]),
        tool("c1", "alpha"),
        assistant("", &["c2"]),
        tool("c2", "beta"),
        user("<q2> go on"),
    ]
    .into_iter()
    .map(|body| Arc::new(builder.path(body)))
    .collect();
    assert_eq!(
        round_cut(&path),
        Err(NoCut::Short),
        "the message closed the round"
    );
    assert_eq!(cut(&path), Err(NoCut::AloneUnfinished), "no turn before it");
    let found = unread_round_or_turn_cut(&path).unwrap_or_else(|error| panic!("{error:?}"));
    assert_eq!(
        (found.tail_start, found.summarized, found.kept),
        (path[4].id, 1, Kept::Round),
        "the round that was read is summarized; the unread one and the message stay"
    );
    assert_eq!(
        unread_round_or_turn_cut(&path[..4]),
        Err(NoCut::AloneUnfinished),
        "one unread round alone leaves nothing to summarize"
    );
}
