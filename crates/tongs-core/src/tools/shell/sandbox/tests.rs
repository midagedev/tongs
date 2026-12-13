//! The states and the words, with every probe answer made by value: the machine under test does not have to be in the
//! state a case describes. The places of tongs's own in the work folder are placed by the real [`Protected::new`] on a
//! real folder, as a chat places them.

use std::path::{Path, PathBuf};

use super::*;
use crate::workfolder::WorkFolder;

fn landlock() -> Probe {
    Probe::ready(Engine::Landlock { abi: 3 })
}

fn too_old() -> Probe {
    Probe::unavailable(Unavailable::KernelTooOld { abi: 2 })
}

fn session_temp() -> PathBuf {
    PathBuf::from("/session/tmp")
}

#[test]
fn off_is_off_whatever_the_machine_can_do() {
    for probe in [landlock(), too_old()] {
        let state = SandboxState::resolve(
            SandboxChoice::Named(Sandbox::Off),
            &probe,
            Some(session_temp()),
            &[],
        );
        assert_eq!(state, SandboxState::Off);
    }
}

#[test]
fn nothing_asked_and_an_engine_confines() {
    let state = SandboxState::resolve(
        SandboxChoice::Default,
        &landlock(),
        Some(session_temp()),
        &[],
    );
    assert_eq!(
        state,
        SandboxState::Enforced {
            engine: Engine::Landlock { abi: 3 },
            temp: Some(session_temp()),
            kept: Vec::new(),
        }
    );
}

#[test]
fn work_folder_asked_by_name_and_an_engine_confines_the_same_way() {
    let named = SandboxState::resolve(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &landlock(),
        Some(session_temp()),
        &[],
    );
    let default = SandboxState::resolve(
        SandboxChoice::Default,
        &landlock(),
        Some(session_temp()),
        &[],
    );
    assert_eq!(named, default);
}

#[test]
fn nothing_asked_and_no_engine_runs_unconfined_and_says_why() {
    let state = SandboxState::resolve(
        SandboxChoice::Default,
        &too_old(),
        Some(session_temp()),
        &[],
    );
    assert_eq!(
        state,
        SandboxState::NoSandbox(Unavailable::KernelTooOld { abi: 2 })
    );
    assert!(matches!(
        state.confine(&["/work".to_owned()]),
        Ok(Confine::Unconfined)
    ));
}

#[test]
fn work_folder_asked_by_name_and_no_engine_refuses_every_command() {
    let state = SandboxState::resolve(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &too_old(),
        Some(session_temp()),
        &[],
    );
    assert_eq!(
        state,
        SandboxState::Refused(Unavailable::KernelTooOld { abi: 2 })
    );
    let refused = state.confine(&["/work".to_owned()]);
    assert_eq!(
        refused,
        Err(SandboxError::Refused(Unavailable::KernelTooOld { abi: 2 }))
    );
}

#[test]
fn the_two_unconfined_cases_are_different_values() {
    let default = SandboxState::resolve(SandboxChoice::Default, &too_old(), None, &[]);
    let named = SandboxState::resolve(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &too_old(),
        None,
        &[],
    );
    assert_ne!(default, named);
}

#[test]
fn a_confined_state_hands_out_the_roots_and_the_session_temp() {
    let state = SandboxState::resolve(
        SandboxChoice::Default,
        &landlock(),
        Some(session_temp()),
        &[],
    );
    let confine = state.confine(&["/work".to_owned(), "/other".to_owned()]);
    let Ok(Confine::Work(work)) = confine else {
        panic!("a confined state confines: {confine:?}");
    };
    assert_eq!(
        work.roots(),
        [PathBuf::from("/work"), PathBuf::from("/other")]
    );
    assert_eq!(work.temp(), Some(std::path::Path::new("/session/tmp")));
    assert_eq!(work.engine(), &Engine::Landlock { abi: 3 });
}

#[test]
fn a_confinement_narrowed_to_one_folder_writes_there_alone_under_the_same_engine() {
    let state = SandboxState::resolve(
        SandboxChoice::Default,
        &landlock(),
        Some(session_temp()),
        &[],
    );
    let Ok(Confine::Work(work)) = state.confine(&["/work".to_owned()]) else {
        panic!("a confined state confines");
    };
    let only = work.only(PathBuf::from("/session/tmp/tongs-0"));
    assert!(
        only.roots().is_empty(),
        "no work folder: {:?}",
        only.roots()
    );
    assert_eq!(only.temp(), Some(Path::new("/session/tmp/tongs-0")));
    assert!(only.kept().is_empty());
    assert_eq!(only.engine(), work.engine());
}

