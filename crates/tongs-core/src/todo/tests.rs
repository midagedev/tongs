use super::*;
use crate::digest::PrefixDigest;
use crate::engine::{Answer, Call, CallId, EngineId, ModelName, ToolName};
use crate::entry::{
    AssistantEntry, Compaction, Folder, HeadEntry, HeadName, HeaderEntry, NoteEntry, Origin, Sent,
    ToolEntry, UserEntry,
};
use crate::outcome::{Reused, Usage, Verdict};
use crate::units::UnixMillis;
use crate::wire::{RequestFields, WireProfile};

/// A journal written by hand: a header, then entries on the active head, each a path entry unless said otherwise.
struct Journal {
    tree: Tree,
    next: u8,
    call: u32,
}

impl Journal {
    fn new() -> Self {
        let root = Entry {
            id: EntryId::from_bytes([0; 16]),
            parent: None,
            at: UnixMillis::new(0),
            body: EntryBody::Header(HeaderEntry {
                system: "s".into(),
                tools: None,
                settings: None,
                wire: WireProfile::default(),
                why: Why::Start,
                folder: Folder::Unrecorded,
            }),
        };
        Self {
            tree: Tree::new(Arc::new(root)).unwrap(),
            next: 1,
            call: 0,
        }
    }

    /// Appends `body` under the active head's entry; its id.
    fn add(&mut self, body: EntryBody) -> EntryId {
        let id = EntryId::from_bytes([self.next; 16]);
        self.next += 1;
        let entry = Entry {
            id,
            parent: Some(self.tree.active_entry()),
            at: UnixMillis::new(u64::from(self.next)),
            body,
        };
        self.tree.push(Arc::new(entry)).unwrap();
        id
    }

    fn user(&mut self, text: &str) -> EntryId {
        self.add(EntryBody::User(UserEntry {
            text: text.to_owned(),
            origin: Origin::Typed,
            image: None,
        }))
    }

    /// The model calls `todo` with `arguments` and the call is answered `result`.
    fn call_with(&mut self, arguments: &str, result: ToolResult) {
        self.call += 1;
        let id = CallId::new(format!("c{}", self.call));
        self.add(assistant(vec![Call {
            id: id.clone(),
            name: ToolName::new(TOOL),
            arguments: arguments.to_owned(),
        }]));
        self.add(EntryBody::Tool(ToolEntry { call: id, result }));
    }

    /// The model sets the list to `items` (`text`, `state` pairs).
    fn wrote(&mut self, items: &[(&str, &str)]) {
        self.call_with(&args(items), ToolResult::output("ok"));
    }

    fn answer(&mut self) -> EntryId {
        self.add(assistant(Vec::new()))
    }

    /// The person's edit: a side entry under the active head's entry, holding the list after it.
    fn edit(&mut self, edit: TodoEdit) {
        let after = self.standing().list().edited(&edit).unwrap();
        self.add(EntryBody::Todo(TodoEntry {
            edit,
            items: after.items(),
        }));
    }

    fn note(&mut self, note: NoteEntry) {
        self.add(EntryBody::Note(note));
    }

    /// Makes head `name` at `to`, active.
    fn branch(&mut self, name: &str, to: EntryId) {
        self.add(EntryBody::Head(HeadEntry {
            name: HeadName::new(name).unwrap(),
            to,
        }));
    }

    fn standing(&self) -> Standing {
        Standing::on_path(&self.tree, &self.tree.path())
    }
}

fn assistant(calls: Vec<Call>) -> EntryBody {
    EntryBody::Assistant(AssistantEntry {
        answer: Answer {
            text: String::new(),
            reasoning: String::new(),
            calls,
            finish: None,
        },
        request: Sent {
            digest: PrefixDigest::from_bytes([7; 32]),
            messages: 2,
            engine: EngineId {
                backend: "fake".into(),
                served_model: ModelName::new("m"),
                fingerprint: "unknown".into(),
            },
            fields: RequestFields::model(ModelName::new("m")),
        },
        usage: Usage {
            reused: Reused::NotReported,
            completion: None,
        },
        speed: None,
        verdict: Verdict::NoFloor,
        model: None,
    })
}

