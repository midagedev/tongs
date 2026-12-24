use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use tongs_fake::Profile;

pub(crate) const HELP: &str = "\
tongs-fake: the stand-in OpenAI-compatible server of tongs' tests, as a process

usage: tongs-fake --script FILE [--loop] [--port N] [--profile NAME] [--until-stdin-eof]

It listens on 127.0.0.1, prints one line, http://127.0.0.1:PORT, when it accepts connections, and serves
until SIGINT, SIGTERM or, with --until-stdin-eof, the end of standard input. It then ends with status 0.

  --script FILE       the replies, one a chat request, in order (JSON; the format is in docs/design.md, section 15.1)
  --loop              after the last reply, start again at the first; without it a request past the script is
                      a 500 whose error code is script_exhausted
  --port N            listen on port N; without it, a free port the system picks
  --profile NAME      plain, slot, hosted or bloomery: the server whose counts and shapes are answered (default slot)
  --until-stdin-eof   also end when standard input ends, so the server does not outlive the program that started it
  --help, -h          this text
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Serve {
    pub(crate) script: PathBuf,
    pub(crate) port: Option<u16>,
    pub(crate) profile: Profile,
    pub(crate) looped: bool,
    pub(crate) until_stdin_eof: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    Serve(Serve),
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ArgError {
    UnknownArgument { given: String },
    NotUtf8 { given: String },
    MissingValue { flag: &'static str },
    UnexpectedValue { flag: &'static str },
    RepeatedFlag { flag: &'static str },
    NoScript,
    BadPort { given: String },
    UnknownProfile { given: String },
}

impl fmt::Display for ArgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownArgument { given } => write!(
                f,
                "unknown_argument: `{given}` is not a flag of tongs-fake — type `tongs-fake --help` for the flags"
            ),
            Self::NotUtf8 { given } => write!(
                f,
                "not_utf8: `{given}` is not UTF-8 text — give a path that is not as an argument of its own: `--script FILE`"
            ),
            Self::MissingValue { flag } => write!(
                f,
                "missing_value: {flag} takes a value — write `{flag} VALUE` or `{flag}=VALUE`"
            ),
            Self::UnexpectedValue { flag } => write!(
                f,
                "unexpected_value: {flag} takes no value — write `{flag}` alone"
            ),
            Self::RepeatedFlag { flag } => {
                write!(f, "repeated_flag: {flag} was given twice — give it once")
            }
            Self::NoScript => f.write_str(
                "no_script: --script is required — add `--script FILE`, the JSON file of the replies",
            ),
            Self::BadPort { given } => write!(
                f,
                "bad_port: `{given}` is not a port — give a number from 1 to 65535, or leave --port out for a free one"
            ),
            Self::UnknownProfile { given } => write!(
                f,
                "unknown_profile: `{given}` is not a profile — the profiles are plain, slot, hosted and bloomery"
            ),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flag {
    Script,
    Port,
    Profile,
    Loop,
    UntilStdinEof,
}

const FLAGS: [(&str, Flag); 5] = [
    ("--script", Flag::Script),
    ("--port", Flag::Port),
    ("--profile", Flag::Profile),
    ("--loop", Flag::Loop),
    ("--until-stdin-eof", Flag::UntilStdinEof),
];

fn profile_named(given: &str) -> Result<Profile, ArgError> {
    match given {
        "plain" => Ok(Profile::Plain),
        "slot" => Ok(Profile::Slot),
        "hosted" => Ok(Profile::Hosted),
        "bloomery" => Ok(Profile::Bloomery),
        _ => Err(ArgError::UnknownProfile {
            given: given.to_owned(),
        }),
    }
}

fn port_of(given: &str) -> Result<u16, ArgError> {
    match given.parse() {
        Ok(port) if port != 0 => Ok(port),
        Ok(_) | Err(_) => Err(ArgError::BadPort {
            given: given.to_owned(),
        }),
    }
}

fn set<T>(seat: &mut Option<T>, flag: &'static str, value: T) -> Result<(), ArgError> {
    match seat.replace(value) {
        Some(_) => Err(ArgError::RepeatedFlag { flag }),
        None => Ok(()),
    }
}

pub(crate) fn parse(arguments: &[OsString]) -> Result<Command, ArgError> {
    if arguments.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(Command::Help);
    }
    let (mut script, mut port, mut profile) = (None, None, None);
    let (mut looped, mut until_stdin_eof) = (None, None);
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        let text = argument.to_str().ok_or_else(|| ArgError::NotUtf8 {
            given: argument.to_string_lossy().into_owned(),
        })?;
        let (name, inline) = match text.split_once('=') {
            Some((name, value)) => (name, Some(OsString::from(value))),
            None => (text, None),
        };
        let Some((name, flag)) = FLAGS.into_iter().find(|(known, _)| *known == name) else {
            return Err(ArgError::UnknownArgument {
                given: text.to_owned(),
            });
        };
        let bare = inline.is_none();
        let value = || {
            inline
                .or_else(|| rest.next().cloned())
                .ok_or(ArgError::MissingValue { flag: name })
        };
        let alone = || {
            bare.then_some(())
                .ok_or(ArgError::UnexpectedValue { flag: name })
        };
        match flag {
            Flag::Script => set(&mut script, name, PathBuf::from(value()?))?,
            Flag::Port => set(&mut port, name, port_of(&value()?.to_string_lossy())?)?,
            Flag::Profile => {
                set(
                    &mut profile,
                    name,
                    profile_named(&value()?.to_string_lossy())?,
                )?;
            }
            Flag::Loop => set(&mut looped, name, alone()?)?,
            Flag::UntilStdinEof => set(&mut until_stdin_eof, name, alone()?)?,
        }
    }
    Ok(Command::Serve(Serve {
        script: script.ok_or(ArgError::NoScript)?,
        port,
        profile: profile.unwrap_or_default(),
        looped: looped.is_some(),
        until_stdin_eof: until_stdin_eof.is_some(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(words: &[&str]) -> Result<Command, ArgError> {
        let arguments: Vec<OsString> = words.iter().map(OsString::from).collect();
        parse(&arguments)
    }

    fn serve(script: &str) -> Serve {
        Serve {
            script: PathBuf::from(script),
            port: None,
            profile: Profile::Slot,
            looped: false,
            until_stdin_eof: false,
        }
    }

    #[test]
    fn a_script_alone_serves_it_once_on_a_free_port_as_the_default_profile() {
        assert_eq!(
            parsed(&["--script", "s.json"]),
            Ok(Command::Serve(serve("s.json"))),
            "no port, no loop, no stdin watch, and the crate's default profile"
        );
        assert_eq!(
            Profile::default(),
            Profile::Slot,
            "the help says the default is slot"
        );
    }

    #[test]
    fn every_flag_is_read_with_its_value_after_it_or_after_an_equals_sign() {
        let all = Serve {
            port: Some(8123),
            profile: Profile::Bloomery,
            looped: true,
            until_stdin_eof: true,
            ..serve("dir/s.json")
        };
        for words in [
            &[
                "--script",
                "dir/s.json",
                "--port",
                "8123",
                "--profile",
                "bloomery",
                "--loop",
                "--until-stdin-eof",
            ][..],
            &[
                "--until-stdin-eof",
                "--loop",
                "--profile=bloomery",
                "--port=8123",
                "--script=dir/s.json",
            ][..],
        ] {
            assert_eq!(parsed(words), Ok(Command::Serve(all.clone())), "{words:?}");
        }
        for (name, profile) in [
            ("plain", Profile::Plain),
            ("slot", Profile::Slot),
            ("hosted", Profile::Hosted),
            ("bloomery", Profile::Bloomery),
        ] {
            assert_eq!(
                parsed(&["--script", "s", "--profile", name]),
                Ok(Command::Serve(Serve {
                    profile,
                    ..serve("s")
                })),
                "--profile {name}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf_8_is_kept_as_its_own_argument_and_refused_after_an_equals_sign() {
        use std::os::unix::ffi::OsStringExt as _;
        let path = OsString::from_vec(b"s\xff.json".to_vec());
        assert_eq!(
            parse(&[OsString::from("--script"), path.clone()]),
            Ok(Command::Serve(Serve {
                script: PathBuf::from(path),
                ..serve("")
            })),
            "the path reaches the file system as it was given"
        );
        assert!(
            matches!(
                parse(&[OsString::from_vec(b"--script=s\xff.json".to_vec())]),
                Err(ArgError::NotUtf8 { .. })
            ),
            "no other path is read in its place"
        );
    }

    #[test]
    fn help_wins_over_every_other_argument_and_names_each_flag() {
        for words in [&["--help"][..], &["-h"][..], &["--nope", "--help"][..]] {
            assert_eq!(parsed(words), Ok(Command::Help), "{words:?}");
        }
        for (flag, _) in FLAGS {
            assert!(HELP.contains(flag), "the help names {flag}");
        }
    }

    #[test]
    fn a_wrong_command_line_is_a_named_error_with_a_next_step() {
        let cases = [
            (&[][..], ArgError::NoScript),
            (&["--loop"][..], ArgError::NoScript),
            (
                &["serve"][..],
                ArgError::UnknownArgument {
                    given: "serve".to_owned(),
                },
            ),
            (
                &["--script"][..],
                ArgError::MissingValue { flag: "--script" },
            ),
            (
                &["--script", "s", "--loop=yes"][..],
                ArgError::UnexpectedValue { flag: "--loop" },
            ),
            (
                &["--script", "a", "--script", "b"][..],
                ArgError::RepeatedFlag { flag: "--script" },
            ),
            (
                &["--script", "s", "--loop", "--loop"][..],
                ArgError::RepeatedFlag { flag: "--loop" },
            ),
            (
                &["--script", "s", "--port", "0"][..],
                ArgError::BadPort {
                    given: "0".to_owned(),
                },
            ),
            (
                &["--script", "s", "--port", "65536"][..],
                ArgError::BadPort {
                    given: "65536".to_owned(),
                },
            ),
            (
                &["--script", "s", "--profile", "llama"][..],
                ArgError::UnknownProfile {
                    given: "llama".to_owned(),
                },
            ),
        ];
        for (words, error) in cases {
            assert_eq!(parsed(words), Err(error.clone()), "{words:?}");
            let shown = error.to_string();
            assert!(
                shown.contains(": ") && shown.contains(" — "),
                "{error:?} reads as <name>: <what> — <next step>, got: {shown}"
            );
        }
    }
}
