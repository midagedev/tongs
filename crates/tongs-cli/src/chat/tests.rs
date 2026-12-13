//! What the chat's tests share: core events built as the core builds them, sessions with real journals, and a terminal
//! emulator to read frames.

pub(crate) mod fixtures;
pub(crate) mod journals;
pub(crate) mod screen;

#[test]
fn the_header_names_the_host_when_the_server_declares_no_backend() {
    use super::served_by;
    assert_eq!(served_by("bloomery", "http://127.0.0.1:8080"), "bloomery");
    assert_eq!(
        served_by("unknown", "https://api.example.com/api/v4"),
        "api.example.com",
        "a hosted API has no /props: its host says who serves"
    );
    assert_eq!(served_by("unknown", "http://127.0.0.1:8080"), "127.0.0.1");
}

#[test]
fn a_folder_the_person_named_is_repeated_by_the_exit_hint_and_the_current_directory_is_not() {
    use std::cell::Cell;
    use std::path::PathBuf;

    use super::{Chosen, work_folder};
    use crate::app::tests::dir::TempDir;

    // Through the seam: the folder the chat works in without `--work` is the one `here` gives, read once and never from
    // the process; the line the chat ends with repeats `--work` only for a folder that was named.
    let place = TempDir::new("chosen-here");
    let asked = Cell::new(0_u32);
    let here = || {
        asked.set(asked.get() + 1);
        Ok(place.path().to_path_buf())
    };
    let current = work_folder(None, &here, &[]).expect("the folder `here` gives is granted");
    assert!(
        matches!(current, Chosen::Current(_)),
        "no `--work`: the current directory, as such: {current:?}"
    );
    assert_eq!(asked.get(), 1, "`here` is asked once");
    assert_eq!(
        current.named(),
        None,
        "the hint repeats only what the person passed, so it has no `--work` for the current directory"
    );

    let named_place = TempDir::new("chosen-named");
    let not_asked = Cell::new(0_u32);
    let nowhere = || -> std::io::Result<PathBuf> {
        not_asked.set(not_asked.get() + 1);
        Err(std::io::Error::other("a command with `--work` never asks"))
    };
    let named = work_folder(Some(named_place.path()), &nowhere, &[]).expect("a folder that exists");
    assert!(
        matches!(named, Chosen::Named(_)),
        "`--work`: the folder named, as such: {named:?}"
    );
    assert_eq!(not_asked.get(), 0, "and the current directory is not read");
    assert_eq!(
        named.named().as_deref(),
        named.folder().roots().first().map(String::as_str),
        "the hint repeats the folder that was granted"
    );
}

#[test]
fn a_header_too_large_for_a_store_is_the_chats_own_refusal_and_no_other_session_failure_is() {
    use tongs_core::ids::SessionId;
    use tongs_core::journal::JournalError;
    use tongs_core::run::SessionError;
    use tongs_core::units::Bytes;

    use super::new_session_failure;
    use crate::failure::Failure;

    let session = SessionId::from_bytes([7; 16]);
    let too_large = SessionError::Journal(JournalError::HeaderTooLarge {
        session,
        size: Bytes::new(20_000_000),
        bound: Bytes::new(16_777_216),
        system: Bytes::new(1_000),
        tools: Bytes::new(19_990_000),
    });
    assert!(
        matches!(new_session_failure(too_large), Failure::SessionTooLarge(_)),
        "the tools of the MCP servers are in the header, so the way out through them is the chat's to name"
    );
    assert!(
        matches!(
            new_session_failure(SessionError::Busy { session }),
            Failure::Session(SessionError::Busy { .. })
        ),
        "any other failure is the session's, as before"
    );
}

mod protecting {
    use std::path::Path;

    use tongs_core::tools::{Effect, Guard};
    use tongs_core::workfolder::WorkFolder;

    use super::super::protected_of;
    use crate::app::tests::dir::TempDir;
    use crate::failure::Failure;

    fn write_to(work: &WorkFolder, path: &str) -> Effect {
        Effect::Write(work.resolve(path).expect("a path inside the work folder"))
    }

