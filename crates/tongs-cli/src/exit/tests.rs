//! The exit table: distinct codes, the sysexits numbers (and the one number after their block that the table adds), and a
//! name and a meaning for each.

use std::collections::BTreeSet;

use super::Exit;

#[test]
fn every_variant_is_listed_once_with_its_own_code_and_name() {
    let codes: BTreeSet<u8> = Exit::ALL.iter().map(|exit| exit.code()).collect();
    let names: BTreeSet<&str> = Exit::ALL.iter().map(|exit| exit.name()).collect();
    assert_eq!(codes.len(), Exit::ALL.len(), "no two variants share a code");
    assert_eq!(names.len(), Exit::ALL.len(), "no two variants share a name");
    assert_eq!(Exit::ALL[0], Exit::Ok, "the list opens with success");
}

#[test]
fn the_numbers_are_the_ones_sysexits_names_and_79_to_81_for_the_cases_it_has_no_word_for() {
    let expected = [
        (Exit::Ok, 0),
        (Exit::Usage, 64),
        (Exit::BadScript, 65),
        (Exit::NoScript, 66),
        (Exit::Unavailable, 69),
        (Exit::Internal, 70),
        (Exit::CantCreate, 73),
        (Exit::Output, 74),
        (Exit::TryAgain, 75),
        (Exit::Protocol, 76),
        (Exit::NoPermission, 77),
        (Exit::Config, 78),
        (Exit::HungUp, 129),
        (Exit::Interrupted, 130),
        (Exit::Terminated, 143),
        (Exit::Quit, 131),
        // `sysexits.h` ends at 78: an answer that is not whole is the next number, then a run with a refused call, then
        // a run that timed out (2026-12-11: the headless `tongs run`).
        (Exit::Incomplete, 79),
        (Exit::Refused, 80),
        (Exit::TimedOut, 81),
    ];
    assert_eq!(
        expected.len(),
        Exit::ALL.len(),
        "the table names every variant"
    );
    for (exit, code) in expected {
        assert_eq!(exit.code(), code, "{exit:?}");
    }
}

#[test]
fn every_code_has_a_snake_case_name_and_a_meaning() {
    for exit in Exit::ALL {
        let name = exit.name();
        assert!(
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
            "{exit:?}: a snake-case name, got {name:?}"
        );
        assert!(
            exit.meaning().len() > 10,
            "{exit:?}: a meaning a person can read"
        );
    }
}

#[test]
fn the_exits_of_the_four_signals_are_the_ones_a_signal_ends_a_command_with_and_no_other() {
    let signalled: Vec<Exit> = Exit::ALL
        .iter()
        .copied()
        .filter(|exit| exit.by_signal())
        .collect();
    assert_eq!(
        signalled,
        [
            Exit::HungUp,
            Exit::Interrupted,
            Exit::Terminated,
            Exit::Quit
        ],
        "SIGHUP, SIGINT, SIGTERM and SIGQUIT, each with 128 plus its number"
    );
    for exit in signalled {
        assert!(exit.code() > 128, "{exit:?} is the shell's 128 + signal");
    }
}
