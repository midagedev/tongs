//! The command line: every accepted shape and every refusal, with the text a person reads.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tongs_core::ids::ParseIdError;
use tongs_core::tools::AllPermit;

use crate::language::Language;
use crate::system;

use tongs_core::tools::ApprovalMode;

use super::{
    Agent, ArgError, Attached, CHAT_FLAGS, ChatArgs, Command, ConfigArgs, Destination, DoctorArgs,
    ExportFormat, ExportWords, HooksUse, JsonDeltas, McpUse, MemoryArgs, MemoryUse, Opening,
    Output, PageCheckUse, Placing, ProjectFile, RUN_FLAGS, RunArgs, RunSource, Said, SendArgs,
    SendWords, SessionsAction, SessionsArgs, SessionsExportArgs, SessionsListArgs, SkillsUse,
    Tooling, Topic, Verb, commands_in_words, missing_endpoint, parse,
};

fn words(line: &str) -> Vec<OsString> {
    line.split_whitespace().map(OsString::from).collect()
}

fn run(line: &str) -> Result<RunArgs, ArgError> {
    match parse(&words(line), Attached::Elsewhere) {
        Ok(Command::Run(args)) => Ok(args),
        Ok(other) => panic!("{line}: not a run: {other:?}"),
        Err(error) => Err(error),
    }
}

/// `tongs run PROMPT` as the command line reads it.
fn agent(line: &str) -> Result<Agent, ArgError> {
    match parse(&words(line), Attached::Elsewhere) {
        Ok(Command::Agent(agent)) => Ok(*agent),
        Ok(other) => panic!("{line}: not an agent run: {other:?}"),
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
            system: None,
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
        system: None,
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
            "--no-project-file",
            // 2026-12-12: `--system SETTING`, for both kinds of run but a script.
            "--system",
            // 2026-12-13: the reply language, listed after the system text it is a sentence of.
            "--language",
            // 2026-12-11: the flags of `tongs run PROMPT`, in the order `--help` lists them.
            "--mode",
            "--max-turns",
            "--timeout",
            // 2026-12-13: the idle limit of a stream, beside the run's own `--timeout`.
            "--idle-timeout",
            "--json",
            // 2026-12-12: how `--json` writes streamed text, beside the flag it modifies.
            "--json-deltas",
            "--quiet",
            "--work",
            "--session",
            "--here",
            "--continue",
            "--no-tools",
            "--no-mcp",
            // 2026-12-12: the memory switch of `tongs run PROMPT`, beside the other switch of what is listed.
            "--no-memory",
            // 2026-12-13: Agent Skills switch, beside `--no-memory`.
            "--no-skills",
            "--no-page-check",
            // 2026-12-14: lifecycle hooks switch and repository-hook trust hash.
            "--no-hooks",
            "--trust-project-hooks",
            // 2026-12-12: the inbox and the outbox of `tongs run PROMPT`, in the order `--help` lists them.
            "--inbox",
            "--outbox",
            "--output-schema",
            // 2026-12-11: the sandbox level, the one flag a prompt run took from the chat's table.
            "--sandbox",
            // 2026-12-12: the variables the shell is handed by name, repeatable, beside the sandbox that confines it.
            "--shell-env",
            // 2026-12-12: the reasoning effort the requests ask for, and the folders the file tools reach beside the work
            // folder: both of a run with a prompt, after the flags that place its tools.
            "--effort",
            "--add-dir",
            "--freeze"
        ]
    );
    let switches: Vec<&str> = RUN_FLAGS
        .iter()
        .filter(|flag| flag.value.is_none())
        .map(|flag| flag.name)
        .collect();
    assert_eq!(
        switches,
        [
            "--exclusive",
            "--show",
            "--events",
            "--no-project-file",
            // 2026-12-11: the switches of `tongs run PROMPT`.
            "--json",
            "--quiet",
            "--here",
            "--continue",
            "--no-tools",
            "--no-mcp",
            "--no-memory",
            // 2026-12-13: Agent Skills off for this run.
            "--no-skills",
            // 2026-12-12: the page check before a turn ends, off for this run.
            "--no-page-check",
            // 2026-12-14: lifecycle hooks off for this run.
            "--no-hooks"
        ]
    );
}