#[test]
fn the_unavailable_state_names_the_reason_on_the_start_row() {
    let state = SandboxState::resolve(SandboxChoice::Default, &too_old(), None, &[]);
    let row = state.start_row().unwrap_or_default();
    assert!(
        row.starts_with("no sandbox: sandbox_kernel_too_old: "),
        "{row}"
    );
    assert!(
        row.contains("Landlock ABI 2 cannot confine truncate; Linux 6.2 or later"),
        "{row}"
    );
    assert!(row.contains("commands run unconfined"), "{row}");
}

#[test]
fn the_refused_state_says_that_no_command_runs() {
    let state = SandboxState::resolve(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &too_old(),
        None,
        &[],
    );
    let row = state.start_row().unwrap_or_default();
    assert!(row.starts_with("sandbox_kernel_too_old: "), "{row}");
    assert!(row.contains("no shell command runs in this chat"), "{row}");
}

#[test]
fn a_state_that_works_or_was_asked_off_has_no_start_row() {
    let enforced = SandboxState::resolve(SandboxChoice::Default, &landlock(), None, &[]);
    let off = SandboxState::resolve(SandboxChoice::Named(Sandbox::Off), &too_old(), None, &[]);
    assert_eq!(enforced.start_row(), None);
    assert_eq!(off.start_row(), None);
}

#[test]
fn every_unavailable_reason_is_named_in_the_r3_shape() {
    let reasons = [
        Unavailable::NoLandlock,
        Unavailable::LandlockOff,
        Unavailable::KernelTooOld { abi: 2 },
        Unavailable::Blocked {
            op: "restrict the probe thread",
            kind: std::io::ErrorKind::PermissionDenied,
        },
        Unavailable::NoSeccompArch { arch: "riscv32" },
        Unavailable::NoSandboxExec,
        Unavailable::Nested,
        Unavailable::ProtectedInsideWriteRoot {
            place: Kept::Config(PathBuf::from("/work/tongs.json")),
        },
        Unavailable::NoEngine { os: "plan9" },
    ];
    for why in reasons {
        let text = why.to_string();
        assert!(
            text.starts_with(&format!("{}: ", why.name())),
            "the text starts with its name: {text}"
        );
        assert!(text.contains(" — "), "the text names a next step: {text}");
        assert!(text.starts_with("sandbox_"), "{text}");
    }
}

#[test]
fn a_level_has_one_word_and_parses_back() {
    for level in Sandbox::ALL {
        assert_eq!(Sandbox::parse(level.word()), Some(level));
    }
    assert_eq!(Sandbox::parse("work-folder"), Some(Sandbox::WorkFolder));
    assert_eq!(Sandbox::parse("off"), Some(Sandbox::Off));
    assert_eq!(Sandbox::parse("Off"), None, "lower case only");
    assert_eq!(Sandbox::parse("network"), None);
}

#[test]
fn only_a_confining_level_has_a_hint_and_it_says_neither_a_path_nor_the_network() {
    assert_eq!(Sandbox::Off.hint(), None);
    let hint = Sandbox::WorkFolder.hint().unwrap_or_default();
    assert!(hint.contains("$TMPDIR"), "{hint}");
    assert!(hint.contains("work folder"), "{hint}");
    for phrase in [
        "Operation not permitted",
        "Permission denied",
        "Read-only file system",
    ] {
        assert!(hint.contains(phrase), "the hint names {phrase}: {hint}");
    }
    assert!(!hint.to_lowercase().contains("network"), "{hint}");
    assert!(!hint.contains('/'), "no path in the hint: {hint}");
    assert!(!hint.contains('\n'), "one line: {hint}");
}