/// The arguments of a call that sends `items`.
fn args(items: &[(&str, &str)]) -> String {
    let items: Vec<serde_json::Value> = items
        .iter()
        .map(|(text, state)| serde_json::json!({ "text": text, "state": state }))
        .collect();
    serde_json::json!({ "items": items }).to_string()
}

fn list(items: &[(&str, &str)]) -> TodoList {
    TodoList::parse(&args(items)).unwrap()
}

fn number(n: usize) -> Number {
    Number::new(n).unwrap()
}

const THREE: [(&str, &str); 3] = [
    ("read the parser", "done"),
    ("fix the bound", "doing"),
    ("run the tests", "pending"),
];

#[test]
fn a_list_in_the_tools_shape_parses_and_keeps_its_order_and_states() {
    let list = list(&THREE);
    let rows: Vec<(String, Progress)> = list
        .rows()
        .map(|row| (row.text.to_owned(), row.state))
        .collect();
    assert_eq!(
        rows,
        [
            ("read the parser".to_owned(), Progress::Done),
            ("fix the bound".to_owned(), Progress::Doing),
            ("run the tests".to_owned(), Progress::Pending),
        ],
        "the rows are the items as sent"
    );
    assert_eq!(
        list.doing(),
        Some("fix the bound"),
        "the doing item is the second"
    );
    assert_eq!(
        TodoList::parse(r#"{"items":[]}"#).unwrap(),
        TodoList::default(),
        "an empty list is the list with no item: how the model clears it"
    );
}

#[test]
fn every_limit_is_a_named_error_that_states_the_limit_and_nothing_is_cut() {
    let many: Vec<(String, &str)> = (0..=ITEMS_MAX)
        .map(|n| (format!("step {n}"), "pending"))
        .collect();
    let many: Vec<(&str, &str)> = many
        .iter()
        .map(|(text, state)| (text.as_str(), *state))
        .collect();
    let long = "x".repeat(TEXT_MAX + 1);
    let cases: [(String, &str, &str); 5] = [
        (args(&many), "todo_too_many_items", "at most 20"),
        (
            args(&[("ok", "pending"), (&long, "pending")]),
            "todo_text_too_long",
            "at most 120",
        ),
        (args(&[("  ", "pending")]), "todo_text_empty", "item 1"),
        (
            args(&[("a\nb", "pending")]),
            "todo_text_not_one_line",
            "item 1",
        ),
        (
            args(&[("a", "doing"), ("b", "pending"), ("c", "doing")]),
            "todo_two_doing",
            "items 1 and 3",
        ),
    ];
    for (arguments, name, says) in cases {
        let Err(TodoParse::Refused(error)) = TodoList::parse(&arguments) else {
            panic!("{name}: the arguments are refused by name");
        };
        assert_eq!(error.name(), name, "the refusal is named");
        assert!(
            error.to_string().starts_with(name),
            "{name}: the person's text starts with the name"
        );
        assert!(
            error.for_model().contains(says),
            "{name}: the model's text states the limit or the item ({says}): {}",
            error.for_model()
        );
        assert!(
            error.for_model().contains("the list was not changed"),
            "{name}: the model reads that nothing was cut or kept"
        );
    }
    // Exactly at each bound is a list.
    let twenty: Vec<(String, &str)> = (0..ITEMS_MAX)
        .map(|n| (format!("s{n}"), "pending"))
        .collect();
    let twenty: Vec<(&str, &str)> = twenty
        .iter()
        .map(|(text, state)| (text.as_str(), *state))
        .collect();
    assert_eq!(
        list(&twenty).counts().all(),
        ITEMS_MAX,
        "twenty items are a list"
    );
    let at_bound = "y".repeat(TEXT_MAX);
    assert_eq!(
        list(&[(&at_bound, "pending")]).counts().all(),
        1,
        "120 characters are an item"
    );
    let korean = "가".repeat(TEXT_MAX);
    assert_eq!(
        list(&[(&korean, "pending")]).counts().all(),
        1,
        "the bound counts characters, not bytes"
    );
}

#[test]
fn arguments_that_are_not_the_tools_shape_are_refused_as_such() {
    for arguments in [
        "not json",
        r#"{"items":[{"text":"a","state":"started"}]}"#,
        r#"{"items":[{"text":"a"}]}"#,
        r#"{"items":[{"text":"a","state":"pending","extra":1}]}"#,
        r#"{"list":[]}"#,
    ] {
        assert!(
            matches!(TodoList::parse(arguments), Err(TodoParse::Shape { .. })),
            "{arguments}: not the schema's shape"
        );
    }
}

#[test]
fn the_result_line_counts_and_never_echoes_the_list() {
    let three = list(&THREE);
    assert_eq!(three.result_line(), "3 items: 1 done, 1 doing, 1 pending");
    assert_eq!(
        list(&[("only", "pending")]).result_line(),
        "1 item: 0 done, 0 doing, 1 pending"
    );
    assert_eq!(
        TodoList::default().result_line(),
        "0 items: 0 done, 0 doing, 0 pending"
    );
    assert_eq!(
        answer(&three, &TodoList::default()),
        "3 items: 1 done, 1 doing, 1 pending",
        "a changed list is its counts"
    );
    assert_eq!(
        answer(&three, &three),
        "unchanged: 3 items: 1 done, 1 doing, 1 pending",
        "the same list again says so"
    );
    for (text, _) in THREE {
        assert!(
            !answer(&three, &three).contains(text),
            "no item's text is echoed"
        );
    }
}

#[test]
fn the_block_marks_each_state_and_an_empty_list_has_none() {
    assert_eq!(
        list(&THREE).block().as_deref(),
        Some("todo:\n[x] read the parser\n[>] fix the bound\n[ ] run the tests")
    );
    assert_eq!(
        TodoList::default().block(),
        None,
        "an empty list shows nothing"
    );
}

#[test]
fn a_persons_edits_add_mark_drop_and_clear_and_a_number_past_the_end_is_refused() {
    let three = list(&THREE);
    let added = three
        .edited(&TodoEdit::Add("write the docs".to_owned()))
        .unwrap();
    assert_eq!(
        added.counts().pending,
        2,
        "an added item is pending, at the end"
    );
    let done = added.edited(&TodoEdit::Done(number(2))).unwrap();
    assert_eq!(done.doing(), None, "the doing item marked done is done");
    assert_eq!(done.counts().done, 2);
    let dropped = done.edited(&TodoEdit::Drop(number(1))).unwrap();
    assert_eq!(dropped.counts().all(), 3, "one item fewer");
    assert_eq!(
        dropped.edited(&TodoEdit::Clear).unwrap(),
        TodoList::default(),
        "clear empties the list"
    );
    assert_eq!(
        three.edited(&TodoEdit::Drop(number(4))),
        Err(TodoError::NoSuchItem { item: 4, count: 3 }),
        "the list has three items"
    );
    assert_eq!(Number::new(0), None, "items count from 1");
}

#[test]
fn the_list_on_a_path_is_the_last_change_whether_the_model_or_the_person_made_it() {
    let mut journal = Journal::new();
    journal.user("start");
    assert_eq!(
        journal.standing().list(),
        &TodoList::default(),
        "no list before any change"
    );
    journal.wrote(&THREE);
    assert_eq!(
        journal.standing().list(),
        &list(&THREE),
        "the model's call set it"
    );
    journal.answer();
    journal.edit(TodoEdit::Done(number(2)));
    let after_edit = list(&THREE).edited(&TodoEdit::Done(number(2))).unwrap();
    assert_eq!(
        journal.standing().list(),
        &after_edit,
        "the person's edit is the last change"
    );
    journal.user("go on");
    // A call that failed changes nothing.
    journal.call_with(
        &args(&[("other", "pending")]),
        ToolResult::Error {
            name: crate::entry::ErrorName::new("todo_two_doing").unwrap(),
            message: "no".to_owned(),
        },
    );
    assert_eq!(
        journal.standing().list(),
        &after_edit,
        "a refused call changed nothing"
    );
    journal.wrote(&[("last", "doing")]);
    assert_eq!(
        journal.standing().list(),
        &list(&[("last", "doing")]),
        "the model's call is last"
    );
}

#[test]
fn a_branch_has_the_list_of_its_own_path_and_an_edit_off_it_is_not_on_it() {
    let mut journal = Journal::new();
    let first = journal.user("start");
    journal.wrote(&THREE);
    let tip = journal.answer();
    journal.edit(TodoEdit::Clear);
    assert_eq!(
        journal.standing().list(),
        &TodoList::default(),
        "main: cleared"
    );
    // A branch from the first message: the call and the edit are not on its path.
    journal.branch("b", first);
    assert_eq!(
        journal.standing().list(),
        &TodoList::default(),
        "the branch parts before the call"
    );
    journal.wrote(&[("branch work", "doing")]);
    assert_eq!(
        journal.standing().list(),
        &list(&[("branch work", "doing")])
    );
    // Back on main the list is main's: cleared by the edit hanging off its tip.
    let main = journal.tree.head_path(&HeadName::main()).unwrap();
    assert_eq!(main.last().map(|entry| entry.id), Some(tip));
    assert_eq!(
        Standing::on_path(&journal.tree, &main).list(),
        &TodoList::default(),
        "main's path holds its own edit, not the branch's call"
    );
}

// 2026-12-13 (issue #25): a /todo edit made after switching /tree back to an interior entry X must not retroactively
// apply to an already-existing sibling branch X -> A1, while still applying at X's tip and to any new branch started
// after the edit.
#[test]
fn an_edit_at_an_interior_branch_point_does_not_leak_onto_an_existing_sibling_branch() {
    let mut journal = Journal::new();
    let x = journal.user("shared root");
    journal.edit(TodoEdit::Add("before split".to_owned()));
    let before_split = list(&[("before split", "pending")]);
    assert_eq!(
        journal.standing().list(),
        &before_split,
        "standing at X includes the pre-split /todo add"
    );

    // Branch A continues from X without re-sending the todo list (say a plain follow-up turn).
    let a1 = journal.user("branch A follow-up");
    journal.answer();
    assert_eq!(
        journal.standing().list(),
        &before_split,
        "branch A inherits edits written before A1"
    );

    // Also test a branch A2 where the model sets list L and gets a clean standing.
    journal.wrote(&THREE);
    journal.answer();
    let branch_a_tip = journal.tree.active_entry();
    let branch_a_before = journal.standing();
    assert_eq!(
        branch_a_before.list(),
        &list(&THREE),
        "branch A holds the list written by the model before the split"
    );

    // Switch back to interior X and run /todo clear.
    journal.branch("b", x);
    assert_eq!(
        journal.standing().list(),
        &before_split,
        "standing at interior X starts with edits made before the split"
    );
    journal.edit(TodoEdit::Clear);
    assert_eq!(
        journal.standing().list(),
        &TodoList::default(),
        "interior X tip sees its own /todo clear"
    );
    assert_eq!(
        TodoTracker::from_active(&journal.tree).standing(),
        &journal.standing(),
        "TodoTracker matches Standing::on_path at interior X tip"
    );

    // Check branch A (both at A1 before any model call and at branch_a_tip): neither sees X's post-split clear!
    let path_a1 = journal.tree.path_to(a1).expect("path to A1");
    assert_eq!(
        Standing::on_path(&journal.tree, &path_a1).list(),
        &before_split,
        "A1 keeps the pre-split edit and ignores the post-split /todo clear at X"
    );
    let main = journal.tree.head_path(&HeadName::main()).unwrap();
    assert_eq!(
        main.last().map(|entry| entry.id),
        Some(branch_a_tip),
        "main head still ends at branch A's tip"
    );
    assert_eq!(
        Standing::on_path(&journal.tree, &main),
        branch_a_before,
        "branch A's standing (list and due) is untouched by the post-split edit at X"
    );

    // Continue branch B from X after the clear: B1 is appended after the clear, so B sees the cleared list.
    journal.user("branch B work");
    journal.answer();
    assert_eq!(
        journal.standing().list(),
        &TodoList::default(),
        "branch B started after /todo clear at X sees the cleared list"
    );
    assert_eq!(
        TodoTracker::from_active(&journal.tree).standing(),
        &journal.standing(),
        "TodoTracker matches Standing::on_path on branch B"
    );

    // Switch back to main and verify TodoTracker::from_active agrees with Standing::on_path too.
    journal.branch("a_check", branch_a_tip);
    assert_eq!(
        journal.standing(),
        branch_a_before,
        "Standing::on_path on branch A after branch B exists"
    );
    assert_eq!(
        TodoTracker::from_active(&journal.tree).standing(),
        &branch_a_before,
        "TodoTracker::from_active on branch A ignores the post-split edit at X"
    );
}

#[test]
fn the_carried_block_is_due_once_after_a_change_and_the_edited_block_once_after_an_edit() {
    let mut journal = Journal::new();
    journal.user("start");
    assert_eq!(journal.standing().due(), None, "no list, nothing due");
    journal.wrote(&THREE);
    journal.answer();
    assert_eq!(
        journal.standing().due(),
        Some(Due::Carried),
        "items left, not shown since the call"
    );
    let note = Due::Carried.note(journal.standing().list());
    assert!(
        note.text
            .ends_with(&format!("{}\n{CARRIED}", list(&THREE).block().unwrap())),
        "the block and the carried line: {}",
        note.text
    );
    journal.user("go on");
    journal.note(note);
    assert_eq!(journal.standing().due(), None, "shown once: not due again");
    journal.answer();
    journal.user("and again");
    assert_eq!(
        journal.standing().due(),
        None,
        "a run that did not touch it is not told again"
    );
    journal.edit(TodoEdit::Add("one more".to_owned()));
    assert_eq!(
        journal.standing().due(),
        Some(Due::Edited),
        "the person changed it"
    );
    let edited = Due::Edited.note(journal.standing().list());
    assert!(
        edited
            .text
            .contains("the person changed the todo list:\ntodo:\n"),
        "the edited block: {}",
        edited.text
    );
    journal.note(edited);
    assert_eq!(journal.standing().due(), None, "the edit was shown once");
    journal.edit(TodoEdit::Clear);
    assert_eq!(
        journal.standing().due(),
        Some(Due::Edited),
        "a clear is an edit the model is told"
    );
    assert!(
        Due::Edited
            .note(journal.standing().list())
            .text
            .ends_with("the person cleared the todo list."),
        "a cleared list has no block"
    );
}

#[test]
fn a_list_with_nothing_left_is_not_carried() {
    let mut journal = Journal::new();
    journal.user("start");
    journal.wrote(&[("a", "done"), ("b", "done")]);
    journal.answer();
    assert_eq!(journal.standing().due(), None, "all done: nothing carried");
}

#[test]
fn a_summary_restates_the_list_once_and_only_when_the_kept_tail_does_not_show_it() {
    let mut journal = Journal::new();
    journal.user("start");
    journal.wrote(&THREE);
    let tail = journal.answer();
    let path = journal.tree.path();
    let tail_at = path.iter().position(|entry| entry.id == tail).unwrap();
    let restated = restate_after_summary("summary", &journal.tree, &path, tail);
    assert_eq!(
        restated,
        format!("summary\n\n{}", list(&THREE).block().unwrap()),
        "the call is before the kept tail: the summary restates the list"
    );
    let call_at = tail_at - 1;
    let kept = path[call_at].id;
    assert_eq!(
        restate_after_summary("summary", &journal.tree, &path, kept),
        "summary",
        "the call's answer is in the kept tail: the model sees the list there"
    );
    // The compaction that restated it counts as showing it: a later summary does not restate it again unless it changed.
    journal.add(EntryBody::Header(HeaderEntry {
        system: "s".into(),
        tools: None,
        settings: None,
        wire: WireProfile::default(),
        why: Why::Compaction(Compaction {
            summary: restated,
            tail_start: tail,
            instruction: "i".into(),
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
        }),
        folder: Folder::Unrecorded,
    }));
    assert_eq!(
        journal.standing().due(),
        Some(Due::Carried),
        "the summary is no note: carried is still due once"
    );
    let empty = Journal::new();
    assert_eq!(
        restate_after_summary(
            "summary",
            &empty.tree,
            &empty.tree.path(),
            EntryId::from_bytes([0; 16])
        ),
        "summary",
        "no list: the summary is the model's"
    );
}

#[test]
fn the_nudge_note_is_the_block_and_the_question() {
    let note = nudge_note(&list(&THREE));
    assert_eq!(note.note, NoteKind::TodoNudge);
    assert!(
        note.text
            .ends_with(&format!("{}\n{NUDGE}", list(&THREE).block().unwrap())),
        "{}",
        note.text
    );
    assert_eq!(
        Nudge::default(),
        Nudge::Off,
        "off unless the file says once"
    );
}