#[test]
fn a_one_letter_form_is_a_dash_and_one_letter_and_belongs_to_one_flag_of_a_command() {
    let mut shorts = Vec::new();
    for verb in Verb::ALL {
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
        // 2026-12-11: `tongs run PROMPT` continues a session as the chat does, so `-c` is
        // run's too, with the same word.
        [
            ("run", "--prompt", "-p"),
            ("run", "--continue", "-c"),
            ("chat", "--continue", "-c")
        ],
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
fn one_word_that_is_not_a_flag_is_the_prompt_and_a_second_one_points_to_quoting_and_the_other_ways()
{
    // 2026-12-11: `tongs run PROMPT` is the chat's tool loop with no terminal, so the one word that is not a flag is its
    // prompt, and a bare dash reads it from standard input. Both were `unexpected_argument` while `tongs run` had no tools
    // (the test was `a_prompt_where_a_flag_belongs_points_to_the_prompt_flag_and_the_script`); what is still refused is a
    // second word, an unquoted sentence, and the next step names the quoting and the other two ways.
    let said = |line: &str| match agent(line) {
        Ok(agent) => agent.said,
        Err(error) => panic!("{line}: {error}"),
    };
    assert_eq!(
        said("run --endpoint http://h:1 hello"),
        Said::Text("hello".to_owned())
    );
    assert_eq!(said("run --endpoint http://h:1 -"), Said::Stdin);
    let error = parse(&words("run fix the build"), Attached::Elsewhere).unwrap_err();
    assert_eq!(error.name(), "several_prompts");
    let text = error.to_string();
    assert!(
        text.contains("`fix`")
            && text.contains("`the`")
            && text.contains("3 words")
            && text.contains("quotes")
            && text.contains("`-p TEXT`"),
        "{text}"
    );
    let long = "x".repeat(300);
    let error = parse(&words(&format!("run a {long}")), Attached::Elsewhere).unwrap_err();
    assert!(
        error.to_string().len() < 400,
        "a long argument is quoted at its start only: {error}"
    );
    assert!(error.to_string().contains('…'), "and says it was cut");
}

#[test]
fn no_arguments_and_an_unknown_command_say_what_to_type() {
    let none = parse(&[], Attached::Elsewhere).unwrap_err();
    assert_eq!(none, ArgError::NoCommand);
    // 2026-12-11: this text is re-pinned. `tongs` alone is the chat on a terminal, so the
    // refusal is for the caller with none, and it names the two ways to go on, `tongs run PROMPT` and `tongs chat`, in
    // place of the flags of the scripted run it named before.
    assert_eq!(
        none.to_string(),
        "no_command: no command was given — type `tongs run PROMPT` to run one prompt with nobody to ask, `tongs chat` for a chat in a terminal (`tongs` alone starts it there), or `tongs --help`"
    );
    let unknown = parse(&words("chit"), Attached::Elsewhere).unwrap_err();
    assert_eq!(
        unknown,
        ArgError::UnknownCommand {
            given: "chit".to_owned()
        }
    );
    assert!(
        unknown.to_string().contains(
            "the commands are `run`, `chat`, `sessions`, `memory`, `config`, `doctor`, `send` and `completions`; type `tongs --help`, or `tongs help COMMAND` for one"
        ),
        "the refusal lists the commands the table has (2026-12-11: it named two of the four; 2026-12-12: `doctor` is the sixth, after `memory`; 2026-12-14: `completions` is the eighth, after `send`): {unknown}"
    );
    assert_eq!(
        parse(&words("completions zsh"), Attached::Elsewhere),
        Ok(Command::Completions(crate::completions::Shell::Zsh)),
        "tongs completions zsh parses to Command::Completions(Shell::Zsh)"
    );
    assert_eq!(
        parse(&words("completions"), Attached::Elsewhere)
            .unwrap_err()
            .name(),
        "missing_shell",
        "tongs completions with no shell is refused as missing_shell"
    );
    assert_eq!(
        parse(&words("completions tcsh"), Attached::Elsewhere)
            .unwrap_err()
            .name(),
        "unknown_shell",
        "tongs completions with an unsupported shell is refused as unknown_shell"
    );
    assert_eq!(
        parse(&words("--endpoint http://h"), Attached::Elsewhere)
            .unwrap_err()
            .name(),
        "unknown_command",
        "flags need a command first"
    );
}

#[test]
fn help_and_version_are_commands_in_their_own_right() {
    for word in ["--help", "-h", "help"] {
        assert_eq!(
            parse(&words(word), Attached::Elsewhere),
            Ok(Command::Help(Topic::Top)),
            "{word}"
        );
    }
    for word in ["--version", "-V"] {
        assert_eq!(
            parse(&words(word), Attached::Elsewhere),
            Ok(Command::Version),
            "{word}"
        );
    }
    assert_eq!(
        parse(&words("run --help"), Attached::Elsewhere),
        Ok(Command::Help(Topic::Run))
    );
    assert_eq!(
        parse(&words("run -h"), Attached::Elsewhere),
        Ok(Command::Help(Topic::Run))
    );
    assert_eq!(
        parse(
            &words("run --endpoint http://h --help"),
            Attached::Elsewhere
        ),
        Ok(Command::Help(Topic::Run)),
        "help wins wherever it stands, so a person who is lost can always ask"
    );
    let error = parse(&words("--help run"), Attached::Elsewhere).unwrap_err();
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
        parse(&[bad], Attached::Elsewhere).unwrap_err().name(),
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
    parse(line, Attached::Elsewhere)
}

#[cfg(unix)]
#[test]
fn a_script_path_may_be_any_bytes() {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut line = words("run --endpoint http://h:1 --script");
    line.push(OsString::from_vec(vec![b'a', 0xff]));
    match parse(&line, Attached::Elsewhere) {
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
    match parse(&words(line), Attached::Elsewhere) {
        Ok(Command::Chat(args)) => Ok(*args),
        Ok(other) => panic!("{line}: not a chat: {other:?}"),
        Err(error) => Err(error),
    }
}

#[test]
fn a_bare_chat_is_a_new_session_in_the_current_directory_with_tools() {
    assert_eq!(
        chat("chat").unwrap_or_else(|error| panic!("{error}")),
        ChatArgs {
            add_dirs: Vec::new(),
            freeze: Vec::new(),
            effort: None,
            endpoint: None,
            engine: None,
            config: None,
            opening: Opening::New,
            work: None,
            no_tools: false,
            mcp: McpUse::Listed,
            memory: MemoryUse::Config,
            skills: SkillsUse::Config,
            page_check: PageCheckUse::Config,
            hooks: HooksUse::Config,
            trust_project_hooks: None,
            all: AllPermit::Withheld,
            theme: None,
            reduced_motion: false,
            sandbox: None,
            shell_env: Vec::new(),
            model: None,
            reuse: None,
            exclusive: false,
            state_dir: None,
            key_env: None,
            project: ProjectFile::Read,
            system: None,
            language: None,
            inbox: None,
            outbox: None,
        },
        "every flag of chat is optional: the endpoint can come from the environment"
    );
}

#[test]
fn every_chat_flag_is_read() {
    let args = chat(
        "chat --endpoint http://h:1 --engine e --config /c.json --session 0a --work /w --no-tools --no-mcp --no-memory --no-skills --no-page-check --no-hooks --allow-all --theme light \
         --reduced-motion --sandbox work-folder --model m --reuse whole --exclusive --state-dir /st --key-env KEY --no-project-file --system ./sys.md --language 한국어",
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        args,
        ChatArgs {
            add_dirs: Vec::new(),
            freeze: Vec::new(),
            effort: None,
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
            memory: MemoryUse::Off,
            skills: SkillsUse::Off,
            page_check: PageCheckUse::Off,
            hooks: HooksUse::Off,
            trust_project_hooks: None,
            all: AllPermit::Granted,
            theme: Some("light".to_owned()),
            reduced_motion: true,
            sandbox: Some("work-folder".to_owned()),
            shell_env: Vec::new(),
            model: Some("m".to_owned()),
            reuse: Some("whole".to_owned()),
            exclusive: true,
            state_dir: Some(PathBuf::from("/st")),
            key_env: Some("KEY".to_owned()),
            project: ProjectFile::Skip,
            system: Some(system::Source::File(PathBuf::from("./sys.md"))),
            language: Some(Language::parse("한국어").unwrap()),
            inbox: None,
            outbox: None,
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
            // 2026-12-12: the memory switch, beside the other switch of what is listed.
            "--no-memory",
            // 2026-12-13: Agent Skills switch, beside `--no-memory`.
            "--no-skills",
            "--no-page-check",
            // 2026-12-14: lifecycle hooks switch and repository-hook trust hash.
            "--no-hooks",
            "--trust-project-hooks",
            "--allow-all",
            "--no-project-file",
            "--system",
            // 2026-12-13: the reply language, listed after the system text it is a sentence of.
            "--language",
            "--theme",
            "--reduced-motion",
            // 2026-12-12: the inbox and the outbox, as `tongs run PROMPT` has them.
            "--inbox",
            "--outbox",
            "--sandbox",
            "--shell-env",
            "--effort",
            "--add-dir",
            "--freeze",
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
        parse(&words("chat --help"), Attached::Elsewhere),
        Ok(Command::Help(Topic::Chat)),
        "chat has its own help"
    );
}

fn memory(line: &str) -> Result<MemoryArgs, ArgError> {
    match parse(&words(line), Attached::Elsewhere) {
        Ok(Command::Memory(args)) => Ok(args),
        Ok(other) => panic!("{line}: not memory: {other:?}"),
        Err(error) => Err(error),
    }
}

// 2026-12-12: `tongs memory` and the switch that turns memory off.
#[test]
fn memory_shows_the_files_and_edit_with_or_without_user_opens_one_and_user_alone_needs_edit() {
    assert_eq!(memory("memory"), Ok(MemoryArgs::default()));
    assert_eq!(
        memory("memory --edit"),
        Ok(MemoryArgs {
            edit: true,
            ..MemoryArgs::default()
        })
    );
    assert_eq!(
        memory("memory --edit --user --work /w --state-dir=/s"),
        Ok(MemoryArgs {
            edit: true,
            user: true,
            work: Some("/w".into()),
            state_dir: Some("/s".into()),
        }),
        "a value follows its flag as the next argument or after `=`"
    );
    assert_eq!(
        memory("memory --user"),
        Err(ArgError::NeedsFlag {
            flag: "--user",
            needs: "--edit"
        })
    );
    assert_eq!(
        parse(&words("memory --help"), Attached::Elsewhere),
        Ok(Command::Help(Topic::Memory)),
        "memory has its own help"
    );
    assert_eq!(
        parse(&words("help memory"), Attached::Elsewhere),
        Ok(Command::Help(Topic::Memory))
    );
    assert!(
        matches!(
            parse(&words("memory extra"), Attached::Elsewhere),
            Err(ArgError::UnexpectedArgument {
                verb: Verb::Memory,
                ..
            })
        ),
        "a word that is no flag is refused by name"
    );
    assert!(
        parse(&words("memory --no-memory"), Attached::Elsewhere).is_err(),
        "the switch belongs to the commands that start a session"
    );
}

#[test]
fn no_memory_is_a_switch_of_chat_and_of_a_prompt_run_and_nothing_else() {
    assert_eq!(chat("chat").unwrap().memory, MemoryUse::Config);
    assert_eq!(chat("chat --no-memory").unwrap().memory, MemoryUse::Off);
    assert!(chat("chat --no-memory").unwrap().memory.is_off());
    assert!(
        parse(&words("chat --no-memory=1"), Attached::Elsewhere).is_err(),
        "a switch takes no value"
    );
    assert_eq!(
        agent("run --endpoint http://h:1 do-it").unwrap().memory,
        MemoryUse::Config
    );
    assert_eq!(
        agent("run --endpoint http://h:1 --no-memory do-it")
            .unwrap()
            .memory,
        MemoryUse::Off
    );
    for line in [
        "run --endpoint http://h:1 -p hi --no-memory",
        "run --endpoint http://h:1 --script s.txt --no-memory",
    ] {
        assert_eq!(
            parse(&words(line), Attached::Elsewhere),
            Err(ArgError::NeedsPrompt {
                flag: "--no-memory"
            }),
            "{line}: a script and `-p` write no notes and have no tools, so there is nothing to turn off"
        );
    }
}

fn config(line: &str) -> Result<ConfigArgs, ArgError> {
    match parse(&words(line), Attached::Elsewhere) {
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
        system: false,
        no_tools: false,
        edit: None,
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
fn config_get_set_and_unset_take_their_words_and_the_one_flag_that_names_a_file() {
    use crate::args::ConfigEdit;
    let parsed = |line: &str| config(line).unwrap_or_else(|error| panic!("{line}: {error}"));
    assert_eq!(
        parsed("config get show.speed").edit,
        Some(ConfigEdit::Get {
            key: "show.speed".to_owned()
        })
    );
    assert_eq!(
        parsed("config set show.speed off").edit,
        Some(ConfigEdit::Set {
            key: "show.speed".to_owned(),
            value: "off".to_owned()
        })
    );
    assert_eq!(
        parsed("config unset memory").edit,
        Some(ConfigEdit::Unset {
            key: "memory".to_owned()
        })
    );
    for line in [
        "config set memory off --config /c.json",
        "config set --config /c.json memory off",
        "config set memory --config=/c.json off",
    ] {
        let args = parsed(line);
        assert_eq!(args.config, Some(PathBuf::from("/c.json")), "{line}");
        assert_eq!(
            args.edit,
            Some(ConfigEdit::Set {
                key: "memory".to_owned(),
                value: "off".to_owned()
            }),
            "{line}"
        );
    }
    // PIN(2026-12-12): the words of a refusal name the count and the usage, so a person types the next line from it.
    for (line, verb, given) in [
        ("config get", "get", 0),
        ("config get a b", "get", 2),
        ("config set memory", "set", 1),
        ("config set a b c", "set", 3),
        ("config unset", "unset", 0),
    ] {
        match config(line) {
            Err(ArgError::ConfigWords {
                verb: said,
                given: counted,
                ..
            }) => assert_eq!((said, counted), (verb, given), "{line}"),
            other => panic!("{line}: {other:?}"),
        }
    }
    for flag in ["--init", "--system", "--engine e", "--no-tools"] {
        let line = format!("config set memory off {flag}");
        assert!(
            matches!(
                config(&line),
                Err(ArgError::ConflictingFlags { first: "set", .. })
            ),
            "{line}"
        );
    }
    assert!(
        matches!(
            config("config frobnicate"),
            Err(ArgError::UnexpectedArgument {
                verb: Verb::Config,
                ..
            })
        ),
        "a word that is none of the three is still `tongs config` taking flags only"
    );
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

/// `tongs doctor` as the command line reads it.
fn doctor(line: &str) -> Result<DoctorArgs, ArgError> {
    match parse(&words(line), Attached::Elsewhere) {
        Ok(Command::Doctor(args)) => Ok(args),
        Ok(other) => panic!("{line}: not a doctor: {other:?}"),
        Err(error) => Err(error),
    }
}

// 2026-12-14: `--hosted-cache` is a switch of `tongs doctor`, off unless given: the four questions stay the four questions,
// and the granular probe is asked for by name.
#[test]
fn hosted_cache_is_a_switch_of_doctor_off_by_default_and_a_switch_still() {
    let plain = doctor("doctor --endpoint http://h:1").unwrap_or_else(|error| panic!("{error}"));
    assert!(
        !plain.hosted_cache,
        "without the flag no further pair is asked: {plain:?}"
    );
    assert_eq!(
        plain,
        DoctorArgs {
            endpoint: Some("http://h:1".to_owned()),
            engine: None,
            config: None,
            model: None,
            key_env: None,
            state_dir: None,
            json: false,
            save: false,
            hosted_cache: false,
        },
        "the smallest doctor asks what it always asked"
    );
    let asked = doctor("doctor --endpoint http://h:1 --hosted-cache --save")
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        asked.hosted_cache && asked.save,
        "the flag is read beside --save, which keeps what it measures: {asked:?}"
    );
    let repeated =
        doctor("doctor --endpoint http://h:1 --hosted-cache --hosted-cache").unwrap_err();
    assert_eq!(
        repeated,
        ArgError::RepeatedFlag {
            flag: "--hosted-cache"
        },
        "a switch is not repeatable"
    );
    let valued = doctor("doctor --endpoint http://h:1 --hosted-cache=on").unwrap_err();
    assert_eq!(
        valued,
        ArgError::UnexpectedValue {
            flag: "--hosted-cache"
        },
        "a switch takes no value"
    );
    let elsewhere = run("run --endpoint http://h --script s.txt --hosted-cache").unwrap_err();
    assert!(
        matches!(elsewhere, ArgError::UnknownFlag { verb: Verb::Run, ref flag } if flag == "--hosted-cache"),
        "the flag is the doctor's alone: {elsewhere:?}"
    );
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
    parse(&line, Attached::Elsewhere)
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
    // 2026-12-11: continuing is a flag of `run PROMPT` as well; next to a script it has
    // no prompt to continue with, and says so by name.
    assert_eq!(
        parse_words(&["run", "--script", "s.txt", "-c"]),
        Err(ArgError::NeedsPrompt { flag: "--continue" }),
        "continuing needs a prompt run"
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
fn no_mcp_is_a_switch_of_chat_and_of_a_prompt_run_and_the_servers_start_by_default() {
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
    // 2026-12-11: was `UnknownFlag`, "`tongs run` has no tools, so it starts no server and has no flag to turn them
    // off". A `tongs run PROMPT` has tools and the flag; a `-p` run still has none, and the flag is refused by its name.
    assert_eq!(
        parse_words(&["run", "-p", "x", "--no-mcp"]),
        Err(ArgError::NeedsPrompt { flag: "--no-mcp" }),
        "a -p run has no tools, so it starts no server and has nothing for the flag to turn off: refused by its name"
    );
}

const PROMPT: &str = "run --endpoint http://h:1 do-it";

#[test]
fn a_prompt_run_with_no_other_flag_asks_nothing_unattended_and_takes_the_defaults() {
    let args = agent(PROMPT).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        args,
        Agent {
            add_dirs: Vec::new(),
            freeze: Vec::new(),
            effort: None,
            endpoint: Some("http://h:1".to_owned()),
            engine: None,
            config: None,
            model: None,
            reuse: None,
            exclusive: false,
            state_dir: None,
            key_env: None,
            said: Said::Text("do-it".to_owned()),
            mode: ApprovalMode::Ask,
            max_turns: None,
            timeout: None,
            idle_timeout: None,
            output: Output::Human,
            json_deltas: JsonDeltas::On,
            opening: Opening::New,
            work: None,
            tooling: Tooling::Listed,
            memory: MemoryUse::Config,
            skills: SkillsUse::Config,
            page_check: PageCheckUse::Config,
            hooks: HooksUse::Config,
            trust_project_hooks: None,
            sandbox: None,
            shell_env: Vec::new(),
            project: ProjectFile::Read,
            system: None,
            language: None,
            inbox: None,
            outbox: None,
            output_schema: None,
        }
    );
}

#[test]
fn every_flag_of_a_prompt_run_is_read() {
    let args = agent(
        "run --endpoint http://h:1 - --mode edits --max-turns 5 --timeout 30 --idle-timeout 120 --json --work /w \
         --session 0a --here --no-mcp --no-memory --no-skills --no-page-check --no-hooks --sandbox work-folder --no-project-file --system none --output-schema out.schema.json",
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        args,
        Agent {
            add_dirs: Vec::new(),
            freeze: Vec::new(),
            effort: None,
            endpoint: Some("http://h:1".to_owned()),
            engine: None,
            config: None,
            model: None,
            reuse: None,
            exclusive: false,
            state_dir: None,
            key_env: None,
            said: Said::Stdin,
            mode: ApprovalMode::Edits,
            max_turns: std::num::NonZeroU32::new(5),
            timeout: std::num::NonZeroU64::new(30),
            idle_timeout: std::num::NonZeroU64::new(120),
            output: Output::Json,
            json_deltas: JsonDeltas::On,
            opening: Opening::Resume {
                id: "0a".to_owned(),
                placing: Placing::HereAnyway
            },
            work: Some(PathBuf::from("/w")),
            tooling: Tooling::Builtin,
            memory: MemoryUse::Off,
            skills: SkillsUse::Off,
            page_check: PageCheckUse::Off,
            hooks: HooksUse::Off,
            trust_project_hooks: None,
            sandbox: Some("work-folder".to_owned()),
            shell_env: Vec::new(),
            project: ProjectFile::Skip,
            system: Some(system::Source::None),
            language: None,
            inbox: None,
            outbox: None,
            output_schema: Some(PathBuf::from("out.schema.json")),
        }
    );
    let quiet = agent("run --endpoint http://h:1 x -c --quiet --no-tools")
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        (quiet.output, quiet.opening, quiet.tooling),
        (Output::Quiet, Opening::Continue, Tooling::Off)
    );
    for word in ApprovalMode::WORDS {
        let parsed = agent(&format!("{PROMPT} --mode {word}")).map(|agent| agent.mode.word());
        assert_eq!(parsed, Ok(word), "every mode the chat has is a --mode");
    }
}

#[test]
fn a_value_a_flag_does_not_take_is_refused_by_the_flag_the_value_and_what_is_wanted() {
    for (line, flag, given) in [
        ("--mode yolo", "--mode", "yolo"),
        ("--mode ALL", "--mode", "ALL"),
        ("--max-turns 0", "--max-turns", "0"),
        ("--max-turns -3", "--max-turns", "-3"),
        ("--max-turns many", "--max-turns", "many"),
        ("--timeout 0", "--timeout", "0"),
        ("--timeout 1.5", "--timeout", "1.5"),
        ("--idle-timeout 0", "--idle-timeout", "0"),
        ("--idle-timeout soon", "--idle-timeout", "soon"),
    ] {
        let error = agent(&format!("{PROMPT} {line}")).unwrap_err();
        assert_eq!(error.name(), "bad_value", "{line}");
        let text = error.to_string();
        assert!(
            text.contains(flag) && text.contains(&format!("`{given}`")),
            "{line}: {text}"
        );
    }
}

#[test]
fn flags_that_exclude_each_other_or_belong_to_the_other_kind_of_run_are_named_errors() {
    for (line, first, second) in [
        ("--json --quiet", "--json", "--quiet"),
        ("--no-tools --no-mcp", "--no-tools", "--no-mcp"),
        ("--no-tools --mode all", "--no-tools", "--mode"),
        ("--session 0a -c", "--continue", "--session"),
    ] {
        assert_eq!(
            agent(&format!("{PROMPT} {line}")),
            Err(ArgError::ConflictingFlags { first, second }),
            "{line}"
        );
    }
    for flag in ["--show", "--events"] {
        assert_eq!(
            agent(&format!("{PROMPT} {flag}")),
            Err(ArgError::PromptRefuses { flag }),
            "{flag}: the measuring runs' flag"
        );
    }
    assert_eq!(
        parse(
            &words("run --endpoint http://h:1 --script s.txt hello"),
            Attached::Elsewhere
        ),
        Err(ArgError::ConflictingFlags {
            first: "--script",
            second: "PROMPT"
        })
    );
    assert_eq!(
        parse(
            &words("run --endpoint http://h:1 -p hi hello"),
            Attached::Elsewhere
        ),
        Err(ArgError::ConflictingFlags {
            first: "--prompt",
            second: "PROMPT"
        })
    );
}

#[test]
fn the_sandbox_word_of_a_prompt_run_reaches_the_settings_as_the_chats_does_and_is_checked_where_it_is_used()
 {
    let chat = parse(
        &words("chat --endpoint http://h:1 --sandbox off"),
        Attached::Elsewhere,
    );
    let Ok(Command::Chat(chat)) = chat else {
        panic!("not a chat: {chat:?}");
    };
    let run = agent(&format!("{PROMPT} --sandbox off")).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        (run.flags().sandbox, chat.flags().sandbox),
        (Some("off"), Some("off")),
        "the word is the same one in the same place of the settings' flags"
    );
    // The shape is checked here, the word where it is used: a word that is no level is parsed all the same.
    let odd = agent(&format!("{PROMPT} --sandbox nope")).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(odd.sandbox.as_deref(), Some("nope"));
    assert_eq!(
        agent(&format!("{PROMPT} --sandbox")).map(|_| ()),
        Err(ArgError::MissingValue {
            flag: "--sandbox",
            value: "NAME"
        })
    );
}

#[test]
fn a_flag_only_a_prompt_run_has_is_refused_by_name_on_a_script_or_a_p_run() {
    for flag in super::AGENT_ONLY {
        let more = RUN_FLAGS
            .iter()
            .find(|candidate| candidate.name == flag)
            .map_or_else(
                || panic!("{flag} is not a flag of tongs run"),
                |found| match found.value {
                    Some("MODE") => format!("{flag} all"),
                    Some(_) => format!("{flag} 7"),
                    None => flag.to_owned(),
                },
            );
        for base in [
            "run --endpoint http://h:1 --script s.txt",
            "run --endpoint http://h:1 -p x",
        ] {
            assert_eq!(
                parse(&words(&format!("{base} {more}")), Attached::Elsewhere),
                Err(ArgError::NeedsPrompt { flag }),
                "{base} {more}"
            );
        }
    }
}

#[test]
fn every_flag_of_run_is_for_both_kinds_of_run_or_named_for_one() {
    // A flag of the table that neither list names is for every kind of run: this is the whole of those.
    let both: Vec<&str> = RUN_FLAGS
        .iter()
        .map(|flag| flag.name)
        .filter(|name| !super::AGENT_ONLY.contains(name) && !super::MEASURE_ONLY.contains(name))
        .collect();
    assert_eq!(
        both,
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
            "--no-project-file",
            "--system"
        ],
        "a new flag of tongs run is named for one kind or listed here on purpose"
    );
}

// ---- the bare form, `tongs help COMMAND`, and the advice the refusal texts give -----------------------

#[test]
fn tongs_alone_is_the_chat_with_the_defaults_on_a_terminal_and_the_named_refusal_anywhere_else() {
    let chat = parse(&[], Attached::Terminal);
    let typed = parse(&words("chat"), Attached::Terminal);
    assert!(
        matches!(&chat, Ok(Command::Chat(_))),
        "a terminal: {chat:?}"
    );
    assert_eq!(
        chat, typed,
        "the same chat as `tongs chat`, defaults and all"
    );
    assert_eq!(
        parse(&[], Attached::Elsewhere),
        Err(ArgError::NoCommand),
        "a pipe or a script: there is nobody to draw the chat for"
    );
    // What is typed after the first word is the same whether a person is there or not.
    for line in ["run -p hi --endpoint http://h", "sessions", "chat -c"] {
        assert_eq!(
            parse(&words(line), Attached::Terminal),
            parse(&words(line), Attached::Elsewhere),
            "{line}"
        );
    }
}

#[test]
fn help_with_a_command_names_that_commands_help_and_a_wrong_or_extra_word_is_refused() {
    for verb in Verb::ALL {
        assert_eq!(
            parse(
                &words(&format!("help {}", verb.word())),
                Attached::Elsewhere
            ),
            parse(
                &words(&format!("{} --help", verb.word())),
                Attached::Elsewhere
            ),
            "`tongs help {0}` is `tongs {0} --help`",
            verb.word()
        );
        assert_eq!(
            parse(
                &words(&format!("help {}", verb.word())),
                Attached::Elsewhere
            ),
            Ok(Command::Help(verb.topic()))
        );
    }
    for word in ["help", "--help", "-h"] {
        assert_eq!(
            parse(&words(&format!("help {word}")), Attached::Elsewhere),
            Ok(Command::Help(Topic::Top)),
            "{word}"
        );
    }
    let unknown = parse(&words("help chit"), Attached::Elsewhere).unwrap_err();
    assert_eq!(
        unknown,
        ArgError::UnknownCommand {
            given: "chit".to_owned()
        }
    );
    assert_eq!(
        parse(&words("help run chat"), Attached::Elsewhere),
        Err(ArgError::TooManyArguments { count: 3 }),
        "one command at a time"
    );
    assert_eq!(
        parse(&words("--version run"), Attached::Elsewhere),
        Err(ArgError::TooManyArguments { count: 2 }),
        "the other forms that take no word still refuse one"
    );
}

#[test]
fn every_command_the_texts_name_is_one_the_parser_reads() {
    // The table is the one list: each of its words parses as a command, and the refusal's sentence lists them all.
    for verb in Verb::ALL {
        let parsed = parse(
            &words(&format!("{} --help", verb.word())),
            Attached::Elsewhere,
        );
        assert_eq!(parsed, Ok(Command::Help(verb.topic())), "{}", verb.word());
    }
    let sentence = commands_in_words();
    for verb in Verb::ALL {
        assert!(
            sentence.contains(&format!("`{}`", verb.word())),
            "{sentence}"
        );
    }
}

/// The command line every `` `tongs WORD …` `` of `text` names as a next step: what follows `tongs`, up to the first
/// flag, a placeholder (`COMMAND`, `PROMPT`: all capitals) or the end of what is typed, at most two words, and then each
/// flag the rest of the piece writes, one after another and without their values. A `{}` or `{name}` where the command goes
/// stands for each command in turn.
fn advised_commands(text: &str) -> Vec<Vec<String>> {
    let mut found = Vec::new();
    for piece in text.split('`').skip(1).step_by(2) {
        let mut words = piece.split_whitespace();
        if words.next() != Some("tongs") {
            continue;
        }
        let rest: Vec<&str> = words.collect();
        let path: Vec<&str> = rest
            .iter()
            .copied()
            .take_while(|word| {
                !word.starts_with('-')
                    && !word.starts_with(['[', '(', '"'])
                    && !word.chars().all(|c| c.is_ascii_uppercase())
            })
            .take(2)
            .collect();
        let Some((command, after)) = path.split_first() else {
            continue;
        };
        let flags: Vec<&str> = rest
            .iter()
            .copied()
            .filter(|word| word.starts_with('-'))
            .map(|word| word.split_once('=').map_or(word, |(flag, _)| flag))
            .collect();
        // A `{}` or `{name}` where the command goes stands for each command in turn.
        let commands: Vec<&str> = if command.starts_with('{') {
            Verb::ALL.iter().map(|verb| verb.word()).collect()
        } else {
            vec![command]
        };
        for command in commands {
            let mut line = vec![command.to_owned()];
            line.extend(after.iter().copied().map(str::to_owned));
            line.extend(flags.iter().copied().map(str::to_owned));
            found.push(line);
        }
    }
    found
}

/// Whether a person can type `words` after `tongs`: the parser does not take its first word for no command, does not
/// refuse a later one as an argument the command has no place for, and does not refuse a flag it writes by name.
fn typed_after_tongs(words: &[String]) -> bool {
    let line: Vec<OsString> = words.iter().map(OsString::from).collect();
    !matches!(
        parse(&line, Attached::Elsewhere),
        Err(ArgError::UnknownCommand { .. }
            | ArgError::UnknownFlag { .. }
            | ArgError::UnexpectedArgument { .. })
    )
}

/// Every `.rs` file under `dir` that is not test code: not in a `tests` folder, not a `tests.rs`.
pub(crate) fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "tests") {
                sources(&path, found);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && path.file_name().is_some_and(|name| name != "tests.rs")
        {
            found.push(path);
        }
    }
}

/// The `.rs` files of `tongs-cli` and of `tongs-core` that are not test code ([`sources`]): the words the walks read.
pub(crate) fn sources_of_the_crates() -> Vec<PathBuf> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    sources(&here.join("src"), &mut found);
    sources(&here.join("../tongs-core/src"), &mut found);
    found
}

/// The text of every string literal in `source` (escapes left as written, a `\` line continuation joined), skipping
/// comment lines and everything from a file's `#[cfg(test)] mod tests`.
pub(crate) fn literals(source: &str) -> Vec<String> {
    let live = source
        .split_once("#[cfg(test)]\nmod tests")
        .map_or(source, |(live, _)| live);
    let code: String = live
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| [line, "\n"])
        .collect();
    let mut found = Vec::new();
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut text = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    // A continuation: the line break and the next line's indent are not part of the text.
                    Some('\n') => {
                        while chars.peek().is_some_and(|c| c.is_whitespace()) {
                            chars.next();
                        }
                    }
                    Some(other) => {
                        text.push('\\');
                        text.push(other);
                    }
                    None => break,
                },
                other => text.push(other),
            }
        }
        found.push(text);
    }
    found
}

