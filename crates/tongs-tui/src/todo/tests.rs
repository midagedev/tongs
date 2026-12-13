use super::*;
use crate::style::{Depth, Theme};
use crate::text::Span;
use crate::width::display_width;

fn item(text: &str, state: Mark) -> TodoItem {
    TodoItem {
        text: text.to_owned(),
        state,
    }
}

fn list(items: &[(&str, Mark)]) -> TodoList {
    TodoList::try_from(
        items
            .iter()
            .map(|(text, state)| item(text, *state))
            .collect::<Vec<_>>(),
    )
    .expect("one doing item at most")
}

fn palette() -> Palette {
    Palette::new(Theme::Dark, Depth::TrueColor)
}

fn plain(rows: &[Line]) -> Vec<String> {
    rows.iter().map(Line::plain).collect()
}

fn live(list: &TodoList, budget: usize, width: u16) -> Vec<String> {
    plain(&live_rows(
        list,
        budget,
        width,
        DoingMark::Still,
        Mono(0),
        Motion::Full,
        palette(),
    ))
}

/// Two done, one doing, five pending.
fn long() -> TodoList {
    list(&[
        ("a", Mark::Done),
        ("b", Mark::Done),
        ("c", Mark::Doing),
        ("d", Mark::Pending),
        ("e", Mark::Pending),
        ("f", Mark::Pending),
        ("g", Mark::Pending),
        ("h", Mark::Pending),
    ])
}

#[test]
fn a_list_with_two_doing_items_is_refused_and_one_round_trips() {
    let items = vec![item("a", Mark::Doing), item("b", Mark::Doing)];
    assert_eq!(
        TodoList::try_from(items),
        Err(TwoDoing),
        "at most one doing item"
    );
    let items = vec![
        item("a", Mark::Done),
        item("b", Mark::Doing),
        item("c", Mark::Pending),
    ];
    let back: Vec<TodoItem> = TodoList::try_from(items.clone()).unwrap().into();
    assert_eq!(back, items, "the order and the states are kept");
}

#[test]
fn the_checklist_collapses_the_done_items_and_says_how_many_more_are_left_out() {
    assert_eq!(
        live(&long(), ROWS_MAX, 40),
        ["  ✓ 2 done", "  ● c", "  · d", "  · e", "… 3 more"],
        "five rows from two cells in, the count of the rest at the margin: the done count, the doing item, two pending"
    );
    assert_eq!(
        live(&long(), 2, 40),
        ["  ✓ 2 done", "  ● c"],
        "two rows: the doing item first, then the done count"
    );
    assert_eq!(live(&long(), 1, 40), ["  ● c"], "one row: the doing item");
    let short = list(&[("a", Mark::Doing), ("b", Mark::Pending)]);
    assert_eq!(
        live(&short, ROWS_MAX, 40),
        ["  ● a", "  · b"],
        "everything fits: no count"
    );
}

#[test]
fn the_rows_wanted_follow_the_terminals_height() {
    let eight = long();
    assert_eq!(wanted_rows(&eight, 30), ROWS_MAX);
    assert_eq!(wanted_rows(&eight, DOING_ONLY_AT + 1), ROWS_MAX);
    assert_eq!(wanted_rows(&eight, DOING_ONLY_AT), 1, "the doing row only");
    assert_eq!(wanted_rows(&eight, NONE_AT), 0, "none");
    let no_doing = list(&[("a", Mark::Pending)]);
    assert_eq!(
        wanted_rows(&no_doing, DOING_ONLY_AT),
        0,
        "no doing row to draw"
    );
    assert_eq!(
        wanted_rows(&TodoList::default(), 30),
        0,
        "an empty list draws nothing"
    );
}

