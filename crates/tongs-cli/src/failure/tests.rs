//! Every failure: its text has the refusal shape, and its exit code is the one the design table gives.

use std::io;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use tongs_core::engine::openai::{
    ConnectError, Endpoint, Millis as WireMillis, ServerError as WireError, SetupError,
};
use tongs_core::engine::{EngineError, RetryAfter, ServerError};
use tongs_core::entry::{HeadName, Kind, NameError};
use tongs_core::facts::ReuseModel;
use tongs_core::ids::{EntryId, IdsError, SessionId};
use tongs_core::journal::JournalError;
use tongs_core::run::{ConfigError, GaveUp, RunError, SessionError, Stop};
use tongs_core::tools::{ToolError, Unavailable};
use tongs_core::units::{Bytes, Millis};
use tongs_core::workfolder::{RootFault, WorkFolderError};

use super::{Asker, Failure, KeyError, attributed, of_engine, of_run, of_status, with_flag};
use crate::app::{input, project};
use crate::args::ArgError;
use crate::config::{self, Address, Origin, Pick, Var};
use crate::exit::Exit;
use crate::player::{Incomplete, PlayError};
use crate::script::{self, Place, ScriptError, ScriptLine};
use crate::state_dir::{self, Os};

fn path() -> PathBuf {
    PathBuf::from("s.txt")
}

fn server_error() -> ServerError {
    ServerError {
        kind: Some("t".to_owned()),
        code: None,
        message: "m".to_owned(),
    }
}

fn wire_error() -> WireError {
    WireError {
        kind: Some("t".to_owned()),
        code: None,
        message: "m".to_owned(),
    }
}

fn session() -> SessionId {
    SessionId::from_bytes([7; 16])
}

/// A run of a script or of a prompt that ended in `error`.
fn play(error: PlayError) -> Failure {
    Failure::Play(Box::new(error))
}

/// Line `number` of the script `path()`, with no `cancel` before it.
fn script_line(number: usize) -> ScriptLine {
    ScriptLine {
        script: path(),
        number,
        cancel_after: None,
    }
}

/// The place of a run on line `number` of the script `path()`.
fn line(number: usize) -> Place {
    Place::Line(Box::new(script_line(number)))
}

fn script_error() -> ScriptError {
    script::parse(Path::new("s.txt"), "bogus x").unwrap_err()
}

fn setup_endpoint() -> SetupError {
    Endpoint::parse("not a url").unwrap_err()
}

fn no_state_dir() -> state_dir::NoStateDir {
    state_dir::resolve(Os::Unix, None, &|_| None).unwrap_err()
}

fn bad_reuse() -> tongs_core::facts::FactError {
    "nonsense".parse::<ReuseModel>().unwrap_err()
}

/// The failures of the command line, the script and the settings, with the exit code each gives.
fn setup_failures() -> Vec<(Failure, Exit)> {
    vec![
        (Failure::Args(ArgError::NoCommand), Exit::Usage),
        (Failure::Args(ArgError::NothingToRun), Exit::Usage),
        (Failure::StateDir(no_state_dir()), Exit::Config),
        (
            Failure::ScriptRead {
                path: path(),
                error: io::Error::from(io::ErrorKind::NotFound),
            },
            Exit::NoScript,
        ),
        (
            Failure::ScriptNotUtf8 {
                path: path(),
                valid_up_to: 3,
            },
            Exit::BadScript,
        ),
        (
            Failure::Script {
                path: path(),
                error: script_error(),
            },
            Exit::BadScript,
        ),
        (
            Failure::Script {
                path: path(),
                error: ScriptError::Empty,
            },
            Exit::BadScript,
        ),
        (
            Failure::Reuse {
                error: bad_reuse(),
                origin: Origin::Flag,
            },
            Exit::Usage,
        ),
        (
            Failure::Key(KeyError::Unset {
                name: "K".to_owned(),
                origin: Origin::Flag,
            }),
            Exit::Config,
        ),
        (
            Failure::Key(KeyError::NotUnicode {
                name: "K".to_owned(),
            }),
            Exit::Config,
        ),
        (
            Failure::Key(KeyError::Unusable {
                name: "K".to_owned(),
                why: "has a newline",
            }),
            Exit::Config,
        ),
        (
            Failure::Endpoint {
                error: setup_endpoint(),
                origin: Origin::Env(Var::Endpoint),
            },
            Exit::Usage,
        ),
        (Failure::NoEndpoint, Exit::Usage),
        (
            Failure::Theme {
                given: "pink".to_owned(),
                origin: Origin::Flag,
            },
            Exit::Usage,
        ),
        (
            Failure::Sandbox {
                given: "strict".to_owned(),
                origin: Origin::Flag,
            },
            Exit::Usage,
        ),
        (
            Failure::SandboxTemp {
                error: io::Error::from(io::ErrorKind::PermissionDenied),
                base: path(),
            },
            Exit::Config,
        ),
        (Failure::SandboxRun(Unavailable::NoLandlock), Exit::Config),
        (
            Failure::ConfigFile(config::Error::EndpointNotUnicode),
            Exit::Usage,
        ),
        (
            Failure::ConfigFile(config::Error::Exists { path: path() }),
            Exit::Config,
        ),
        (
            Failure::ConfigFile(config::Error::Write {
                path: path(),
                error: io::Error::from(io::ErrorKind::PermissionDenied),
            }),
            Exit::CantCreate,
        ),
    ]
}

/// A refusal of the connect whose address is not said to come from anywhere.
fn connect(error: ConnectError) -> Failure {
    Failure::Connect { error, from: None }
}

/// A server nothing answers at.
fn dead() -> ConnectError {
    ConnectError::Unreachable {
        endpoint: "http://127.0.0.1:8080".to_owned(),
        detail: "refused".to_owned(),
    }
}

