//! The command line: every accepted shape and every refusal, with the text a person reads.

use std::ffi::OsString;
use std::path::PathBuf;

use tongs_core::tools::AllPermit;

use super::{
    ArgError, CHAT_FLAGS, ChatArgs, Command, ConfigArgs, McpUse, Opening, Placing, ProjectFile,
    RUN_FLAGS, RunArgs, RunSource, Topic, Verb, missing_endpoint, parse,
};

fn words(line: &str) -> Vec<OsString> {
    line.split_whitespace().map(OsString::from).collect()
}

fn run(line: &str) -> Result<RunArgs, ArgError> {
    match parse(&words(line)) {
        Ok(Command::Run(args)) => Ok(args),
        Ok(other) => panic!("{line}: not a run: {other:?}"),
        Err(error) => Err(error),
    }
}

const MINIMAL: &str = "run --endpoint http://h:1 --script s.txt";

#[test]
fn the_smallest_run_has_an_endpoint_and_a_script_and_nothing_else() {
    let args = run(MINIMAL).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        args,
        RunArgs {
            endpoint: Some("http://h:1".to_owned()),
            source: RunSource::Script(PathBuf::from("s.txt")),
            engine: None,
            config: None,
            model: None,
            reuse: None,
            exclusive: false,
            state_dir: None,
            key_env: None,
            show: false,
            events: false,
        }
    );
}

#[test]
fn every_flag_is_read_in_both_value_forms() {
    let separate = "run --endpoint http://h:1 --script s.txt --engine e --config /c.json --model m \
                    --reuse live-append:8 --exclusive --state-dir /st --key-env KEY --show --events \
                    --no-project-file";
    let joined = "run --endpoint=http://h:1 --script=s.txt --engine=e --config=/c.json --model=m \
                  --reuse=live-append:8 --exclusive --state-dir=/st --key-env=KEY --show --events \
                  --no-project-file";
    let want = RunArgs {
        endpoint: Some("http://h:1".to_owned()),
        source: RunSource::Script(PathBuf::from("s.txt")),
        engine: Some("e".to_owned()),
        config: Some(PathBuf::from("/c.json")),
        model: Some("m".to_owned()),
        reuse: Some("live-append:8".to_owned()),
        exclusive: true,
        state_dir: Some(PathBuf::from("/st")),
        key_env: Some("KEY".to_owned()),
        show: true,
        events: true,
    };
    assert_eq!(
        run(separate).unwrap_or_else(|e| panic!("{e}")),
        want,
        "next-argument form"
    );
    assert_eq!(
        run(joined).unwrap_or_else(|e| panic!("{e}")),
        want,
        "`=` form"
    );
}

#[test]
fn flags_may_come_in_any_order() {
    let args =
        run("run --show --script s.txt --endpoint http://h:1").unwrap_or_else(|e| panic!("{e}"));
    assert!(args.show, "a switch first");
    assert_eq!(args.source, RunSource::Script(PathBuf::from("s.txt")));
}

#[test]
fn the_flag_table_and_the_parser_agree() {
    // Independent of the table: the flags the design names.
    let named: Vec<&str> = RUN_FLAGS.iter().map(|flag| flag.name).collect();
    assert_eq!(
        named,
        [
            "--endpoint",
            "--script",
            "--prompt",
            "--engine",
            "--config",
            "--model",
            "--reuse",
            "--exclusive",
            "--state-dir",
            "--key-env",
            "--show",
            "--events",
            "--no-project-file"
        ]
    );
    let switches: Vec<&str> = RUN_FLAGS
        .iter()
        .filter(|flag| flag.value.is_none())
        .map(|flag| flag.name)
        .collect();
    assert_eq!(
        switches,
        ["--exclusive", "--show", "--events", "--no-project-file"]
    );
}

