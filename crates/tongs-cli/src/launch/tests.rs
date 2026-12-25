use std::ffi::OsString;

use super::*;

fn pair(name: &str, value: &str) -> (OsString, OsString) {
    (OsString::from(name), OsString::from(value))
}

#[test]
fn a_name_given_twice_keeps_its_last_value_and_an_unset_one_is_none() {
    let environment = Environment::new([pair("A", "1"), pair("B", "2"), pair("A", "3")]);
    assert_eq!(
        environment.get("A"),
        Some(OsString::from("3")),
        "the last value"
    );
    assert_eq!(environment.get("B"), Some(OsString::from("2")));
    assert_eq!(environment.get("C"), None, "a name nobody set");
    assert_eq!(environment.person().vars().count(), 2, "one pair a name");
}

#[test]
fn an_environment_shows_its_names_and_never_a_value_when_it_is_printed() {
    let environment = Environment::new([pair("API_KEY_VAR", "sk-secret-value")]);
    let text = format!("{environment:?} {:?}", environment.person());
    assert!(
        text.contains("API_KEY_VAR") && !text.contains("sk-secret-value"),
        "a failure that prints the environment must not print a key: {text}"
    );
}

#[test]
fn what_a_person_starts_gets_every_variable_but_the_terminals_token() {
    let environment = Environment::new([
        pair("API_KEY_VAR", "sk-secret-value"),
        pair("OSC7577_TOKEN", "dummy-token-replace-me"),
    ]);
    let person = environment.person();
    let names: Vec<_> = person.vars().map(|(name, _)| name).collect();
    assert_eq!(names, ["API_KEY_VAR"]);
    assert!(
        environment.get("OSC7577_TOKEN").is_some(),
        "tongs itself still reads it"
    );
}