#[test]
fn a_refusal_of_the_connect_says_where_the_address_came_from_and_what_to_do_about_it() {
    let said = |from| {
        Failure::Connect {
            error: dead(),
            from: Some(Box::new(from)),
        }
        .to_string()
    };
    let bare = connect(dead()).to_string();
    assert!(
        bare.starts_with("connect: no response from http://127.0.0.1:8080 (refused) — check that")
            && !bare.contains("The address"),
        "no address known: the refusal as the core words it: {bare}"
    );
    let default = said(Address::Engine {
        name: "local".to_owned(),
        pick: Pick::Default,
        file: PathBuf::from("/p/config.json"),
    });
    assert!(
        default.starts_with(&bare)
            && default.ends_with(". The address is the `endpoint` of engine `local` in /p/config.json, the file's default: start the server there, or choose another engine with --engine NAME or an address with --endpoint URL"),
        "{default}"
    );
    let named = said(Address::Engine {
        name: "local".to_owned(),
        pick: Pick::Flag,
        file: PathBuf::from("/p/config.json"),
    });
    assert!(
        named.contains(
            "engine `local` in /p/config.json, named with --engine: start the server there"
        ) && !named.contains("default"),
        "{named}"
    );
    assert!(said(Address::Flag).ends_with(
        ". The address was given with --endpoint: start a server there, or fix the address"
    ),);
    assert!(
        said(Address::Env(Var::Endpoint)).ends_with(
            ". The address is the value of $TONGS_ENDPOINT: start a server there, or change or unset the variable"
        ),
    );
    // A server that answered with no list route, or with what is not a list, is a server at some address that may not be
    // its base: the step is to fix the address, not to start a server.
    let answered = ConnectError::Refused {
        endpoint: "http://h".to_owned(),
        status: 404,
        error: tongs_core::engine::openai::ServerError {
            kind: None,
            code: None,
            message: "no route".to_owned(),
        },
    };
    let text = Failure::Connect {
        error: answered.clone(),
        from: Some(Box::new(Address::Flag)),
    }
    .to_string();
    assert!(
        text.ends_with(
            ". The address was given with --endpoint: fix it if it is not the server's base"
        ) && !text.contains("start a server"),
        "{text}"
    );
    // A refusal that is not about the address says nothing of where it came from: a key, a limit, a fault of its own.
    for status in [401, 429, 503] {
        let ConnectError::Refused {
            endpoint, error, ..
        } = answered.clone()
        else {
            panic!("built as a refusal");
        };
        let error = ConnectError::Refused {
            endpoint,
            status,
            error,
        };
        let text = Failure::Connect {
            error: error.clone(),
            from: Some(Box::new(Address::Flag)),
        }
        .to_string();
        assert_eq!(text, error.to_string(), "status {status}");
    }
    for error in [
        ConnectError::Setup(SetupError::Tls {
            detail: "d".to_owned(),
        }),
        ConnectError::Identity(tongs_core::engine::openai::IdentityError::NoModels),
    ] {
        let text = Failure::Connect {
            error: error.clone(),
            from: Some(Box::new(Address::Flag)),
        }
        .to_string();
        assert_eq!(text, error.to_string(), "{error:?}");
    }
}

/// The failures of attaching to the server.
fn connect_failures() -> Vec<(Failure, Exit)> {
    vec![
        (
            connect(ConnectError::Setup(SetupError::Tls {
                detail: "d".to_owned(),
            })),
            Exit::Config,
        ),
        (
            connect(ConnectError::Unreachable {
                endpoint: "e".to_owned(),
                detail: "d".to_owned(),
            }),
            Exit::Unavailable,
        ),
        (
            connect(ConnectError::NotOpenAi {
                endpoint: "e".to_owned(),
                what: "w".to_owned(),
            }),
            Exit::Unavailable,
        ),
        (
            connect(ConnectError::Refused {
                endpoint: "e".to_owned(),
                status: 401,
                error: wire_error(),
            }),
            Exit::NoPermission,
        ),
        (
            connect(ConnectError::Refused {
                endpoint: "e".to_owned(),
                status: 503,
                error: wire_error(),
            }),
            Exit::TryAgain,
        ),
        (
            connect(ConnectError::Refused {
                endpoint: "e".to_owned(),
                status: 404,
                error: wire_error(),
            }),
            Exit::Unavailable,
        ),
        (
            connect(ConnectError::TimedOut {
                endpoint: "e".to_owned(),
                waited: WireMillis::new(5),
            }),
            Exit::TryAgain,
        ),
    ]
}

/// The ways the session cannot be made or moved, with the exit code each must give.
fn session_failures() -> Vec<(Failure, Exit)> {
    vec![
        (
            Failure::Session(SessionError::Locked {
                session: session(),
                holder: None,
            }),
            Exit::Internal,
        ),
        (
            Failure::Session(SessionError::HeldHere { session: session() }),
            Exit::Internal,
        ),
        (
            Failure::Session(SessionError::Busy { session: session() }),
            Exit::Internal,
        ),
        (Failure::Session(SessionError::NoFactStore), Exit::Internal),
        (
            Failure::Session(SessionError::NotABranchPoint {
                entry: EntryId::from_bytes([1; 16]),
                kind: Kind::Assistant,
            }),
            Exit::BadScript,
        ),
        (
            Failure::Session(SessionError::UnknownEntry {
                session: session(),
                entry: EntryId::from_bytes([1; 16]),
            }),
            Exit::BadScript,
        ),
        (
            Failure::Session(SessionError::UnknownHead {
                session: session(),
                head: HeadName::new("try-1").unwrap(),
            }),
            Exit::BadScript,
        ),
        (
            Failure::Session(SessionError::HeadExists {
                head: HeadName::new("try-1").unwrap(),
                at: EntryId::from_bytes([1; 16]),
            }),
            Exit::BadScript,
        ),
        (
            Failure::Session(SessionError::Tools(ToolError::UnknownTool {
                name: "x".to_owned(),
                known: Vec::new(),
            })),
            Exit::Internal,
        ),
        (
            Failure::Session(SessionError::Wire(
                tongs_core::wire::WireError::BadExtraField {
                    given: "custom_budget".to_owned(),
                    why: "collides with the active budget_field",
                },
            )),
            Exit::Config,
        ),
        (Failure::SessionTooLarge(too_large()), Exit::CantCreate),
        (
            Failure::TimedOut {
                seconds: NonZeroU64::MIN,
            },
            Exit::TimedOut,
        ),
    ]
}

/// The refusal of a header longer than a store reads.
fn too_large() -> SessionError {
    SessionError::Journal(JournalError::HeaderTooLarge {
        session: session(),
        size: Bytes::new(70_000),
        bound: Bytes::new(65_536),
        system: Bytes::new(1_000),
        tools: Bytes::new(68_000),
    })
}

