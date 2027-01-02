use tongs_core::engine::openai::{
    ConnectError, Endpoint, Millis as WireMillis, OpenAiConfig, RetryAfter, ServerError,
    ServerState, Timeouts,
};

use super::*;
use crate::exit::Exit;

const SERVER: &str = "http://127.0.0.1:8080";

// RE-PIN(2027-01-02): the keys are written `ctrl+c`, so the row that names both takes 83 columns; at 80 it names one.
#[cfg(unix)]
#[test]
fn the_live_line_names_the_server_the_seconds_waited_and_the_way_out() {
    assert_eq!(
        live(SERVER, Millis::new(48_000), "", 90),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s (ctrl+c or ctrl+d quits)"
    );
    assert_eq!(
        live(SERVER, Millis::new(999), "", 90),
        "tongs: http://127.0.0.1:8080 is loading the model · 0 s (ctrl+c or ctrl+d quits)",
        "whole seconds, rounded down: a wait of 999 ms has lasted 0 s"
    );
    assert_eq!(
        live(SERVER, Millis::new(61_500), "", 90),
        "tongs: http://127.0.0.1:8080 is loading the model · 61 s (ctrl+c or ctrl+d quits)"
    );
    assert_eq!(
        live(SERVER, Millis::new(48_000), "", 80),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s (ctrl+c quits)",
        "one key whole where there is no room for two"
    );
}

#[cfg(not(unix))]
#[test]
fn where_ctrl_d_cannot_fire_the_live_line_does_not_offer_it() {
    assert_eq!(
        live(SERVER, Millis::new(48_000), "", 80),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s (ctrl+c quits)"
    );
}

#[test]
fn the_row_offers_ctrl_d_only_where_a_watcher_can_hear_it() {
    assert_eq!(
        lined(SERVER, Millis::new(48_000), "", 80, way_out(false)),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s (ctrl+c quits)",
        "no ctrl+d, no promise of it"
    );
    assert_eq!(
        lined(SERVER, Millis::new(48_000), "", 90, way_out(true)),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s (ctrl+c or ctrl+d quits)"
    );
    assert_eq!(
        way_out(cfg!(unix)),
        WAY_OUT,
        "the row's own way out is the platform's"
    );
    for cols in 0..=100 {
        let line = lined(SERVER, Millis::new(48_000), "", cols, way_out(false));
        assert!(
            line.chars().count() < usize::from(cols).max(1),
            "{cols} columns: `{line}` is {} wide",
            line.chars().count()
        );
    }
}

#[test]
fn a_narrow_terminal_loses_the_way_out_first_then_the_servers_address_and_never_wraps() {
    let line = live(SERVER, Millis::new(48_000), "", 60);
    assert_eq!(
        line,
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s"
    );
    let cut = live(SERVER, Millis::new(48_000), "", 50);
    assert_eq!(cut, "tongs: http://127.0.… is loading the model · 48 s");
    for cols in 0..=100 {
        let line = live(SERVER, Millis::new(48_000), "", cols);
        assert!(
            line.chars().count() < usize::from(cols).max(1),
            "{cols} columns: `{line}` is {} wide",
            line.chars().count()
        );
    }
}

#[test]
fn the_line_of_a_run_names_the_wait_it_will_make() {
    assert_eq!(
        once(SERVER, Millis::new(600_000)),
        "tongs: http://127.0.0.1:8080 is loading the model — waiting for it, at most 600 s (ctrl+c stops)"
    );
}

fn config(seconds: u64) -> OpenAiConfig {
    let endpoint = Endpoint::parse(SERVER).expect("a literal endpoint");
    OpenAiConfig::new(endpoint)
        .timeouts(Timeouts::default().with_first_byte(std::time::Duration::from_secs(seconds)))
}

fn loading() -> ConnectError {
    ConnectError::Named {
        endpoint: SERVER.to_owned(),
        state: ServerState::Loading,
        status: 503,
        error: Box::new(ServerError {
            message: "Loading model".to_owned(),
            kind: Some("unavailable_error".to_owned()),
            code: None,
        }),
        progress: None,
    }
}