#[test]
fn the_advice_of_the_cli_s_refusals_names_only_commands_that_exist() {
    // 2026-12-11: the walk that was missing. Two refusals of the core sent a person to `tongs sessions show`,
    // a command that was never there. A small walk, for the texts this crate owns or shows: the parser's refusals that
    // name a way on, the core's lock refusals the CLI prints, and the five help texts, each read for the `tongs ...` it
    // sends a person to.
    let mut texts: Vec<String> = vec![
        ArgError::NoCommand.to_string(),
        ArgError::UnknownCommand {
            given: "chit".to_owned(),
        }
        .to_string(),
        ArgError::TooManyArguments { count: 2 }.to_string(),
    ];
    for verb in Verb::ALL {
        texts.push(
            ArgError::UnknownFlag {
                verb,
                flag: "--nope".to_owned(),
            }
            .to_string(),
        );
    }
    texts.push(missing_endpoint().to_string());
    texts.push(
        tongs_core::store::StoreError::Locked {
            session: tongs_core::ids::SessionId::from_bytes([7; 16]),
            holder: Some(1),
        }
        .to_string(),
    );
    texts.push(
        tongs_core::run::SessionError::Locked {
            session: tongs_core::ids::SessionId::from_bytes([7; 16]),
            holder: None,
        }
        .to_string(),
    );
    texts.extend([
        crate::help::top("0"),
        crate::help::run("0"),
        crate::help::chat("0"),
        crate::help::sessions("0"),
        crate::help::config("0"),
        crate::help::doctor("0"),
    ]);
    let mut named = 0_usize;
    for text in &texts {
        for line in advised_commands(text) {
            named += 1;
            assert!(
                typed_after_tongs(&line),
                "`tongs {}` is not a command, and this text sends a person to it: {text}",
                line.join(" ")
            );
        }
    }
    assert!(
        named >= 8,
        "the walk found {named} commands: the texts or the walk changed so that it reads nothing"
    );

    // 2026-12-11: the sources' own words too: every string literal of the two crates that is not test code, read by
    // the same rules.
    let files = sources_of_the_crates();
    assert!(
        files.len() > 100,
        "the walk found the sources: {}",
        files.len()
    );
    let mut from_sources = 0_usize;
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap_or_default();
        for text in literals(&source) {
            for line in advised_commands(&text) {
                from_sources += 1;
                assert!(
                    typed_after_tongs(&line),
                    "`tongs {}` is not a command, and this text sends a person to it: {text} ({})",
                    line.join(" "),
                    file.display()
                );
            }
        }
    }
    assert!(
        from_sources > 10,
        "the walk read {from_sources} command lines from the sources: the texts or the walk changed so that it reads \
         nothing"
    );
}