/// The failures of the harness and of a run, and of the output.
fn run_failures() -> Vec<(Failure, Exit)> {
    vec![
        (Failure::Ids(IdsError::NoRandomness), Exit::Internal),
        (Failure::Ids(IdsError::NoHolderToken), Exit::Internal),
        (Failure::Config(ConfigError::NoEngine), Exit::Internal),
        (
            play(PlayError::Run {
                at: line(2),
                error: RunError::Busy { session: session() },
            }),
            Exit::Internal,
        ),
        (
            play(PlayError::Run {
                at: line(2),
                error: RunError::Name(NameError::Bad {
                    what: "error name",
                    rule: "lowercase letters, digits and underscores",
                    text: "Bad".to_owned(),
                }),
            }),
            Exit::Internal,
        ),
        (
            play(PlayError::Run {
                at: line(2),
                error: RunError::NothingToResume {
                    session: session(),
                    last: Kind::Assistant,
                },
            }),
            Exit::BadScript,
        ),
        (
            play(PlayError::Run {
                at: line(2),
                error: RunError::ContextFull {
                    error: server_error(),
                    relief: tongs_core::compaction::Relief::Compact,
                },
            }),
            Exit::BadScript,
        ),
        (
            play(PlayError::Run {
                at: line(2),
                error: RunError::Unreadable {
                    error: server_error(),
                },
            }),
            Exit::Protocol,
        ),
        (
            play(PlayError::Run {
                at: line(2),
                error: RunError::Engine(EngineError::Connect {
                    url: "u".to_owned(),
                    detail: "d".to_owned(),
                }),
            }),
            Exit::Unavailable,
        ),
        (
            play(PlayError::Output(io::Error::from(
                io::ErrorKind::BrokenPipe,
            ))),
            Exit::Output,
        ),
        (play(PlayError::Lagged { dropped: 3 }), Exit::Internal),
        (
            play(PlayError::CancelNotReached {
                at: script_line(4),
                after: 9,
                seen: 2,
            }),
            Exit::BadScript,
        ),
        (play(PlayError::RunVanished { at: line(2) }), Exit::Internal),
        (
            play(PlayError::Incomplete(Incomplete::Stopped(Stop::Length))),
            Exit::Incomplete,
        ),
        (
            play(PlayError::Incomplete(Incomplete::Stopped(Stop::TurnLimit))),
            Exit::Incomplete,
        ),
        (
            play(PlayError::Incomplete(Incomplete::Finish(Some(
                "content_filter".to_owned(),
            )))),
            Exit::Incomplete,
        ),
        (
            play(PlayError::Incomplete(Incomplete::Finish(None))),
            Exit::Incomplete,
        ),
        (
            play(PlayError::Incomplete(Incomplete::Empty)),
            Exit::Incomplete,
        ),
        (
            play(PlayError::Incomplete(Incomplete::EmptyTwice)),
            Exit::Incomplete,
        ),
        (
            play(PlayError::Incomplete(Incomplete::NoAnswer)),
            Exit::Internal,
        ),
        (
            Failure::Output(io::Error::from(io::ErrorKind::BrokenPipe)),
            Exit::Output,
        ),
        (
            Failure::Runtime(io::Error::from(io::ErrorKind::OutOfMemory)),
            Exit::Internal,
        ),
    ]
}

/// The failures of the prompt, the project file and `--continue`, with the exit code each gives.
fn first_hour_failures() -> Vec<(Failure, Exit)> {
    vec![
        (Failure::Prompt(input::Error::Empty), Exit::Usage),
        (
            Failure::Prompt(input::Error::Read(io::Error::from(
                io::ErrorKind::BrokenPipe,
            ))),
            Exit::NoScript,
        ),
        (Failure::Prompt(input::Error::TooLarge), Exit::BadScript),
        (
            Failure::Prompt(input::Error::NotUtf8 { valid_up_to: 3 }),
            Exit::BadScript,
        ),
        (
            Failure::ProjectFile(project::Error::Unreadable {
                path: PathBuf::from("w/AGENTS.md"),
                error: io::Error::from(io::ErrorKind::PermissionDenied),
            }),
            Exit::Config,
        ),
        (
            Failure::ProjectFile(project::Error::NotAFile {
                path: PathBuf::from("w/AGENTS.md"),
            }),
            Exit::Config,
        ),
        (
            Failure::ProjectFile(project::Error::DanglingLink {
                path: PathBuf::from("w/AGENTS.md"),
                target: PathBuf::from("CLAUDE.md"),
            }),
            Exit::Config,
        ),
        (
            Failure::ProjectFile(project::Error::TooLarge {
                path: PathBuf::from("w/AGENTS.md"),
            }),
            Exit::Config,
        ),
        (
            Failure::ProjectFile(project::Error::NotUtf8 {
                path: PathBuf::from("w/AGENTS.md"),
                valid_up_to: 5,
            }),
            Exit::Config,
        ),
        (
            Failure::NoSessionToContinue {
                elsewhere: 0,
                unrecorded: 0,
                unreadable: 0,
            },
            Exit::Usage,
        ),
        (
            Failure::NoSessionToContinue {
                elsewhere: 3,
                unrecorded: 1,
                unreadable: 2,
            },
            Exit::Usage,
        ),
        (
            Failure::OtherFolder {
                session: SessionId::from_bytes([7; 16]),
                recorded: "/work/a".to_owned(),
                here: "/work/b".to_owned(),
            },
            Exit::Usage,
        ),
        (
            Failure::FolderNotRecorded {
                session: SessionId::from_bytes([7; 16]),
                here: "/work/b".to_owned(),
            },
            Exit::Usage,
        ),
        (
            Failure::CurrentDir {
                error: io::Error::other("gone"),
                asker: Asker::Prompt,
            },
            Exit::Config,
        ),
        (Failure::DumbTerminal { term: None }, Exit::Config),
        (
            Failure::DumbTerminal {
                term: Some(String::new()),
            },
            Exit::Config,
        ),
        (
            Failure::DumbTerminal {
                term: Some("dumb".to_owned()),
            },
            Exit::Config,
        ),
    ]
}