#[test]
fn a_run_waits_as_long_as_the_transport_does_unless_timeout_is_shorter() {
    let timeout = |seconds| NonZeroU64::new(seconds);
    assert_eq!(Limit::of(&config(600), None).wait, Millis::new(600_000));
    assert_eq!(
        Limit::of(&config(600), timeout(30)).wait,
        Millis::new(30_000),
        "--timeout 30 ends the wait at 30 s"
    );
    assert_eq!(
        Limit::of(&config(600), timeout(3_600)).wait,
        Millis::new(600_000),
        "a longer --timeout does not lengthen the wait: the transport's own limit stands"
    );
}

fn own(error: ConnectError) -> Failure {
    Failure::Connect { error, from: None }
}

#[test]
fn a_wait_that_timeout_ended_is_timed_out_and_every_other_end_is_the_connects_own() {
    let short = Limit::of(&config(600), NonZeroU64::new(30));
    assert!(
        matches!(short.ended(loading(), own), Failure::LoadingTimedOut { seconds, .. } if seconds.get() == 30),
        "--timeout ran out while the server was loading"
    );
    assert_eq!(
        short.ended(loading(), own).exit(),
        Exit::TimedOut,
        "and ends with the exit of every other way --timeout ends a run"
    );
    let transport = Limit::of(&config(600), None);
    assert!(
        matches!(
            transport.ended(loading(), own),
            Failure::Connect {
                error: ConnectError::Named {
                    state: ServerState::Loading,
                    ..
                },
                ..
            }
        ),
        "the transport's limit ran out: the server's state, loading"
    );
    let busy = ConnectError::Named {
        endpoint: SERVER.to_owned(),
        state: ServerState::Busy {
            retry_after: RetryAfter::Delay(WireMillis::new(7_000)),
        },
        status: 503,
        error: Box::new(ServerError {
            message: "all slots are busy".to_owned(),
            kind: Some("unavailable_error".to_owned()),
            code: None,
        }),
        progress: None,
    };
    assert!(
        matches!(short.ended(busy, own), Failure::Connect { .. }),
        "a server that is busy is not a timeout: it is named"
    );
}