#[test]
fn shell_env_may_be_given_more_than_once_on_run_prompt_and_chat_and_each_name_must_be_a_variable_name()
 {
    let agent =
        agent("run --endpoint http://h:1 --shell-env SSH_AUTH_SOCK --shell-env=CARGO_HOME go")
            .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        agent.shell_env,
        ["SSH_AUTH_SOCK", "CARGO_HOME"],
        "every occurrence adds a name, in the order given"
    );
    let chatted =
        chat("chat --shell-env A --shell-env B").unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(chatted.shell_env, ["A", "B"]);
    for bad in ["A=B", ""] {
        let line = vec![
            OsString::from("run"),
            OsString::from("--shell-env"),
            OsString::from(bad),
            OsString::from("go"),
        ];
        let Err(ArgError::BadValue { flag, given, .. }) = parse(&line, Attached::Elsewhere) else {
            panic!("{bad:?}: not refused as a bad value");
        };
        assert_eq!(
            (flag, given.as_str()),
            ("--shell-env", bad),
            "named by flag"
        );
    }
    assert!(
        matches!(
            run("run --endpoint http://h:1 --script s.txt --shell-env A"),
            Err(ArgError::NeedsPrompt {
                flag: "--shell-env"
            })
        ),
        "a script or -p run has no tools: the flag is of `tongs run PROMPT`"
    );
    assert!(
        matches!(
            chat("chat --sandbox off --sandbox off"),
            Err(ArgError::RepeatedFlag { flag: "--sandbox" })
        ),
        "another flag given twice is still refused"
    );
}