/// One failure of every kind the command can end in, with the exit code it must give.
fn table() -> Vec<(Failure, Exit)> {
    let mut all = setup_failures();
    all.extend(first_hour_failures());
    all.extend(connect_failures());
    all.extend(session_failures());
    all.extend(run_failures());
    all
}

#[test]
fn every_failure_gives_the_exit_code_the_design_table_names() {
    for (failure, want) in table() {
        assert_eq!(failure.exit(), want, "{failure}");
        assert_ne!(
            failure.exit(),
            Exit::Ok,
            "{failure}: a failure is never exit 0"
        );
    }
}

#[test]
fn every_failure_reads_name_what_dash_next_step_on_one_line() {
    for (failure, _) in table() {
        let text = failure.to_string();
        assert!(!text.contains('\n'), "{text}: one line");
        let (name, rest) = text.split_once(": ").unwrap_or_default();
        assert!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
            "{text}: starts with a snake-case name"
        );
        assert!(rest.contains(" — "), "{text}: a next step follows the dash");
    }
}

#[test]
fn a_chat_session_too_large_for_its_header_names_the_mcp_servers_as_a_way_out_and_a_run_does_not() {
    let chat = Failure::SessionTooLarge(too_large()).to_string();
    assert!(
        chat.starts_with("header_too_large: ")
            && chat.contains("--no-mcp")
            && chat.contains("mcpServers in the config file"),
        "the chat's tools are in the header: {chat}"
    );
    let run = Failure::Session(too_large()).to_string();
    assert!(
        run.starts_with("header_too_large: ")
            && !run.contains("--no-mcp")
            && !run.contains("mcpServers"),
        "`tongs run` starts no MCP server, so the way out is not its own: {run}"
    );
}

#[test]
fn a_dumb_terminal_is_refused_by_name_with_what_term_held_and_the_way_that_works() {
    for (term, said) in [
        (None, "TERM is not set"),
        (Some(""), "TERM is empty"),
        (Some("dumb"), "TERM=dumb"),
    ] {
        let text = Failure::DumbTerminal {
            term: term.map(str::to_owned),
        }
        .to_string();
        assert!(
            text.starts_with("dumb_terminal: ") && text.contains(said),
            "named, and says what TERM held ({said}): {text}"
        );
        assert!(
            text.contains("tongs run -p"),
            "and names the way that needs no cursor: {text}"
        );
        assert!(
            text.contains("`TERM=xterm-256color tongs chat`"),
            "and the way for a terminal that can move the cursor after all: {text}"
        );
    }
}

#[test]
fn a_join_error_from_the_run_task_is_internal() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap_or_else(|error| panic!("{error}"));
    let error = runtime.block_on(async {
        let task = tokio::spawn(std::future::pending::<()>());
        task.abort();
        task.await.unwrap_err()
    });
    let failure = play(PlayError::Task(error));
    assert_eq!(failure.exit(), Exit::Internal);
    assert!(
        failure
            .to_string()
            .starts_with("internal: the run's task failed"),
        "{failure}"
    );
}

#[test]
fn http_statuses_split_into_key_retry_and_give_up() {
    let cases = [
        (401, Exit::NoPermission),
        (403, Exit::NoPermission),
        (408, Exit::TryAgain),
        (425, Exit::TryAgain),
        (429, Exit::TryAgain),
        (500, Exit::TryAgain),
        (503, Exit::TryAgain),
        (599, Exit::TryAgain),
        (400, Exit::Unavailable),
        (404, Exit::Unavailable),
        (422, Exit::Unavailable),
        (600, Exit::Unavailable),
    ];
    for (status, want) in cases {
        assert_eq!(of_status(status), want, "HTTP {status}");
    }
}

#[test]
fn a_request_the_retries_did_not_get_past_is_try_again_and_a_server_never_reached_is_unavailable() {
    let refused = |status| EngineError::Http {
        status,
        error: server_error(),
        retry_after: None,
    };
    let gave_up = GaveUp::Exhausted {
        retries: 5,
        waited: Millis::new(31_000),
    };
    let limited = |status| RunError::RateLimited {
        error: Box::new(refused(status)),
        gave_up,
    };
    let unavailable = |error| RunError::EngineUnavailable {
        error: Box::new(error),
        gave_up,
    };
    for (error, want) in [
        (limited(429), "rate_limited: "),
        (limited(529), "rate_limited: "),
        (unavailable(refused(503)), "engine_unavailable: "),
        (
            unavailable(EngineError::Connect {
                url: "u".to_owned(),
                detail: "d".to_owned(),
            }),
            "engine_unavailable: ",
        ),
    ] {
        let failure = play(PlayError::Run {
            at: Place::Prompt,
            error,
        });
        assert_eq!(failure.exit(), Exit::TryAgain, "{failure}");
        assert!(failure.to_string().contains(want), "{failure}");
    }
    let never = EngineError::Connect {
        url: "u".to_owned(),
        detail: "d".to_owned(),
    };
    assert_eq!(
        play(PlayError::Run {
            at: Place::Prompt,
            error: RunError::Engine(never)
        })
        .exit(),
        Exit::Unavailable,
        "a connection refused before the run was ever answered is not retried and keeps its own exit"
    );
}

#[test]
fn every_engine_error_has_an_exit_code() {
    let partial = || Box::new(tongs_core::engine::Answer::default());
    let cases = [
        (
            EngineError::Connect {
                url: "u".to_owned(),
                detail: "d".to_owned(),
            },
            Exit::Unavailable,
        ),
        (
            EngineError::Http {
                status: 401,
                error: server_error(),
                retry_after: None,
            },
            Exit::NoPermission,
        ),
        (
            EngineError::Http {
                status: 429,
                error: server_error(),
                retry_after: Some(RetryAfter::Delay(Millis::new(1))),
            },
            Exit::TryAgain,
        ),
        (
            EngineError::StreamError {
                error: server_error(),
                partial: partial(),
            },
            Exit::TryAgain,
        ),
        (
            EngineError::StreamCut { partial: partial() },
            Exit::TryAgain,
        ),
        (
            EngineError::StreamStalled {
                idle: Millis::new(1),
                partial: partial(),
            },
            Exit::TryAgain,
        ),
        (
            EngineError::FirstTokenTimeout {
                waited: Millis::new(1),
            },
            Exit::TryAgain,
        ),
        (
            EngineError::Cancelled { partial: partial() },
            Exit::TryAgain,
        ),
        (
            EngineError::Malformed {
                what: "w".to_owned(),
                partial: partial(),
            },
            Exit::Protocol,
        ),
    ];
    for (error, want) in cases {
        assert_eq!(of_engine(&error), want, "{error}");
    }
}

