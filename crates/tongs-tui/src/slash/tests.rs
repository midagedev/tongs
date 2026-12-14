use super::*;

fn classify(text: &str) -> Line {
    classify_with(text, &[])
}

fn escaped(message: &str) -> String {
    escaped_with(message, &[])
}

fn message(text: &str) -> Line {
    Line::Message(text.to_owned())
}

#[test]
fn text_that_does_not_start_with_a_slash_is_a_message_as_typed() {
    for text in [
        "hello",
        "",
        " /help",
        "a /help",
        "\t/quit",
        "help /help",
        "  ",
    ] {
        assert_eq!(
            classify(text),
            message(text),
            "{text:?} does not begin with `/`, so it is for the model, unchanged"
        );
    }
}

/// The name of `command`: the inverse of [`Command::build`], on every variant.
fn name_of(command: &Command) -> Name {
    match command {
        Command::Help => Name::Help,
        Command::Sessions => Name::Sessions,
        Command::Tree => Name::Tree,
        Command::New => Name::New,
        Command::Edit => Name::Edit,
        Command::Compact => Name::Compact,
        Command::Thinking => Name::Thinking,
        Command::Model(_) => Name::Model,
        Command::Mode(_) => Name::Mode,
        Command::Mcp => Name::Mcp,
        Command::Memory => Name::Memory,
        Command::Todo(_) => Name::Todo,
        Command::Skills => Name::Skills,
        Command::Hooks(_) => Name::Hooks,
        Command::Stats => Name::Stats,
        Command::Config => Name::Config,
        Command::Set(_) => Name::Set,
        Command::Theme(_) => Name::Theme,
        Command::Inspect => Name::Inspect,
        Command::Quit => Name::Quit,
    }
}

#[test]
fn every_name_in_the_table_is_a_command_line_when_typed() {
    for name in Name::ALL {
        let typed = format!("/{}", name.word());
        let Line::Command(command) = classify(&typed) else {
            panic!("{typed} is in the table, so it is a command line, not a message or a refusal");
        };
        assert_eq!(
            name_of(&command),
            *name,
            "{typed} parses to its own command, not another row's"
        );
    }
}

#[test]
fn white_space_after_a_command_does_not_change_it() {
    assert_eq!(
        classify("/help  "),
        Line::Command(Command::Help),
        "trailing spaces are not an argument"
    );
    assert_eq!(
        classify("/help\n"),
        Line::Command(Command::Help),
        "a pasted command's closing line break is not a second line"
    );
    assert_eq!(
        classify("/help\n\n \n"),
        Line::Command(Command::Help),
        "nor are several"
    );
}

#[test]
fn a_path_is_a_message() {
    for text in [
        "/usr/bin",
        "/usr/bin is on the path",
        "/etc/hosts",
        "/model/foo",
        "/v2",
        "/a.b",
        "/a-b",
        "/ help",
        "/ is the root",
        "/help.",
        "/도움",
    ] {
        assert_eq!(
            classify(text),
            message(text),
            "{text:?}: the word after the slash is not only ASCII letters, so it is a path or text, sent as typed"
        );
    }
}

#[test]
fn a_lone_slash_names_no_command_and_is_refused_as_unknown() {
    assert_eq!(
        classify("/"),
        Line::Unknown {
            name: String::new(),
            near: None
        },
        "a slash with no word is a command line that names nothing, the line the hint row lists every command for"
    );
    assert_eq!(
        classify("/  \n"),
        Line::Unknown {
            name: String::new(),
            near: None
        },
        "its trailing white space is ignored"
    );
}

#[test]
fn a_word_of_letters_that_names_no_command_is_answered_by_name_and_never_sent() {
    assert_eq!(
        classify("/etc is wrong"),
        Line::Unknown {
            name: "etc".to_owned(),
            // RE-PIN(2026-12-12): was `None`. `/set` joined the table, and `etc` is two edits from `set` (insert `s`, delete
            // `c`), inside the two the offer allows. The line is still refused and never sent. FAIL-first: with `/set` out of
            // the table the earlier `None` comes back.
            near: Some("set")
        },
        "a command line of letters that is not in the table is refused, not sent to the model"
    );
}

