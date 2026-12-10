//! The script format: the worked example of design §15.3, every directive, and one test a named error with its line.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use super::{Input, Place, Run, Script, ScriptError, ScriptLine, parse as parse_file};

/// The file the test scripts are said to be of.
const FILE: &str = "s.txt";

/// `text` read as the script file [`FILE`].
fn parse(text: &str) -> Result<Script, ScriptError> {
    parse_file(Path::new(FILE), text)
}

/// The place of a run on line `number` of [`FILE`], with `cancel_after` deltas named before it.
fn line(number: usize, cancel_after: Option<u32>) -> Place {
    Place::Line(Box::new(ScriptLine {
        script: PathBuf::from(FILE),
        number,
        cancel_after: cancel_after.and_then(NonZeroU32::new),
    }))
}

const M0: &str = "\
# tests/scripts/m0.txt: the M0 script (design §15.3).
system You are terse. Answer in one sentence.
user Name one primary colour.
user Name a second one.
cancel 3
user Describe the sea in three sentences.
resume
user Thank you.
";

fn user(number: usize, text: &str, cancel_after: Option<u32>) -> Run {
    Run {
        at: line(number, cancel_after),
        input: Input::User(text.to_owned()),
    }
}

/// The error a script gives, which the test expects.
fn refused(text: &str) -> ScriptError {
    match parse(text) {
        Err(error) => error,
        Ok(script) => panic!("expected an error, got {script:?}"),
    }
}

#[test]
fn the_m0_script_is_five_runs_with_the_cancel_on_the_third() {
    let script = parse(M0).expect("the worked example parses");
    assert_eq!(
        script.system.as_deref(),
        Some("You are terse. Answer in one sentence."),
        "the system text"
    );
    assert!(script.settings.is_none(), "no settings line");
    assert_eq!(
        script.runs,
        vec![
            user(3, "Name one primary colour.", None),
            user(4, "Name a second one.", None),
            user(6, "Describe the sea in three sentences.", Some(3)),
            Run {
                at: line(7, None),
                input: Input::Resume,
            },
            user(8, "Thank you.", None),
        ],
        "line numbers count the comment line, and the cancel belongs to the run after it"
    );
}

#[test]
fn comments_blank_lines_and_carriage_returns_are_skipped_or_dropped() {
    let script = parse("\r\n   # an indented comment\r\n\r\nuser Hi\r\n").expect("parses");
    assert_eq!(
        script.runs,
        vec![user(4, "Hi", None)],
        "a CRLF script reads as an LF one"
    );
}

#[test]
fn the_text_runs_to_the_end_of_the_line_keeping_its_blanks_and_its_hash() {
    let script = parse("user   keep  two  spaces # not a comment  \n").expect("parses");
    assert_eq!(
        script.runs,
        vec![user(1, "keep  two  spaces # not a comment  ", None)],
        "the blanks after the word go, the rest stays"
    );
    let tabbed = parse("user\tafter a tab\n").expect("parses");
    assert_eq!(
        tabbed.runs,
        vec![user(1, "after a tab", None)],
        "a tab separates as a blank does"
    );
}

#[test]
fn backslash_n_is_a_newline_and_a_double_backslash_is_one_backslash() {
    let script = parse("system a\\nb\nuser C:\\\\dir\\nnext\n").expect("parses");
    assert_eq!(script.system.as_deref(), Some("a\nb"), "system");
    assert_eq!(script.runs, vec![user(2, "C:\\dir\nnext", None)], "user");
}

#[test]
fn a_cancel_belongs_to_the_next_run_even_a_resume() {
    let script = parse("user a\ncancel 2\nresume\nuser b\n").expect("parses");
    let cancels: Vec<Option<u32>> = script
        .runs
        .iter()
        .map(|run| run.at.cancel_after().map(NonZeroU32::get))
        .collect();
    assert_eq!(
        cancels,
        [None, Some(2), None],
        "only the resume is cancelled"
    );
}

#[test]
fn settings_are_a_json_object_kept_as_written() {
    let script = parse("settings {\"enable_thinking\": false}\nuser hi\n").expect("parses");
    let settings = script.settings.expect("the settings line is kept");
    assert_eq!(
        settings.as_json(),
        "{\"enable_thinking\": false}",
        "the bytes as written, not re-rendered"
    );
}