#[test]
fn the_flag_is_put_after_the_name_so_the_core_text_names_where_the_value_came_from() {
    assert_eq!(
        with_flag("bad_x: `v` is no good — fix it", "--reuse"),
        "bad_x: --reuse `v` is no good — fix it"
    );
    assert_eq!(
        with_flag("no name here", "--reuse"),
        "--reuse: no name here"
    );
    let reuse = Failure::Reuse {
        error: bad_reuse(),
        origin: Origin::Flag,
    }
    .to_string();
    assert!(
        reuse.starts_with("unknown_reuse: --reuse `nonsense`"),
        "{reuse}"
    );
    let endpoint = Failure::Endpoint {
        error: setup_endpoint(),
        origin: Origin::Flag,
    }
    .to_string();
    assert!(
        endpoint.starts_with("bad_endpoint: --endpoint not a url"),
        "{endpoint}"
    );
}

/// A value of the config file's key `key`.
fn in_file(key: &str) -> Origin {
    Origin::file(std::path::Path::new("/p/config.json"), key.to_owned())
}

#[test]
fn a_value_from_the_environment_or_the_file_names_that_place_and_not_the_flag() {
    let text = "bad_x: `v` is no good — fix it";
    assert_eq!(
        attributed(text, &Origin::Env(Var::Endpoint), "--endpoint"),
        "bad_x: $TONGS_ENDPOINT `v` is no good — fix it",
        "the variable"
    );
    assert_eq!(
        attributed(text, &in_file("engines.zai.reuse"), "--reuse"),
        "bad_x: engines.zai.reuse `v` is no good — fix it (in /p/config.json)",
        "the key, and the file at the end"
    );
    let endpoint = Failure::Endpoint {
        error: setup_endpoint(),
        origin: in_file("engines.zai.endpoint"),
    }
    .to_string();
    assert!(
        endpoint.starts_with("bad_endpoint: engines.zai.endpoint not a url")
            && endpoint.ends_with("(in /p/config.json)")
            && !endpoint.contains("--endpoint"),
        "{endpoint}"
    );
    let reuse = Failure::Reuse {
        error: bad_reuse(),
        origin: in_file("engines.local.reuse"),
    }
    .to_string();
    assert!(
        reuse.starts_with("unknown_reuse: engines.local.reuse `nonsense`")
            && !reuse.contains("--reuse `"),
        "{reuse}"
    );
}

#[test]
fn a_theme_from_the_file_names_the_key_and_a_theme_from_the_flag_names_the_flag() {
    let flag = Failure::Theme {
        given: "pink".to_owned(),
        origin: Origin::Flag,
    }
    .to_string();
    assert_eq!(
        flag,
        "bad_theme: --theme pink is not a theme — use dark, light, forge, tokyo-night, catppuccin, rose-pine or mono (with optional -dark or -light)"
    );
    let file = Failure::Theme {
        given: "pink".to_owned(),
        origin: in_file("theme"),
    }
    .to_string();
    assert_eq!(
        file,
        "bad_theme: `theme` of /p/config.json is not a theme — use dark, light, forge, tokyo-night, catppuccin, rose-pine or mono (with optional -dark or -light)"
    );
}

#[test]
fn a_sandbox_word_from_the_file_names_the_key_and_one_from_the_flag_names_the_flag() {
    let flag = Failure::Sandbox {
        given: "strict".to_owned(),
        origin: Origin::Flag,
    }
    .to_string();
    assert_eq!(
        flag,
        "bad_sandbox: --sandbox strict is not a sandbox level — use work-folder or off"
    );
    let file = Failure::Sandbox {
        given: "strict".to_owned(),
        origin: in_file("sandbox"),
    }
    .to_string();
    assert_eq!(
        file,
        "bad_sandbox: `sandbox` of /p/config.json is not a sandbox level — use work-folder or off"
    );
}

#[test]
fn a_temp_folder_that_cannot_be_made_names_the_folder_and_the_way_out() {
    let text = Failure::SandboxTemp {
        error: io::Error::from(io::ErrorKind::PermissionDenied),
        base: PathBuf::from("/var/scratch"),
    }
    .to_string();
    assert!(
        text.starts_with(
            "sandbox_temp_failed: cannot make the session's temp folder in /var/scratch: "
        ),
        "{text}"
    );
    assert!(
        text.ends_with("set TMPDIR to a folder you can write, or start with --sandbox off"),
        "{text}"
    );
}

#[test]
fn a_run_refused_by_the_sandbox_names_the_reason_the_rule_and_the_way_out() {
    let text = Failure::SandboxRun(Unavailable::NoLandlock).to_string();
    assert_eq!(
        text,
        "sandbox_unavailable: this kernel was built without Landlock — work-folder was asked for by name, so no command may run unconfined and the run does not start; use a kernel built with CONFIG_SECURITY_LANDLOCK (Linux 6.2 or later), or set the sandbox to off"
    );
}

#[test]
fn a_script_failure_names_the_file_and_the_line() {
    let text = Failure::Script {
        path: path(),
        error: script_error(),
    }
    .to_string();
    assert!(
        text.starts_with("unknown_directive: s.txt line 1: "),
        "{text}"
    );
    let text = Failure::Script {
        path: path(),
        error: ScriptError::Empty,
    }
    .to_string();
    assert!(
        text.starts_with("empty_script: s.txt: "),
        "{text}: no line for an empty script"
    );
}

#[test]
fn a_key_failure_never_holds_the_key() {
    let text = Failure::Key(KeyError::Unusable {
        name: "MY_KEY".to_owned(),
        why: "has a newline",
    })
    .to_string();
    assert!(text.contains("$MY_KEY"), "{text}: it names the variable");
    let text = Failure::Key(KeyError::Unset {
        name: "MY_KEY".to_owned(),
        origin: Origin::Flag,
    })
    .to_string();
    assert!(
        text.contains("export MY_KEY=KEY") && text.ends_with("or leave out --key-env"),
        "{text}"
    );
}