#[test]
fn json_deltas_is_on_or_off_and_goes_only_with_json() {
    let agent = |line: &str| agent(line).unwrap_or_else(|error| panic!("{line}: {error}"));
    assert_eq!(
        agent("run --endpoint http://h:1 --json go").json_deltas,
        JsonDeltas::On,
        "no flag: every piece is a line, as it always was"
    );
    assert_eq!(
        agent("run --endpoint http://h:1 --json --json-deltas off go").json_deltas,
        JsonDeltas::Off
    );
    assert_eq!(
        agent("run --endpoint http://h:1 --json --json-deltas=on go").json_deltas,
        JsonDeltas::On
    );
    assert!(
        matches!(
            self::agent("run --endpoint http://h:1 --json --json-deltas sometimes go"),
            Err(ArgError::BadValue {
                flag: "--json-deltas",
                ..
            })
        ),
        "a word that is neither"
    );
    for line in [
        "run --endpoint http://h:1 --json-deltas off go",
        "run --endpoint http://h:1 --quiet --json-deltas off go",
    ] {
        assert!(
            matches!(
                self::agent(line),
                Err(ArgError::NeedsFlag {
                    flag: "--json-deltas",
                    needs: "--json"
                })
            ),
            "{line}: the flag changes what --json writes and means nothing without it"
        );
    }
    assert!(
        matches!(
            run("run --endpoint http://h:1 --script s.txt --json-deltas off"),
            Err(ArgError::NeedsPrompt {
                flag: "--json-deltas"
            })
        ),
        "a script run has no --json to modify"
    );
}