#[test]
fn a_second_slash_sends_the_command_line_as_a_message() {
    assert_eq!(
        classify("//help"),
        message("/help"),
        "the escape drops one slash"
    );
    assert_eq!(
        classify("//etc is wrong"),
        message("/etc is wrong"),
        "it escapes a word that is no command too"
    );
    assert_eq!(
        classify("//model gpt"),
        message("/model gpt"),
        "with its argument"
    );
    assert_eq!(
        classify("//"),
        message("/"),
        "a lone slash is a command line (it names nothing), so `//` is how it is sent"
    );
}

#[test]
fn a_double_slash_that_needed_no_escape_is_sent_unchanged() {
    for text in ["//usr/bin", "// comment", "///help", "//v2", "//\n/help"] {
        assert_eq!(
            classify(text),
            message(text),
            "{text:?} is a message already; dropping a slash would alter what the person wrote"
        );
    }
}

#[test]
fn a_draft_of_several_lines_is_a_message_even_when_its_first_line_is_a_command() {
    for text in [
        "/quit\nand then",
        "/help\n/help",
        "/new\r\nx",
        "//help\nmore",
    ] {
        assert_eq!(
            classify(text),
            message(text),
            "{text:?} has more than one line: commands are one-line, so a draft is for the model, unchanged"
        );
    }
}

#[test]
fn an_argument_a_command_does_not_take_is_malformed() {
    assert_eq!(
        classify("/new now"),
        Line::Malformed {
            command: Name::New,
            why: Why::NoArgument
        },
        "/new takes no argument, and is not run with one ignored"
    );
    assert_eq!(
        classify("/quit  please now"),
        Line::Malformed {
            command: Name::Quit,
            why: Why::NoArgument
        },
        "any amount of words after a command that takes none"
    );
}

#[test]
fn model_takes_no_word_or_one_and_never_two() {
    assert_eq!(
        classify("/model"),
        Line::Command(Command::Model(None)),
        "no argument asks what is in use"
    );
    let Line::Command(Command::Model(Some(word))) = classify("/model  fast-engine ") else {
        panic!("/model with one word is a command with that word as its argument");
    };
    assert_eq!(word.as_str(), "fast-engine", "the word as typed, unpadded");
    assert_eq!(
        classify("/model a b"),
        Line::Malformed {
            command: Name::Model,
            why: Why::OneWord("NAME")
        },
        "two words are not an engine's name"
    );
}

#[test]
fn names_are_exact_and_the_nearest_is_offered_within_two_edits() {
    assert_eq!(
        classify("/Help"),
        Line::Unknown {
            name: "Help".to_owned(),
            near: Some("help")
        },
        "a name in another case is unknown, and its own is offered"
    );
    assert_eq!(
        classify("/sesions"),
        Line::Unknown {
            name: "sesions".to_owned(),
            near: Some("sessions")
        },
        "one letter short"
    );
    assert_eq!(
        classify("/sesion"),
        Line::Unknown {
            name: "sesion".to_owned(),
            near: Some("sessions")
        },
        "two letters short is still near"
    );
    assert_eq!(
        classify("/sess"),
        Line::Unknown {
            name: "sess".to_owned(),
            // RE-PIN(2026-12-12): was `None`. `sess` is two edits from `set` (delete `s`, replace `s` by `t`). That `sessions` is
            // four edits away is unchanged: a prefix is still not a command line, and Tab is how it is written out.
            near: Some("set")
        },
        "a prefix is not a command line, and the nearest name within two edits is offered: Tab is how a prefix is written out"
    );
    assert_eq!(
        classify("/xyzzy"),
        Line::Unknown {
            name: "xyzzy".to_owned(),
            near: None
        },
        "nothing is near a word like this, so nothing is offered"
    );
}

#[test]
fn the_distance_counts_inserts_removals_and_replacements() {
    assert_eq!(distance("kitten", "sitting"), 3, "the textbook pair");
    assert_eq!(distance("", "abc"), 3, "all inserted");
    assert_eq!(distance("abc", ""), 3, "all removed");
    assert_eq!(distance("tree", "tree"), 0, "the same word");
}

