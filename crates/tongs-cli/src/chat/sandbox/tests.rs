use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tongs_core::tools::{
    Engine, Kept, Probe, Protected, Sandbox, SandboxChoice, SandboxState, Unavailable,
};
use tongs_core::workfolder::{Access, WorkFolder};
use tongs_tui::{CommandWrites, SandboxShown};

use super::{Held, base_of};
use crate::app::tests::dir::TempDir;
use crate::config::{Origin, Resolved, Setting};
use crate::failure::Failure;

fn works() -> Probe {
    Probe::ready(Engine::Landlock { abi: 3 })
}

fn cannot() -> Probe {
    Probe::unavailable(Unavailable::KernelTooOld { abi: 2 })
}

fn tmpdir(base: &Path) -> impl Fn(&str) -> Option<OsString> {
    let base = base.as_os_str().to_owned();
    move |name| (name == "TMPDIR").then(|| base.clone())
}

fn flag(word: &str) -> Setting {
    Setting {
        value: word.to_owned(),
        origin: Origin::Flag,
    }
}

fn entries(base: &Path) -> usize {
    std::fs::read_dir(base).map_or(0, Iterator::count)
}

fn resolved(word: Option<&str>) -> Resolved {
    Resolved {
        sandbox: word.map(flag),
        ..Resolved::default()
    }
}

#[test]
fn no_word_is_the_default_and_the_two_words_are_named() {
    assert_eq!(
        resolved(None).sandbox_choice().ok(),
        Some(SandboxChoice::Default)
    );
    assert_eq!(
        resolved(Some("work-folder")).sandbox_choice().ok(),
        Some(SandboxChoice::Named(Sandbox::WorkFolder))
    );
    assert_eq!(
        resolved(Some("off")).sandbox_choice().ok(),
        Some(SandboxChoice::Named(Sandbox::Off))
    );
}

#[test]
fn a_word_that_is_no_level_is_refused_naming_where_it_came_from() {
    let refused = resolved(Some("strict"))
        .sandbox_choice()
        .expect_err("not a level");
    assert!(
        matches!(&refused, Failure::Sandbox { given, origin: Origin::Flag } if given == "strict"),
        "{refused:?}"
    );
    let text = refused.to_string();
    assert!(text.starts_with("bad_sandbox: --sandbox strict "), "{text}");
    assert!(text.contains("work-folder or off"), "{text}");
}

#[test]
fn a_machine_that_enforces_gets_a_private_temp_folder_that_goes_with_the_chat() {
    let base = TempDir::new("sandbox_temp");
    let env = tmpdir(base.path());
    let held = Held::with(SandboxChoice::Default, &works(), &env, &[]).expect("made");
    let SandboxState::Enforced { engine, temp, .. } = held.state() else {
        panic!("a machine that enforces confines: {:?}", held.state());
    };
    assert_eq!(engine, Engine::Landlock { abi: 3 });
    let temp = temp.expect("the session has a temp folder");
    assert!(temp.is_dir(), "{}", temp.display());
    assert_eq!(
        temp,
        std::fs::canonicalize(&temp).expect("resolves"),
        "links resolved"
    );
    assert!(temp.starts_with(std::fs::canonicalize(base.path()).expect("resolves")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&temp)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700, "owner only");
    }
    assert_eq!(
        held.row(),
        None,
        "a sandbox that works says nothing on the start line"
    );
    drop(held);
    assert!(!temp.exists(), "the folder is removed when the chat ends");
    assert_eq!(entries(base.path()), 0);
}

#[test]
fn a_panic_unwinds_and_removes_the_sandbox_temp_folder() {
    let base = TempDir::new("sandbox_temp_panic");
    let base_path = base.path().to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let env = tmpdir(&base_path);
        let held = Held::with(SandboxChoice::Default, &works(), &env, &[]).expect("made");
        let SandboxState::Enforced {
            temp: Some(temp), ..
        } = held.state()
        else {
            panic!(
                "expected enforced sandbox with temp folder: {:?}",
                held.state()
            );
        };
        assert!(temp.is_dir(), "temp folder exists before panic");
        tx.send(temp).expect("send temp path");
        panic!("intentional panic to verify TempFolder drop on unwind");
    });
    assert!(handle.join().is_err(), "thread must panic and unwind");
    let temp = rx.recv().expect("received temp path before panic");
    assert!(
        !temp.exists(),
        "TempFolder::drop must remove {} when a thread panics",
        temp.display()
    );
    assert_eq!(
        entries(base.path()),
        0,
        "base temp directory must be empty after TempFolder drops on panic unwind"
    );
}