    #[test]
    fn the_state_directory_and_the_config_file_inside_the_work_folder_are_protected_and_one_outside_is_not()
     {
        let place = TempDir::new("protect-inside");
        let work = WorkFolder::new([place.path()]).expect("a work folder");
        let elsewhere = TempDir::new("protect-outside");
        let state = place.path().join("state");
        let config = place.path().join("tongs.json");
        let here = || Ok(place.path().to_path_buf());
        let protected = protected_of(&work, Some(&config), &state, &here, &[]).expect("placed");
        assert_eq!(
            protected.guard(&write_to(&work, "state/sessions/a/journal.jsonl")),
            Some(Guard::State)
        );
        assert_eq!(
            protected.guard(&write_to(&work, "tongs.json")),
            Some(Guard::Config)
        );
        assert_eq!(protected.guard(&write_to(&work, "notes.txt")), None);
        let outside = elsewhere.path().join("state");
        let nothing = protected_of(&work, None, &outside, &here, &[]).expect("placed");
        assert_eq!(
            nothing.guard(&write_to(&work, "state/x")),
            None,
            "a state directory outside the work folder protects no path inside it"
        );
    }

    #[test]
    fn a_relative_flag_path_starts_at_the_current_directory_and_an_unreadable_one_is_a_named_failure()
     {
        let place = TempDir::new("protect-relative");
        let below = place.path().join("below");
        std::fs::create_dir_all(&below).expect("a directory");
        let work = WorkFolder::new([place.path()]).expect("a work folder");
        // The current directory is a folder below the work folder's root, so the flag's own text and the folder it
        // names differ: `my-state` read from the work folder's root would be another folder.
        let here = || Ok(below.clone());
        let protected =
            protected_of(&work, None, Path::new("my-state"), &here, &[]).expect("placed");
        assert_eq!(
            protected.guard(&write_to(&work, "below/my-state/x")),
            Some(Guard::State),
            "`--state-dir my-state` is the folder of that name in the current directory"
        );
        assert_eq!(
            protected.guard(&write_to(&work, "my-state/x")),
            None,
            "and not the one at the work folder's root"
        );
        let lost = || Err(std::io::Error::other("no current directory"));
        let refused = protected_of(&work, None, Path::new("my-state"), &lost, &[]);
        assert!(
            matches!(refused, Err(Failure::CurrentDir { .. })),
            "a relative path with no current directory is a named failure, not a guess: {refused:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_state_directory_that_cannot_be_placed_is_a_usage_failure_that_names_what_to_do() {
        use std::os::unix::ffi::OsStrExt;

        let place = TempDir::new("protect-unplaceable");
        let work = WorkFolder::new([place.path()]).expect("a work folder");
        let here = || Ok(place.path().to_path_buf());
        let odd = place
            .path()
            .join(std::ffi::OsStr::from_bytes(b"state-\xff"));
        let refused =
            protected_of(&work, None, &odd, &here, &[]).expect_err("a name that is not UTF-8");
        assert!(matches!(refused, Failure::Protect(_)), "{refused:?}");
        assert_eq!(
            refused.exit(),
            crate::exit::Exit::Usage,
            "the chat does not start, and the exit says the arguments were the cause"
        );
        let text = refused.to_string();
        assert!(
            text.starts_with("protected_path: ") && text.contains("--state-dir"),
            "the failure names itself and the flag that fixes it: {text}"
        );
    }
}

// ---- What a chat's exit is once its servers are ended: `settled`, one test for each row of its table ------------------
//
// The inputs are the loop's own end (a chat error, a signal's exit, or a quit), how ending the servers went (finished, or
// cut by a signal) and whether the lines the chat writes on the way out could be written. No pty test drives the chat's
// error end, so the rule is pinned here, on the function that settles it.

mod settling {
    use std::io;

    use super::super::{ChatError, settled};
    use crate::exit::Exit;
    use crate::failure::Failure;
    use crate::mcp::Shutdown;

    /// A chat that ended with an error: its terminal could not be read.
    fn broken() -> Result<Exit, ChatError> {
        Err(ChatError::Input(io::Error::other("the terminal went away")))
    }

    /// A line that could not be written.
    fn refused() -> io::Result<()> {
        Err(io::Error::other("the terminal refused the line"))
    }

    /// The exit and name of what `settled` made of its inputs: `Ok(exit)`, or the failure's own exit and its kind.
    fn outcome(result: Result<Exit, Failure>) -> Result<Exit, (Exit, &'static str)> {
        result.map_err(|failure| {
            let kind = if matches!(failure, Failure::Chat(ChatError::Input(_))) {
                "the chat's own error"
            } else if matches!(failure, Failure::Output(_)) {
                "an output failure"
            } else {
                "another failure"
            };
            (failure.exit(), kind)
        })
    }

    const CHAT_ERROR: Result<Exit, (Exit, &str)> = Err((Exit::Output, "the chat's own error"));

