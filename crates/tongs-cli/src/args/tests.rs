//! The command line: every accepted shape and every refusal, with the text a person reads.

use std::ffi::OsString;
use std::path::PathBuf;

use super::{
    ArgError, CHAT_FLAGS, ChatArgs, Command, ConfigArgs, Opening, RUN_FLAGS, RunArgs, Topic, Verb,
    missing_endpoint, parse,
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
            script: PathBuf::from("s.txt"),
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
                    --reuse live-append:8 --exclusive --state-dir /st --key-env KEY --show --events";
    let joined = "run --endpoint=http://h:1 --script=s.txt --engine=e --config=/c.json --model=m \
                  --reuse=live-append:8 --exclusive --state-dir=/st --key-env=KEY --show --events";
    let want = RunArgs {
        endpoint: Some("http://h:1".to_owned()),
        script: PathBuf::from("s.txt"),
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
    assert_eq!(args.script, PathBuf::from("s.txt"));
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
            "--engine",
            "--config",
            "--model",
            "--reuse",
            "--exclusive",
            "--state-dir",
            "--key-env",
            "--show",
            "--events"
        ]
    );
    let required: Vec<&str> = RUN_FLAGS
        .iter()
        .filter(|flag| flag.required)
        .map(|flag| flag.name)
        .collect();
    assert_eq!(
        required,
        ["--script"],
        "only the script is required by the parser: the endpoint may come from the environment or an engine"
    );
    let switches: Vec<&str> = RUN_FLAGS
        .iter()
        .filter(|flag| flag.value.is_none())
        .map(|flag| flag.name)
        .collect();
    assert_eq!(switches, ["--exclusive", "--show", "--events"]);
}

#[test]
fn a_value_may_start_with_one_dash_or_be_a_path() {
    let args = run("run --endpoint http://h:1 --script -odd-name.txt --model -m")
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(args.script, PathBuf::from("-odd-name.txt"));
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
fn a_missing_required_flag_names_the_flag_and_what_to_type() {
    let error = run("run --endpoint http://h:1").unwrap_err();
    assert_eq!(error.name(), "missing_flag");
    assert!(error.to_string().contains("add `--script FILE`"), "{error}");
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
fn a_prompt_where_a_flag_belongs_points_to_the_script() {
    let error = run("run hello").unwrap_err();
    assert_eq!(error.name(), "unexpected_argument");
    let text = error.to_string();
    assert!(
        text.contains("`hello`") && text.contains("`user TEXT`") && text.contains("--script FILE"),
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
        Ok(Command::Run(args)) => assert_eq!(args.script.as_os_str().as_bytes(), [b'a', 0xff]),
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
        ArgError::ConflictingFlags {
            first: "--session",
            second: "--new",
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
            theme: None,
            reduced_motion: false,
            model: None,
            reuse: None,
            exclusive: false,
            state_dir: None,
            key_env: None,
        },
        "every flag of chat is optional: the endpoint can come from the environment"
    );
}

#[test]
fn every_chat_flag_is_read() {
    let args = chat(
        "chat --endpoint http://h:1 --engine e --config /c.json --session 0a --work /w --no-tools --theme light \
         --reduced-motion --model m --reuse whole --exclusive --state-dir /st --key-env KEY",
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        args,
        ChatArgs {
            endpoint: Some("http://h:1".to_owned()),
            engine: Some("e".to_owned()),
            config: Some(PathBuf::from("/c.json")),
            opening: Opening::Resume("0a".to_owned()),
            work: Some(PathBuf::from("/w")),
            no_tools: true,
            theme: Some("light".to_owned()),
            reduced_motion: true,
            model: Some("m".to_owned()),
            reuse: Some("whole".to_owned()),
            exclusive: true,
            state_dir: Some(PathBuf::from("/st")),
            key_env: Some("KEY".to_owned()),
        },
        "each flag lands in its field"
    );
    let named: Vec<&str> = CHAT_FLAGS.iter().map(|flag| flag.name).collect();
    assert_eq!(
        named.len(),
        14,
        "the table holds the fourteen flags read above: {named:?}"
    );
    assert!(
        CHAT_FLAGS.iter().all(|flag| !flag.required),
        "no chat flag is required"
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
