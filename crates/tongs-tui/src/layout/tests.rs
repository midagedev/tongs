use super::*;
use crate::style::{Depth, Theme};

fn palette() -> Palette {
    Palette::new(Theme::Dark, Depth::TrueColor)
}

fn options(count: usize) -> Vec<Line> {
    (0..count)
        .map(|n| Line::styled(&format!("  option {n}"), palette().style(Role::Text)))
        .collect()
}

fn texts(lines: &[Line]) -> Vec<String> {
    lines.iter().map(Line::plain).collect()
}

/// A menu with a title and a blank row each side, as `/mode` has.
fn menu(options: u16) -> Wants {
    Wants {
        composer: 1,
        menu: Some(MenuWant {
            options,
            title: true,
            footer: 0,
            lead_blank: true,
            trail_blank: true,
        }),
        ..Wants::default()
    }
}

fn at(rows: u16, wants: Wants) -> Shares {
    share(&Wants { rows, ..wants })
}

/// Every row `shares` hands out, the streaming tail's included.
fn total(shares: &Shares) -> u16 {
    shares.status
        + shares.composer
        + shares.card
        + shares.tools
        + shares.reasoning
        + shares.queued
        + shares.settle
        + shares.note
        + shares.hint
        + shares.menu.rows()
        + shares.popup
        + shares.tail
}

#[test]
fn a_mode_menu_gets_its_rows_in_the_order_of_the_priority_at_every_height() {
    // `/mode`: a title, four options, a blank row each side, in terminals of 3 to 12 rows. The input and the rule come
    // first, then the selected option, then the other options, the hint row (from 8 rows), the title, the blanks.
    // (rows, option rows, title, blank above, blank below, hint, tail)
    let table: [(u16, u16, bool, bool, bool, u16, u16); 10] = [
        (3, 1, false, false, false, 0, 0),
        (4, 2, false, false, false, 0, 0),
        (5, 3, false, false, false, 0, 0),
        (6, 4, false, false, false, 0, 0),
        (7, 4, true, false, false, 0, 0),
        (8, 4, true, false, false, 1, 0),
        (9, 4, true, true, false, 1, 0),
        (10, 4, true, true, true, 1, 0),
        (11, 4, true, true, true, 1, 1),
        (12, 4, true, true, true, 1, 2),
    ];
    for (rows, options, title, lead, trail, hint, tail) in table {
        let shares = at(rows, menu(4));
        let got = (
            rows,
            shares.menu.options,
            shares.menu.title,
            shares.menu.lead_blank,
            shares.menu.trail_blank,
            shares.hint,
            shares.tail,
        );
        assert_eq!(got, (rows, options, title, lead, trail, hint, tail));
        assert_eq!(shares.composer, 1, "{rows} rows: the input line is kept");
        assert_eq!(shares.status, 1, "{rows} rows: so is the rule");
        assert_eq!(
            total(&shares),
            rows,
            "{rows} rows: every row is handed out once"
        );
    }
}

#[test]
fn under_three_rows_the_input_line_stands_alone() {
    for rows in 1..=2 {
        let shares = at(
            rows,
            Wants {
                composer: 4,
                card: 9,
                tools: 2,
                reasoning: 9,
                queued: 2,
                settle: 3,
                menu: menu(4).menu,
                ..Wants::default()
            },
        );
        assert_eq!(
            shares,
            Shares {
                composer: 1,
                ..Shares::default()
            },
            "{rows} rows: the input line and nothing else"
        );
    }
    let asked = at(
        2,
        Wants {
            composer: 1,
            card: 6,
            deciding: true,
            ..Wants::default()
        },
    );
    assert_eq!(
        (asked.status, asked.composer, asked.card),
        (1, 1, 0),
        "a card that waits has its one-row question on the rule"
    );
}