    #[test]
    fn an_error_the_chat_ended_with_is_its_exit_when_the_servers_were_ended_without_a_signal() {
        assert_eq!(
            outcome(settled(broken(), Shutdown::Finished, Ok(()))),
            CHAT_ERROR
        );
    }

    #[test]
    fn an_error_the_chat_ended_with_is_its_exit_whatever_signal_cut_the_shutdown() {
        for signal in [
            Exit::HungUp,
            Exit::Interrupted,
            Exit::Terminated,
            Exit::Quit,
        ] {
            assert_eq!(
                outcome(settled(broken(), Shutdown::Cut(signal), Ok(()))),
                CHAT_ERROR,
                "{signal:?} came during the shutdown of a chat that ended with an error"
            );
        }
    }

    #[test]
    fn an_error_the_chat_ended_with_is_its_exit_though_a_line_it_wrote_on_the_way_out_failed_too() {
        assert_eq!(
            outcome(settled(broken(), Shutdown::Finished, refused())),
            CHAT_ERROR,
            "the chat's own error outranks the output failure of leaving"
        );
        assert_eq!(
            outcome(settled(broken(), Shutdown::Cut(Exit::HungUp), refused())),
            CHAT_ERROR,
            "and a signal on top of it changes nothing"
        );
    }

    #[test]
    fn a_signal_that_cut_the_shutdown_is_the_exit_of_a_chat_that_ended_well() {
        for signal in [
            Exit::HungUp,
            Exit::Interrupted,
            Exit::Terminated,
            Exit::Quit,
        ] {
            assert_eq!(
                outcome(settled(Ok(Exit::Ok), Shutdown::Cut(signal), Ok(()))),
                Ok(signal),
                "{signal:?}: the exit is the signal's, not the quit's"
            );
        }
    }

    #[test]
    fn a_signal_that_cut_the_shutdown_outranks_an_output_failure_of_leaving() {
        assert_eq!(
            outcome(settled(
                Ok(Exit::Ok),
                Shutdown::Cut(Exit::HungUp),
                refused()
            )),
            Ok(Exit::HungUp),
            "the terminal that hung up cannot take the last lines: the exit is still SIGHUP's, never 74"
        );
    }

    #[test]
    fn a_signal_that_ended_the_loop_outranks_an_output_failure_of_leaving() {
        assert_eq!(
            outcome(settled(Ok(Exit::Terminated), Shutdown::Finished, refused())),
            Ok(Exit::Terminated),
            "the loop was ended by a signal and the lines after it could not be written: the signal's exit stays"
        );
    }

    #[test]
    fn a_second_signal_during_the_shutdown_of_a_chat_a_signal_ended_is_the_exit() {
        assert_eq!(
            outcome(settled(
                Ok(Exit::Interrupted),
                Shutdown::Cut(Exit::Terminated),
                Ok(())
            )),
            Ok(Exit::Terminated),
            "the signal that cut the wait is the last word, as before"
        );
    }

    #[test]
    fn a_chat_that_was_quit_and_could_not_write_a_line_on_the_way_out_is_an_output_failure() {
        assert_eq!(
            outcome(settled(Ok(Exit::Ok), Shutdown::Finished, refused())),
            Err((Exit::Output, "an output failure")),
            "no signal and no chat error: the failed write is what the exit says"
        );
    }

    #[test]
    fn a_chat_that_was_quit_and_wrote_everything_exits_as_its_loop_did() {
        assert_eq!(
            outcome(settled(Ok(Exit::Ok), Shutdown::Finished, Ok(()))),
            Ok(Exit::Ok)
        );
        assert_eq!(
            outcome(settled(Ok(Exit::HungUp), Shutdown::Finished, Ok(()))),
            Ok(Exit::HungUp),
            "a signal that ended the loop is its exit when nothing else happened"
        );
    }
}

#[test]
fn a_call_on_the_blocking_pool_that_does_not_return_does_not_delay_the_end_of_the_chat() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use super::end_runtime;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let (started, has_started) = mpsc::channel::<()>();
    let (release, gate) = mpsc::channel::<()>();
    let returned = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&returned);
    // A directory read that hangs: it returns only when the test lets it, or after a bound that keeps the test from
    // hanging if the end of the runtime waits for it.
    drop(runtime.spawn_blocking(move || {
        // R4 reason: the test's receiver is held until it has seen this.
        started.send(()).ok();
        gate.recv_timeout(Duration::from_secs(30)).ok();
        seen.store(true, Ordering::SeqCst);
    }));
    has_started
        .recv()
        .expect("the blocking call began: the sender lives until it has sent");
    end_runtime(runtime, Duration::from_millis(10));
    assert!(
        !returned.load(Ordering::SeqCst),
        "the end returned while the call was still out: it did not wait for it"
    );
    // R4 reason: the call may have ended by its own bound; there is then nothing to release.
    release.send(()).ok();
}