#[test]
fn effort_is_one_of_six_words_on_run_prompt_and_chat() {
    use crate::effort::Effort::{Level, Off};
    use tongs_core::wire::ReasoningEffort;

    let agent = agent("run --endpoint http://h:1 --effort xhigh go")
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(agent.effort, Some(Level(ReasoningEffort::Xhigh)));
    assert_eq!(
        chat("chat --effort off")
            .unwrap_or_else(|error| panic!("{error}"))
            .effort,
        Some(Off)
    );
    assert_eq!(
        chat("chat --effort=low")
            .unwrap_or_else(|error| panic!("{error}"))
            .effort,
        Some(Level(ReasoningEffort::Low))
    );
    assert_eq!(
        chat("chat")
            .unwrap_or_else(|error| panic!("{error}"))
            .effort,
        None,
        "no flag, none asked"
    );
    let Err(ArgError::BadValue {
        flag,
        given,
        expected,
    }) = chat("chat --effort extreme")
    else {
        panic!("not a level");
    };
    assert_eq!((flag, given.as_str()), ("--effort", "extreme"));
    // RE-PIN(2026-12-12): `off` is a word of the flag now (the engine's `effort_field` says how it is sent); FAIL-first: this
    // read `left: "one of off, low, medium, high, xhigh or max"` against the five words it pinned before.
    assert_eq!(expected, "one of off, low, medium, high, xhigh or max");
    assert!(
        matches!(
            run("run --endpoint http://h:1 --script s.txt --effort low"),
            Err(ArgError::NeedsPrompt { flag: "--effort" })
        ),
        "a script or -p run sends the requests of its engine as it is: the flag is of `tongs run PROMPT`"
    );
}

#[test]
fn add_dir_may_be_given_more_than_once_with_a_ro_suffix_and_goes_only_with_a_prompt_or_the_chat() {
    use tongs_core::workfolder::Access;

    let got = agent("run --endpoint http://h:1 --add-dir /a --add-dir=../b:ro go")
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        got.add_dirs
            .iter()
            .map(|dir| (dir.path.as_str(), dir.access))
            .collect::<Vec<_>>(),
        [("/a", Access::ReadWrite), ("../b", Access::ReadOnly)],
        "each occurrence adds a folder, in the order given"
    );
    assert_eq!(
        chat("chat --add-dir /a")
            .unwrap_or_else(|error| panic!("{error}"))
            .add_dirs
            .len(),
        1
    );
    assert!(
        chat("chat")
            .unwrap_or_else(|error| panic!("{error}"))
            .add_dirs
            .is_empty()
    );
    let Err(ArgError::BadValue { flag, given, .. }) = chat("chat --add-dir :ro") else {
        panic!("a suffix alone names no folder");
    };
    assert_eq!((flag, given.as_str()), ("--add-dir", ":ro"));
    assert!(
        matches!(
            run("run --endpoint http://h:1 --script s.txt --add-dir /a"),
            Err(ArgError::NeedsPrompt { flag: "--add-dir" })
        ),
        "a script or -p run has no file tools to grant"
    );
}

// PIN(2026-12-12): `--freeze` is new; each branch of its parser is read here, and the refusals by name.
#[test]
fn freeze_may_be_given_more_than_once_takes_a_glob_and_goes_only_with_a_prompt_or_the_chat() {
    let got = agent("run --endpoint http://h:1 --freeze tests/** --freeze=*.lock go")
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        got.freeze,
        ["tests/**", "*.lock"],
        "each occurrence adds a glob, in the order given, as written"
    );
    assert_eq!(
        chat("chat --freeze src/**")
            .unwrap_or_else(|error| panic!("{error}"))
            .freeze,
        ["src/**"],
        "tongs chat accepts --freeze GLOB and preserves the pattern"
    );
    assert!(
        chat("chat")
            .unwrap_or_else(|error| panic!("{error}"))
            .freeze
            .is_empty(),
        "without --freeze, chat starts with no frozen globs"
    );
    for bad in ["[", "a{b", "[]"] {
        let mut line = vec!["chat", "--freeze"];
        line.push(bad);
        let Err(ArgError::BadValue { flag, given, .. }) = parse_words(&line) else {
            panic!("{bad:?} is not a glob pattern");
        };
        assert_eq!(flag, "--freeze", "bad glob refusal names --freeze");
        assert_eq!(given, bad, "bad glob refusal quotes the offending pattern");
    }
    assert!(
        matches!(
            run("run --endpoint http://h:1 -p hi --freeze tests/**"),
            Err(ArgError::NeedsPrompt { flag: "--freeze" })
        ),
        "a script or -p run has no tools to hold"
    );
}