#[cfg(unix)]
mod ctrl_d {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::fd::OwnedFd;
    use std::path::PathBuf;
    use std::time::Duration;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::ioctl_fionread;
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};

    use crate::loading::eof::{MARK, Seen, look, only_the_mark};

    const WAIT: Duration = Duration::from_millis(30);

    fn terminal() -> (OwnedFd, File) {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("a pseudo-terminal");
        grantpt(&master).expect("grantpt");
        unlockpt(&master).expect("unlockpt");
        let name = PathBuf::from(
            ptsname(&master, Vec::new())
                .expect("a name")
                .to_str()
                .expect("utf-8")
                .to_owned(),
        );
        let slave = OpenOptions::new()
            .read(true)
            .write(true)
            .open(name)
            .expect("the slave side");
        (master, slave)
    }

    fn type_in(master: &OwnedFd, bytes: &[u8]) {
        rustix::io::write(master, bytes).expect("typing");
    }

    #[test]
    fn nothing_typed_is_quiet_and_a_half_typed_line_is_quiet_too() {
        let (master, slave) = terminal();
        assert_eq!(look(&slave, WAIT).expect("a look"), Seen::Quiet);
        type_in(&master, b"hel");
        assert_eq!(
            look(&slave, WAIT).expect("a look"),
            Seen::Quiet,
            "a line in the making is not readable yet"
        );
    }

    #[test]
    fn ctrl_d_on_an_empty_line_is_the_end_and_its_mark_is_flushed_so_that_no_shell_finds_it_after()
    {
        let (master, slave) = terminal();
        type_in(&master, b"\x04");
        assert_eq!(look(&slave, WAIT).expect("a look"), Seen::Ended);
        assert_eq!(
            look(&slave, WAIT).expect("a look"),
            Seen::Quiet,
            "the mark was flushed"
        );
    }

    // WHY: macOS counts the end mark among the queued bytes (xnu `ttnread`), so there it is 1 byte, as an Enter is, and
    // Ctrl-D on an empty line read as typing; `only_the_mark` decides, and the third test reads this machine's kernel.
    #[test]
    fn where_the_mark_is_counted_a_single_queued_byte_is_the_mark_only_when_reading_it_gives_nothing()
     {
        let never = || -> io::Result<usize> { panic!("a count over the mark is typing: no read") };
        assert!(
            only_the_mark(1, 1, || Ok(0)).expect("a read"),
            "one byte that reads as the end: the mark alone"
        );
        assert!(
            !only_the_mark(1, 1, || Ok(1)).expect("a read"),
            "one byte that reads as a byte: an Enter alone is a line typed"
        );
        for queued in [2, 3, 100] {
            assert!(
                !only_the_mark(queued, 1, never).expect("no read"),
                "{queued} bytes hold typing, whatever the last is"
            );
        }
        assert!(
            only_the_mark(0, 1, never).expect("no read"),
            "readable with nothing queued is the end, as it was"
        );
    }

    #[test]
    fn where_the_mark_is_not_counted_a_count_of_zero_is_the_mark_and_nothing_is_read() {
        let never = || -> io::Result<usize> { panic!("the count says it all: no read") };
        assert!(only_the_mark(0, 0, never).expect("no read"));
        for queued in [1, 2, 100] {
            assert!(
                !only_the_mark(queued, 0, never).expect("no read"),
                "{queued} bytes are typing"
            );
        }
        let failed = only_the_mark(1, 1, || Err(io::Error::from(io::ErrorKind::InvalidInput)));
        assert_eq!(
            failed
                .expect_err("a read that failed is not a guess")
                .kind(),
            io::ErrorKind::InvalidInput,
            "the read's error is the look's"
        );
    }

    #[test]
    fn the_count_this_kernel_reports_for_the_mark_alone_is_the_one_the_decision_is_given() {
        let (master, slave) = terminal();
        type_in(&master, b"\x04");
        let wait = Timespec::try_from(Duration::from_secs(1)).expect("a timespec");
        let mut fds = [PollFd::new(&slave, PollFlags::IN)];
        assert_eq!(
            poll(&mut fds, Some(&wait)).expect("a poll"),
            1,
            "the mark is readable"
        );
        assert_eq!(
            ioctl_fionread(&slave).expect("the count"),
            MARK,
            "the bytes this platform's terminal reports for the mark alone"
        );
    }

    #[test]
    fn a_terminal_that_is_not_in_line_mode_is_the_chats_and_a_key_in_it_is_left_unread() {
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};

        let (master, slave) = terminal();
        let mut modes = tcgetattr(&slave).expect("the terminal's modes");
        modes.local_modes.remove(LocalModes::ICANON);
        tcsetattr(&slave, OptionalActions::Now, &modes).expect("raw");
        type_in(&master, b"x");
        assert_eq!(look(&slave, WAIT).expect("a look"), Seen::Typed);
        let mut key = [0_u8; 4];
        let read = rustix::io::read(&slave, &mut key).expect("the key is still there");
        assert_eq!(
            &key[..read],
            b"x",
            "a watcher that read it would have kept the first key"
        );
    }

    #[test]
    fn a_line_typed_ahead_is_left_unread_for_the_chat_that_opens() {
        let (master, slave) = terminal();
        type_in(&master, b"hello\n");
        assert_eq!(look(&slave, WAIT).expect("a look"), Seen::Typed);
        let mut line = [0_u8; 16];
        let read = rustix::io::read(&slave, &mut line).expect("the line is still there");
        assert_eq!(&line[..read], b"hello\n", "nothing was taken from it");
    }

    #[test]
    fn ctrl_d_after_some_typing_hands_the_typing_over_and_is_not_the_end() {
        let (master, slave) = terminal();
        type_in(&master, b"hi\x04");
        assert_eq!(
            look(&slave, WAIT).expect("a look"),
            Seen::Typed,
            "the first ctrl+d of a line ends the line, not the input"
        );
    }

    #[test]
    fn a_hung_up_terminal_in_either_mode_ends_the_loading_wait() {
        let (master, slave) = terminal();
        drop(master);
        assert_eq!(
            look(&slave, WAIT).expect("a cooked hangup"),
            Seen::Ended,
            "closing the pty master ends loading wait in canonical mode"
        );

        let (master, slave) = terminal();
        let mut modes = tcgetattr(&slave).expect("modes");
        modes.local_modes.remove(LocalModes::ICANON);
        tcsetattr(&slave, OptionalActions::Now, &modes).expect("raw");
        drop(master);
        assert_eq!(
            look(&slave, WAIT).expect("a raw hangup"),
            Seen::Ended,
            "closing the pty master ends loading wait in raw mode too"
        );
    }
}