#[test]
fn a_menu_selected_row_comes_before_the_rule_is_drawn_over_it_and_never_loses_the_input() {
    // The selected option takes the row the input leaves: with three rows there is the input, the rule and it.
    let shares = at(3, menu(20));
    assert_eq!(
        (shares.composer, shares.status, shares.menu.options),
        (1, 1, 1)
    );
    // A ten-line input takes five rows at most and leaves the selected option its one.
    let long = at(
        8,
        Wants {
            composer: 10,
            ..menu(20)
        },
    );
    assert_eq!(long.composer, COMPOSER_MAX_ROWS.min(8 - 1 - 1));
    assert!(
        long.menu.options >= 1,
        "the selected option keeps a row: {long:?}"
    );
    assert_eq!(total(&long), 8);
}

#[test]
fn nothing_but_a_menu_changes_what_the_other_parts_get() {
    // The shares of a terminal with no menu are what they were before menus: the composer's cap leaves one row free,
    // a card takes half the terminal (six rows at least), tools and queued rows are capped, the hint row starts at 8.
    let wants = Wants {
        composer: 7,
        card: 10,
        tools: 5,
        reasoning: 9,
        queued: 5,
        settle: 1,
        ..Wants::default()
    };
    let shares = at(24, wants);
    assert_eq!(
        shares,
        Shares {
            status: 1,
            composer: COMPOSER_MAX_ROWS,
            card: 10,
            tools: TOOL_ROWS,
            reasoning: 2,
            queued: QUEUED_ROWS,
            settle: 1,
            note: 0,
            hint: 1,
            menu: MenuShare::default(),
            popup: 0,
            todo: 0,
            todo_blank: 0,
            tail: 0,
        }
    );
    assert_eq!(
        at(
            8,
            Wants {
                composer: 1,
                ..Wants::default()
            }
        )
        .hint,
        1
    );
    assert_eq!(
        at(
            7,
            Wants {
                composer: 1,
                ..Wants::default()
            }
        )
        .hint,
        0
    );
    // What is typed gets its answer's row from four rows, before the key hints are worth one.
    let answering = Wants {
        composer: 1,
        answers: true,
        ..Wants::default()
    };
    assert_eq!(at(4, answering).hint, 1);
    assert_eq!(at(3, answering).hint, 0, "the rule and the input first");
}

#[test]
fn no_height_hands_out_more_rows_than_the_terminal_has() {
    let mut seed = 7u64;
    let mut next = |n: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        u16::try_from((seed >> 33) % n).unwrap_or(0)
    };
    for _ in 0..4_000 {
        let rows = 1 + next(40);
        let wants = Wants {
            rows,
            composer: next(12),
            card: next(30),
            deciding: next(2) == 1,
            tools: next(4),
            reasoning: u16::from(next(2) == 1) * (1 + next(9)),
            queued: next(4),
            settle: next(5),
            menu: (next(3) > 0).then(|| MenuWant {
                options: 1 + next(30),
                title: next(2) == 1,
                footer: next(2),
                lead_blank: next(2) == 1,
                trail_blank: next(2) == 1,
            }),
            popup: next(8),
            answers: next(2) == 1,
            above: next(3),
            todo: next(6),
            answer: next(2),
        };
        let shares = share(&wants);
        assert!(total(&shares) <= rows.max(1), "{wants:?} gave {shares:?}");
        assert!(
            shares.composer >= 1,
            "{wants:?}: the input line is always there"
        );
        if let Some(menu) = wants.menu
            && rows >= RULE_MIN_ROWS
        {
            assert!(
                shares.menu.options >= 1 && shares.menu.options <= menu.options,
                "{wants:?}: the selected option has its row, and no more rows than options: {shares:?}"
            );
        }
        if rows < RULE_MIN_ROWS {
            assert_eq!(shares.menu, MenuShare::default(), "{rows} rows: no menu");
        }
        assert!(
            shares.todo <= wants.todo,
            "{wants:?}: no more checklist rows than wanted"
        );
        if shares.todo > 0 && wants.answer > 0 {
            assert!(
                shares.tail >= 1,
                "{wants:?}: the checklist never takes the answer's last row: {shares:?}"
            );
        }
        assert!(
            shares.todo_blank <= u16::from(shares.todo > 0),
            "{wants:?}: a blank row only above a checklist"
        );
    }
}