#[test]
fn the_short_hint_says_the_long_ones_facts_in_one_row_and_only_a_confining_level_has_one() {
    assert_eq!(
        Sandbox::Off.short_hint(),
        None,
        "nothing confined, nothing to say"
    );
    let short = Sandbox::WorkFolder.short_hint().unwrap_or_default();
    let long = Sandbox::WorkFolder.hint().unwrap_or_default();
    for fact in ["sandbox", "work folder", "$TMPDIR"] {
        assert!(short.contains(fact), "the short form names {fact}: {short}");
        assert!(
            long.contains(fact),
            "and so does the long one, the model's: {long}"
        );
    }
    assert!(!short.contains('\n'), "one line: {short}");
    assert!(
        short.chars().count() <= 64,
        "a row of 80 columns with a two-column indent shows it whole: {} cells",
        short.chars().count()
    );
    assert!(
        !short.contains("Do not run"),
        "it states the fact; what the model should do is the long hint's: {short}"
    );
}

#[test]
fn the_hint_has_a_shorter_form_for_a_narrow_row_and_it_names_the_sandbox_and_the_work_folder() {
    assert_eq!(
        Sandbox::Off.hint_forms(),
        None,
        "nothing confined, nothing to say in any form"
    );
    let [short, shorter] = Sandbox::WorkFolder.hint_forms().unwrap_or_default();
    assert_eq!(
        Some(short),
        Sandbox::WorkFolder.short_hint(),
        "the longer form is the short hint: one sentence, not two that could drift apart"
    );
    assert!(
        shorter.len() < short.len() && short.starts_with(shorter),
        "the shorter form is the short one's beginning: {shorter} in {short}"
    );
    for fact in ["sandbox", "work folder"] {
        assert!(
            shorter.contains(fact),
            "the shorter form names {fact}: {shorter}"
        );
    }
    assert!(
        !shorter.contains("$TMPDIR"),
        "the temp folder is the one fact it leaves out: {shorter}"
    );
    assert!(!shorter.contains('\n'), "one line: {shorter}");
    assert!(
        shorter.chars().count() <= 62,
        "a row of 64 columns with a two-column indent shows it whole: {} cells",
        shorter.chars().count()
    );
}

#[test]
fn the_three_denial_phrases_are_found_and_nothing_else() {
    assert!(Sandbox::may_be_denial("rm: x: Operation not permitted"));
    assert!(Sandbox::may_be_denial("touch: y: Permission denied\n"));
    assert!(Sandbox::may_be_denial(
        "error: Read-only file system (os error 30)"
    ));
    assert!(!Sandbox::may_be_denial("no such file or directory"));
    assert!(
        !Sandbox::may_be_denial("permission DENIED"),
        "the phrases are exact"
    );
    // 2026-12-13 (issue #24): remote OpenSSH authentication refusals are never local sandbox denials.
    assert!(
        !Sandbox::may_be_denial(
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository."
        ),
        "OpenSSH publickey refusal must not trigger the local sandbox hint"
    );
    assert!(
        !Sandbox::may_be_denial(
            "user@host: Permission denied (publickey,password).\nPermission denied, please try again."
        ),
        "OpenSSH auth retry prompt must not trigger the local sandbox hint"
    );
    // Mixed output with a real local filesystem refusal still triggers the hint.
    assert!(
        Sandbox::may_be_denial(
            "git@github.com: Permission denied (publickey).\ntouch: /outside/x: Permission denied\n"
        ),
        "mixed output containing a real local Permission denied line still triggers the hint"
    );
}

// 2026-12-13 (issue #24): remote ssh/sftp/mosh commands without local write redirections cannot be refused by the
// local sandbox for what happens on the remote machine, while local redirects and local follow-up commands still can.
#[test]
fn remote_commands_without_local_write_redirects_do_not_get_the_local_sandbox_hint() {
    for remote in [
        "ssh host 'cat /etc/shadow'",
        "ssh -i ~/.ssh/id_ed25519 user@host \"rm /root/x\"",
        "ssh host 'echo hi > /root/x'",
        "ssh host 'cat /etc/shadow' 2>&1",
        "ssh host 'cat /etc/shadow' 2>/dev/null",
        "ssh host 'cat /etc/shadow' 2>&1 | tail -n 20",
        "cd sub && /usr/bin/ssh host 'rm /var/x'",
        "FOO=1 timeout 30 ssh host 'cmd'",
        "env LANG=C ssh -o BatchMode=yes host 'cmd'",
        "sftp host:/remote/file",
        "mosh host -- ls /root",
    ] {
        assert!(
            Sandbox::is_remote_command(remote),
            "should recognize as remote command: {remote}"
        );
    }

    for local in [
        "touch /outside/a",
        "echo 'cannot open: Permission denied' >&2; exit 3",
        "ssh host 'echo ok' > /outside/local.txt",
        "ssh host 'echo ok' >> /outside/local.txt",
        "ssh host 'echo ok' > \"\"",
        "ssh host 'echo ok' > ; echo ok",
        "ssh host 'echo ok' & touch /outside/local.txt",
        "ssh host 'echo ok' && touch /outside/local.txt",
        "ssh host 'echo ok' | tee /outside/local.txt",
        "git push origin main",
        "cd sub && ls",
    ] {
        assert!(
            !Sandbox::is_remote_command(local),
            "should NOT suppress local sandbox hint for: {local}"
        );
    }
}