fn told(progress: &LoadProgress, cols: u16) -> String {
    live(SERVER, Millis::new(48_000), &progress_words(progress), cols)
}

fn progress(step: Option<&str>, done: Option<u64>, total: Option<u64>) -> LoadProgress {
    LoadProgress {
        step: step.map(str::to_owned),
        bytes_done: done,
        bytes_total: total,
    }
}

#[cfg(unix)]
#[test]
fn the_live_line_tells_the_step_and_the_bytes_so_a_large_load_is_not_a_hang() {
    assert_eq!(
        told(
            &progress(Some("load"), Some(12_500_000_000), Some(31_400_000_000)),
            120
        ),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s · load 12.5 of 31.4 GB (ctrl+c or ctrl+d quits)"
    );
    assert_eq!(
        told(&progress(None, Some(1_048_576), Some(4_194_304)), 120),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s · 1 of 4 MB (ctrl+c or ctrl+d quits)"
    );
    assert_eq!(
        told(&progress(Some("tokenizer"), None, None), 120),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s · tokenizer (ctrl+c or ctrl+d quits)"
    );
}

#[test]
fn the_way_out_goes_before_the_bytes_and_the_bytes_before_the_seconds_and_the_row_never_wraps() {
    let load = || progress(Some("load"), Some(12_500_000_000), Some(31_400_000_000));
    assert_eq!(
        told(&load(), 80),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s · load 12.5 of 31.4 GB"
    );
    assert_eq!(
        told(&load(), 70),
        "tongs: http://127.0.0.1:8080 is loading the model · 48 s"
    );
    for cols in 0..=140 {
        let line = told(&load(), cols);
        assert!(
            line.chars().count() < usize::from(cols).max(1),
            "{cols} columns: `{line}` is {} wide",
            line.chars().count()
        );
    }
}

#[test]
fn the_step_a_server_sends_is_written_out_so_no_control_character_reaches_the_terminal() {
    let words = progress_words(&progress(Some("load\n\x1b[2Jdone\u{202e}"), None, None));
    assert!(
        !words.chars().any(|c| c.is_control() || c == '\u{202e}'),
        "no control character in {words:?}"
    );
    assert_eq!(words, "load\\n\\u{1b}[2Jdone\\u{202e}");
    let line = told(&progress(Some("a\r\nb"), None, None), 120);
    assert!(!line.contains(['\r', '\n']), "the row is one row: {line:?}");
}

#[test]
fn a_step_in_wide_characters_is_measured_in_cells_not_characters() {
    let step = "한".repeat(20);
    let line = told(&progress(Some(step.as_str()), None, None), 80);
    assert!(
        !line.contains('한')
            && line.starts_with("tongs: http://127.0.0.1:8080 is loading the model · 48 s")
            && usize::from(display_width(&line)) < 80,
        "20 characters fit the 79 columns the row may use, 40 cells do not: the step goes: {line:?}"
    );
    let step = "한".repeat(10);
    let line = told(&progress(Some(step.as_str()), None, None), 100);
    assert!(
        line.contains(&step) && usize::from(display_width(&line)) < 100,
        "ten wide characters fit at 100 columns: {line:?}"
    );
    for cols in 0..=140u16 {
        let line = told(&progress(Some(step.as_str()), None, None), cols);
        assert!(
            usize::from(display_width(&line)) < usize::from(cols).max(1),
            "{cols} columns: `{line}` is {} cells",
            display_width(&line)
        );
    }
}

#[test]
fn bytes_done_past_the_total_is_the_total() {
    assert_eq!(
        progress_words(&progress(None, Some(12_500_000_000), Some(500))),
        "500 of 500 B"
    );
    assert_eq!(
        progress_words(&progress(Some("load"), Some(2_000_000), Some(1_000_000))),
        "load 1 of 1 MB"
    );
    assert_eq!(
        progress_words(&progress(None, Some(400), Some(500))),
        "400 of 500 B",
        "a count under the total is as it was"
    );
}