#[test]
fn an_unset_key_variable_named_by_the_file_says_which_key_to_remove_and_not_the_flag() {
    let text = Failure::Key(KeyError::Unset {
        name: "MY_KEY".to_owned(),
        origin: in_file("engines.zai.key_env"),
    })
    .to_string();
    assert_eq!(
        text,
        "key_env_unset: $MY_KEY is unset or empty — export it (export MY_KEY=KEY), or remove `engines.zai.key_env` from /p/config.json"
    );
}

#[test]
fn a_refused_key_in_the_middle_of_a_script_points_to_the_key_flag() {
    for status in [401, 403] {
        let error = RunError::Engine(EngineError::Http {
            status,
            error: server_error(),
            retry_after: None,
        });
        let text = play(PlayError::Run { at: line(3), error }).to_string();
        assert!(
            text.starts_with(&format!(
                "http_{status}: the server refused the key: m (script s.txt, line 3)"
            )),
            "{text}"
        );
        assert!(
            text.ends_with("pass its name with --key-env NAME"),
            "{text}"
        );
    }
}

#[test]
fn an_engines_400_with_the_images_hint_exits_as_the_engines_400_does() {
    let http = || EngineError::Http {
        status: 400,
        error: server_error(),
        retry_after: None,
    };
    assert_eq!(
        of_run(&RunError::EngineWithImages {
            error: http(),
            images: 2
        }),
        of_run(&RunError::Engine(http())),
        "the hint adds a line to the text and changes no class"
    );
}

// RE-PIN(2026-12-12): this test said `(the prompt)` after a prompt run's failure, which a person reads as a
// placeholder that leaked into the message (the first-run audit). A prompt run has one place, so the message
// names none; a script, which has many, still names its file and line, and the text that names a place as a subject
// (`the run at the prompt vanished`) is unchanged.
#[test]
fn a_run_of_a_prompt_names_no_place_where_a_script_names_its_file_and_line() {
    let text = play(PlayError::Run {
        at: Place::Prompt,
        error: RunError::Engine(EngineError::Http {
            status: 401,
            error: server_error(),
            retry_after: None,
        }),
    })
    .to_string();
    assert!(
        text.starts_with("http_401: the server refused the key: m — set the variable"),
        "{text}"
    );
    assert!(!text.contains("(the prompt)"), "no placeholder: {text}");
    let text = play(PlayError::Run {
        at: Place::Prompt,
        error: RunError::Busy { session: session() },
    })
    .to_string();
    assert!(!text.contains("the prompt"), "{text}");
    let text = play(PlayError::Run {
        at: line(2),
        error: RunError::Busy { session: session() },
    })
    .to_string();
    assert!(
        text.ends_with("(script s.txt, line 2)"),
        "a script run names its place: {text}"
    );
    let text = play(PlayError::Run {
        at: line(2),
        error: RunError::Engine(EngineError::Http {
            status: 403,
            error: server_error(),
            retry_after: None,
        }),
    })
    .to_string();
    assert!(
        text.starts_with(
            "http_403: the server refused the key: m (script s.txt, line 2) — set the variable"
        ),
        "the refused key of a script run keeps its place: {text}"
    );
    assert!(
        play(PlayError::RunVanished { at: Place::Prompt })
            .to_string()
            .contains("the run at the prompt vanished"),
    );
    // A script is named by its file, and by the line a run is on.
    let text = play(PlayError::RunVanished { at: line(5) }).to_string();
    assert!(
        text.contains("the run at script s.txt, line 5 vanished"),
        "{text}"
    );
    let text = play(PlayError::CancelNotReached {
        at: script_line(4),
        after: 9,
        seen: 2,
    })
    .to_string();
    assert!(
        text.starts_with("cancel_not_reached: script s.txt, line 4: the run ended after 2 deltas"),
        "{text}"
    );
}

#[test]
fn an_answer_that_is_not_whole_says_what_ended_it_and_where_what_arrived_is() {
    let text = play(PlayError::Incomplete(Incomplete::Stopped(Stop::Length))).to_string();
    assert!(
        text.starts_with(
            "incomplete_answer: the answer was cut by the length limit (finish reason `length`)"
        ),
        "{text}"
    );
    assert!(
        text.contains("on stdout") && text.contains("raise the server's limit"),
        "{text}"
    );
    let text = play(PlayError::Incomplete(Incomplete::Finish(Some(
        "content_filter".to_owned(),
    ))))
    .to_string();
    assert!(
        text.contains("finish reason `content_filter`, not `stop`"),
        "{text}"
    );
    let text = play(PlayError::Incomplete(Incomplete::Empty)).to_string();
    assert!(text.contains("no text"), "{text}");
    let text = play(PlayError::Incomplete(Incomplete::EmptyTwice)).to_string();
    assert!(
        text.contains("no text") && text.contains("twice") && text.contains("asked it once more"),
        "{text}"
    );
}

/// `no_session_to_continue` with the counts, as a person reads it.
fn nothing_to_continue(elsewhere: usize, unrecorded: usize, unreadable: usize) -> String {
    Failure::NoSessionToContinue {
        elsewhere,
        unrecorded,
        unreadable,
    }
    .to_string()
}

#[test]
fn no_session_to_continue_says_how_many_journals_could_not_be_read_and_what_to_do() {
    let none = nothing_to_continue(0, 0, 0);
    assert_eq!(
        none,
        "no_session_to_continue: the state directory holds no session to continue — start one with `tongs chat`, and `tongs chat --continue` goes on from it"
    );
    let one = nothing_to_continue(0, 0, 1);
    assert!(
        one.contains("(one journal could not be read; `tongs sessions` says why)"),
        "{one}"
    );
    let some = nothing_to_continue(0, 0, 2);
    assert!(
        some.contains("(2 journals could not be read; `tongs sessions` says why)"),
        "{some}"
    );
}