#[test]
fn a_bare_slash_offers_every_command_and_letters_offer_those_they_start() {
    assert_eq!(
        offer("/"),
        Some(Offer::Names(Name::ALL.to_vec())),
        "a slash alone lists what can follow it"
    );
    // 2026-12-12: `/stats` was added to the table, so `/s` starts two names (`sessions` and `stats`); `/se` is the one
    // that starts `/sessions` alone, as `/s` did before. RE-PIN(2026-12-12): `/set` was added, so `/s` starts three names and
    // `/se` starts two (`sessions` and `set`); `/ses` is the one that starts `/sessions` alone. FAIL-first: with `/set` out of
    // the table the earlier lines come back.
    // RE-PIN(2026-12-13): `/skills` joined the table, so `/s` starts four names (`sessions`, `skills`, `stats`, `set`).
    assert_eq!(
        offer("/s"),
        Some(Offer::Names(vec![
            Name::Sessions,
            Name::Skills,
            Name::Stats,
            Name::Set,
        ])),
        "four commands start with s"
    );
    assert_eq!(
        offer("/se"),
        Some(Offer::Names(vec![Name::Sessions, Name::Set])),
        "two commands start with se"
    );
    assert_eq!(
        offer("/ses"),
        Some(Offer::Names(vec![Name::Sessions])),
        "one command starts with ses"
    );
    assert_eq!(
        offer("/ne"),
        Some(Offer::Names(vec![Name::New])),
        "one starts with ne"
    );
    assert_eq!(
        offer("/help"),
        Some(Offer::Names(vec![Name::Help])),
        "a whole word offers itself"
    );
}

#[test]
fn nothing_is_offered_for_text_that_is_not_a_slash_and_letters() {
    for text in [
        "", "help", "/help ", "/help x", "/usr/bin", "//", "/a1", " /h", "/\n",
    ] {
        assert_eq!(
            offer(text),
            None,
            "{text:?} is not a `/` and letters only, so the hint row says nothing about commands"
        );
    }
}

#[test]
fn an_offer_with_no_name_that_starts_it_is_the_nearest_or_nothing() {
    assert_eq!(
        offer("/sesions"),
        Some(Offer::DidYouMean(Name::Sessions)),
        "the nearest, when no name starts the letters"
    );
    assert_eq!(
        offer("/xyzzy"),
        None,
        "nothing starts it and nothing is near: the hint is silent, never a guess"
    );
}

#[test]
fn a_near_name_is_offered_from_three_letters_and_never_from_one_or_two() {
    // 2026-12-11: `/e` left this list: `/edit` is a command, so `/e` starts a name and offers it (the limit below is on
    // guesses, not on prefixes). `/x` is the one letter that starts no command that took its place. 2026-12-12:
    // `/me` left it the same way, for `/memory`; `/mx` takes its place: two letters, near `/mcp` and `/mode`, that start no
    // command.
    for typed in ["/x", "/w", "/mx", "/hx", "/zz"] {
        assert_eq!(
            offer(typed),
            None,
            "{typed:?}: one or two letters that start no command are within two edits of most names, and a name offered for them is a guess"
        );
    }
    assert_eq!(
        offer("/nwe"),
        Some(Offer::DidYouMean(Name::New)),
        "three letters are a word the person has mostly typed"
    );
    assert_eq!(
        offer("/ne"),
        Some(Offer::Names(vec![Name::New])),
        "two letters that start a name still offer it: the limit is on guesses, not on prefixes"
    );
    // The refusal after Enter has the whole word and keeps suggesting, as it did.
    assert_eq!(
        classify("/w"),
        Line::Unknown {
            name: "w".to_owned(),
            near: Some("new")
        },
        "after Enter the nearest name is still said"
    );
    assert_eq!(
        offer("/e"),
        Some(Offer::Names(vec![Name::Edit])),
        "a letter that starts a name offers it, as `/ne` offers /new"
    );
}