#[test]
fn a_one_letter_form_is_a_dash_and_one_letter_and_belongs_to_one_flag_of_a_command() {
    let mut shorts = Vec::new();
    for verb in [Verb::Run, Verb::Chat, Verb::Sessions, Verb::Config] {
        let mut of_verb = Vec::new();
        for flag in verb.flags() {
            if let Some(short) = flag.short {
                let letters: Vec<char> = short.chars().collect();
                assert!(
                    matches!(letters.as_slice(), ['-', letter] if letter.is_ascii_lowercase()),
                    "{short}: a dash and one lowercase letter"
                );
                assert_ne!(short, "-h", "-h is the help's");
                of_verb.push(short);
                shorts.push((verb.word(), flag.name, short));
            }
        }
        let count = of_verb.len();
        of_verb.sort_unstable();
        of_verb.dedup();
        assert_eq!(
            of_verb.len(),
            count,
            "{}: a letter names one flag",
            verb.word()
        );
    }
    assert_eq!(
        shorts,
        [("run", "--prompt", "-p"), ("chat", "--continue", "-c")],
        "the one-letter forms there are"
    );
}

#[test]
fn a_value_may_start_with_one_dash_or_be_a_path() {
    let args = run("run --endpoint http://h:1 --script -odd-name.txt --model -m")
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        args.source,
        RunSource::Script(PathBuf::from("-odd-name.txt"))
    );
    assert_eq!(args.model.as_deref(), Some("-m"));
}

#[test]
fn a_value_that_starts_with_two_dashes_needs_the_equals_form() {
    assert_eq!(
        run("run --endpoint http://h:1 --model --script s.txt"),
        Err(ArgError::MissingValue {
            flag: "--model",
            value: "NAME"
        }),
        "the next flag is not a model's name"
    );
    let args = run("run --endpoint http://h:1 --script s.txt --model=--odd")
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(args.model.as_deref(), Some("--odd"), "`=` takes anything");
}

#[test]
fn a_run_with_neither_script_nor_prompt_names_both_flags_and_what_standard_input_does() {
    for line in ["run --endpoint http://h:1", "run", "run --show --events"] {
        let error = run(line).unwrap_err();
        assert_eq!(error, ArgError::NothingToRun, "{line}");
        let text = error.to_string();
        assert!(
            text.starts_with("nothing_to_run: ")
                && text.contains("--script FILE")
                && text.contains("-p TEXT")
                && text.contains("--prompt TEXT")
                && text.contains("standard input only goes with a prompt"),
            "{text}"
        );
    }
}

#[test]
fn a_run_without_an_endpoint_is_read_and_the_refusal_is_made_where_the_settings_are_known() {
    // The environment or an engine of the config file may give the address, so the parser cannot refuse it; the
    // refusal `missing_flag: --endpoint is required` is `missing_endpoint`'s, made by the command (`app`'s tests).
    let args = run("run --script s.txt").unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(args.endpoint, None);
    let error = missing_endpoint();
    assert_eq!(error.name(), "missing_flag");
    let text = error.to_string();
    assert!(
        text.starts_with("missing_flag: --endpoint is required — add `--endpoint URL`")
            && text.contains("$TONGS_ENDPOINT or the chosen engine"),
        "the refusal is the flag's own table entry, which says what else gives the address: {text}"
    );
}

#[test]
fn a_value_missing_at_the_end_is_missing_value() {
    assert_eq!(
        run("run --endpoint http://h:1 --script"),
        Err(ArgError::MissingValue {
            flag: "--script",
            value: "FILE"
        })
    );
}

#[test]
fn a_switch_with_a_value_a_repeated_flag_and_an_unknown_flag_are_refused() {
    assert_eq!(
        run("run --endpoint http://h:1 --script s.txt --show=yes"),
        Err(ArgError::UnexpectedValue { flag: "--show" })
    );
    assert_eq!(
        run("run --endpoint http://h:1 --endpoint http://h:2 --script s.txt"),
        Err(ArgError::RepeatedFlag { flag: "--endpoint" })
    );
    assert_eq!(
        run("run --endpoint http://h:1 --script s.txt --verbose"),
        Err(ArgError::UnknownFlag {
            verb: Verb::Run,
            flag: "--verbose".to_owned()
        })
    );
    assert_eq!(
        run("run --endpoint http://h:1 --script s.txt --verbose=1"),
        Err(ArgError::UnknownFlag {
            verb: Verb::Run,
            flag: "--verbose".to_owned()
        }),
        "the flag, not its value, is quoted"
    );
}

