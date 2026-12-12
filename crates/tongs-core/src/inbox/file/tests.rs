use super::*;
use crate::inbox::Cause;

fn line(from: &str, text: &str) -> Vec<u8> {
    Letter::new(crate::inbox::Sender::new(from).unwrap(), text)
        .unwrap()
        .line()
}

#[test]
fn whole_lines_are_read_in_order_with_the_position_after_each() {
    let mut window = line("a", "one");
    let first = window.len() as u64;
    window.extend(line("b", "two"));
    let items = lines_of(&window, Offset::new(100));
    assert_eq!(items.len(), 2, "two whole lines, two items");
    assert_eq!(
        items[0].end,
        Offset::new(100 + first),
        "the first ends where the second begins"
    );
    assert_eq!(items[0].bytes, first, "and its size counts its newline");
    assert_eq!(
        items[1].end,
        Offset::new(100 + window.len() as u64),
        "the second ends at the window's end"
    );
    assert_eq!(
        items[1].what.as_ref().unwrap().text(),
        "two",
        "in the order written"
    );
}

#[test]
fn a_line_without_its_newline_is_left_for_the_next_read() {
    let mut window = line("a", "one");
    let whole = window.len();
    window.extend(b"{\"from\":\"b\",\"te");
    let items = lines_of(&window, Offset::START);
    assert_eq!(items.len(), 1, "the line still being written is not taken");
    assert_eq!(
        items[0].end,
        Offset::new(whole as u64),
        "and the position stops before it"
    );
}

#[test]
fn a_bad_line_is_an_item_that_moves_the_position_past_it() {
    let mut window = b"not json\n".to_vec();
    window.extend(line("a", "ok"));
    let items = lines_of(&window, Offset::START);
    assert_eq!(
        items[0].what.as_ref().unwrap_err().cause(),
        Cause::NotAMessage,
        "refused by name"
    );
    assert_eq!(items[0].end, Offset::new(9), "and skipped");
    assert!(items[1].what.is_ok(), "the next good line is read");
}

#[test]
fn a_boundary_takes_at_most_the_pinned_number_of_lines() {
    let window: Vec<u8> = (0..PER_TURN + 5)
        .flat_map(|n| line("a", &n.to_string()))
        .collect();
    let items = lines_of(&window, Offset::START);
    assert_eq!(items.len(), PER_TURN, "the rest wait for the next boundary");
}

#[test]
fn a_window_with_no_line_end_is_one_line_over_the_bound() {
    let window = vec![b'x'; WINDOW];
    let items = lines_of(&window, Offset::START);
    assert_eq!(items.len(), 1, "one refusal");
    assert_eq!(
        items[0].what.as_ref().unwrap_err().cause(),
        Cause::TooLong,
        "named"
    );
    assert_eq!(
        items[0].end,
        Offset::new(WINDOW as u64),
        "and the window is skipped"
    );
    let short = vec![b'x'; WINDOW - 1];
    assert!(
        lines_of(&short, Offset::START).is_empty(),
        "a shorter tail with no line end is still being written"
    );
}