#[test]
fn tab_writes_out_exactly_one_name_and_only_that() {
    // 2026-12-12: `/stats` was added to the table, so `/s` starts two names and Tab has no one to choose; `/se` is the one
    // that starts `/sessions` alone, as `/s` did before.
    assert_eq!(
        completed("/s"),
        None,
        "two names start with s: Tab chooses none"
    );
    // RE-PIN(2026-12-12): `/set` was added, so `/se` starts two names; `/ses` is the one that completes to `/sessions`.
    assert_eq!(
        completed("/se"),
        None,
        "two names start with se, `sessions` and `set`: Tab chooses none"
    );
    assert_eq!(
        completed("/ses").as_deref(),
        Some("/sessions"),
        "one name starts with ses"
    );
    // 2026-12-11: `/mcp` was added to the table, so `/m` starts two names and Tab has no one to choose; `/mo` is the
    // one that starts `/model` alone, as `/m` did before. 2026-12-11 (permission modes): `/mode` was added, so `/m` starts
    // three names and `/mo` starts two (`model` and `mode`); `/model`, written out, is the one that still completes, to
    // `/model ` with the space an argument follows after. FAIL-first: with `/mode` out of the table these two lines of
    // the earlier pin come back.
    assert_eq!(
        completed("/m"),
        None,
        "three names start with m: Tab chooses none"
    );
    assert_eq!(
        completed("/mo"),
        None,
        "two names start with mo, `model` and `mode`: Tab chooses none"
    );
    assert_eq!(
        completed("/model").as_deref(),
        Some("/model "),
        "a command that takes an argument gets the space to type it after"
    );
    assert_eq!(
        completed("/"),
        None,
        "every command starts a bare slash: Tab has no one to choose"
    );
    assert_eq!(
        completed("/sessions"),
        None,
        "the name is already written out: no change to make"
    );
    assert_eq!(
        completed("/sesions"),
        None,
        "a near name is a suggestion, never written into the composer"
    );
    assert_eq!(completed("hello"), None, "text that is not a command line");
}

#[test]
fn the_hint_row_offers_names_only_for_text_that_enter_would_not_send_to_the_model() {
    for text in [
        "/",
        "/s",
        "/sessions",
        "/xyzzy",
        "/sesions",
        "/ne",
        "/Help",
        "/h",
    ] {
        if offer(text).is_some() {
            assert!(
                !matches!(classify(text), Line::Message(_)),
                "{text:?}: the hint row offers a name but Enter would send the text to the model"
            );
        }
    }
}

#[test]
fn the_table_is_well_formed() {
    let mut words = Vec::new();
    for name in Name::ALL {
        let word = name.word();
        assert!(
            shaped(word) == Some((word, "")) && word.chars().all(|c| c.is_ascii_lowercase()),
            "/{word} is typed as a slash and ASCII letters, in lower case, or the line rule could never reach it"
        );
        assert!(
            !words.contains(&word),
            "/{word} is in the table twice: one command is one row"
        );
        words.push(word);
        assert!(
            !name.help().is_empty() && !name.help().contains('\n'),
            "/{word} has a one-line help: `/help`, `docs/chat.md` and completion print it as a row"
        );
        assert!(
            !name.asks().is_empty(),
            "/{word} says what it asks of the chat: the docs print it"
        );
    }
}

// 2026-12-12: the README's table of the commands moved, whole, to `docs/chat.md`.
const CHAT_DOC: &str = include_str!("../../../../docs/chat.md");
const COMMANDS_DOC: &str = include_str!("../../../../docs/commands.md");

/// The command rows of the markdown tables in `text`: the cells of each row whose first cell is a command in code
/// (`/help`), without the backticks.
fn command_rows(text: &str) -> Vec<Vec<String>> {
    text.lines()
        .filter(|line| line.trim_start().starts_with("| `/"))
        .map(|line| {
            line.trim()
                .trim_matches('|')
                .split('|')
                .map(|cell| cell.trim().trim_matches('`').to_owned())
                .collect()
        })
        .collect()
}

/// Checks that `file`'s command rows are the table's: every command has its row with the cells `cells` gives, and no
/// row names a command the table lacks.
fn check_rows(file: &str, text: &str, cells: impl Fn(Name) -> Vec<String>) {
    let rows = command_rows(text);
    for name in Name::ALL {
        let usage = name.usage();
        let Some(row) = rows.iter().find(|row| row.first() == Some(&usage)) else {
            panic!(
                "{usage} is in the command table but has no row in {file}: add `| `{usage}` | {} |`",
                cells(*name).join(" | ")
            );
        };
        assert_eq!(
            row.get(1..).unwrap_or_default(),
            cells(*name).as_slice(),
            "{file}'s row for {usage} differs from the table's: the table is the one place a command's words are written"
        );
    }
    for row in &rows {
        let usage = row.first().cloned().unwrap_or_default();
        assert!(
            Name::ALL.iter().any(|name| name.usage() == usage),
            "{file} has a row for {usage}, which is not in the command table"
        );
    }
}

