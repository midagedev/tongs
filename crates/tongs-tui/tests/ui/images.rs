//! What a person reads of an image: the card of a `read` that returned one (file, format, size in pixels and of the file,
//! on one line, no picture), the status line's count of the images the context figure does not hold, and the refusal of an
//! engine that takes none. The snapshots (`tool_image`, `tool_blind_image`) pin the whole screen at four sizes; these are
//! the sentences.

use super::scenes::{tool_blind_image, tool_image};
use super::snapshots::play_with;
use tongs_tui::Motion;

/// The scene's text, scrollback and screen, at `cols` × `rows`.
fn text(msgs: &[tongs_tui::Msg], cols: u16, rows: u16) -> String {
    play_with(msgs, cols, rows, Motion::Full)
        .term
        .all_lines()
        .join("\n")
}

#[test]
fn a_read_that_returned_a_picture_is_one_line_of_file_format_size_and_bytes() {
    let screen = text(&tool_image(), 100, 30);
    let row = screen
        .lines()
        .find(|row| row.contains("shot.png"))
        .unwrap_or_else(|| panic!("the call's row:\n{screen}"));
    assert!(
        row.contains("✓") && row.contains("read shot.png") && row.contains("png 1280x800 · 94 KiB"),
        "done, the file, then the format, the pixels and the size of the file on the one line: {row}"
    );
    assert!(
        !screen.contains("iVBOR") && !screen.contains("data:image"),
        "no byte of the picture reaches the screen:\n{screen}"
    );
}

#[test]
fn the_status_line_says_how_many_images_the_figure_does_not_count_and_who_counts_them() {
    let wide = text(&tool_image(), 100, 30);
    assert!(
        wide.contains("+1 image (counted by the engine)"),
        "the whole form where the line has room:\n{wide}"
    );
    let narrow = text(&tool_image(), 80, 24);
    assert!(
        narrow.contains("+1 image"),
        "at least the number where it has less:\n{narrow}"
    );
}

#[test]
fn an_engine_that_takes_no_images_is_a_failed_row_with_the_file_the_reason_and_a_way_on() {
    // The rows wrap at the screen's width: what is read is the words, whatever the line breaks do.
    let screen = text(&tool_blind_image(), 100, 30)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        screen.contains("cannot_see"),
        "the row names the failure:\n{screen}"
    );
    assert!(
        screen.contains("shot.png is a png image, 1280×800, 94 KiB")
            && screen.contains("vision false, declared by /props"),
        "the text under it says what the file is and where the verdict came from:\n{screen}"
    );
    assert!(
        screen.contains("ask for an engine that takes images"),
        "and what to do:\n{screen}"
    );
    assert!(
        !screen.contains("✓ read shot.png"),
        "a refusal is not a check:\n{screen}"
    );
}