fn assert_named(text: &str, name: &str, line: Option<usize>, shown: &str) {
    let error = refused(text);
    assert_eq!(error.name(), name, "{text:?}: the name");
    assert_eq!(error.line(), line, "{text:?}: the line");
    assert_eq!(
        error.to_string(),
        shown,
        "{text:?}: the text a person reads"
    );
}

#[test]
fn an_unknown_directive_names_the_word_and_the_directives() {
    assert_named(
        "user a\nusr b\n",
        "unknown_directive",
        Some(2),
        "unknown_directive: line 2: `usr` is not a directive — the directives are system, settings, user, cancel and resume (tongs run --help)",
    );
    assert_eq!(
        refused("User hi\n").name(),
        "unknown_directive",
        "the words are lowercase"
    );
}

#[test]
fn a_directive_without_its_text_is_refused_at_its_line() {
    for (text, directive) in [
        ("user\n", "user"),
        ("# c\nuser   \n", "user"),
        ("system\nuser a\n", "system"),
        ("settings\nuser a\n", "settings"),
    ] {
        let error = refused(text);
        assert_eq!(error.name(), "missing_text", "{text:?}");
        assert_eq!(
            error.what(),
            format!("`{directive}` has no text"),
            "{text:?}"
        );
    }
    assert_named(
        "# c\nuser\n",
        "missing_text",
        Some(2),
        "missing_text: line 2: `user` has no text — write the text after the word, on the same line",
    );
}

#[test]
fn system_and_settings_must_come_once_before_the_first_run() {
    assert_named(
        "user a\nsystem late\n",
        "system_out_of_place",
        Some(2),
        "system_out_of_place: line 2: `system` comes after a user or resume line — move `system` above the first user line",
    );
    assert_named(
        "system a\nsystem b\nuser c\n",
        "system_out_of_place",
        Some(2),
        "system_out_of_place: line 2: `system` was already given — keep one `system` line",
    );
    assert_named(
        "user a\nsettings {}\n",
        "settings_out_of_place",
        Some(2),
        "settings_out_of_place: line 2: `settings` comes after a user or resume line — move `settings` above the first user line",
    );
    assert_named(
        "settings {}\nsettings {}\nuser a\n",
        "settings_out_of_place",
        Some(2),
        "settings_out_of_place: line 2: `settings` was already given — keep one `settings` line",
    );
}

#[test]
fn settings_that_are_not_a_json_object_are_refused_with_the_cause() {
    for text in [
        "settings [1]\nuser a\n",
        "settings nope\nuser a\n",
        "settings {\"a\":\nuser a\n",
    ] {
        let error = refused(text);
        assert_eq!(error.name(), "bad_settings", "{text:?}");
        assert_eq!(error.line(), Some(1), "{text:?}");
        assert!(
            error.to_string().ends_with(
                "— write the object on one line, e.g. settings {\"enable_thinking\": false}"
            ),
            "{error}"
        );
    }
}

#[test]
fn a_cancel_needs_a_count_of_one_or_more() {
    for given in ["", "0", "-1", "two", "3 now", "2.5"] {
        let error = refused(&format!("cancel {given}\nuser a\n"));
        assert_eq!(error.name(), "bad_cancel", "{given:?}");
        assert_eq!(error.line(), Some(1), "{given:?}");
    }
    assert_named(
        "cancel x\nuser a\n",
        "bad_cancel",
        Some(1),
        "bad_cancel: line 1: `cancel x` is not a count of 1 or more — write the number of deltas, e.g. cancel 3",
    );
}

#[test]
fn a_cancel_with_no_run_after_it_is_refused_at_the_cancel() {
    assert_named(
        "user a\ncancel 3\n",
        "cancel_without_run",
        Some(2),
        "cancel_without_run: line 2: this `cancel` has no user or resume line after it — put a user or resume line after it, or remove it",
    );
    assert_eq!(
        refused("cancel 1\ncancel 2\nuser a\n").line(),
        Some(1),
        "the first of two cancels in a row"
    );
}