#[test]
fn the_default_state_is_whatever_the_machine_probe_says() {
    let state = SandboxState::default();
    match Probe::detect().answer() {
        Ok(engine) => assert_eq!(
            state,
            SandboxState::Enforced {
                engine: engine.clone(),
                temp: None,
                kept: Vec::new(),
            }
        ),
        Err(why) => assert_eq!(state, SandboxState::NoSandbox(why.clone())),
    }
}

// ---- the places of tongs's own in the work folder ----------------------------------------------------------------

/// A work folder under the system's temp folder, with the config file and the state directory a chat would name placed
/// in it as a chat places them ([`Protected::new`]).
struct Placed {
    base: PathBuf,
    protected: Protected,
}

impl Placed {
    /// Makes the folders, then places the config file and the state directory `places` names for the chat.
    fn new(test: &str, places: impl FnOnce(&Path) -> (Option<PathBuf>, Option<PathBuf>)) -> Self {
        let base = std::env::temp_dir().join(format!("tongs-kept-{}-{test}", std::process::id()));
        std::fs::create_dir_all(base.join("work/state"))
            .expect("a state folder in the work folder");
        std::fs::create_dir_all(base.join("elsewhere/state"))
            .expect("a state folder outside the work folder");
        // 2026-12-12: a place is where its path leads ([`Protected::new`] follows links), and the system's temp
        // folder leads elsewhere on macOS (`/var/folders/…` is `/private/var/folders/…`, which is also the name the
        // profile matches). So the expectations are built on the folder's own path, as the product's places are.
        let base = std::fs::canonicalize(&base).expect("the folder's own path");
        let (config, state) = places(&base);
        let folder = WorkFolder::new([base.join("work")]).expect("the work folder");
        let protected =
            Protected::new(&folder, config.as_deref(), state.as_deref()).expect("placed");
        Self { base, protected }
    }

    /// The chat's config file, in the work folder.
    fn config_in(base: &Path) -> PathBuf {
        base.join("work/tongs.json")
    }

    /// The chat's state directory, in the work folder.
    fn state_in(base: &Path) -> PathBuf {
        base.join("work/state")
    }

    fn work(&self) -> PathBuf {
        self.base.join("work")
    }

    fn config(&self) -> PathBuf {
        Self::config_in(&self.base)
    }

    fn state(&self) -> PathBuf {
        Self::state_in(&self.base)
    }
}

impl Drop for Placed {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.base).ok();
    }
}

#[test]
fn the_kept_places_are_the_config_file_and_the_state_directory_inside_the_work_folder() {
    let both = Placed::new("kept_both", |base| {
        (Some(Placed::config_in(base)), Some(Placed::state_in(base)))
    });
    assert_eq!(
        Kept::of(&both.protected),
        [Kept::Config(both.config()), Kept::State(both.state())],
        "the config file before the state directory"
    );
    let config_only = Placed::new("kept_config", |base| (Some(Placed::config_in(base)), None));
    assert_eq!(
        Kept::of(&config_only.protected),
        [Kept::Config(config_only.config())]
    );
    let state_only = Placed::new("kept_state", |base| (None, Some(Placed::state_in(base))));
    assert_eq!(
        Kept::of(&state_only.protected),
        [Kept::State(state_only.state())]
    );
    let outside = Placed::new("kept_outside", |base| {
        (
            Some(base.join("elsewhere/tongs.json")),
            Some(base.join("elsewhere/state")),
        )
    });
    assert!(
        Kept::of(&outside.protected).is_empty(),
        "a place outside the work folder is nothing to keep: {:?}",
        Kept::of(&outside.protected)
    );
    let none = Placed::new("kept_none", |_| (None, None));
    assert!(Kept::of(&none.protected).is_empty());
}