/// `tongs send` with the words given, one argument each.
fn send(words: &[&str]) -> Result<SendArgs, ArgError> {
    let mut line = vec!["send"];
    line.extend_from_slice(words);
    let command = parse_words(&line)?;
    if let Command::Send(args) = command {
        Ok(args)
    } else {
        panic!("{words:?}: not a send: {command:?}")
    }
}

// RE-PIN(2026-12-12): `tongs send` is new; each branch of its parser is read here, and the refusals by name.
#[test]
fn send_reads_a_file_or_a_session_a_sender_and_one_message_in_either_form() {
    let to_file = send(&["--inbox", "in.jsonl", "stop after the tests"]).unwrap();
    assert_eq!(
        to_file,
        SendArgs {
            to: Destination::File(PathBuf::from("in.jsonl")),
            from: None,
            state_dir: None,
            said: Said::Text("stop after the tests".to_owned()),
        }
    );
    let to_session = send(&[
        "--to=0123456789abcdef0123456789abcdef",
        "--from",
        "lead",
        "--state-dir",
        "/s",
        "-",
    ])
    .unwrap();
    assert_eq!(
        to_session,
        SendArgs {
            to: Destination::Session("0123456789abcdef0123456789abcdef".to_owned()),
            from: Some("lead".to_owned()),
            state_dir: Some(PathBuf::from("/s")),
            said: Said::Stdin,
        },
        "`-` is standard input, `--to` a session, and the state directory goes with it"
    );
}

#[test]
fn send_refuses_what_it_cannot_do_by_name() {
    let refused = |words: &[&str]| send(words).unwrap_err();
    assert_eq!(
        refused(&["hello"]),
        ArgError::Send(SendWords::NoDestination),
        "a message with nowhere to go"
    );
    assert_eq!(
        refused(&["--inbox", "in.jsonl"]),
        ArgError::Send(SendWords::Nothing),
        "a destination with nothing to say"
    );
    assert_eq!(
        refused(&["--inbox", "in.jsonl", "two", "words"]),
        ArgError::Send(SendWords::Several {
            first: "two".to_owned(),
            extra: "words".to_owned(),
            count: 2
        }),
        "several words are not one message"
    );
    assert_eq!(
        refused(&["--to", "a", "--inbox", "b", "hello"]),
        ArgError::ConflictingFlags {
            first: "--to",
            second: "--inbox"
        }
    );
    assert_eq!(
        refused(&["--inbox", "in.jsonl", "--state-dir", "/s", "hello"]),
        ArgError::NeedsFlag {
            flag: "--state-dir",
            needs: "--to"
        },
        "the state directory is where `--to` looks for a journal"
    );
    assert_eq!(
        refused(&["--inbox", "in.jsonl", "--outbox", "out.jsonl", "hello"]),
        ArgError::UnknownFlag {
            verb: Verb::Send,
            flag: "--outbox".to_owned()
        }
    );
    for (words, name) in [
        (&["hello"][..], "no_destination"),
        (&["--inbox", "f"], "nothing_to_send"),
        (&["--inbox", "f", "a", "b"], "several_messages"),
    ] {
        let said = refused(words).to_string();
        assert!(
            said.starts_with(&format!("{name}: ")) && said.contains(" — "),
            "{name} reads `name: what — next step`: {said}"
        );
    }
}

/// A session id as the parser writes one: 32 lowercase hex digits.
const SESSION: &str = "0123456789abcdef0123456789abcdef";

/// `tongs sessions ...` as the command line reads it.
fn sessions(line: &str) -> Result<SessionsArgs, ArgError> {
    match parse(&words(line), Attached::Elsewhere) {
        Ok(Command::Sessions(args)) => Ok(args),
        Ok(other) => panic!("{line}: not a sessions command: {other:?}"),
        Err(error) => Err(error),
    }
}

/// `tongs sessions export ID` with `format`, `head` and `state_dir` as given.
fn exported(format: ExportFormat, head: Option<&str>, state_dir: Option<PathBuf>) -> SessionsArgs {
    let id = SESSION
        .parse()
        .unwrap_or_else(|error| panic!("{SESSION} is a session id: {error}"));
    SessionsArgs {
        action: SessionsAction::Export(SessionsExportArgs {
            id,
            format,
            head: head.map(str::to_owned),
            state_dir,
        }),
    }
}

#[test]
fn export_names_a_session_and_reads_its_flags_in_either_form_and_any_order() {
    assert_eq!(
        sessions(&format!("sessions export {SESSION}")),
        Ok(exported(ExportFormat::Markdown, None, None)),
        "the id alone: Markdown, the active head, the default state directory"
    );
    assert_eq!(
        sessions(&format!("sessions export {SESSION} --format markdown")),
        Ok(exported(ExportFormat::Markdown, None, None)),
        "`markdown` is `md`"
    );
    assert_eq!(
        sessions(&format!(
            "sessions --format=json --head=main export {SESSION} --state-dir /st"
        )),
        Ok(exported(
            ExportFormat::Json,
            Some("main"),
            Some(PathBuf::from("/st"))
        )),
        "the flags may come before the id, and each value may follow `=`"
    );
    assert_eq!(
        sessions(&format!("sessions export {SESSION} --head b1 --format md")),
        Ok(exported(ExportFormat::Markdown, Some("b1"), None)),
        "or after it, as the next argument"
    );
}

#[test]
fn export_refuses_by_name_what_it_cannot_do() {
    assert_eq!(
        sessions("sessions export").unwrap_err(),
        ArgError::Export(Box::new(ExportWords::NoSession)),
        "no id"
    );
    assert_eq!(
        sessions(&format!("sessions export {SESSION} extra")).unwrap_err(),
        ArgError::Export(Box::new(ExportWords::Several {
            first: SESSION.to_owned(),
            extra: "extra".to_owned(),
            count: 2
        })),
        "a word after the id"
    );
    assert_eq!(
        sessions("sessions export chit").unwrap_err(),
        ArgError::Export(Box::new(ExportWords::NotSession(ParseIdError::NotHex {
            what: "session id",
            digits: 32,
            text: "chit".to_owned()
        }))),
        "a word that is not a session id"
    );
    assert_eq!(
        sessions(&format!("sessions export {SESSION} --format yaml")).unwrap_err(),
        ArgError::BadValue {
            flag: "--format",
            given: "yaml".to_owned(),
            expected: "`md` or `json`"
        },
        "a form that is not one of the two"
    );
    assert_eq!(
        sessions(&format!("sessions export {SESSION} --format")).unwrap_err(),
        ArgError::MissingValue {
            flag: "--format",
            value: "WORD"
        },
        "a flag that takes a value and was given none"
    );
    for (line, flag) in [
        ("sessions --format md", "--format"),
        ("sessions --head main", "--head"),
        ("sessions list --format json", "--format"),
        ("sessions list --head=main", "--head"),
        ("sessions --state-dir /s --format md", "--format"),
    ] {
        assert_eq!(
            sessions(line).unwrap_err(),
            ArgError::NeedsFlag {
                flag,
                needs: "export"
            },
            "{line}: the two flags go with export alone"
        );
    }
    for (line, name) in [
        ("sessions export", "no_session_id"),
        ("sessions export chit", "not_hex"),
        ("sessions --format md", "needs_flag"),
        ("sessions list --head main", "needs_flag"),
    ] {
        let said = sessions(line).unwrap_err().to_string();
        let prefix = format!("{name}: ");
        assert!(
            said.starts_with(&prefix)
                && !said[prefix.len()..].starts_with(&prefix)
                && said.contains(" — "),
            "{name} reads `name: what — next step` without duplicating its prefix: {said}"
        );
    }
    let unknown_head = ArgError::Export(Box::new(ExportWords::UnknownHead {
        session: SESSION.parse().expect("valid session id"),
        head: "ghost".to_owned(),
        heads: vec!["main (active)".to_owned()],
    }))
    .to_string();
    assert!(
        unknown_head.starts_with("unknown_head: session ")
            && !unknown_head.contains("unknown_head: unknown_head:"),
        "unknown_head carries its name prefix once: {unknown_head}"
    );
    let several = sessions(&format!("sessions export {SESSION} extra"))
        .unwrap_err()
        .to_string();
    assert!(
        several.starts_with("several_session_ids: ") && several.contains(" — "),
        "several_session_ids reads `name: what — next step`: {several}"
    );
}