#[test]
fn a_window_that_fits_shows_every_option_and_says_nothing() {
    let all = options(4);
    for budget in 4..9 {
        assert_eq!(window(&all, 2, budget, palette()), all);
    }
}

#[test]
fn a_window_keeps_the_selected_option_and_counts_what_it_hides_in_its_rows() {
    let list = options(20);
    // The first option selected: the window is its head and one line below.
    assert_eq!(
        texts(&window(&list, 0, 4, palette())),
        ["  option 0", "  option 1", "  option 2", "  … 17 more"]
    );
    // The last option selected: one line above and the tail.
    assert_eq!(
        texts(&window(&list, 19, 4, palette())),
        ["  … 17 more", "  option 17", "  option 18", "  option 19"]
    );
    // Selected in the middle: a line above, a line below, the option between them.
    assert_eq!(
        texts(&window(&list, 10, 5, palette())),
        [
            "  … 9 more",
            "  option 9",
            "  option 10",
            "  option 11",
            "  … 8 more"
        ]
    );
    assert_eq!(
        texts(&window(&list, 10, 3, palette())),
        ["  … 10 more", "  option 10", "  … 9 more"]
    );
    // Two rows, hidden on both sides: the option and one line for all that is hidden.
    assert_eq!(
        texts(&window(&list, 10, 2, palette())),
        ["  option 10", "  … 19 more"]
    );
    assert_eq!(texts(&window(&list, 10, 1, palette())), ["  option 10"]);
    assert!(window(&list, 10, 0, palette()).is_empty());
    assert!(window(&[], 0, 5, palette()).is_empty());
}

#[test]
fn a_window_scrolls_with_the_selection_and_never_outgrows_its_rows() {
    for count in 1..=50usize {
        let list = options(count);
        for budget in 1..=12usize {
            for selected in 0..count {
                let shown = window(&list, selected, budget, palette());
                assert!(
                    shown.len() <= budget.max(1) && shown.len() <= count.max(budget),
                    "{count} options, {budget} rows, selected {selected}: {} rows",
                    shown.len()
                );
                let selected_text = format!("  option {selected}");
                assert!(
                    texts(&shown).contains(&selected_text),
                    "{count} options, {budget} rows: the selected option {selected} is drawn: {:?}",
                    texts(&shown)
                );
                if budget < count {
                    assert!(
                        texts(&shown).iter().any(|line| line.contains("more")) || budget == 1,
                        "{count} options, {budget} rows: what is hidden is said: {:?}",
                        texts(&shown)
                    );
                }
            }
        }
    }
}

#[test]
fn an_approval_card_gets_its_rows_after_the_input_and_the_rule_at_every_height() {
    // A card of nine rows waiting for an answer, in terminals of 3 to 12 rows: it takes what the input and the rule
    // leave, up to half the terminal (six rows at least); then the hint row from 8 rows, then the tail.
    // (rows, card, hint, tail)
    let table: [(u16, u16, u16, u16); 10] = [
        (3, 1, 0, 0),
        (4, 2, 0, 0),
        (5, 3, 0, 0),
        (6, 4, 0, 0),
        (7, 5, 0, 0),
        (8, 6, 0, 0),
        (9, 6, 1, 0),
        (10, 6, 1, 1),
        (11, 6, 1, 2),
        (12, 6, 1, 3),
    ];
    for (rows, card, hint, tail) in table {
        let shares = at(
            rows,
            Wants {
                composer: 1,
                card: 9,
                deciding: true,
                ..Wants::default()
            },
        );
        assert_eq!(
            (
                shares.status,
                shares.composer,
                shares.card,
                shares.hint,
                shares.tail
            ),
            (1, 1, card, hint, tail),
            "{rows} rows"
        );
        assert_eq!(
            total(&shares),
            rows,
            "{rows} rows: every row is handed out once"
        );
    }
}