#[test]
fn the_chat_doc_lists_every_command_with_the_table_s_help() {
    check_rows("docs/chat.md", CHAT_DOC, |name| {
        vec![name.help().to_owned()]
    });
}

#[test]
fn the_commands_doc_lists_every_command_with_its_help_and_what_it_asks_of_the_chat() {
    check_rows("docs/commands.md", COMMANDS_DOC, |name| {
        vec![name.help().to_owned(), name.asks().to_owned()]
    });
}

/// Texts the composer can hold, for the escape's property: every string over a small alphabet up to a length (so no
/// case is one a person thought of), and the line rule's parts put together (a prefix of slashes or space, a word of the
/// table or not, an argument or none, a line break or none).
fn texts() -> Vec<String> {
    let alphabet = ['/', '!', 'a', '1', ' ', '\n'];
    let mut all = vec![String::new()];
    let mut layer = vec![String::new()];
    for _ in 0..5 {
        layer = layer
            .iter()
            .flat_map(|text| alphabet.iter().map(move |c| format!("{text}{c}")))
            .collect();
        all.extend(layer.iter().cloned());
    }
    let mut words: Vec<&str> = Name::ALL.iter().map(|name| name.word()).collect();
    words.extend(["Help", "etc", "usr/bin", "v2", "도움", "new/file.rs", ""]);
    for prefix in ["", "/", "//", "///", " /", " //", "x/", "!", " !", "!/"] {
        for word in &words {
            for tail in ["", " ", " arg", " a b", "\n", "\nx", " \n", "\r\n"] {
                all.push(format!("{prefix}{word}{tail}"));
            }
        }
    }
    all
}

#[test]
fn escaping_a_message_the_composer_can_send_sends_it_as_itself() {
    let mut sendable = 0;
    for typed in texts() {
        let Line::Message(message) = classify(&typed) else {
            continue;
        };
        sendable += 1;
        assert_eq!(
            classify(&escaped(&message)),
            Line::Message(message.clone()),
            "{typed:?} sends {message:?}: put back into the composer as {:?}, Enter sends it again as itself",
            escaped(&message)
        );
    }
    assert!(
        sendable > 1000,
        "the property was checked over many messages, not a few: {sendable}"
    );
}

#[test]
fn escaping_never_alters_a_message_that_needed_no_escape() {
    for text in texts() {
        if classify(&text) == message(&text) {
            assert_eq!(
                escaped(&text),
                text,
                "{text:?} is a message as it stands: the composer text that sends it is itself"
            );
        }
    }
}

#[test]
fn a_command_line_is_escaped_with_the_one_slash_the_line_rule_drops() {
    for (message, written) in [
        ("/new", "//new"),
        ("/new\n", "//new\n"),
        ("/etc is wrong", "//etc is wrong"),
        ("/help me debug this parser", "//help me debug this parser"),
        ("/Help", "//Help"),
        ("/", "//"),
        ("/usr/bin", "/usr/bin"),
        ("/v2 api", "/v2 api"),
        (" /new", " /new"),
        ("/new\nmore", "/new\nmore"),
        ("hello", "hello"),
        ("", ""),
    ] {
        assert_eq!(
            escaped(message),
            written,
            "the composer text that sends {message:?}"
        );
    }
}

#[test]
fn the_one_message_the_escape_cannot_write_is_one_the_composer_never_makes() {
    let universe = texts();
    let made: Vec<String> = universe
        .iter()
        .filter_map(|text| match classify(text) {
            Line::Message(message) => Some(message),
            Line::Command(_)
            | Line::Skill { .. }
            | Line::Unknown { .. }
            | Line::Malformed { .. }
            | Line::Shell(_)
            | Line::ShellRefused(_) => None,
        })
        .collect();
    let mut cannot = 0;
    for text in &universe {
        if classify(&escaped(text)) == message(text) {
            continue;
        }
        if text.starts_with('!') {
            // The other class: a `!` first is a shell line whatever follows. What goes back is the message with the one
            // space that makes it a message, never the text that would run.
            assert_eq!(
                escaped(text),
                format!(" {text}"),
                "{text:?} goes back with a space before its `!`"
            );
            assert_eq!(
                classify(&escaped(text)),
                message(&escaped(text)),
                "and that text is a message"
            );
            assert!(
                !made.contains(text),
                "{text:?} is one the composer never makes: a `!` first is a shell line"
            );
            continue;
        }
        cannot += 1;
        assert_eq!(
            escaped(text),
            *text,
            "{text:?} has no composer text that sends it, and is returned as it is"
        );
        assert_eq!(
            classify(text),
            message(text.strip_prefix('/').unwrap_or(text)),
            "{text:?} is `//` and a command-shaped word: the line rule takes one slash from it, whatever is put before"
        );
        assert!(
            !made.contains(text),
            "{text:?} is one the composer never makes, so no queue, history or edit that came from it holds one"
        );
    }
    assert!(cannot > 0, "the class exists: `//new` is in it");
}