#[cfg(unix)]
#[test]
fn a_kept_place_is_where_its_path_leads_not_the_name_it_was_given() {
    // The chat names its config file through a link from outside; the file it is, is in the work folder.
    let placed = Placed::new("kept_link", |base| {
        std::fs::create_dir_all(base.join("elsewhere")).expect("the elsewhere folder");
        std::os::unix::fs::symlink(base.join("work"), base.join("elsewhere/alias"))
            .expect("a link to the work folder");
        (Some(base.join("elsewhere/alias/tongs.json")), None)
    });
    assert_eq!(
        Kept::of(&placed.protected),
        [Kept::Config(placed.config())],
        "the place is the one the link leads to"
    );
}

#[test]
fn a_state_that_confines_hands_its_kept_places_to_the_confinement_and_says_them_in_its_words() {
    let kept = vec![
        Kept::Config(PathBuf::from("/work/tongs.json")),
        Kept::State(PathBuf::from("/work/state")),
    ];
    let state = SandboxState::settle(
        SandboxChoice::Named(Sandbox::WorkFolder),
        Ok(Engine::Seatbelt),
        Some(session_temp()),
        &kept,
    );
    assert_eq!(
        state,
        SandboxState::Enforced {
            engine: Engine::Seatbelt,
            temp: Some(session_temp()),
            kept: kept.clone(),
        }
    );
    let Ok(Confine::Work(work)) = state.confine(&["/work".to_owned()]) else {
        panic!("a confined state confines: {state:?}");
    };
    assert_eq!(work.kept(), kept, "the confinement keeps the places");
    assert_eq!(work.roots(), [PathBuf::from("/work")]);
    assert_eq!(work.temp(), Some(Path::new("/session/tmp")));
    assert_eq!(
        state.words(),
        "work-folder, enforced by seatbelt (the tongs config file and the state directory in the work folder are read-only to commands)"
    );
    assert_eq!(
        state.start_row(),
        None,
        "a sandbox that works has nothing to say on the start line"
    );
    let config_only = SandboxState::settle(
        SandboxChoice::Default,
        Ok(Engine::Seatbelt),
        None,
        &[Kept::Config(PathBuf::from("/work/tongs.json"))],
    );
    assert_eq!(
        config_only.words(),
        "work-folder, enforced by seatbelt (the tongs config file in the work folder is read-only to commands)"
    );
    let state_only = SandboxState::settle(
        SandboxChoice::Default,
        Ok(Engine::Seatbelt),
        None,
        &[Kept::State(PathBuf::from("/work/state"))],
    );
    assert_eq!(
        state_only.words(),
        "work-folder, enforced by seatbelt (the tongs state directory in the work folder is read-only to commands)"
    );
}

#[test]
fn a_state_that_confines_nothing_carries_no_place() {
    let kept = [Kept::Config(PathBuf::from("/work/tongs.json"))];
    let why = Unavailable::ProtectedInsideWriteRoot {
        place: kept[0].clone(),
    };
    let states = [
        SandboxState::settle(
            SandboxChoice::Named(Sandbox::Off),
            Ok(Engine::Seatbelt),
            None,
            &kept,
        ),
        SandboxState::settle(SandboxChoice::Default, Err(why.clone()), None, &kept),
        SandboxState::settle(
            SandboxChoice::Named(Sandbox::WorkFolder),
            Err(why.clone()),
            Some(session_temp()),
            &kept,
        ),
    ];
    assert_eq!(
        states,
        [
            SandboxState::Off,
            SandboxState::NoSandbox(why.clone()),
            SandboxState::Refused(why),
        ]
    );
    assert!(matches!(
        states[1].confine(&["/work".to_owned()]),
        Ok(Confine::Unconfined)
    ));
}