#[test]
fn a_ten_line_input_keeps_five_rows_at_most_and_leaves_the_second_row_to_the_menu() {
    // (rows, input rows) for a text of ten lines: all but the rule and one free row, up to five.
    let table: [(u16, u16); 10] = [
        (3, 1),
        (4, 2),
        (5, 3),
        (6, 4),
        (7, 5),
        (8, 5),
        (9, 5),
        (10, 5),
        (11, 5),
        (12, 5),
    ];
    for (rows, input) in table {
        let shares = at(
            rows,
            Wants {
                composer: 10,
                ..menu(4)
            },
        );
        assert_eq!((shares.status, shares.composer), (1, input), "{rows} rows");
        assert!(
            shares.menu.options >= 1,
            "{rows} rows: the selected option keeps a row: {shares:?}"
        );
        assert_eq!(total(&shares), rows, "{rows} rows");
    }
}

#[test]
fn the_line_that_says_rows_are_above_comes_after_the_card_and_before_the_rest() {
    let wants = Wants {
        composer: 1,
        above: 12,
        ..Wants::default()
    };
    // Three rows: the input, the rule and the one line that says there is more above.
    let three = at(3, wants);
    assert_eq!((three.status, three.composer, three.note), (1, 1, 1));
    assert_eq!(three.hint + three.tail, 0);
    // Under three rows only the input stands, and nothing else is drawn.
    assert_eq!(at(2, wants).note, 0);
    // With none above there is no line, and a terminal of any height hands out the row it would have used otherwise.
    for rows in 3..=12 {
        let quiet = at(rows, Wants { above: 0, ..wants });
        assert_eq!(quiet.note, 0, "{rows} rows: nothing above, no line");
        assert_eq!(
            total(&at(rows, wants)),
            rows,
            "{rows} rows: all rows are handed out"
        );
    }
    // A waiting card keeps what it needs first, then the line, then the running tools.
    let busy = Wants {
        composer: 1,
        card: 3,
        deciding: true,
        tools: 2,
        above: 5,
        ..Wants::default()
    };
    let five = at(5, busy);
    assert_eq!((five.card, five.note, five.tools), (3, 0, 0), "{five:?}");
    let six = at(6, busy);
    assert_eq!((six.card, six.note, six.tools), (3, 1, 0), "{six:?}");
    let eight = at(8, busy);
    assert_eq!(
        (eight.card, eight.note, eight.tools),
        (3, 1, 2),
        "{eight:?}"
    );
}

#[test]
fn the_line_that_says_rows_are_above_counts_them_once() {
    let plain = |lines: u16| above_line(lines, palette()).plain();
    assert_eq!(plain(1), "  ↑ 1 line above");
    assert_eq!(plain(18), "  ↑ 18 lines above");
    assert_eq!(above_rows(19, 15), 4, "what does not fit is what is above");
    assert_eq!(above_rows(6, 15), 0, "an answer that fits says nothing");
}