#[test]
fn the_status_line_stands_beside_every_form_of_the_list_and_the_list_is_what_is_cut() {
    use crate::style::{Depth, Palette, Theme};
    let offer = offer("/").expect("a bare slash offers every command");
    let forms = rows::completion_forms(&offer, "/", Palette::new(Theme::Dark, Depth::TrueColor));
    let names = Name::ALL.len();
    assert_eq!(forms.len(), names, "one form for each count of names shown");
    assert!(
        forms.iter().all(|form| form.beside_status),
        "every form of the list stands beside the status line: {:?}",
        forms
            .iter()
            .map(|form| form.beside_status)
            .collect::<Vec<_>>()
    );
    // 2026-12-11, re-pinned: the pins of this test before it (49, then 55, and `beside_status` true only for the whole list
    // and the list less its last name) pinned a width and a count, not the property that matters: that the completion row
    // costs the status line nothing. The 55 was the list less `/quit` after `/mcp` joined the table; beside the 29-cell
    // status line it needs 55 + 29 + 2 = 86 columns, so on 80 the rule gave the status line a shorter form and the model
    // name vanished while the person typed `/`; the earlier re-pin from 49 to 55 only made the test agree. The property is
    // `view::tests::the_completion_row_never_costs_the_status_line_any_of_its_text`.
    // The widths below are still read here (one form for each count, longest first), and only that they shrink.
    let widths: Vec<u16> = forms.iter().map(|form| form.line.width()).collect();
    assert!(
        widths.windows(2).all(|pair| pair[0] > pair[1]),
        "each form is shorter than the one before it: {widths:?}"
    );
}

#[test]
fn a_line_that_starts_with_a_bang_is_a_shell_line_and_never_a_message() {
    for (typed, command) in [
        ("!ls", "ls"),
        ("! ls -la", "ls -la"),
        ("!ls -la   ", "ls -la"),
        ("!\tmake test", "make test"),
        ("!!", "!"),
        ("!echo $HOME > out.txt", "echo $HOME > out.txt"),
        ("!git log --oneline | head", "git log --oneline | head"),
        ("!/usr/bin/env true", "/usr/bin/env true"),
        ("!한글 출력", "한글 출력"),
    ] {
        assert_eq!(
            classify(typed),
            Line::Shell(command.to_owned()),
            "{typed:?} runs {command:?}, and nothing of it is a prompt"
        );
    }
}

#[test]
fn a_space_before_the_bang_is_an_ordinary_message() {
    for typed in [" !ls", "  !ls", "\t!ls", "x !ls", "hello !", " !"] {
        assert_eq!(
            classify(typed),
            message(typed),
            "{typed:?} does not begin with `!`, so it is for the model, unchanged"
        );
    }
}

#[test]
fn a_bang_with_no_command_and_a_draft_of_several_lines_are_refused_by_name() {
    for typed in ["!", "!  ", "! \t", "!\n", "!\n\n  "] {
        assert_eq!(
            classify(typed),
            Line::ShellRefused(ShellWhy::Empty),
            "{typed:?} names no command"
        );
    }
    for typed in ["!ls\nwhoami", "!ls\r\nwhoami", "! \nls", "!a\n\nb"] {
        assert_eq!(
            classify(typed),
            Line::ShellRefused(ShellWhy::ManyLines),
            "{typed:?} is several lines: it is neither run nor sent, whatever its first line is"
        );
    }
    assert_eq!(
        classify("!ls\n"),
        Line::Shell("ls".to_owned()),
        "the trailing line break of one line is white space after it, as for a command line"
    );
}