#[test]
fn a_machine_that_cannot_enforce_and_nothing_asked_says_so_on_the_start_line_and_makes_no_folder() {
    let base = TempDir::new("sandbox_default_cannot");
    let env = tmpdir(base.path());
    let held = Held::with(SandboxChoice::Default, &cannot(), &env, &[]).expect("opens");
    assert_eq!(
        held.state(),
        SandboxState::NoSandbox(Unavailable::KernelTooOld { abi: 2 })
    );
    let row = held.row().expect("a row");
    assert!(
        row.starts_with("no sandbox: sandbox_kernel_too_old: "),
        "{row}"
    );
    assert_eq!(
        entries(base.path()),
        0,
        "no folder for commands that are not confined"
    );
}

#[test]
fn a_machine_that_cannot_enforce_and_work_folder_asked_by_name_refuses_and_makes_no_folder() {
    let base = TempDir::new("sandbox_named_cannot");
    let env = tmpdir(base.path());
    let held = Held::with(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &cannot(),
        &env,
        &[],
    )
    .expect("the chat still opens");
    assert_eq!(
        held.state(),
        SandboxState::Refused(Unavailable::KernelTooOld { abi: 2 })
    );
    let row = held.row().expect("a row");
    assert!(row.starts_with("sandbox_kernel_too_old: "), "{row}");
    assert!(row.contains("no shell command runs"), "{row}");
    assert_eq!(entries(base.path()), 0);
}

#[test]
fn off_is_silent_on_any_machine() {
    let base = TempDir::new("sandbox_off");
    let env = tmpdir(base.path());
    for probe in [works(), cannot()] {
        let held =
            Held::with(SandboxChoice::Named(Sandbox::Off), &probe, &env, &[]).expect("opens");
        assert_eq!(held.state(), SandboxState::Off);
        assert_eq!(held.row(), None);
    }
    assert_eq!(entries(base.path()), 0);
}

#[test]
fn a_chat_without_tools_asks_nothing_of_the_machine() {
    let base = TempDir::new("sandbox_no_tools");
    let env = tmpdir(base.path());
    let held = Held::open(
        true,
        &resolved(Some("work-folder")),
        &env,
        &Protected::git_only(),
    )
    .expect("opens");
    assert_eq!(held.state(), SandboxState::Off);
    assert_eq!(held.row(), None);
    assert_eq!(entries(base.path()), 0);
}

#[test]
fn a_temp_base_that_cannot_be_written_stops_the_chat_by_name() {
    let base = TempDir::new("sandbox_no_base");
    let missing = base.path().join("not-there");
    let env = tmpdir(&missing);
    let refused = Held::with(SandboxChoice::Default, &works(), &env, &[]).expect_err("no folder");
    assert!(
        matches!(&refused, Failure::SandboxTemp { base, .. } if *base == missing),
        "{refused:?}"
    );
    let text = refused.to_string();
    assert!(text.starts_with("sandbox_temp_failed: "), "{text}");
    assert!(text.contains("--sandbox off"), "{text}");
}

#[test]
fn the_base_is_tmpdir_when_it_is_absolute_and_slash_tmp_otherwise() {
    let absolute = |name: &str| (name == "TMPDIR").then(|| OsString::from("/var/scratch"));
    assert_eq!(base_of(&absolute), Path::new("/var/scratch"));
    let relative = |name: &str| (name == "TMPDIR").then(|| OsString::from("scratch"));
    assert_eq!(base_of(&relative), Path::new("/tmp"));
    let unset = |_: &str| None;
    assert_eq!(base_of(&unset), Path::new("/tmp"));
}

