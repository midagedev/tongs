use std::ffi::OsString;

use tongs_tui::Depth;

use super::Facts;

/// The facts of an environment holding `vars` and nothing else.
fn facts(vars: &[(&str, &str)]) -> Facts {
    let env = |name: &str| -> Option<OsString> {
        vars.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(*value))
    };
    Facts::read(&env)
}

/// Fails unless an environment holding `vars` gives `depth`, and is `dumb` or not.
#[track_caller]
fn row(vars: &[(&str, &str)], depth: Depth, dumb: bool, what: &str) {
    let facts = facts(vars);
    assert_eq!(facts.depth(), depth, "{what}: the depth of {vars:?}");
    assert_eq!(facts.dumb(), dumb, "{what}: dumb or not for {vars:?}");
}

#[test]
fn without_no_color_the_depth_follows_colorterm_then_term() {
    row(
        &[("TERM", "xterm-256color")],
        Depth::Ansi256,
        false,
        "256 colours by TERM",
    );
    row(
        &[("TERM", "screen-256color")],
        Depth::Ansi256,
        false,
        "the multiplexers' names say it too",
    );
    row(
        &[("TERM", "xterm")],
        Depth::Ansi16,
        false,
        "a plain xterm is 16 colours",
    );
    row(
        &[("TERM", "linux")],
        Depth::Ansi16,
        false,
        "the console is 16 colours",
    );
    row(
        &[("COLORTERM", "truecolor"), ("TERM", "xterm")],
        Depth::TrueColor,
        false,
        "COLORTERM=truecolor",
    );
    row(
        &[("COLORTERM", "24bit"), ("TERM", "xterm-256color")],
        Depth::TrueColor,
        false,
        "COLORTERM=24bit beats the 256 of TERM",
    );
    row(
        &[("TERM", "unknown")],
        Depth::Ansi16,
        false,
        "a name we do not know is drawn on as before, in 16 colours",
    );
}

#[test]
fn no_color_present_and_not_empty_means_no_colour_whatever_the_terminal_says() {
    let term = ("TERM", "xterm-256color");
    row(
        &[("NO_COLOR", "1"), term],
        Depth::NoColor,
        false,
        "NO_COLOR=1 turns colour off on a terminal that has it",
    );
    row(
        &[("NO_COLOR", "1"), ("COLORTERM", "truecolor"), term],
        Depth::NoColor,
        false,
        "and wins over what the terminal says of itself",
    );
    row(
        &[("NO_COLOR", "0"), term],
        Depth::NoColor,
        false,
        "the value does not matter: `0` is the word too",
    );
    row(
        &[("NO_COLOR", "no thanks"), term],
        Depth::NoColor,
        false,
        "any text is the word",
    );
    row(
        &[("NO_COLOR", ""), term],
        Depth::Ansi256,
        false,
        "empty is not the word: the terminal's own depth stands",
    );
    row(
        &[
            ("NO_COLOR", ""),
            ("COLORTERM", "truecolor"),
            ("TERM", "xterm"),
        ],
        Depth::TrueColor,
        false,
        "an empty NO_COLOR leaves COLORTERM alone",
    );
}

#[test]
fn a_terminal_with_no_name_or_the_name_dumb_has_no_colour_and_is_not_drawn_on() {
    row(
        &[],
        Depth::NoColor,
        true,
        "TERM unset is a terminal with no name",
    );
    row(
        &[("TERM", "")],
        Depth::NoColor,
        true,
        "TERM empty is the same",
    );
    row(
        &[("TERM", "dumb")],
        Depth::NoColor,
        true,
        "TERM=dumb is not drawn on",
    );
    row(
        &[("COLORTERM", "truecolor"), ("TERM", "dumb")],
        Depth::NoColor,
        true,
        "COLORTERM does not make a dumb terminal one with colour",
    );
    row(
        &[("NO_COLOR", "1"), ("TERM", "dumb")],
        Depth::NoColor,
        true,
        "dumb and NO_COLOR: both say none",
    );
}

#[cfg(unix)]
#[test]
fn a_value_that_is_not_text_still_counts_as_set() {
    use std::os::unix::ffi::OsStringExt as _;

    let not_text = OsString::from_vec(vec![0xff, 0xfe]);
    let env = |name: &str| -> Option<OsString> {
        match name {
            "NO_COLOR" | "TERM" => Some(not_text.clone()),
            _ => None,
        }
    };
    let facts = Facts::read(&env);
    assert!(
        facts.no_color,
        "a NO_COLOR that is not text is present and not empty"
    );
    assert!(
        !facts.dumb(),
        "a TERM that is not text is a terminal of some name, not an unset one"
    );
    assert_eq!(facts.depth(), Depth::NoColor, "and NO_COLOR wins");
}