#[test]
fn no_session_to_continue_counts_the_sessions_of_other_folders_and_of_none_only_when_there_are_some()
 {
    let others = nothing_to_continue(1, 0, 0);
    assert_eq!(
        others,
        "no_session_to_continue: the state directory holds no session of this folder to continue (one session belongs to another folder; `tongs sessions` says where each is, and `tongs chat --session ID --here` opens one here) — start one with `tongs chat`, and `tongs chat --continue` goes on from it"
    );
    let many = nothing_to_continue(3, 0, 0);
    assert!(
        many.contains("(3 sessions belong to other folders; "),
        "{many}"
    );
    let unrecorded = nothing_to_continue(0, 1, 0);
    assert!(
        unrecorded.contains("(one session has no recorded folder; `tongs sessions` says where each is, and `tongs chat --session ID --here` opens one here)"),
        "{unrecorded}"
    );
    let all = nothing_to_continue(2, 4, 1);
    assert!(
        all.contains("(2 sessions belong to other folders; 4 sessions have no recorded folder; ")
            && all.contains("(one journal could not be read; `tongs sessions` says why)"),
        "{all}"
    );
    for text in [&others, &many, &unrecorded, &all] {
        assert_eq!(text.lines().count(), 1, "one line: {text}");
    }
}

#[test]
fn a_session_of_another_folder_or_of_none_is_refused_by_name_with_both_folders_and_the_ways_on() {
    let session = SessionId::from_bytes([0x0a; 16]);
    let other = Failure::OtherFolder {
        session,
        recorded: "/work/a".to_owned(),
        here: "/work/b".to_owned(),
    }
    .to_string();
    assert_eq!(
        other,
        format!(
            "session_in_another_folder: session {session} was started in /work/a, not in /work/b — run it from /work/a (or pass --work /work/a), or pass --here to open it in /work/b on purpose"
        )
    );
    let none = Failure::FolderNotRecorded {
        session,
        here: "/work/b".to_owned(),
    }
    .to_string();
    assert_eq!(
        none,
        format!(
            "session_folder_not_recorded: session {session} is older than the record of a session's folder, so it is not known to belong to /work/b — pass --here to open it in /work/b on purpose, or start a new session with `tongs chat`"
        )
    );
}

/// A folder as the disk can hold it: a line break, an escape sequence and a space in one name.
const WILD: &str = "/work/a\nb\x1b[2J c";

#[test]
fn a_folder_in_a_refusal_is_one_inert_line_and_one_quoted_word_where_it_is_typed() {
    let session = SessionId::from_bytes([0x0a; 16]);
    let text = Failure::OtherFolder {
        session,
        recorded: WILD.to_owned(),
        here: "/work/b\x07".to_owned(),
    }
    .to_string();
    assert!(
        !text.chars().any(char::is_control),
        "a newline would end the one-line refusal and an escape would reach the terminal: {text:?}"
    );
    assert!(
        text.contains("was started in /work/a\\nb\\u{1b}[2J c, not in /work/b\\u{7} —"),
        "in the sentence the folders are written out: {text}"
    );
    assert!(
        text.contains("(or pass --work $'/work/a\\nb\\x1b[2J c')"),
        "and in the command the folder is one word the shell reads back whole: {text}"
    );
    let unrecorded = Failure::FolderNotRecorded {
        session,
        here: WILD.to_owned(),
    }
    .to_string();
    assert!(
        !unrecorded.chars().any(char::is_control) && unrecorded.contains("/work/a\\nb\\u{1b}[2J c"),
        "the same for the session that records none: {unrecorded:?}"
    );
}

#[test]
fn a_folder_with_a_space_is_quoted_in_the_command_and_plain_in_the_sentence() {
    let text = Failure::OtherFolder {
        session: SessionId::from_bytes([0x0a; 16]),
        recorded: "/work/my proj".to_owned(),
        here: "/work/b".to_owned(),
    }
    .to_string();
    assert!(
        text.contains("run it from /work/my proj (or pass --work '/work/my proj'),"),
        "a space would split the word of the command, not the sentence: {text}"
    );
}

#[test]
fn a_work_folder_refusal_with_a_control_character_in_the_folder_is_one_inert_line() {
    let text = Failure::Work {
        error: WorkFolderError::BadRoot {
            root: WILD.to_owned(),
            why: RootFault::Missing,
        },
        asker: Asker::Chat,
    }
    .to_string();
    assert!(
        !text.chars().any(char::is_control) && text.contains("/work/a\\nb\\u{1b}[2J c"),
        "the folder is written out, not printed raw: {text:?}"
    );
}

#[test]
fn a_current_directory_that_cannot_be_read_offers_what_the_command_that_asked_can_do() {
    for (asker, offers, lacks) in [
        (Asker::Chat, "pass --work DIR", "--no-project-file"),
        (Asker::Prompt, "pass --no-project-file", "--work"),
        (Asker::Config, "cd into a folder", "--work"),
    ] {
        let text = Failure::CurrentDir {
            error: io::Error::other("gone"),
            asker,
        }
        .to_string();
        assert!(
            text.starts_with("no_work_folder: ")
                && text.contains("gone")
                && text.contains(offers)
                && !text.contains(lacks),
            "{asker:?}: {text}"
        );
    }
}

#[test]
fn a_work_folder_refusal_names_the_flag_only_for_the_command_that_has_it() {
    for (asker, offers, flag) in [
        (Asker::Chat, "--work /work/a — b cannot be", true),
        (Asker::Prompt, "pass --no-project-file", false),
        (Asker::Config, "cd into a folder", false),
    ] {
        let text = Failure::Work {
            error: WorkFolderError::BadRoot {
                root: "/work/a — b".to_owned(),
                why: RootFault::Missing,
            },
            asker,
        }
        .to_string();
        assert!(
            text.starts_with("bad_root: ")
                && text.contains(offers)
                && text.contains("/work/a — b")
                && text.contains("--work") == flag,
            "{asker:?}: the flag is advised only where it exists: {text}"
        );
        assert_eq!(
            text.contains("grant an existing directory"),
            flag,
            "{asker:?}: the core's advice to grant a folder by its path is the chat's, which has `--work`: {text}"
        );
    }
}