#[test]
fn the_status_rule_says_what_the_start_line_says_by_the_same_name_and_nothing_for_the_rest() {
    let base = TempDir::new("sandbox_shown");
    let env = tmpdir(base.path());
    let unconfined = Held::with(SandboxChoice::Default, &cannot(), &env, &[]).expect("opens");
    assert_eq!(
        unconfined.shown(),
        SandboxShown::Unconfined {
            reason: "sandbox_kernel_too_old".to_owned()
        }
    );
    let refused = Held::with(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &cannot(),
        &env,
        &[],
    )
    .expect("opens");
    assert_eq!(
        refused.shown(),
        SandboxShown::Refused {
            reason: "sandbox_kernel_too_old".to_owned()
        }
    );
    let enforced = Held::with(SandboxChoice::Default, &works(), &env, &[]).expect("made");
    let off = Held::with(SandboxChoice::Named(Sandbox::Off), &works(), &env, &[]).expect("opens");
    for held in [enforced, off] {
        assert_eq!(held.shown(), SandboxShown::Quiet);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_config_file_in_the_work_folder_is_the_named_reason_on_linux_and_makes_no_folder() {
    let base = TempDir::new("sandbox_kept_linux");
    let env = tmpdir(base.path());
    let kept = [Kept::Config(PathBuf::from("/work/tongs.json"))];
    let unset = Held::with(SandboxChoice::Default, &works(), &env, &kept).expect("opens");
    let why = Unavailable::ProtectedInsideWriteRoot {
        place: kept[0].clone(),
    };
    assert_eq!(unset.state(), SandboxState::NoSandbox(why.clone()));
    let row = unset.row().expect("the start line says so");
    assert!(
        row.starts_with("no sandbox: sandbox_protected_inside_write_root: the tongs config file lies inside the work folder (/work/tongs.json)"),
        "{row}"
    );
    assert!(row.contains("commands run unconfined"), "{row}");
    let named = Held::with(
        SandboxChoice::Named(Sandbox::WorkFolder),
        &works(),
        &env,
        &kept,
    )
    .expect("the chat still opens");
    assert_eq!(named.state(), SandboxState::Refused(why));
    let row = named.row().expect("a row");
    assert!(
        row.starts_with("sandbox_protected_inside_write_root: ")
            && row.contains("no shell command runs"),
        "{row}"
    );
    assert_eq!(
        entries(base.path()),
        0,
        "no folder for commands that do not run confined"
    );
    let off = Held::with(SandboxChoice::Named(Sandbox::Off), &works(), &env, &kept).expect("opens");
    assert_eq!(off.state(), SandboxState::Off);
    assert_eq!(off.row(), None);
}

#[test]
fn a_protected_place_inside_the_write_root_reached_by_a_probe_value_runs_unconfined_or_refuses() {
    let base = TempDir::new("sandbox_kept_probe");
    let env = tmpdir(base.path());
    let probe = Probe::unavailable(Unavailable::ProtectedInsideWriteRoot {
        place: Kept::State(PathBuf::from("/work/state")),
    });
    let unset = Held::with(SandboxChoice::Default, &probe, &env, &[]).expect("opens");
    let row = unset.row().expect("a row");
    assert!(
        row.starts_with(
            "no sandbox: sandbox_protected_inside_write_root: the tongs state directory"
        ),
        "{row}"
    );
    let named = Held::with(SandboxChoice::Named(Sandbox::WorkFolder), &probe, &env, &[])
        .expect("the chat still opens");
    assert!(
        named
            .row()
            .unwrap_or_default()
            .starts_with("sandbox_protected_inside_write_root: ")
    );
    assert_eq!(entries(base.path()), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn a_chat_opens_with_the_named_state_when_its_protected_places_hold_its_config_file() {
    let base = TempDir::new("sandbox_kept_open");
    let temp_base = TempDir::new("sandbox_kept_open_tmp");
    let env = tmpdir(temp_base.path());
    let work = base.path().join("work");
    std::fs::create_dir_all(&work).expect("the work folder");
    let config = work.join("tongs.json");
    let folder = WorkFolder::new([&work]).expect("the work folder");
    let protected = Protected::new(&folder, Some(&config), None).expect("placed");
    assert_eq!(
        Kept::of(&protected),
        [Kept::Config(config.clone())],
        "the config file is in the work folder"
    );
    let why = Unavailable::ProtectedInsideWriteRoot {
        place: Kept::Config(config),
    };
    let named = Held::open(false, &resolved(Some("work-folder")), &env, &protected)
        .expect("the chat still opens");
    assert_eq!(named.state(), SandboxState::Refused(why.clone()));
    let unset = Held::open(false, &resolved(None), &env, &protected).expect("opens");
    assert_eq!(unset.state(), SandboxState::NoSandbox(why));
    assert_eq!(
        entries(temp_base.path()),
        0,
        "no temp folder is made for commands that do not run confined"
    );
}

#[test]
fn the_opening_says_where_a_command_may_write_from_the_state_it_runs_in() {
    let base = TempDir::new("sandbox_writes");
    let folder = |name: &str| {
        let path = base.path().join(name);
        std::fs::create_dir(&path).expect("made");
        path
    };
    let (work, both, read) = (folder("work"), folder("both"), folder("read"));
    let alone = WorkFolder::new([&work]).expect("a folder");
    let more = WorkFolder::granting([
        (work, Access::ReadWrite),
        (both, Access::ReadWrite),
        (read, Access::ReadOnly),
    ])
    .expect("folders");
    let env = tmpdir(base.path());
    let with = |choice, probe| Held::with(choice, &probe, &env, &[]).expect("held");
    let confined = with(SandboxChoice::Default, works());
    let off = with(SandboxChoice::Named(Sandbox::Off), works());
    let none = with(SandboxChoice::Default, cannot());
    let refused = with(SandboxChoice::Named(Sandbox::WorkFolder), cannot());
    for (held, no_tools, work, says) in [
        (
            &confined,
            false,
            &alone,
            CommandWrites::Confined { added: 0 },
        ),
        (
            &confined,
            false,
            &more,
            CommandWrites::Confined { added: 1 },
        ),
        (&off, false, &alone, CommandWrites::Anywhere),
        (&none, false, &alone, CommandWrites::Anywhere),
        (&refused, false, &alone, CommandWrites::Refused),
        (&off, true, &alone, CommandWrites::NoTools),
    ] {
        assert_eq!(held.writes(no_tools, work), says);
    }
}