#[test]
fn the_shell_gets_the_named_variables_that_are_set_skips_the_others_by_name_and_no_value_is_ever_named()
 {
    use std::ffi::OsString;

    use super::shell_env;

    let vars = [
        ("PATH", "/usr/bin"),
        ("SSH_AUTH_SOCK", "/run/agent-secret-value"),
        ("OPENAI_API_KEY", "sk-never-passed"),
    ];
    let env = |name: &str| {
        vars.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(*value))
    };
    let asked: Vec<String> = [
        "SSH_AUTH_SOCK",
        "PATH",
        "CARGO_HOME",
        "SSH_AUTH_SOCK",
        "GH_TOKEN",
    ]
    .map(str::to_owned)
    .to_vec();
    let (shell, names) = shell_env(&env, &asked);
    let given: Vec<(&str, &str)> = shell.vars().collect();
    assert_eq!(
        given,
        [
            ("PATH", "/usr/bin"),
            ("SSH_AUTH_SOCK", "/run/agent-secret-value")
        ],
        "the default variables that are set, and the named one that is set: an unnamed key is withheld, a name asked twice \
         or already a default one is not given twice"
    );
    assert_eq!(
        names.passed,
        ["SSH_AUTH_SOCK"],
        "only the extra name that was set"
    );
    assert_eq!(
        names.skipped,
        ["CARGO_HOME", "GH_TOKEN"],
        "the names that are not set"
    );
    let row = names.row().expect("two names were skipped");
    assert!(
        row.starts_with("shell_env_not_set: CARGO_HOME, GH_TOKEN are not set")
            && !row.contains("agent-secret-value")
            && !row.contains("sk-never-passed"),
        "the row names the skipped names and no value: {row}"
    );
    let (_, none) = shell_env(&env, &[]);
    assert_eq!(
        none,
        super::ShellNames::default(),
        "nothing asked, nothing to say"
    );
    assert_eq!(none.row(), None);
}

#[test]
fn the_page_tool_is_told_to_ask_for_the_card_only_when_the_setting_is_on() {
    use tongs_core::tools::Graphics;

    use super::page_seat;
    use crate::config::Resolved;

    let none = |_: &str| None;
    let on = Resolved {
        browser_gpu: crate::config::BrowserGpu::On,
        ..Resolved::default()
    };
    let off = Resolved::default();
    assert_eq!(
        page_seat(&on, &none),
        page_seat(&on, &none).with_graphics(Graphics::Card),
        "on asks for the card"
    );
    assert_ne!(
        page_seat(&off, &none),
        page_seat(&off, &none).with_graphics(Graphics::Card),
        "the default, off, does not"
    );
    assert_eq!(
        page_seat(&off, &none),
        page_seat(&off, &none).with_graphics(Graphics::Software)
    );
}

#[test]
fn the_home_folder_is_read_by_the_platform_with_userprofile_behind_home_on_windows() {
    use std::ffi::OsString;

    use super::home_for;
    use crate::state_dir::Os;

    let home = |os: Os, vars: &[(&str, &str)]| {
        let env = |name: &str| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(*value))
        };
        home_for(os, &env)
    };
    let profile = [("USERPROFILE", "C:\\Users\\ada")];
    assert_eq!(
        home(Os::Windows, &profile).as_deref(),
        Some("C:\\Users\\ada"),
        "2026-12-13: a Windows session whose environment names only USERPROFILE has a home: before, every `~` path was \
         refused as no_home"
    );
    assert_eq!(
        home(
            Os::Windows,
            &[("USERPROFILE", "C:\\Users\\ada"), ("HOME", "D:\\home")]
        )
        .as_deref(),
        Some("D:\\home"),
        "HOME is read first where both are set"
    );
    assert_eq!(
        home(
            Os::Windows,
            &[("HOME", ""), ("USERPROFILE", "C:\\Users\\ada")]
        )
        .as_deref(),
        Some("C:\\Users\\ada"),
        "an empty HOME is none"
    );
    assert_eq!(
        home(Os::Unix, &profile),
        None,
        "a Unix session ignores USERPROFILE: only HOME is its home"
    );
    assert_eq!(
        home(Os::Macos, &[("HOME", "/Users/ada")]).as_deref(),
        Some("/Users/ada"),
        "and macOS is a Unix"
    );
}