pub(crate) fn in_a_child(name: &str) {
    let program = std::env::current_exe().expect("the test binary's own path");
    let ran = std::process::Command::new(program)
        .args(["--exact", name, "--ignored", "--nocapture"])
        .output()
        .expect("start the test binary again");
    let out = String::from_utf8_lossy(&ran.stdout);
    let err = String::from_utf8_lossy(&ran.stderr);
    assert!(
        ran.status.success() && out.contains("1 passed"),
        "{name} in its own process: {:?}\n{out}\n{err}",
        ran.status
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod images {
    use std::os::fd::IntoRawFd;
    use std::path::PathBuf;

    use super::super::{carrier, image};
    use super::*;

    #[test]
    fn the_marker_is_a_descriptor_above_the_standard_streams_and_anything_else_is_refused_by_name()
    {
        assert!(matches!(image::marker(&[pair("PATH", "/bin")]), Ok(None)));
        assert!(matches!(image::marker(&[pair(MARKER, "7")]), Ok(Some(7))));
        for bad in ["", "x", "-1", "0", "2", "7 "] {
            assert!(
                matches!(
                    image::marker(&[pair(MARKER, bad)]),
                    Err(LaunchError::Marker { .. })
                ),
                "`{bad}` is a variable somebody set, not a descriptor a handoff is on"
            );
        }
    }

    #[test]
    fn only_the_listed_variables_stay_in_the_second_images_own_environment() {
        let vars = [
            pair("PATH", "/bin"),
            pair("TONGS_PROBE_KEY", "sk-secret"),
            pair("SSL_CERT_FILE", "/etc/ca.pem"),
            pair("AWS_SECRET_ACCESS_KEY", "x"),
            pair("RUST_BACKTRACE", "1"),
        ];
        let kept: Vec<&str> = image::retained(&vars)
            .into_iter()
            .filter_map(|(name, _)| name.to_str())
            .collect();
        assert_eq!(
            kept,
            ["PATH", "SSL_CERT_FILE", "RUST_BACKTRACE"],
            "a key, and any variable not on the list, is held in memory only"
        );
    }

    fn start(program: &str) -> Start {
        Start {
            program: PathBuf::from(program),
            argv: vec![OsString::from("tongs"), OsString::from("--version")],
        }
    }

    // WHY: a failed `exec` swaps the environment of the whole process while it runs, and a test that starts a program
    // at that moment reads a bad address.
    #[test]
    fn a_program_that_cannot_be_started_again_is_a_named_refusal_and_not_a_quiet_run_with_the_big_environment()
     {
        in_a_child("launch::tests::images::refused_start_in_a_process_of_its_own");
    }

    #[test]
    #[ignore = "started by its parent test, in a process of its own"]
    fn refused_start_in_a_process_of_its_own() {
        let refused = image::first(&[pair("A", "1")], &start("/nonexistent/tongs-launch-test"));
        match refused {
            Err(LaunchError::Exec { program, error }) => {
                assert_eq!(program, PathBuf::from("/nonexistent/tongs-launch-test"));
                assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("expected launch_exec_failed, got {other:?}"),
        }
    }

    #[test]
    fn an_environment_over_what_a_handoff_may_hold_is_a_named_refusal_before_anything_is_made() {
        let big = "x".repeat(super::super::handoff::MAX + 1);
        let refused = image::first(
            &[pair("BIG", &big)],
            &start("/nonexistent/tongs-launch-test"),
        );
        assert!(
            matches!(refused, Err(LaunchError::TooLarge { .. })),
            "the size is named, the environment is never cut: {refused:?}"
        );
    }

    #[test]
    fn the_second_image_reads_the_handoff_closes_the_descriptor_and_gives_up_its_dump_rights() {
        in_a_child("launch::tests::images::second_image_in_a_process_of_its_own");
    }

    #[test]
    #[ignore = "started by its parent test, in a process of its own"]
    fn second_image_in_a_process_of_its_own() {
        let vars = vec![pair("KEY", "sk-secret"), pair("PLAIN", "yes")];
        let packed = handoff::pack(std::process::id(), &vars);
        let descriptor = carrier::make(&packed)
            .expect("hand the environment over")
            .into_raw_fd();
        let environment = image::second(descriptor).expect("the second image receives it");
        assert_eq!(environment.get("KEY"), Some(OsString::from("sk-secret")));
        assert_eq!(environment.get("PLAIN"), Some(OsString::from("yes")));
        assert!(
            nix::unistd::close(descriptor).is_err(),
            "the inherited descriptor is closed: a command the model starts must not inherit it"
        );
        #[cfg(target_os = "linux")]
        assert_eq!(
            rustix::process::dumpable_behavior().expect("read the attribute"),
            rustix::process::DumpableBehavior::NotDumpable,
            "no process of the same user reads /proc/PID/environ or the memory of this one"
        );
    }

    #[test]
    fn a_large_environment_is_received_whole_in_a_process_of_its_own() {
        in_a_child("launch::tests::images::a_large_environment_in_a_process_of_its_own");
    }

    #[test]
    #[ignore = "started by its parent test, in a process of its own"]
    fn a_large_environment_in_a_process_of_its_own() {
        let vars: Vec<_> = ["A", "B", "C", "D"]
            .into_iter()
            .map(|name| pair(name, &name.to_lowercase().repeat(250_000)))
            .collect();
        let packed = handoff::pack(std::process::id(), &vars);
        let descriptor = carrier::make(&packed)
            .expect("the carrier holds the whole handoff")
            .into_raw_fd();
        let environment = image::second(descriptor).expect("the second image receives it");
        for (name, value) in &vars {
            assert_eq!(
                environment.get(name.to_str().expect("a name")).as_ref(),
                Some(value),
                "{name:?} arrives whole"
            );
        }
    }

    #[test]
    fn a_handoff_that_stops_short_or_was_made_for_another_process_is_refused_by_name_in_a_process_of_its_own()
     {
        in_a_child("launch::tests::images::bad_handoffs_in_a_process_of_their_own");
    }

    #[test]
    #[ignore = "started by its parent test, in a process of its own"]
    fn bad_handoffs_in_a_process_of_their_own() {
        let other = handoff::pack(std::process::id().wrapping_add(1), &[pair("A", "1")]);
        let mut short = handoff::pack(std::process::id(), &[pair("A", "1")]);
        short.truncate(short.len() - 2);
        for (bytes, what) in [(other, "another process's"), (short, "a cut")] {
            let descriptor = carrier::make(&bytes)
                .expect("hand the bytes over")
                .into_raw_fd();
            let refused = image::second(descriptor);
            assert!(
                matches!(refused, Err(LaunchError::Handoff(_))),
                "{what} handoff is refused as launch_handoff_bad: {refused:?}"
            );
        }
    }

    #[test]
    fn a_descriptor_that_is_not_the_carrier_is_refused_by_name() {
        let path = std::env::temp_dir().join(format!("tongs-launch-kind-{}", std::process::id()));
        std::fs::write(&path, b"x").expect("a file");
        let file = std::fs::File::open(&path).expect("open it");
        let (pipe, _writer) = std::io::pipe().expect("a pipe");
        for (descriptor, what) in [
            (std::os::fd::AsRawFd::as_raw_fd(&file), "a regular file"),
            (std::os::fd::AsRawFd::as_raw_fd(&pipe), "a pipe"),
        ] {
            let refused = image::second(descriptor);
            assert!(
                matches!(refused, Err(LaunchError::Marker { .. })),
                "{what} is not what the first image hands the environment over in: {refused:?}"
            );
        }
        std::fs::remove_file(&path).expect("remove it");
    }
}