#[test]
fn a_resume_needs_a_user_line_before_it_and_takes_no_text() {
    assert_named(
        "resume\nuser a\n",
        "resume_first",
        Some(1),
        "resume_first: line 1: `resume` comes before any user line, so nothing can be sent again — put a user line first",
    );
    assert_named(
        "user a\nresume now\n",
        "resume_takes_nothing",
        Some(2),
        "resume_takes_nothing: line 2: `resume` takes no text, got `now` — write `resume` alone on its line",
    );
}

#[test]
fn a_bad_escape_names_the_character_and_the_two_that_are_allowed() {
    assert_named(
        "user a\\tb\n",
        "bad_escape",
        Some(1),
        "bad_escape: line 1: `\\t` is not an escape — write \\n for a newline and \\\\ for a backslash",
    );
    assert_eq!(
        refused("user a\\").name(),
        "trailing_backslash",
        "a backslash ends the line"
    );
    assert_eq!(
        refused("system a\\x\nuser b\n").name(),
        "bad_escape",
        "system reads escapes too"
    );
}

#[test]
fn a_script_that_runs_nothing_is_refused_without_a_line() {
    for text in ["", "\n\n", "# only a comment\n", "system s\n"] {
        assert_named(
            text,
            "empty_script",
            None,
            "empty_script: the script has no user or resume line — add a line such as `user Hello`",
        );
    }
}

#[test]
fn the_first_error_in_line_order_wins() {
    let error = refused("usr a\nuser\ncancel x\n");
    assert_eq!(
        (error.name(), error.line()),
        ("unknown_directive", Some(1)),
        "line 1 before lines 2 and 3"
    );
}

#[test]
fn every_directive_in_the_table_parses_and_every_parsed_word_is_in_the_table() {
    use super::DIRECTIVES;
    let samples = [
        ("system", "system s\nuser u\n"),
        ("settings", "settings {}\nuser u\n"),
        ("user", "user u\n"),
        ("cancel", "cancel 1\nuser u\n"),
        ("resume", "user u\nresume\n"),
    ];
    assert_eq!(
        DIRECTIVES.len(),
        samples.len(),
        "the table and the samples name the same directives"
    );
    for (word, sample) in samples {
        assert!(
            DIRECTIVES.iter().any(|(name, _, _)| *name == word),
            "{word} is in the table"
        );
        assert!(parse(sample).is_ok(), "{word}: {sample:?} parses");
    }
}

#[test]
fn a_prompt_is_a_script_of_one_run_that_comes_from_the_prompt_and_asks_nothing_of_the_file_format()
{
    // The text is the user's turn as it is: a `#`, a backslash and a directive word in it mean nothing.
    let text = "# not a comment\nuser \\n system x";
    let script = Script::prompt(text.to_owned(), Some("House rules.".to_owned()));
    assert_eq!(
        script,
        Script {
            system: Some("House rules.".to_owned()),
            settings: None,
            runs: vec![Run {
                at: Place::Prompt,
                input: Input::User(text.to_owned()),
            }],
        }
    );
}

#[test]
fn only_a_line_of_a_script_can_carry_a_cancel() {
    let script = parse("cancel 3\nuser a\nuser b\n").expect("parses");
    let after: Vec<Option<u32>> = script
        .runs
        .iter()
        .map(|run| run.at.cancel_after().map(NonZeroU32::get))
        .collect();
    assert_eq!(
        after,
        [Some(3), None],
        "the cancel belongs to the run after it"
    );
    assert_eq!(
        Place::Prompt.cancel_after(),
        None,
        "a prompt has no cancel to name"
    );
}

#[test]
fn a_run_says_where_it_comes_from_as_one_value_a_file_and_line_or_the_prompt() {
    let script = parse("user a\n\nuser b\n").expect("parses");
    let says: Vec<String> = script.runs.iter().map(|run| run.at.to_string()).collect();
    assert_eq!(
        says,
        ["script s.txt, line 1", "script s.txt, line 3"],
        "every run of a script file carries the file it was read from, and its own line"
    );
    assert_eq!(Place::Prompt.to_string(), "the prompt");
    assert_eq!(
        parse_file(Path::new("dir/other.txt"), "user a\n")
            .expect("parses")
            .runs
            .first()
            .map(|run| run.at.to_string()),
        Some("script dir/other.txt, line 1".to_owned()),
        "the name is the one the caller gave, as typed"
    );
}
