use rustix::process::{Signal, getpid, kill_process};

use super::*;

fn taken(waiting: &[Which]) -> (Option<Which>, Vec<Which>) {
    let mut asked = Vec::new();
    let first = first_arrived(|which| {
        asked.push(which);
        waiting.contains(&which)
    });
    (first, asked)
}

#[test]
fn the_order_is_term_then_hup_then_int_then_quit_and_each_has_its_exit() {
    assert_eq!(
        ORDER,
        [
            Which::Terminate,
            Which::Hangup,
            Which::Interrupt,
            Which::Quit
        ],
        "a stop someone else decided, the terminal going away, then the keys typed at it"
    );
    assert_eq!(
        ORDER.map(|which| which.exit().code()),
        [143, 129, 130, 131],
        "SIGTERM 143, SIGHUP 129, SIGINT 130, SIGQUIT 131"
    );
}

#[test]
fn with_two_waiting_the_one_first_in_the_order_is_taken_whichever_pair_it_is() {
    for (at, first) in ORDER.into_iter().enumerate() {
        for second in ORDER.into_iter().skip(at + 1) {
            for waiting in [[first, second], [second, first]] {
                let (took, _) = taken(&waiting);
                assert_eq!(
                    took,
                    Some(first),
                    "{waiting:?} waiting: {first:?} comes before {second:?} in the order, however they were raised"
                );
            }
        }
    }
}

#[test]
fn the_signals_after_the_one_taken_are_not_asked_so_they_stay_waiting() {
    let (took, asked) = taken(&[Which::Hangup, Which::Quit]);
    assert_eq!(took, Some(Which::Hangup));
    assert_eq!(
        asked,
        [Which::Terminate, Which::Hangup],
        "HUP is taken and INT and QUIT are not asked: asking a signal takes it"
    );
    let (none, asked) = taken(&[]);
    assert_eq!(none, None, "nothing waiting, nothing taken");
    assert_eq!(asked, ORDER, "every signal is asked, in the order");
}

#[tokio::test(flavor = "current_thread")]
async fn each_real_signal_ends_a_wait_with_its_own_exit_and_one_that_arrived_before_the_wait_is_kept()
 {
    let mut signals = Signals::new().expect("listen for the four signals");
    for (signal, exit) in [
        (Signal::TERM, Exit::Terminated),
        (Signal::HUP, Exit::HungUp),
        (Signal::INT, Exit::Interrupted),
        (Signal::QUIT, Exit::Quit),
    ] {
        kill_process(getpid(), signal).expect("signal this process");
        assert_eq!(
            signals.next().await,
            exit,
            "{signal:?} is the exit of its own"
        );
    }
    kill_process(getpid(), Signal::HUP).expect("signal this process");
    let waited = signals.or_exit(std::future::pending::<()>()).await;
    assert_eq!(waited, Err(Exit::HungUp), "the kept signal ends the wait");
}
