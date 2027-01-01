use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

// WHY: `@` is a word of its own in every place, so a word that is not drawn has a name.
const PIECES: [&str; 40] = [
    "@ ",
    "@\n",
    "\n",
    "\n\n",
    "**@**",
    "*@ ",
    "_@_ ",
    "~~@~~",
    "`@`",
    "``",
    "```rs\n@ = 1;\n```\n",
    "```\n",
    "\n~~~\n@\n",
    "- @\n",
    "  - @\n",
    "1. @\n",
    "- [ ] @\n",
    "> @\n",
    "# @\n",
    "\n| @ | @ |\n|---|---|\n| @ | @ |\n",
    "| @ |\n",
    "[@](a/b.rs)",
    "![@](p.png)",
    "<b>@</b>",
    "https://x.io/a?b=1 ",
    "\n\n---\n",
    "\\*@",
    "    @\n",
    "한글은@ ",
    "👩‍👩‍👧@\t",
    "abcdefghijklmnopqrstuvwxyz@\r\n",
    "1) @\n",
    "1.\n",
    "> 1. @\n",
    "\t```\n\t```\n",
    "===\n",
    "# @ #\n",
    ">\n",
    "1. a long item of ten words that goes on @\n",
    "- a long item of ten words that goes on @\n",
];

const WIDTHS: [u16; 3] = [9, 20, 61];

fn written(order: &[usize]) -> (String, Vec<String>) {
    let mut text = String::new();
    let mut words = Vec::new();
    for part in order.iter().map(|at| PIECES[*at]) {
        for c in part.chars() {
            if c == '@' {
                let word = format!("Q{}", words.len());
                text.push_str(&word);
                words.push(word);
            } else {
                text.push(c);
            }
        }
    }
    (text, words)
}

// WHY: a fence that holds no line is not drawn, and neither is the language it names.
fn names_a_language(text: &str, word: &str) -> bool {
    text.lines()
        .filter(|line| line.len() - line.trim_start_matches(' ').len() < 4)
        .filter_map(|line| line.trim_start_matches(' ').strip_prefix("```"))
        .map(|behind| behind.trim_start_matches('`'))
        .any(|info| !info.contains('`') && info.contains(word))
}

type Found = BTreeMap<String, (usize, String)>;

fn judged(order: &[usize], found: &mut Found) {
    let (text, words) = written(order);
    let mut fault = |kind: String| {
        let entry = found.entry(kind).or_insert_with(|| (0, text.clone()));
        entry.0 += 1;
        if text.len() < entry.1.len() {
            entry.1.clone_from(&text);
        }
    };
    for width in WIDTHS {
        let whole = render_message(&text, layout(width, 40));
        if let Some(row) = whole.iter().find(|row| row.width() > width) {
            fault(format!("width {width}: a row of {}", row.width()));
        }
        let drawn: String = texts(&whole)
            .concat()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        if words
            .iter()
            .any(|word| !drawn.contains(word.as_str()) && !names_a_language(&text, word))
        {
            fault(format!("width {width}: a word is not drawn"));
        }
        // WHY: with fewer rows kept open a line is final before the one that changes its meaning (a table's) has come.
        for (sizes, budget) in [(&[1_usize][..], 4_u16), (&[3, 7, 2], 4), (&[1], 9)] {
            let streamed = stream_in_chunks(&text, sizes, layout(width, budget), false);
            if texts(&streamed) != texts(&whole) {
                fault(format!(
                    "width {width}: in parts of {sizes:?}, {budget} rows open, it is drawn otherwise"
                ));
            }
        }
    }
}

fn explored(depth: u32) -> (usize, Found) {
    let count = (1..=depth).map(|n| PIECES.len().pow(n)).sum::<usize>();
    let next = AtomicUsize::new(0);
    let total = Mutex::new(Found::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(1, std::num::NonZero::get) {
            scope.spawn(|| {
                let mut found = Found::new();
                loop {
                    let mut at = next.fetch_add(1, Ordering::Relaxed);
                    if at >= count {
                        break;
                    }
                    let mut length = 1;
                    while at >= PIECES.len().pow(length) {
                        at -= PIECES.len().pow(length);
                        length += 1;
                    }
                    let order: Vec<usize> = (0..length)
                        .map(|place| at / PIECES.len().pow(place) % PIECES.len())
                        .collect();
                    judged(&order, &mut found);
                }
                let mut all = total.lock().unwrap();
                for (kind, (times, text)) in found {
                    let entry = all.entry(kind).or_insert_with(|| (0, text.clone()));
                    entry.0 += times;
                    if text.len() < entry.1.len() {
                        entry.1 = text;
                    }
                }
            });
        }
    });
    (count, total.into_inner().unwrap())
}

fn hold(depth: u32) {
    let (count, found) = explored(depth);
    let told: Vec<String> = found
        .iter()
        .map(|(kind, (times, text))| format!("{times} x {kind}: {text:?}"))
        .collect();
    println!("{count} texts of up to {depth} pieces");
    assert!(told.is_empty(), "{count} texts\n{}", told.join("\n"));
}

#[test]
fn every_two_pieces_are_drawn_whole_within_the_width_and_the_same_in_parts() {
    hold(2);
}

#[test]
#[ignore = "longer texts"]
fn every_three_pieces_are_drawn_whole_within_the_width_and_the_same_in_parts() {
    hold(3);
}