#[test]
fn the_listing_reads_as_it_did_before_export() {
    let listed = |state_dir: Option<PathBuf>| {
        Ok(SessionsArgs {
            action: SessionsAction::List(SessionsListArgs { state_dir }),
        })
    };
    assert_eq!(
        sessions("sessions"),
        listed(None),
        "the word may be left out"
    );
    assert_eq!(sessions("sessions list"), listed(None), "or given");
    assert_eq!(
        sessions("sessions --state-dir /s"),
        listed(Some(PathBuf::from("/s"))),
        "the state directory as the next argument"
    );
    assert_eq!(
        sessions("sessions list --state-dir=/s"),
        listed(Some(PathBuf::from("/s"))),
        "or after `=`"
    );
    for (line, given) in [
        ("sessions --state-dir /s list", "list"),
        ("sessions list list", "list"),
        ("sessions show", "show"),
        ("sessions list export", "export"),
    ] {
        assert_eq!(
            sessions(line).unwrap_err(),
            ArgError::UnexpectedArgument {
                verb: Verb::Sessions,
                given: given.to_owned()
            },
            "{line}: a word that is neither `list` nor a flag"
        );
    }
    assert_eq!(
        sessions("sessions export").unwrap_err().name(),
        "no_session_id",
        "every refusal of export has a name a script can match on"
    );
}

// RE-PIN(2026-12-12): `--inbox` and `--outbox` are new flags of the run and the chat.
#[test]
fn inbox_and_outbox_are_read_by_the_run_and_the_chat_and_an_outbox_needs_tools() {
    let run = agent("run --endpoint http://h --inbox in.jsonl --outbox out.jsonl go").unwrap();
    assert_eq!(run.inbox, Some(PathBuf::from("in.jsonl")));
    assert_eq!(run.outbox, Some(PathBuf::from("out.jsonl")));
    let chatted = chat("chat --inbox=in.jsonl --outbox=out.jsonl").unwrap();
    assert_eq!(chatted.inbox, Some(PathBuf::from("in.jsonl")));
    assert_eq!(chatted.outbox, Some(PathBuf::from("out.jsonl")));
    let none = agent("run --endpoint http://h go").unwrap();
    assert_eq!((none.inbox, none.outbox), (None, None), "off unless asked");
    let conflict = ArgError::ConflictingFlags {
        first: "--no-tools",
        second: "--outbox",
    };
    assert_eq!(
        agent("run --endpoint http://h --no-tools --outbox out.jsonl go").unwrap_err(),
        conflict,
        "a session with no tool cannot have the tool that tells"
    );
    assert_eq!(
        chat("chat --no-tools --outbox out.jsonl").unwrap_err(),
        conflict
    );
    assert!(
        agent("run --endpoint http://h -p text --inbox in.jsonl").is_err(),
        "a script or a `-p` run reads no inbox"
    );
}

/// The command a list of arguments is, one argument each, so a value may hold a space or a line break.
fn parsed(list: &[&str]) -> Result<Command, ArgError> {
    let list: Vec<OsString> = list.iter().map(OsString::from).collect();
    parse(&list, Attached::Elsewhere)
}

// 2026-12-13: `--language NAME`, a new flag of `tongs chat` and `tongs run PROMPT`.
#[test]
fn language_is_read_by_the_chat_and_the_prompt_run_and_is_none_without_the_flag() {
    let Ok(Command::Chat(chatted)) = parsed(&["chat", "--language", "Brazilian Portuguese"]) else {
        panic!("not a chat");
    };
    assert_eq!(
        chatted.language,
        Some(Language::parse("Brazilian Portuguese").unwrap())
    );
    assert_eq!(
        chatted.flags().language,
        chatted.language.as_ref(),
        "the flag reaches the settings' flags, which win over the file's key"
    );
    let Ok(Command::Chat(inline)) = parsed(&["chat", "--language=한국어"]) else {
        panic!("not a chat");
    };
    assert_eq!(inline.language, Some(Language::parse("한국어").unwrap()));
    let Ok(Command::Agent(ran)) = parsed(&[
        "run",
        "--endpoint",
        "http://h",
        "--language",
        " Korean ",
        "go",
    ]) else {
        panic!("not an agent run");
    };
    assert_eq!(ran.language, Some(Language::parse("Korean").unwrap()));
    assert_eq!(ran.flags().language, ran.language.as_ref());
    assert_eq!(chat("chat").unwrap().language, None, "off unless asked");
    assert_eq!(
        agent("run --endpoint http://h go").unwrap().language,
        None,
        "off unless asked"
    );
}

#[test]
fn a_script_or_p_run_refuses_language_by_name() {
    for list in [
        [
            "run",
            "--endpoint",
            "http://h",
            "-p",
            "text",
            "--language",
            "Korean",
        ],
        [
            "run",
            "--endpoint",
            "http://h",
            "--script",
            "s.txt",
            "--language",
            "Korean",
        ],
    ] {
        assert_eq!(
            parsed(&list).unwrap_err(),
            ArgError::NeedsPrompt { flag: "--language" },
            "{list:?}: the flag is of `tongs run PROMPT`, whose system text is the one that names the language"
        );
    }
}

#[test]
fn the_refusal_of_language_on_a_p_run_names_the_real_reason_and_not_the_tools() {
    let said = parsed(&[
        "run",
        "--endpoint",
        "http://h",
        "-p",
        "text",
        "--language",
        "Korean",
    ])
    .unwrap_err()
    .to_string();
    assert!(
        said.contains("a -p run is a measurement") && !said.contains("whose tools it is about"),
        "{said}"
    );
    let other = parsed(&["run", "--endpoint", "http://h", "-p", "text", "--no-mcp"])
        .unwrap_err()
        .to_string();
    assert!(
        other.contains("whose tools it is about"),
        "every other flag keeps its text: {other}"
    );
}

#[test]
fn a_language_that_is_not_one_is_refused_by_the_flag_with_what_was_wrong() {
    let long = "x".repeat(41);
    let breaks = ["a\nb", "tab\there", "esc\u{1b}x"];
    let cases = [
        ("", "an empty one names none"),
        ("   ", "an empty one names none"),
        (long.as_str(), "longer"),
        (breaks[0], "line break"),
        (breaks[1], "line break"),
        (breaks[2], "line break"),
    ];
    for (given, says) in cases {
        for list in [
            vec!["chat", "--language", given],
            vec!["run", "--endpoint", "http://h", "--language", given, "go"],
        ] {
            let Err(error @ ArgError::BadValue { flag, expected, .. }) = parsed(&list) else {
                panic!("{list:?}: a bad language is accepted");
            };
            assert_eq!(flag, "--language");
            assert!(expected.contains(says), "{expected}");
            let said = error.to_string();
            assert!(said.starts_with("bad_value: --language takes "), "{said}");
            assert_eq!(error.name(), "bad_value");
        }
    }
}

#[test]
fn language_beside_system_none_on_one_command_is_refused_and_beside_any_other_system_is_not() {
    for list in [
        vec!["chat", "--language", "Korean", "--system", "none"],
        vec![
            "run",
            "--endpoint",
            "http://h",
            "--system",
            "none",
            "--language",
            "Korean",
            "go",
        ],
    ] {
        assert_eq!(
            parsed(&list).unwrap_err(),
            ArgError::ConflictingFlags {
                first: "--language",
                second: "--system none"
            },
            "{list:?}: `none` is no text of its own, and the sentence is part of a text"
        );
    }
    for system in ["default", "./mine.md"] {
        assert!(
            parsed(&["chat", "--language", "Korean", "--system", system]).is_ok(),
            "{system}"
        );
    }
}