#[test]
fn a_session_that_is_held_is_try_again_whoever_holds_it_and_the_words_say_who() {
    for (error, who) in [
        (
            SessionError::Locked {
                session: session(),
                holder: None,
            },
            "another client",
        ),
        (
            SessionError::Locked {
                session: session(),
                holder: Some(4242),
            },
            "another client (process 4242)",
        ),
        (
            SessionError::HeldHere { session: session() },
            "this process",
        ),
    ] {
        let failure = Failure::Open(error);
        assert_eq!(
            failure.exit(),
            Exit::TryAgain,
            "a held session is opened again later: {failure}"
        );
        let text = failure.to_string();
        assert!(
            text.contains(who) && text.contains(&session().to_string()),
            "the person is told who holds {}: {text}",
            session()
        );
    }
}

#[test]
fn a_project_file_that_cannot_be_used_is_told_to_a_command_line_with_the_flag_it_can_pass() {
    let error = project::Error::NotAFile {
        path: PathBuf::from("w/AGENTS.md"),
    };
    let by_command = error.says(project::Asker::CommandLine);
    let text = Failure::ProjectFile(error).to_string();
    assert_eq!(
        text, by_command,
        "a failed start reads the command line's form"
    );
    assert!(
        text.contains("or pass --no-project-file") && !text.contains("this session stays open"),
        "{text}"
    );
}

/// What a hostile server sends in an error: an 8-bit CSI, a bidi override, an escape sequence and a line break, in the
/// error's type and in its message.
fn hostile() -> ServerError {
    ServerError {
        kind: Some("bad\u{9b}31m_type".to_owned()),
        code: None,
        message: "oops\u{9b}31m \u{202e} after \u{1b}[2J\nsecond line".to_owned(),
    }
}

/// The failed runs whose refusal line quotes the server: the plain arm, the key arm (401, 403), a stream error and a
/// run that gave up its retries.
fn hostile_runs() -> Vec<RunError> {
    vec![
        RunError::Engine(EngineError::Http {
            status: 400,
            error: hostile(),
            retry_after: None,
        }),
        RunError::Engine(EngineError::Http {
            status: 401,
            error: hostile(),
            retry_after: None,
        }),
        RunError::Engine(EngineError::Http {
            status: 403,
            error: hostile(),
            retry_after: None,
        }),
        RunError::Engine(EngineError::StreamError {
            error: hostile(),
            partial: Box::default(),
        }),
        RunError::RateLimited {
            error: Box::new(EngineError::Http {
                status: 429,
                error: hostile(),
                retry_after: None,
            }),
            gave_up: GaveUp::Exhausted {
                retries: 5,
                waited: Millis::new(31_000),
            },
        },
    ]
}

/// Added 2026-12-13: the refusal line of a failed run printed the server's error text as it came, so a terminal
/// read an 8-bit CSI or a bidi override out of a server's reply. FAIL-first: against the old `play_failed`, each of the
/// runs below printed U+009B, U+202E, U+001B and a raw line break.
#[test]
fn the_refusal_line_of_a_failed_run_holds_no_character_a_terminal_acts_on() {
    for index in 0..hostile_runs().len() {
        for at in [Place::Prompt, line(3)] {
            let error = hostile_runs().swap_remove(index);
            let text = play(PlayError::Run { at, error }).to_string();
            assert!(
                !text.chars().any(tongs_tui::is_terminal_hazard),
                "a character a terminal acts on is printed raw: {text:?}"
            );
            assert!(
                text.contains("oops\\u{9b}31m") && text.contains("\\u{202e}"),
                "the server's words are written out, not dropped: {text:?}"
            );
        }
    }
}

/// Added 2026-12-13: the run of a prompt that ends on a stream that broke tells a person at the command line what to
/// type, not `resume_run` (an embedder's name) or a script's `resume` line; a script's line keeps the core's words.
/// FAIL-first: the line ended with the embedder's advice, `resume_run` and a `resume` line in a script.
#[test]
fn a_stream_that_broke_in_a_prompt_run_names_the_commands_that_go_on_from_the_session() {
    let broke = || {
        [
            EngineError::StreamError {
                error: server_error(),
                partial: Box::default(),
            },
            EngineError::StreamCut {
                partial: Box::default(),
            },
            EngineError::StreamStalled {
                idle: Millis::new(120_000),
                partial: Box::default(),
            },
            EngineError::FirstTokenTimeout {
                waited: Millis::new(30_000),
            },
        ]
    };
    for index in 0..broke().len() {
        let error = broke().into_iter().nth(index).unwrap();
        let text = play(PlayError::Run {
            at: Place::Prompt,
            error: RunError::Engine(error),
        })
        .to_string();
        assert!(!text.contains("resume_run"), "{text}");
        assert!(
            text.ends_with(
                "the session is saved up to there: `tongs run -c PROMPT` goes on from it (`--session ID` for another), and `tongs chat -c` opens it"
            ),
            "{text}"
        );
        assert_eq!(text.matches(" — ").count(), 1, "one next step: {text}");
        let error = broke().into_iter().nth(index).unwrap();
        let in_script = play(PlayError::Run {
            at: line(2),
            error: RunError::Engine(error),
        })
        .to_string();
        assert!(
            in_script.contains("`resume_run` (a `resume` line in a script)"),
            "a script's line keeps the core's words: {in_script}"
        );
    }
}

/// Added 2026-12-13: a prompt run whose stream failed again and again ends `engine_unavailable`, and its line
/// names the failure and the retries, never the embedder's `resume_run`. FAIL-first: `refused` wrote the engine error's own
/// text there, advice and all, so the line ended with the embedder's `resume_run` advice.
#[test]
fn a_stream_that_failed_through_every_retry_ends_in_a_line_without_an_embedders_name() {
    let gave_up = GaveUp::Exhausted {
        retries: 5,
        waited: Millis::new(31_000),
    };
    for error in [
        EngineError::StreamError {
            error: server_error(),
            partial: Box::default(),
        },
        EngineError::StreamStalled {
            idle: Millis::new(300_000),
            partial: Box::default(),
        },
    ] {
        let name = tongs_core::events::Refusal::of(&error)
            .name()
            .unwrap_or("")
            .to_owned();
        let text = play(PlayError::Run {
            at: Place::Prompt,
            error: RunError::EngineUnavailable {
                error: Box::new(error),
                gave_up,
            },
        })
        .to_string();
        assert!(!text.contains("resume_run"), "{text}");
        assert!(
            text.starts_with(&format!("engine_unavailable: {name}: ")),
            "{text}"
        );
        assert!(text.contains("after 5 retries"), "{text}");
    }
}