#[test]
fn a_prompt_where_a_flag_belongs_points_to_the_prompt_flag_and_the_script() {
    let error = run("run hello").unwrap_err();
    assert_eq!(error.name(), "unexpected_argument");
    let text = error.to_string();
    assert!(
        text.contains("`hello`")
            && text.contains("`-p TEXT`")
            && text.contains("`user TEXT`")
            && text.contains("--script FILE"),
        "{text}"
    );
    let long = "x".repeat(300);
    let error = run(&format!("run {long}")).unwrap_err();
    assert!(
        error.to_string().len() < 300,
        "a long argument is quoted at its start only: {error}"
    );
    assert!(error.to_string().contains('…'), "and says it was cut");
    assert_eq!(
        run("run -").unwrap_err().name(),
        "unexpected_argument",
        "a bare dash is not a flag"
    );
}

#[test]
fn no_arguments_and_an_unknown_command_say_what_to_type() {
    let none = parse(&[]).unwrap_err();
    assert_eq!(none, ArgError::NoCommand);
    assert_eq!(
        none.to_string(),
        "no_command: no command was given — type `tongs chat --endpoint URL`, `tongs run --endpoint URL --script FILE`, or `tongs --help`"
    );
    let unknown = parse(&words("chit")).unwrap_err();
    assert_eq!(
        unknown,
        ArgError::UnknownCommand {
            given: "chit".to_owned()
        }
    );
    assert!(
        unknown
            .to_string()
            .contains("the commands are `chat` and `run`"),
        "{unknown}"
    );
    assert_eq!(
        parse(&words("--endpoint http://h")).unwrap_err().name(),
        "unknown_command",
        "flags need a command first"
    );
}

#[test]
fn help_and_version_are_commands_in_their_own_right() {
    for word in ["--help", "-h", "help"] {
        assert_eq!(parse(&words(word)), Ok(Command::Help(Topic::Top)), "{word}");
    }
    for word in ["--version", "-V"] {
        assert_eq!(parse(&words(word)), Ok(Command::Version), "{word}");
    }
    assert_eq!(parse(&words("run --help")), Ok(Command::Help(Topic::Run)));
    assert_eq!(parse(&words("run -h")), Ok(Command::Help(Topic::Run)));
    assert_eq!(
        parse(&words("run --endpoint http://h --help")),
        Ok(Command::Help(Topic::Run)),
        "help wins wherever it stands, so a person who is lost can always ask"
    );
    let error = parse(&words("--help run")).unwrap_err();
    assert_eq!(error, ArgError::TooManyArguments { count: 2 });
    assert!(error.to_string().contains("2 arguments"), "{error}");
}

#[cfg(unix)]
#[test]
fn an_argument_that_is_not_utf8_is_a_refusal_not_a_panic() {
    use std::os::unix::ffi::OsStringExt;
    let bad = OsString::from_vec(vec![b'-', b'-', 0xff]);
    let mut line = words(MINIMAL);
    line.push(bad.clone());
    assert_eq!(
        run_os(&line).unwrap_err().name(),
        "not_unicode",
        "a flag position"
    );
    assert_eq!(
        parse(&[bad]).unwrap_err().name(),
        "unknown_command",
        "a command position is quoted lossily"
    );
    let mut line = words("run --endpoint");
    line.push(OsString::from_vec(vec![0xff, 0xfe]));
    line.extend(words("--script s.txt"));
    assert_eq!(
        run_os(&line).unwrap_err().name(),
        "not_unicode",
        "an endpoint value"
    );
}

#[cfg(unix)]
fn run_os(line: &[OsString]) -> Result<Command, ArgError> {
    parse(line)
}