/// Linux: Landlock grants and cannot deny below what it granted, so a place of tongs's own in the work folder is the
/// named reason the sandbox is unavailable, whatever the machine could otherwise do.
#[cfg(target_os = "linux")]
#[test]
fn a_kept_place_makes_the_sandbox_unavailable_by_name_and_the_two_choices_part() {
    let placed = Placed::new("kept_linux", |base| (Some(Placed::config_in(base)), None));
    let kept = Kept::of(&placed.protected);
    let place = Unavailable::ProtectedInsideWriteRoot {
        place: Kept::Config(placed.config()),
    };
    let unset = SandboxState::resolve(
        SandboxChoice::Default,
        &landlock(),
        Some(session_temp()),
        &kept,
    );
    assert_eq!(unset, SandboxState::NoSandbox(place.clone()));
    assert!(
        matches!(
            unset.confine(&[placed.work().display().to_string()]),
            Ok(Confine::Unconfined)
        ),
        "nothing asked: the commands run"
    );
    let named = SandboxState::resolve(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &landlock(),
        Some(session_temp()),
        &kept,
    );
    assert_eq!(named, SandboxState::Refused(place.clone()));
    assert_eq!(
        named.confine(&[placed.work().display().to_string()]),
        Err(SandboxError::Refused(place.clone())),
        "asked for by name: no command runs"
    );
    assert_eq!(
        SandboxState::resolve(SandboxChoice::Named(Sandbox::Off), &landlock(), None, &kept),
        SandboxState::Off,
        "off is off"
    );

    let row = unset.start_row().unwrap_or_default();
    assert!(
        row.starts_with(&format!(
            "no sandbox: sandbox_protected_inside_write_root: the tongs config file lies inside the work folder ({})",
            placed.config().display()
        )),
        "{row}"
    );
    assert!(row.contains("commands run unconfined"), "{row}");
    assert!(
        row.ends_with(&format!("; {}", place.next_step())),
        "the row ends with the way out: {row}"
    );
    let text = place.to_string();
    assert_eq!(
        text,
        format!(
            "sandbox_protected_inside_write_root: the tongs config file lies inside the work folder ({}), which a command may write, and Landlock cannot make it read-only there — {}",
            placed.config().display(),
            place.next_step()
        )
    );
    assert_eq!(
        place.next_step(),
        "move the config file out of the work folder (--config FILE), or set the sandbox to off"
    );
    assert_eq!(
        unset.words(),
        "no sandbox (sandbox_protected_inside_write_root)"
    );
    assert_eq!(
        named.words(),
        "refused (sandbox_protected_inside_write_root)"
    );
    let refusal = named.start_row().unwrap_or_default();
    assert!(
        refusal.starts_with("sandbox_protected_inside_write_root: ")
            && refusal.contains("no shell command runs"),
        "{refusal}"
    );

    // the state directory alone is named as itself
    let state_only = Placed::new("kept_linux_state", |base| {
        (None, Some(Placed::state_in(base)))
    });
    let state_place = Unavailable::ProtectedInsideWriteRoot {
        place: Kept::State(state_only.state()),
    };
    assert_eq!(
        SandboxState::resolve(
            SandboxChoice::Default,
            &landlock(),
            None,
            &Kept::of(&state_only.protected),
        ),
        SandboxState::NoSandbox(state_place.clone())
    );
    assert!(
        state_place
            .to_string()
            .contains("the tongs state directory lies inside the work folder"),
        "{state_place}"
    );
    assert_eq!(
        state_place.next_step(),
        "move the state directory out of the work folder (--state-dir DIR), or set the sandbox to off"
    );
}

/// macOS: the profile carves the place out of the allowance, so the sandbox stays on and keeps it.
#[cfg(target_os = "macos")]
#[test]
fn a_kept_place_is_carved_out_and_the_sandbox_stays_enforced() {
    let placed = Placed::new("kept_macos", |base| {
        (Some(Placed::config_in(base)), Some(Placed::state_in(base)))
    });
    let kept = Kept::of(&placed.protected);
    let state = SandboxState::resolve(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &Probe::ready(Engine::Seatbelt),
        Some(session_temp()),
        &kept,
    );
    assert_eq!(
        state,
        SandboxState::Enforced {
            engine: Engine::Seatbelt,
            temp: Some(session_temp()),
            kept: kept.clone(),
        }
    );
    let Ok(Confine::Work(work)) = state.confine(&[placed.work().display().to_string()]) else {
        panic!("the sandbox stays on: {state:?}");
    };
    assert_eq!(work.kept(), kept);
}

