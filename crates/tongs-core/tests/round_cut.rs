#![cfg(test)]

mod common;

use std::sync::Arc;

use common::{PathBuilder, assistant, header, tool, user};
use tongs_core::compaction::{Kept, round_cut};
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
