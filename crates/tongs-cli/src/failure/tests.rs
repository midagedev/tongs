//! Every failure: its text has the refusal shape, and its exit code is the one the design table gives.

use std::io;
use std::path::PathBuf;

use tongs_core::engine::openai::{
    ConnectError, Endpoint, Millis as WireMillis, ServerError as WireError, SetupError,
};
use tongs_core::engine::{EngineError, ServerError};
use tongs_core::entry::{HeadName, Kind, NameError};
use tongs_core::facts::ReuseModel;
use tongs_core::ids::{EntryId, IdsError, SessionId};
use tongs_core::run::{ConfigError, RunError, SessionError};
use tongs_core::tools::ToolError;
use tongs_core::units::Millis;

use super::{Failure, KeyError, attributed, of_engine, of_status, with_flag};
use crate::args::ArgError;
use crate::config::{self, Origin};
use crate::exit::Exit;
use crate::player::PlayError;
use crate::script::{self, ScriptError};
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

fn play(error: PlayError) -> Failure {
    Failure::Play {
        path: path(),
        error: Box::new(error),
    }
}

fn script_error() -> ScriptError {
    script::parse("bogus x").unwrap_err()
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
                origin: Origin::Env,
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

/// The failures of attaching to the server.
fn connect_failures() -> Vec<(Failure, Exit)> {
    vec![
        (
            Failure::Connect(ConnectError::Setup(SetupError::Tls {
                detail: "d".to_owned(),
            })),
            Exit::Config,
        ),
        (
            Failure::Connect(ConnectError::Unreachable {
                endpoint: "e".to_owned(),
                detail: "d".to_owned(),
            }),
            Exit::Unavailable,
        ),
        (
            Failure::Connect(ConnectError::NotOpenAi {
                endpoint: "e".to_owned(),
                what: "w".to_owned(),
            }),
            Exit::Unavailable,
        ),
        (
            Failure::Connect(ConnectError::Refused {
                endpoint: "e".to_owned(),
                status: 401,
                error: wire_error(),
            }),
            Exit::NoPermission,
        ),
        (
            Failure::Connect(ConnectError::Refused {
                endpoint: "e".to_owned(),
                status: 503,
                error: wire_error(),
            }),
            Exit::TryAgain,
        ),
        (
            Failure::Connect(ConnectError::Refused {
                endpoint: "e".to_owned(),
                status: 404,
                error: wire_error(),
            }),
            Exit::Unavailable,
        ),
        (
            Failure::Connect(ConnectError::TimedOut {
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
            Failure::Session(SessionError::Locked { session: session() }),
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
            })),
            Exit::Internal,
        ),
    ]
}

/// The failures of the harness and of a run, and of the output.
fn run_failures() -> Vec<(Failure, Exit)> {
    vec![
        (Failure::Ids(IdsError::NoRandomness), Exit::Internal),
        (Failure::Config(ConfigError::NoEngine), Exit::Internal),
        (
            play(PlayError::Run {
                line: 2,
                error: RunError::Busy { session: session() },
            }),
            Exit::Internal,
        ),
        (
            play(PlayError::Run {
                line: 2,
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
                line: 2,
                error: RunError::NothingToResume {
                    session: session(),
                    last: Kind::Assistant,
                },
            }),
            Exit::BadScript,
        ),
        (
            play(PlayError::Run {
                line: 2,
                error: RunError::ContextFull {
                    error: server_error(),
                },
            }),
            Exit::BadScript,
        ),
        (
            play(PlayError::Run {
                line: 2,
                error: RunError::Unreadable {
                    error: server_error(),
                },
            }),
            Exit::Protocol,
        ),
        (
            play(PlayError::Run {
                line: 2,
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
                line: 4,
                after: 9,
                seen: 2,
            }),
            Exit::BadScript,
        ),
        (play(PlayError::RunVanished { line: 2 }), Exit::Internal),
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

/// One failure of every kind the command can end in, with the exit code it must give.
fn table() -> Vec<(Failure, Exit)> {
    let mut all = setup_failures();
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
                retry_after: Some(Millis::new(1)),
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
        attributed(text, &Origin::Env, "--endpoint"),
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
        "bad_theme: --theme pink is not a theme — use dark or light"
    );
    let file = Failure::Theme {
        given: "pink".to_owned(),
        origin: in_file("theme"),
    }
    .to_string();
    assert_eq!(
        file,
        "bad_theme: `theme` of /p/config.json is not a theme — use dark or light"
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
        let text = play(PlayError::Run { line: 3, error }).to_string();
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