/// The parts of the per-command cost on a Linux machine, each timed alone on a thread made for it: the thread (made and
/// joined), the Landlock half, the seccomp half, both, and one `true` started on a restricted thread against one started
/// on a plain thread. A measurement for a quiet machine, not a check:
/// `cargo test -p tongs-core --lib the_parts_of_the_cost -- --ignored --nocapture`.
/// The confinement of the shell and of a browser not asked for the card, as the engine's rules read them.
fn confinements() -> (Arc<WorkConfinement>, WorkConfinement) {
    let state = SandboxState::resolve(
        SandboxChoice::Default,
        &landlock(),
        Some(session_temp()),
        &[],
    );
    let Ok(Confine::Work(work)) = state.confine(&["/work".to_owned()]) else {
        panic!("a confined state confines");
    };
    let only = work.only(PathBuf::from("/session/tmp/tongs-0"));
    (work, only)
}

#[test]
fn the_rules_of_a_confinement_with_no_device_list_no_graphics_path_at_all() {
    let (work, only) = confinements();
    let temp = session_temp();
    assert_eq!(
        work.write_rules(),
        [
            (PathBuf::from("/work"), WritePlace::Folder),
            (temp, WritePlace::Folder),
            (PathBuf::from("/dev/null"), WritePlace::Node),
        ],
        "the shell: the work folder, the temp folder and the null device"
    );
    assert_eq!(
        only.write_rules(),
        [
            (PathBuf::from("/session/tmp/tongs-0"), WritePlace::Folder),
            (PathBuf::from("/dev/null"), WritePlace::Node),
        ],
        "a browser not asked for the card: its profile and the null device"
    );
    for (path, _) in work.write_rules().into_iter().chain(only.write_rules()) {
        assert!(
            !path.starts_with("/dev/dri") && !path.starts_with("/dev/nvidia"),
            "{} is a graphics path",
            path.display()
        );
    }
}

#[test]
fn the_rules_of_a_browser_asked_for_the_card_add_exactly_its_nodes_as_files() {
    let (_, only) = confinements();
    let nodes = vec![
        PathBuf::from("/dev/dri/renderD128"),
        PathBuf::from("/dev/nvidiactl"),
    ];
    let asked = only.with_devices(nodes.clone());
    assert_eq!(
        asked.write_rules(),
        [
            (PathBuf::from("/session/tmp/tongs-0"), WritePlace::Folder),
            (PathBuf::from("/dev/null"), WritePlace::Node),
            (nodes[0].clone(), WritePlace::Node),
            (nodes[1].clone(), WritePlace::Node),
        ],
        "the profile and the null device as before, and the two nodes, each as one file"
    );
    assert!(
        asked
            .write_rules()
            .iter()
            .all(|(path, place)| *place == WritePlace::Node || !path.starts_with("/dev")),
        "no folder below the device folder is opened"
    );
}