#[test]
fn a_message_that_starts_with_a_bang_goes_back_with_a_space_and_never_as_a_command() {
    for (message, written) in [
        ("!ls", " !ls"),
        ("!", " !"),
        ("!a\nb", " !a\nb"),
        ("hello", "hello"),
        (" !ls", " !ls"),
    ] {
        let back = escaped(message);
        assert_eq!(
            back, written,
            "the composer text that goes back for {message:?}"
        );
        assert!(
            matches!(classify(&back), Line::Message(_)),
            "{back:?} is a message, never a command to run"
        );
    }
}

#[test]
fn the_hint_row_offers_a_shell_line_for_a_bang_first_and_nothing_for_a_space_before_it() {
    assert_eq!(offer("!ls -la"), Some(Offer::Shell));
    assert_eq!(
        offer("! ls"),
        Some(Offer::Shell),
        "blanks before the command"
    );
    // 2026-12-11 (review finding): the hint says what Enter does, so it is shown only for a draft Enter would
    // run as a command. `!` alone and a draft of several lines are refused by name on Enter and run nothing; they were
    // offered "runs as a command" while they were typed.
    assert_eq!(offer("!"), None, "a bare ! names no command");
    assert_eq!(offer("!  "), None, "nor does a ! with blanks only");
    assert_eq!(
        offer("!ls\nmore"),
        None,
        "several lines are refused on Enter, so no hint says they run"
    );
    assert_eq!(offer(" !ls"), None, "a message");
    assert!(
        matches!(classify("hello\n!ls"), Line::Message(_)),
        "a `!` that does not start the draft is text of a message, never a command"
    );
    assert_eq!(
        completed("!ls"),
        None,
        "Tab writes out no command for a shell line"
    );
}

#[test]
fn skill_slash_invocation_supports_optional_text_hyphens_escape_and_builtin_precedence() {
    let skills = vec![
        SkillCommand {
            name: "commit".to_owned(),
            description: "Draft concise commits.".to_owned(),
        },
        SkillCommand {
            name: "lint-fix".to_owned(),
            description: "Run linters and fix warnings.".to_owned(),
        },
        SkillCommand {
            name: "help".to_owned(),
            description: "Clashes with built-in /help.".to_owned(),
        },
    ];
    assert_eq!(
        classify_with("/commit", &skills),
        Line::Skill {
            name: "commit".to_owned(),
            text: None,
        }
    );
    assert_eq!(
        classify_with("/lint-fix check tests/skills.rs", &skills),
        Line::Skill {
            name: "lint-fix".to_owned(),
            text: Some("check tests/skills.rs".to_owned()),
        }
    );
    // Built-in command always wins on a clash with a skill of the same name.
    assert_eq!(
        classify_with("/help", &skills),
        Line::Command(Command::Help),
        "built-in /help wins over a skill named help"
    );
    assert_eq!(
        classify_with("/help extra", &skills),
        Line::Malformed {
            command: Name::Help,
            why: Why::NoArgument,
        },
        "built-in /help still wins with extra text"
    );
    // Double slash escapes a skill name back to a plain message.
    assert_eq!(
        classify_with("//lint-fix", &skills),
        message("/lint-fix"),
        "escaped skill name sends as plain message"
    );
    assert_eq!(
        classify_with("//other-thing", &skills),
        message("//other-thing"),
        "double slash that is neither built-in nor loaded skill stays unchanged"
    );
}

#[test]
fn escaped_with_round_trips_loaded_skill_names_through_classify_with() {
    let skills = vec![
        SkillCommand {
            name: "audit".to_owned(),
            description: "Audit the repository.".to_owned(),
        },
        SkillCommand {
            name: "lint-fix".to_owned(),
            description: "Run linters and fix warnings.".to_owned(),
        },
    ];
    for text in [
        "/audit",
        "/audit check crates/tongs-core",
        "/lint-fix",
        "/lint-fix --all",
        "/help",
        "plain text",
    ] {
        let written = escaped_with(text, &skills);
        assert_eq!(
            classify_with(&written, &skills),
            message(text),
            "classify_with(escaped_with({text:?})) must stay the message (wrote {written:?})"
        );
    }
    assert_eq!(
        escaped_with("/audit", &skills),
        "//audit",
        "loaded skill name gets doubled leading slash when escaped"
    );
    assert_eq!(
        escaped_with("/lint-fix check", &skills),
        "//lint-fix check",
        "loaded hyphenated skill name with text gets doubled leading slash when escaped"
    );
}