#[test]
fn a_span_of_taller_options_keeps_the_selected_one_and_never_outgrows_its_rows() {
    // Options of 1, 2 and 3 rows with and without a blank row between them (the session list's cards are 2 rows and a
    // gap), every count, budget and selection.
    for (rows, gap) in [(1, 0), (2, 0), (3, 0), (2, 1), (3, 1)] {
        let cell = Cell { rows, gap };
        for count in 1..=30usize {
            for budget in 1..=24usize {
                for selected in 0..count {
                    let got = span(count, selected, budget, cell);
                    let what = format!(
                        "{count} options of {rows} rows and a gap of {gap} in {budget}, selected {selected}: {got:?}"
                    );
                    assert!(
                        (got.first..got.first + got.shown).contains(&selected),
                        "{what}: the selected option is shown"
                    );
                    let lines = usize::from(got.above > 0) + usize::from(got.below > 0);
                    let used = got.shown * rows + (got.shown - 1) * gap + lines;
                    if budget >= rows {
                        assert!(used <= budget, "{what}: {used} rows");
                    }
                    if budget + gap >= count * (rows + gap) {
                        assert_eq!(
                            (got.shown, got.above, got.below),
                            (count, 0, 0),
                            "{what}: all of them fit, so nothing is said"
                        );
                    } else if budget > rows {
                        assert!(lines > 0, "{what}: what is hidden is said");
                        // Counted once on each side, except the one line a two-option budget has for both.
                        assert!(
                            got.above + got.shown + got.below == count
                                || (got.above == 0 && got.shown == 1 && got.below == count - 1),
                            "{what}: every option is shown or counted"
                        );
                        // No room is left that another option would have fitted in.
                        let spare = budget - used;
                        assert!(
                            spare < rows + gap || got.shown + got.above + got.below != count,
                            "{what}: {spare} rows are left over"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_span_with_one_row_an_option_is_what_a_window_draws() {
    let list = options(30);
    for budget in 0..=34usize {
        for selected in 0..30usize {
            let shown = span(30, selected, budget, Cell::LINE);
            let drawn = lines(shown, palette(), |at| {
                list.get(at).cloned().unwrap_or_else(Line::new)
            });
            assert_eq!(
                texts(&drawn),
                texts(&window(&list, selected, budget, palette())),
                "{budget} rows, selected {selected}"
            );
        }
    }
}

#[test]
fn the_thinking_rows_yield_first_before_the_card_the_input_the_rule_and_the_tools() {
    // A thought shown whole wants a head row and ten rows of text; the terminal's height caps it first (four rows of
    // text at 24 rows, two at 12, none at 6), and it gets them with nothing else on screen.
    for (rows, text_rows) in [(40u16, 10u16), (24, 4), (12, 2), (6, 0)] {
        let wants = Wants {
            rows,
            composer: 1,
            reasoning: u16::try_from(1 + crate::cards::thought_room(rows)).unwrap_or(1),
            ..Wants::default()
        };
        let shares = share(&wants);
        assert_eq!(
            shares.reasoning,
            1 + text_rows,
            "{rows} rows: the head and the room the height leaves"
        );
        assert_eq!(
            total(&shares),
            rows,
            "{rows} rows: every row is handed out once"
        );
    }
    // At 12 rows with everything else on screen, the thought loses its rows before any of them: the status rule, the
    // three input rows, the card's six (half of 12) and two tool rows fill twelve, and the thought, the queue and the
    // hint row get none.
    let crowded = Wants {
        rows: 12,
        composer: 3,
        card: 8,
        tools: 2,
        reasoning: 11,
        queued: 2,
        ..Wants::default()
    };
    let shares = share(&crowded);
    assert_eq!(
        (
            shares.status,
            shares.composer,
            shares.card,
            shares.tools,
            shares.queued,
            shares.hint,
            shares.reasoning,
            shares.tail
        ),
        (1, 3, 6, 2, 0, 0, 0, 0),
        "the thought yields first: {shares:?}"
    );
    // With three rows more than the rest takes, the thought has its head row alone: the queue's two rows and the hint
    // row are ahead of it in the order.
    let mut room_for_one = crowded;
    room_for_one.card = 2;
    let shares = share(&room_for_one);
    assert_eq!(
        (
            shares.card,
            shares.tools,
            shares.queued,
            shares.hint,
            shares.reasoning
        ),
        (2, 2, 2, 1, 1),
        "the head row is the thought's last row: {shares:?}"
    );
}