/// A node the confinement names opens for writing and one it does not name does not: `/dev/zero` is the node named, and
/// `/dev/full` (writable to everyone, as `/dev/zero` is) the one that is not.
#[cfg(target_os = "linux")]
#[test]
fn a_device_node_the_confinement_names_opens_for_writing_and_no_other_does() {
    use std::io;

    let probe = Probe::detect();
    let Ok(engine) = probe.answer().clone() else {
        println!(
            "SKIP a_device_node_the_confinement_names: this machine cannot enforce: {probe:?}"
        );
        return;
    };
    let base = std::env::temp_dir().join(format!("tongs-devices-{}", std::process::id()));
    std::fs::create_dir_all(&base).expect("a folder");
    let Ok(Confine::Work(work)) = (SandboxState::Enforced {
        engine,
        temp: Some(base.clone()),
        kept: Vec::new(),
    })
    .confine(&[]) else {
        panic!("an enforced state confines");
    };
    let alone = work.only(base.clone());
    let granted = alone.with_devices(vec![PathBuf::from("/dev/zero")]);
    let opens_on_a_thread = |confinement: &WorkConfinement| {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    landlock_this_thread(confinement).expect("landlock applies");
                    ["/dev/zero", "/dev/full"].map(|node| {
                        std::fs::OpenOptions::new()
                            .write(true)
                            .open(node)
                            .map(drop)
                            .map_err(|error| error.kind())
                    })
                })
                .join()
                .expect("the thread ends")
        })
    };
    assert_eq!(
        opens_on_a_thread(&alone),
        [
            Err(io::ErrorKind::PermissionDenied),
            Err(io::ErrorKind::PermissionDenied)
        ],
        "no node is named: neither opens"
    );
    assert_eq!(
        opens_on_a_thread(&granted),
        [Ok(()), Err(io::ErrorKind::PermissionDenied)],
        "the named node opens, the other does not"
    );
    std::fs::remove_dir_all(&base).ok();
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "a measurement for a quiet machine, not a check"]
fn the_parts_of_the_cost_of_confinement() {
    use std::process::Command;
    use std::time::{Duration, Instant};

    const ROUNDS: usize = 400;

    fn median_p90(mut samples: Vec<Duration>) -> (f64, f64) {
        samples.sort();
        let at = |p: usize| {
            let rank = (samples.len() * p).div_ceil(100).max(1);
            samples[rank - 1].as_secs_f64() * 1e6
        };
        (at(50), at(90))
    }

    let probe = Probe::detect();
    let Ok(engine) = probe.answer().clone() else {
        println!("the_parts_of_the_cost: skipped, this machine cannot enforce: {probe:?}");
        return;
    };
    let base = std::env::temp_dir().join(format!("tongs-cost-{}", std::process::id()));
    let work = base.join("work");
    let temp = base.join("tmp");
    std::fs::create_dir_all(&work).expect("work folder");
    std::fs::create_dir_all(&temp).expect("temp folder");
    let confine = SandboxState::Enforced {
        engine,
        temp: Some(temp),
        kept: Vec::new(),
    }
    .confine(&[work.display().to_string()])
    .expect("confines");
    let Confine::Work(work) = confine else {
        panic!("an enforced state confines");
    };

    // Runs `body` on a fresh thread and returns how long the thread took from before its spawn to after its join.
    let on_thread = |body: &(dyn Fn() + Sync)| {
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(body).join().expect("the thread ends");
        });
        started.elapsed()
    };
    let nothing = || {};
    let landlock_only = || landlock_this_thread(&work).expect("landlock applies");
    let seccomp_only = || seccomp_this_thread().expect("seccomp applies");
    let both = || restrict_this_thread(&work).expect("both apply");
    let child = || {
        let status = Command::new("/usr/bin/true").status().expect("true runs");
        assert!(status.success());
    };
    let child_restricted = || {
        restrict_this_thread(&work).expect("both apply");
        child();
    };
    // warm up every path once
    for body in [
        &nothing as &(dyn Fn() + Sync),
        &landlock_only,
        &seccomp_only,
        &both,
        &child,
        &child_restricted,
    ] {
        on_thread(body);
    }
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    // interleave the six: one round of each, in turn
    let mut samples: Vec<Vec<Duration>> = vec![Vec::new(); 6];
    let bodies: [&(dyn Fn() + Sync); 6] = [
        &nothing,
        &landlock_only,
        &seccomp_only,
        &both,
        &child,
        &child_restricted,
    ];
    for _ in 0..ROUNDS {
        for (slot, body) in samples.iter_mut().zip(bodies) {
            slot.push(on_thread(body));
        }
    }
    let end_load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!(
        "the_parts_of_the_cost: {ROUNDS} rounds interleaved; probe {probe:?}; load at start {}, at end {}",
        load.split_whitespace()
            .take(3)
            .collect::<Vec<_>>()
            .join(" "),
        end_load
            .split_whitespace()
            .take(3)
            .collect::<Vec<_>>()
            .join(" ")
    );
    for (name, slot) in [
        "thread made and joined",
        "thread + landlock half",
        "thread + seccomp half",
        "thread + both halves",
        "thread + true started",
        "thread + both + true started",
    ]
    .into_iter()
    .zip(samples)
    {
        let (median, p90) = median_p90(slot);
        println!("the_parts_of_the_cost: {name:<30} median {median:8.1} us, p90 {p90:8.1} us");
    }
    std::fs::remove_dir_all(&base).ok();
}