#[cfg(unix)]
#[test]
fn a_script_path_may_be_any_bytes() {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut line = words("run --endpoint http://h:1 --script");
    line.push(OsString::from_vec(vec![b'a', 0xff]));
    match parse(&line) {
        Ok(Command::Run(RunArgs {
            source: RunSource::Script(path),
            ..
        })) => assert_eq!(path.as_os_str().as_bytes(), [b'a', 0xff]),
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_refusal_reads_name_what_dash_next_step() {
    let all = [
        ArgError::NoCommand,
        ArgError::UnknownCommand {
            given: "x".to_owned(),
        },
        ArgError::UnknownFlag {
            verb: Verb::Chat,
            flag: "--x".to_owned(),
        },
        ArgError::MissingFlag {
            flag: "--endpoint",
            value: "URL",
            about: "the server",
        },
        ArgError::MissingValue {
            flag: "--model",
            value: "NAME",
        },
        ArgError::UnexpectedValue { flag: "--show" },
        ArgError::RepeatedFlag { flag: "--show" },
        ArgError::UnexpectedArgument {
            verb: Verb::Run,
            given: "x".to_owned(),
        },
        ArgError::NothingToRun,
        ArgError::ConflictingFlags {
            first: "--session",
            second: "--new",
        },
        ArgError::NeedsFlag {
            flag: "--here",
            needs: "--session",
        },
        ArgError::TooManyArguments { count: 2 },
        ArgError::NotUnicode {
            what: "the value of --model".to_owned(),
        },
    ];
    let mut names = std::collections::BTreeSet::new();
    for error in &all {
        let text = error.to_string();
        let (name, rest) = text.split_once(": ").unwrap_or_default();
        assert_eq!(name, error.name(), "{text}");
        assert!(rest.contains(" — "), "{text}: a next step follows the dash");
        assert!(!text.contains('\n'), "{text}: one line");
        names.insert(name.to_owned());
    }
    assert_eq!(names.len(), all.len(), "each variant has its own name");
}

fn chat(line: &str) -> Result<ChatArgs, ArgError> {
    match parse(&words(line)) {
        Ok(Command::Chat(args)) => Ok(args),
        Ok(other) => panic!("{line}: not a chat: {other:?}"),
        Err(error) => Err(error),
    }
}

#[test]
fn a_bare_chat_is_a_new_session_in_the_current_directory_with_tools() {
    assert_eq!(
        chat("chat").unwrap_or_else(|error| panic!("{error}")),
        ChatArgs {
            endpoint: None,
            engine: None,
            config: None,
            opening: Opening::New,
            work: None,
            no_tools: false,
            mcp: McpUse::Listed,
            all: AllPermit::Withheld,
            theme: None,
            reduced_motion: false,
            model: None,
            reuse: None,
            exclusive: false,
            state_dir: None,
            key_env: None,
            project: ProjectFile::Read,
        },
        "every flag of chat is optional: the endpoint can come from the environment"
    );
}

#[test]
fn every_chat_flag_is_read() {
    let args = chat(
        "chat --endpoint http://h:1 --engine e --config /c.json --session 0a --work /w --no-tools --no-mcp --allow-all --theme light \
         --reduced-motion --model m --reuse whole --exclusive --state-dir /st --key-env KEY --no-project-file",
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        args,
        ChatArgs {
            endpoint: Some("http://h:1".to_owned()),
            engine: Some("e".to_owned()),
            config: Some(PathBuf::from("/c.json")),
            opening: Opening::Resume {
                id: "0a".to_owned(),
                placing: Placing::OnlyHere,
            },
            work: Some(PathBuf::from("/w")),
            no_tools: true,
            mcp: McpUse::Off,
            all: AllPermit::Granted,
            theme: Some("light".to_owned()),
            reduced_motion: true,
            model: Some("m".to_owned()),
            reuse: Some("whole".to_owned()),
            exclusive: true,
            state_dir: Some(PathBuf::from("/st")),
            key_env: Some("KEY".to_owned()),
            project: ProjectFile::Skip,
        },
        "each flag lands in its field"
    );
    let named: Vec<&str> = CHAT_FLAGS.iter().map(|flag| flag.name).collect();
    assert_eq!(
        named,
        [
            "--endpoint",
            "--engine",
            "--config",
            "--session",
            "--here",
            "--new",
            "--continue",
            "--work",
            "--no-tools",
            "--no-mcp",
            "--allow-all",
            "--no-project-file",
            "--theme",
            "--reduced-motion",
            "--model",
            "--reuse",
            "--exclusive",
            "--state-dir",
            "--key-env"
        ],
        "the table holds the flags read above, in the order --help lists them"
    );
}

#[test]
fn chat_refuses_a_session_and_new_together_and_a_prompt_on_the_command_line() {
    assert_eq!(
        chat("chat --session 0a --new"),
        Err(ArgError::ConflictingFlags {
            first: "--session",
            second: "--new",
        }),
        "a reopened session is not a new one"
    );
    let error = chat("chat hello").unwrap_err();
    assert_eq!(
        error,
        ArgError::UnexpectedArgument {
            verb: Verb::Chat,
            given: "hello".to_owned()
        },
        "a prompt is typed in the chat, not on the command line"
    );
    assert!(
        error.to_string().contains("type the prompt there"),
        "the next step says where the prompt goes: {error}"
    );
    assert_eq!(
        chat("chat --script s.txt"),
        Err(ArgError::UnknownFlag {
            verb: Verb::Chat,
            flag: "--script".to_owned()
        }),
        "run's flags are not chat's"
    );
    assert!(
        chat("chat --script s.txt")
            .unwrap_err()
            .to_string()
            .contains("`tongs chat --help`"),
        "the refusal points at chat's own help"
    );
    assert_eq!(
        parse(&words("chat --help")),
        Ok(Command::Help(Topic::Chat)),
        "chat has its own help"
    );
}

fn config(line: &str) -> Result<ConfigArgs, ArgError> {
    match parse(&words(line)) {
        Ok(Command::Config(args)) => Ok(args),
        Ok(other) => panic!("{line}: not a config: {other:?}"),
        Err(error) => Err(error),
    }
}

#[test]
fn a_bare_config_shows_the_file_and_each_flag_is_read_in_both_value_forms() {
    assert_eq!(
        config("config").unwrap_or_else(|error| panic!("{error}")),
        ConfigArgs::default()
    );
    let want = ConfigArgs {
        config: Some(PathBuf::from("/c.json")),
        engine: Some("e".to_owned()),
        init: false,
    };
    for line in [
        "config --config /c.json --engine e",
        "config --config=/c.json --engine=e",
    ] {
        assert_eq!(
            config(line).unwrap_or_else(|error| panic!("{line}: {error}")),
            want,
            "{line}"
        );
    }
    let init = config("config --init --config /c.json").unwrap_or_else(|error| panic!("{error}"));
    assert!(init.init && init.engine.is_none(), "{init:?}");
}

#[test]
fn init_with_an_engine_is_a_conflict_naming_both_flags_in_either_order() {
    for line in ["config --init --engine e", "config --engine e --init"] {
        let text = config(line).unwrap_err().to_string();
        assert!(
            text.starts_with("conflicting_flags: ")
                && text.contains("--init")
                && text.contains("--engine"),
            "{line}: {text}"
        );
    }
}

#[test]
fn config_takes_flags_only_and_names_the_word_it_refused() {
    let error = config("config extra").unwrap_err();
    assert!(
        matches!(&error, ArgError::UnexpectedArgument { verb: Verb::Config, given } if given == "extra"),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("`tongs config --init`"),
        "{error}"
    );
    let error = config("config --nope").unwrap_err();
    assert!(
        matches!(&error, ArgError::UnknownFlag { verb: Verb::Config, flag } if flag == "--nope"),
        "{error:?}"
    );
    let error = config("config --engine").unwrap_err();
    assert!(error.to_string().contains("--engine"), "{error}");
}

#[test]
fn engine_and_config_are_read_by_run_and_chat_and_a_missing_value_names_the_flag() {
    for line in ["run --script s.txt --engine", "run --script s.txt --config"] {
        let text = run(line).unwrap_err().to_string();
        assert!(
            text.contains(if line.ends_with("engine") {
                "--engine"
            } else {
                "--config"
            }),
            "{line}: {text}"
        );
    }
    let args = chat("chat --engine e --config /c.json").unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(args.engine.as_deref(), Some("e"));
    assert_eq!(args.config, Some(PathBuf::from("/c.json")));
    assert!(chat("chat --engine").is_err());
}

/// The arguments after `tongs`, each one word as given (a prompt has spaces in it).
fn parse_words(words: &[&str]) -> Result<Command, ArgError> {
    let line: Vec<OsString> = words.iter().map(OsString::from).collect();
    parse(&line)
}

/// The source of the run `words` ask for.
fn source_of(words: &[&str]) -> Result<RunSource, ArgError> {
    let command = parse_words(words)?;
    let Command::Run(args) = command else {
        panic!("{words:?}: not a run: {command:?}")
    };
    Ok(args.source)
}

#[test]
fn a_prompt_is_read_by_either_flag_in_either_value_form_with_its_spaces_and_newlines() {
    let want = Ok(RunSource::Prompt {
        text: "review this\nplease".to_owned(),
        project: ProjectFile::Read,
    });
    for words in [
        &["run", "-p", "review this\nplease"][..],
        &["run", "--prompt", "review this\nplease"],
        &["run", "-p=review this\nplease"],
        &["run", "--prompt=review this\nplease"],
    ] {
        assert_eq!(source_of(words), want, "{words:?}");
    }
    assert_eq!(
        source_of(&["run", "-p", ""]),
        Ok(RunSource::Prompt {
            text: String::new(),
            project: ProjectFile::Read,
        }),
        "an empty text is read: standard input may give the prompt; it is refused when it does not"
    );
}

#[test]
fn a_prompt_may_start_with_one_dash_but_two_dashes_need_the_equals_form() {
    assert_eq!(
        source_of(&["run", "-p", "-5 degrees"]),
        Ok(RunSource::Prompt {
            text: "-5 degrees".to_owned(),
            project: ProjectFile::Read,
        })
    );
    assert_eq!(
        source_of(&["run", "-p", "--version please"]),
        Err(ArgError::MissingValue {
            flag: "--prompt",
            value: "TEXT"
        }),
        "a forgotten value is not read as the next flag"
    );
    assert_eq!(
        source_of(&["run", "-p=--version please"]),
        Ok(RunSource::Prompt {
            text: "--version please".to_owned(),
            project: ProjectFile::Read,
        })
    );
}

#[test]
fn a_prompt_flag_without_its_text_is_a_missing_value_naming_the_long_flag() {
    for words in [&["run", "-p"][..], &["run", "--prompt"]] {
        assert_eq!(
            source_of(words),
            Err(ArgError::MissingValue {
                flag: "--prompt",
                value: "TEXT"
            }),
            "{words:?}"
        );
    }
}

#[test]
fn the_script_and_the_prompt_exclude_each_other_in_either_order_and_either_spelling() {
    for words in [
        &["run", "--script", "s.txt", "-p", "x"][..],
        &["run", "-p", "x", "--script", "s.txt"],
        &["run", "--prompt", "x", "--script=s.txt"],
    ] {
        assert_eq!(
            source_of(words),
            Err(ArgError::ConflictingFlags {
                first: "--script",
                second: "--prompt"
            }),
            "{words:?}"
        );
    }
    let text = ArgError::ConflictingFlags {
        first: "--script",
        second: "--prompt",
    }
    .to_string();
    assert!(
        text.starts_with("conflicting_flags: --script and --prompt exclude each other"),
        "{text}"
    );
}

#[test]
fn the_short_and_the_long_spelling_are_one_flag_so_both_together_are_a_repeat() {
    assert_eq!(
        source_of(&["run", "-p", "a", "--prompt", "b"]),
        Err(ArgError::RepeatedFlag { flag: "--prompt" })
    );
    assert_eq!(
        parse_words(&["chat", "-c", "--continue"]),
        Err(ArgError::RepeatedFlag { flag: "--continue" })
    );
}

#[test]
fn a_one_letter_form_belongs_to_its_own_command() {
    assert_eq!(
        parse_words(&["chat", "-p", "x"]),
        Err(ArgError::UnknownFlag {
            verb: Verb::Chat,
            flag: "-p".to_owned()
        }),
        "the prompt is run's"
    );
    assert_eq!(
        parse_words(&["run", "--script", "s.txt", "-c"]),
        Err(ArgError::UnknownFlag {
            verb: Verb::Run,
            flag: "-c".to_owned()
        }),
        "continuing is chat's"
    );
    assert_eq!(
        parse_words(&["run", "-pp", "x"]),
        Err(ArgError::UnknownFlag {
            verb: Verb::Run,
            flag: "-pp".to_owned()
        }),
        "no attached forms"
    );
}

#[test]
fn no_project_file_is_a_switch_of_run_and_chat_a_prompt_and_a_chat_read_it_by_default_and_a_script_never_does()
 {
    // Behaviour change (a script run no longer reads the project file; the first-hour review, 2026-12-10): a script run holds no choice about the file, and never reads it.
    let project = |words: &[&str]| match parse_words(words) {
        Ok(Command::Run(RunArgs {
            source: RunSource::Prompt { project, .. },
            ..
        })) => Some(project),
        Ok(Command::Run(RunArgs {
            source: RunSource::Script(_),
            ..
        })) => None,
        Ok(Command::Chat(args)) => Some(args.project),
        other => panic!("{words:?}: {other:?}"),
    };
    assert_eq!(project(&["run", "-p", "x"]), Some(ProjectFile::Read));
    assert_eq!(
        project(&["run", "-p", "x", "--no-project-file"]),
        Some(ProjectFile::Skip)
    );
    assert_eq!(project(&["chat"]), Some(ProjectFile::Read));
    assert_eq!(
        project(&["chat", "--no-project-file"]),
        Some(ProjectFile::Skip)
    );
    assert_eq!(
        project(&["run", "--script", "s.txt"]),
        None,
        "a script's source has no project file policy to hold"
    );
    assert_eq!(
        project(&["run", "--script", "s.txt", "--no-project-file"]),
        None,
        "the switch is accepted with a script and changes nothing"
    );
    assert_eq!(
        parse_words(&["run", "-p", "x", "--no-project-file=1"]),
        Err(ArgError::UnexpectedValue {
            flag: "--no-project-file"
        })
    );
    assert!(
        matches!(
            parse_words(&["sessions", "--no-project-file"]),
            Err(ArgError::UnknownFlag { .. })
        ),
        "the other commands start no session"
    );
}

#[test]
fn continue_is_the_opening_of_either_spelling_and_excludes_a_session_and_new() {
    for line in ["chat --continue", "chat -c"] {
        assert_eq!(
            chat(line).unwrap_or_else(|error| panic!("{error}")).opening,
            Opening::Continue,
            "{line}"
        );
    }
    assert_eq!(
        chat("chat --new")
            .unwrap_or_else(|error| panic!("{error}"))
            .opening,
        Opening::New
    );
    for (line, first, second) in [
        ("chat -c --session 0a", "--continue", "--session"),
        ("chat --session 0a -c", "--continue", "--session"),
        ("chat -c --new", "--continue", "--new"),
        ("chat --new --continue", "--continue", "--new"),
        ("chat --session 0a --new", "--session", "--new"),
        ("chat --session 0a --new -c", "--session", "--new"),
    ] {
        assert_eq!(
            chat(line),
            Err(ArgError::ConflictingFlags { first, second }),
            "{line}"
        );
    }
}

#[test]
fn here_opens_a_session_of_another_folder_on_purpose_and_only_with_a_session() {
    for line in ["chat --session 0a --here", "chat --here --session 0a"] {
        assert_eq!(
            chat(line).unwrap_or_else(|error| panic!("{error}")).opening,
            Opening::Resume {
                id: "0a".to_owned(),
                placing: Placing::HereAnyway
            },
            "{line}: the flag turns the refusal of another folder's session into an opening, in either order"
        );
    }
    assert_eq!(
        chat("chat --session 0a")
            .unwrap_or_else(|error| panic!("{error}"))
            .opening,
        Opening::Resume {
            id: "0a".to_owned(),
            placing: Placing::OnlyHere
        },
        "without it a session of another folder is refused where the chat starts"
    );
    // Every way `--here` meets a flag that excludes the session it needs, both spellings of `--continue`, both orders.
    for (line, first, second) in [
        ("chat --here -c", "--continue", "--here"),
        ("chat -c --here", "--continue", "--here"),
        ("chat --here --continue", "--continue", "--here"),
        ("chat --continue --here", "--continue", "--here"),
        ("chat --here --new", "--new", "--here"),
        ("chat --new --here", "--new", "--here"),
    ] {
        assert_eq!(
            chat(line),
            Err(ArgError::ConflictingFlags { first, second }),
            "{line}"
        );
    }
    // Alone it names what it needs; beside a session that is already refused for another pair, that pair is the one named.
    assert_eq!(
        chat("chat --here"),
        Err(ArgError::NeedsFlag {
            flag: "--here",
            needs: "--session"
        }),
        "--here has nothing to open without --session"
    );
    assert_eq!(
        chat("chat --session 0a --new --here"),
        Err(ArgError::ConflictingFlags {
            first: "--session",
            second: "--new"
        }),
        "the existing pair is refused first"
    );
    assert_eq!(
        chat("chat --session 0a -c --here"),
        Err(ArgError::ConflictingFlags {
            first: "--continue",
            second: "--session"
        }),
        "the existing pair is refused first"
    );
    let text = ArgError::NeedsFlag {
        flag: "--here",
        needs: "--session",
    }
    .to_string();
    assert!(
        text.starts_with("needs_flag: --here only goes with --session")
            && text.contains("add `--session ID`"),
        "{text}"
    );
}

#[test]
fn allow_all_is_a_switch_of_chat_only_and_the_chat_withholds_mode_all_without_it() {
    let all = |words: &[&str]| match parse_words(words) {
        Ok(Command::Chat(args)) => args.all,
        other => panic!("{words:?}: {other:?}"),
    };
    assert_eq!(
        all(&["chat"]),
        AllPermit::Withheld,
        "a chat does not permit mode all unless told to"
    );
    assert_eq!(all(&["chat", "--allow-all"]), AllPermit::Granted);
    assert!(
        parse_words(&["chat", "--allow-all=1"]).is_err(),
        "a switch takes no value: a `--allow-all=0` is not read as `off`"
    );
    assert_eq!(
        parse_words(&["run", "-p", "x", "--allow-all"]),
        Err(ArgError::UnknownFlag {
            flag: "--allow-all".to_owned(),
            verb: Verb::Run
        }),
        "tongs run has no modes: the flag is not its"
    );
}

#[test]
fn no_mcp_is_a_switch_of_chat_only_and_the_servers_start_by_default() {
    let mcp = |words: &[&str]| match parse_words(words) {
        Ok(Command::Chat(args)) => args.mcp,
        other => panic!("{words:?}: {other:?}"),
    };
    assert_eq!(
        mcp(&["chat"]),
        McpUse::Listed,
        "a chat starts the servers unless told not to"
    );
    assert_eq!(mcp(&["chat", "--no-mcp"]), McpUse::Off);
    assert!(
        parse_words(&["chat", "--no-mcp=1"]).is_err(),
        "a switch takes no value: a `--no-mcp=0` is not read as `on`"
    );
    assert_eq!(
        parse_words(&["run", "-p", "x", "--no-mcp"]),
        Err(ArgError::UnknownFlag {
            verb: Verb::Run,
            flag: "--no-mcp".to_owned()
        }),
        "`tongs run` has no tools, so it starts no server and has no flag to turn them off: the flag is refused by its name"
    );
}