#[test]
fn korean_text_is_cut_by_display_width_at_forty_columns() {
    let korean = list(&[
        ("파서를 읽고 경계 조건을 확인하기", Mark::Done),
        (
            "한도를 넘는 목록을 이름 붙은 오류로 거절하도록 고치기",
            Mark::Doing,
        ),
        ("테스트를 돌리고 결과를 기록하기", Mark::Pending),
    ]);
    for row in live_rows(
        &korean,
        ROWS_MAX,
        40,
        DoingMark::Still,
        Mono(0),
        Motion::Full,
        palette(),
    ) {
        assert!(
            row.width() <= 40,
            "{} is {} cells",
            row.plain(),
            row.width()
        );
    }
    let doing = live(&korean, ROWS_MAX, 40);
    assert!(
        doing
            .iter()
            .any(|row| row.starts_with("  ● 한도를") && row.ends_with('…')),
        "the doing row is cut with an ellipsis: {doing:#?}"
    );
    let written = written_row(&korean, 40, palette());
    assert!(written.width() <= 40, "{}", written.plain());
    let stopped = end_row(
        &korean,
        RunTodo::Touched {
            said: Said::NotAllDone,
        },
        End::Stopped,
        40,
        palette(),
    )
    .expect("items left");
    assert!(stopped.width() <= 40, "{}", stopped.plain());
    assert!(
        stopped.plain().ends_with("\" · 2 left"),
        "the count after the cut text always shows: {}",
        stopped.plain()
    );
    for (number, row) in listing_rows(&korean, TodoSwitch::On, Liveness::Resting, 40, palette())
        .iter()
        .enumerate()
    {
        assert!(row.width() <= 40, "row {number}: {}", row.plain());
        assert!(display_width(&row.plain()) <= 40);
    }
}

/// A text with no room for it is left out, never cut to nothing: on a narrow terminal the tool's row and the run's
/// `stopped` row say the counts, and never an empty pair of quotes.
#[test]
fn on_a_narrow_row_a_text_with_no_room_is_left_out_and_never_cut_to_nothing() {
    let list = list(&[
        ("a", Mark::Done),
        ("fix the bound", Mark::Doing),
        ("c", Mark::Pending),
    ]);
    assert_eq!(
        written_row(&list, 60, palette()).plain(),
        "✓ todo  1/3 done · doing: fix the bound"
    );
    assert_eq!(
        written_row(&list, 32, palette()).plain(),
        "✓ todo  1/3 done · doing: fix t…",
        "cut to the room"
    );
    assert_eq!(
        written_row(&list, 28, palette()).plain(),
        "✓ todo  1/3 done",
        "two cells of room: too few to say anything, so the part is left out"
    );
    assert_eq!(
        written_row(&list, 20, palette()).plain(),
        "✓ todo  1/3 done",
        "no room: the counts alone"
    );
    let stopped = |width: u16| {
        end_row(
            &list,
            RunTodo::Touched {
                said: Said::NotAllDone,
            },
            End::Stopped,
            width,
            palette(),
        )
        .map(|row| row.plain())
    };
    assert_eq!(
        stopped(36).as_deref(),
        Some("todo: stopped at \"fix the…\" · 2 left"),
        "cut to the room"
    );
    let narrow = stopped(20).expect("items left");
    assert!(
        narrow.starts_with("todo: stopped · 2 l"),
        "no room for the text: the form without it, cut to the width: {narrow}"
    );
    assert!(
        display_width(&narrow) <= 20,
        "{narrow} is {} cells",
        display_width(&narrow)
    );
    assert!(
        !narrow.contains("\"\""),
        "never an empty pair of quotes: {narrow}"
    );
}

#[test]
fn the_doing_mark_is_the_ember_or_its_still_form_and_reduced_motion_never_moves() {
    let one = list(&[("a", Mark::Doing)]);
    let glyph = |mark, now, motion| {
        live_rows(&one, 1, 20, mark, Mono(now), motion, palette())
            .first()
            .and_then(|row| row.plain().chars().nth(2))
    };
    let frames: Vec<Option<char>> = (0..12)
        .map(|tick| glyph(DoingMark::Ember, tick * 80, Motion::Full))
        .collect();
    assert!(
        frames.windows(2).any(|pair| pair[0] != pair[1]),
        "the ember breathes: {frames:?}"
    );
    for tick in 0..12 {
        assert_eq!(
            glyph(DoingMark::Ember, tick * 80, Motion::Reduced),
            Some('●'),
            "reduced motion: a static mark"
        );
        assert_eq!(
            glyph(DoingMark::Still, tick * 80, Motion::Full),
            Some('●'),
            "another row has the ember: a still mark"
        );
    }
}

#[test]
fn each_end_writes_at_most_one_row_and_a_run_that_did_not_touch_the_list_writes_none() {
    let left = list(&[("a", Mark::Done), ("b", Mark::Doing), ("c", Mark::Pending)]);
    let done = list(&[("a", Mark::Done), ("b", Mark::Done)]);
    let touched = RunTodo::Touched {
        said: Said::NotAllDone,
    };
    let row =
        |list: &TodoList, run, end| end_row(list, run, end, 80, palette()).map(|row| row.plain());
    assert_eq!(
        row(&left, RunTodo::Untouched, End::Finished),
        None,
        "untouched: nothing"
    );
    assert_eq!(
        row(&left, RunTodo::Untouched, End::Stopped),
        None,
        "untouched: nothing"
    );
    assert_eq!(
        row(&left, touched, End::Finished).as_deref(),
        Some("todo: 2 left")
    );
    assert_eq!(
        row(&left, touched, End::Stopped).as_deref(),
        Some("todo: stopped at \"b\" · 2 left")
    );
    let no_doing = list(&[("a", Mark::Done), ("c", Mark::Pending)]);
    assert_eq!(
        row(&no_doing, touched, End::Stopped).as_deref(),
        Some("todo: stopped · 1 left")
    );
    for end in [End::Finished, End::Stopped] {
        assert_eq!(
            row(&done, touched, end).as_deref(),
            Some("✓ todo  2/2 done"),
            "all done, not said yet"
        );
        assert_eq!(
            row(
                &done,
                RunTodo::Touched {
                    said: Said::AllDone
                },
                end
            ),
            None,
            "all done, said by the call's row"
        );
        assert_eq!(
            row(&TodoList::default(), touched, end),
            None,
            "an empty list"
        );
    }
}

#[test]
fn the_carried_row_gives_way_hints_first() {
    let row = |width| carried_row(2, width, palette()).plain();
    assert_eq!(
        row(80),
        "todo from before: 2 left · /todo shows · /todo clear drops"
    );
    assert_eq!(row(45), "todo from before: 2 left · /todo shows");
    assert_eq!(row(30), "todo from before: 2 left");
    assert!(carried_row(2, 12, palette()).width() <= 12);
}

#[test]
fn the_listing_numbers_every_item_and_draws_a_resting_doing_item_paused() {
    let list = list(&[("a", Mark::Done), ("b", Mark::Doing), ("c", Mark::Pending)]);
    assert_eq!(
        plain(&listing_rows(
            &list,
            TodoSwitch::On,
            Liveness::Resting,
            80,
            palette()
        )),
        ["1 ✓ a", "2 ● b (stopped)", "3 · c"]
    );
    let live = listing_rows(&list, TodoSwitch::On, Liveness::Live, 80, palette());
    assert_eq!(plain(&live), ["1 ✓ a", "2 ● b", "3 · c"]);
    let resting = listing_rows(&list, TodoSwitch::On, Liveness::Resting, 80, palette());
    let mark_style = |rows: &[Line]| {
        rows.get(1)
            .and_then(|row| row.spans().get(1))
            .map(Span::style)
    };
    assert_eq!(
        mark_style(&resting),
        Some(palette().style(Role::Dim)),
        "a paused mark is dim"
    );
    assert_ne!(
        mark_style(&live),
        mark_style(&resting),
        "a live mark is not"
    );
}
