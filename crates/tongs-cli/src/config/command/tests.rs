//! `tongs config`: the exact lines for the example of the design, that nothing secret is printed, and that the table
//! `--help` is written from is the lines the command writes.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use tongs_core::tools::{Engine, Kept, Probe, Unavailable};

use super::{KeptHere, LINES, kept_here, project_line, report, show};
use crate::app::tests::dir::TempDir;
use crate::args::ConfigArgs;
use crate::config::file::File;
use crate::config::load::Loaded;
use crate::config::path::{Named, Place};
use crate::config::resolve::{Flags, Resolved, resolve};
use crate::exit::Exit;
use crate::failure::Failure;
use crate::state_dir::Os;
use crate::system;

/// The example of the design.
const EXAMPLE: &str = r#"{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true },
    "zai":   { "endpoint": "https://api.example.com/api/v4", "model": "glm-5.4", "key_env": "ZAI_API_KEY" }
  },
  "mcpServers": {
    "files": { "command": "some-mcp-server", "args": ["--root", "."], "env": { "TOKEN_ENV": "value" } }
  },
  "permissions": { "allow": ["read"], "deny": ["shell(rm *)"] },
  "theme": "dark",
  "reduced_motion": false
}"#;

const PATH: &str = "/home/u/.config/tongs/config.json";

fn loaded(text: &str) -> Loaded {
    let place = Place {
        path: PathBuf::from(PATH),
        named: Named::Platform,
    };
    let file = File::parse(text, &place.path).unwrap_or_else(|error| panic!("{error}"));
    Loaded {
        place: Some(place),
        file: Some(file),
    }
}

fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(*value))
    }
}

/// A machine that enforces the sandbox with Landlock ABI 3: the probe value the reports are made under, so a test's
/// lines do not depend on the machine it runs on.
fn landlock() -> Probe {
    Probe::ready(Engine::Landlock { abi: 3 })
}

/// The report for `text` under `flags` and the variables `vars`, on a machine that answers `probe`.
fn shown_on(probe: &Probe, text: &str, flags: &Flags<'_>, vars: &[(&str, &str)]) -> String {
    shown_kept(probe, text, flags, vars, &KeptHere::Places(Vec::new()))
}

/// [`shown_on`] for a chat whose work folder holds `kept` places of tongs's own, or cannot place them.
fn shown_kept(
    probe: &Probe,
    text: &str,
    flags: &Flags<'_>,
    vars: &[(&str, &str)],
    kept: &KeptHere,
) -> String {
    let file = loaded(text);
    let resolved = resolve(&file, flags, &env(vars)).unwrap_or_else(|error| panic!("{error}"));
    report(&file, &resolved, &env(vars), probe, kept)
}

/// The report for `text` under `flags` and the variables `vars`.
fn shown(text: &str, flags: &Flags<'_>, vars: &[(&str, &str)]) -> String {
    shown_on(&landlock(), text, flags, vars)
}

// 2026-12-11: every report below gains one line, `reasoning`, after `compact_at`: the engine key it shows
// (send where the file says nothing) did not exist before, and no other line moved.
#[test]
fn the_example_of_the_design_is_shown_line_by_line() {
    assert_eq!(
        shown(EXAMPLE, &Flags::default(), &[]),
        "\
config_path /home/u/.config/tongs/config.json
config_file found
engine local
engine_source default
endpoint http://127.0.0.1:8080
endpoint_source engines.local.endpoint
model -
reuse live-append:1
exclusive true
key_env -
key_env_status -
context -
compact_at 75
reasoning send
vision -
system default
system_source -
theme dark
reduced_motion false
reduced_motion_source -
notify bell
history on
memory on
sandbox -
sandbox_source -
sandbox_state work-folder, enforced by landlock ABI 3
sandbox_machine landlock ABI 3
allow_rules 1
allow.0 read
deny_rules 1
deny.0 shell(rm *)
mcp_servers 1
mcp.files.command some-mcp-server
mcp.files.args 2
mcp.files.env TOKEN_ENV
"
    );
}

#[test]
fn reduced_motion_shows_what_set_it_as_the_address_does() {
    let by_variable = shown(EXAMPLE, &Flags::default(), &[("TONGS_REDUCED_MOTION", "1")]);
    assert!(
        by_variable.contains("reduced_motion true\nreduced_motion_source $TONGS_REDUCED_MOTION\n"),
        "the variable is the source:\n{by_variable}"
    );
    let off_by_variable = shown(EXAMPLE, &Flags::default(), &[("TONGS_REDUCED_MOTION", "0")]);
    assert!(
        off_by_variable
            .contains("reduced_motion false\nreduced_motion_source $TONGS_REDUCED_MOTION\n"),
        "a 0 is a setting too, and names itself:\n{off_by_variable}"
    );
}

#[test]
fn notify_is_the_files_word_and_the_bell_when_the_file_says_nothing() {
    for (text, shown_word) in [
        (r#"{"notify": "osc9"}"#, "osc9"),
        (r#"{"notify": "off"}"#, "off"),
        (r#"{"notify": "bell"}"#, "bell"),
        ("{}", "bell"),
    ] {
        let out = shown(text, &Flags::default(), &[]);
        assert!(
            out.contains(&format!(
                "reduced_motion_source -\nnotify {shown_word}\nhistory on\nmemory on\nsandbox -"
            )),
            "{text}: the line follows the motion's:\n{out}"
        );
    }
}

#[test]
fn history_is_the_files_word_and_on_when_the_file_says_nothing() {
    for (text, shown_word) in [
        (r#"{"history": "off"}"#, "off"),
        (r#"{"history": "on"}"#, "on"),
        ("{}", "on"),
    ] {
        let out = shown(text, &Flags::default(), &[]);
        assert!(
            out.contains(&format!(
                "notify bell\nhistory {shown_word}\nmemory on\nsandbox -"
            )),
            "{text}: the line follows notify's:\n{out}"
        );
    }
}

// 2026-12-12: every report gains one line, `memory`, after `history`: the setting did not exist before, and no
// other line moved.
#[test]
fn memory_is_the_files_word_and_on_when_the_file_says_nothing_and_the_flag_turns_it_off() {
    for (text, shown_word) in [
        (r#"{"memory": "off"}"#, "off"),
        (r#"{"memory": "on"}"#, "on"),
        ("{}", "on"),
    ] {
        let out = shown(text, &Flags::default(), &[]);
        assert!(
            out.contains(&format!("history on\nmemory {shown_word}\nsandbox -")),
            "{text}: the line follows history's:\n{out}"
        );
    }
    let flagged = Flags {
        no_memory: true,
        ..Flags::default()
    };
    let out = shown(r#"{"memory": "on"}"#, &flagged, &[]);
    assert!(
        out.contains("history on\nmemory off\nsandbox -"),
        "--no-memory wins over the file:\n{out}"
    );
}

#[test]
fn another_engine_shows_its_key_by_the_name_of_its_variable_and_whether_it_is_set() {
    let flags = Flags {
        engine: Some("zai"),
        ..Flags::default()
    };
    let unset = shown(EXAMPLE, &flags, &[]);
    assert!(
        unset.contains("engine zai\nengine_source flag\nendpoint https://api.example.com/api/v4\n")
            && unset.contains("model glm-5.4\n")
            && unset.contains("key_env ZAI_API_KEY\nkey_env_status unset\n"),
        "{unset}"
    );
    let secret = "sk-0123456789abcdef";
    let set = shown(EXAMPLE, &flags, &[("ZAI_API_KEY", secret)]);
    assert!(set.contains("key_env_status set\n"), "{set}");
    assert!(!set.contains(secret), "the key is never printed: {set}");
    let empty = shown(EXAMPLE, &flags, &[("ZAI_API_KEY", "")]);
    assert!(
        empty.contains("key_env_status unset\n"),
        "an empty variable is unset, as a run reads it: {empty}"
    );
}

#[test]
fn the_variable_that_gave_the_address_is_named_as_its_source() {
    let text = shown(
        EXAMPLE,
        &Flags::default(),
        &[("TONGS_ENDPOINT", "http://env:1")],
    );
    assert!(
        text.contains(
            "engine -\nengine_source -\nendpoint http://env:1\nendpoint_source $TONGS_ENDPOINT\n"
        ),
        "an address by hand chooses no engine: {text}"
    );
}

#[test]
fn a_named_engine_with_the_variable_exported_says_in_one_line_that_the_variable_is_ignored() {
    let named = Flags {
        engine: Some("zai"),
        ..Flags::default()
    };
    let text = shown(EXAMPLE, &named, &[("TONGS_ENDPOINT", "http://env:1")]);
    assert!(
        text.contains(
            "endpoint https://api.example.com/api/v4\nendpoint_source engines.zai.endpoint\ntongs_endpoint ignored (an engine is named)\nmodel glm-5.4\n"
        ),
        "{text}"
    );
    assert!(
        !text.contains("env:1"),
        "the ignored address is not shown: {text}"
    );
    for (flags, vars) in [
        (Flags::default(), vec![("TONGS_ENDPOINT", "http://env:1")]),
        (named, vec![]),
        (named, vec![("TONGS_ENDPOINT", "")]),
    ] {
        let text = shown(EXAMPLE, &flags, &vars);
        assert!(
            !text.contains("tongs_endpoint"),
            "{flags:?} {vars:?}: {text}"
        );
    }
}

#[test]
fn a_servers_arguments_and_variable_values_are_never_printed() {
    let text = shown(
        r#"{"mcpServers": {"f": {"command": "srv", "args": ["--token", "tok-123"], "env": {"A": "val-1", "B": "val-2"}}}}"#,
        &Flags::default(),
        &[],
    );
    assert!(
        text.contains("mcp.f.args 2\n") && text.contains("mcp.f.env A,B\n"),
        "{text}"
    );
    for secret in ["tok-123", "val-1", "val-2", "--token"] {
        assert!(!text.contains(secret), "{secret} is printed: {text}");
    }
}

#[test]
fn a_file_with_nothing_in_it_and_no_file_show_what_is_not_set() {
    let empty = shown("{}", &Flags::default(), &[]);
    assert_eq!(
        empty,
        "\
config_path /home/u/.config/tongs/config.json
config_file found
engine -
engine_source -
endpoint -
endpoint_source -
model -
reuse -
exclusive false
key_env -
key_env_status -
context -
compact_at 75
reasoning send
vision -
system default
system_source -
theme -
reduced_motion false
reduced_motion_source -
notify bell
history on
memory on
sandbox -
sandbox_source -
sandbox_state work-folder, enforced by landlock ABI 3
sandbox_machine landlock ABI 3
allow_rules 0
deny_rules 0
mcp_servers 0
"
    );
    let absent = Loaded::default();
    let resolved = resolve(&absent, &Flags::default(), &env(&[])).unwrap_or_else(|e| panic!("{e}"));
    let text = report(
        &absent,
        &resolved,
        &env(&[]),
        &landlock(),
        &KeptHere::Places(Vec::new()),
    );
    assert!(
        text.starts_with("config_path -\nconfig_file absent\nengine -\n"),
        "{text}"
    );
}

#[test]
fn a_value_with_a_control_character_is_still_one_line() {
    let text = shown(
        EXAMPLE,
        &Flags::default(),
        &[("TONGS_ENDPOINT", "http://a\nfake_key x")],
    );
    assert!(
        text.contains("endpoint http://a\\nfake_key x\n"),
        "the newline is written as an escape: {text}"
    );
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with("fake_key"))
            .count(),
        0,
        "no line was forged: {text}"
    );
}

/// `EXAMPLE` with the file's `sandbox` key set to `word`.
fn example_with_sandbox(word: &str) -> String {
    EXAMPLE.replace(
        "\"reduced_motion\": false",
        &format!("\"reduced_motion\": false, \"sandbox\": \"{word}\""),
    )
}

/// The `sandbox*` lines of `text`.
fn sandbox_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| line.starts_with("sandbox"))
        .collect()
}

fn too_old() -> Probe {
    Probe::unavailable(Unavailable::KernelTooOld { abi: 2 })
}

#[test]
fn the_sandbox_key_shows_its_word_its_source_and_what_a_chat_would_run_under() {
    let text = shown(&example_with_sandbox("off"), &Flags::default(), &[]);
    assert_eq!(
        sandbox_lines(&text),
        [
            "sandbox off",
            "sandbox_source sandbox",
            "sandbox_state off",
            "sandbox_machine landlock ABI 3"
        ]
    );
    let flagged = Flags {
        sandbox: Some("work-folder"),
        ..Flags::default()
    };
    let text = shown(&example_with_sandbox("off"), &flagged, &[]);
    assert_eq!(
        sandbox_lines(&text),
        [
            "sandbox work-folder",
            "sandbox_source flag",
            "sandbox_state work-folder, enforced by landlock ABI 3",
            "sandbox_machine landlock ABI 3"
        ],
        "the flag wins over the file"
    );
}

#[test]
fn a_machine_that_cannot_enforce_shows_both_cases_by_name() {
    let unset = shown_on(&too_old(), EXAMPLE, &Flags::default(), &[]);
    let lines = sandbox_lines(&unset);
    assert_eq!(lines[0], "sandbox -");
    assert_eq!(
        lines[2],
        "sandbox_state no sandbox (sandbox_kernel_too_old)"
    );
    assert!(
        lines[3].starts_with(
            "sandbox_machine unavailable, sandbox_kernel_too_old: Landlock ABI 2 cannot confine truncate; Linux 6.2 or later"
        ),
        "{}",
        lines[3]
    );
    let named = shown_on(
        &too_old(),
        &example_with_sandbox("work-folder"),
        &Flags::default(),
        &[],
    );
    assert_eq!(
        sandbox_lines(&named)[2],
        "sandbox_state refused (sandbox_kernel_too_old)"
    );
}

#[test]
fn a_flag_word_that_is_no_level_is_shown_as_invalid() {
    let flagged = Flags {
        sandbox: Some("strict"),
        ..Flags::default()
    };
    let text = shown(EXAMPLE, &flagged, &[]);
    assert_eq!(sandbox_lines(&text)[2], "sandbox_state invalid (strict)");
}

#[test]
fn a_file_word_that_is_no_level_is_refused_when_the_file_is_read() {
    let error = File::parse(&example_with_sandbox("strict"), Path::new(PATH))
        .expect_err("not a level")
        .to_string();
    assert!(error.contains("sandbox"), "{error}");
    assert!(error.contains("is not work-folder or off"), "{error}");
    assert!(
        !error.contains("strict"),
        "a value is never quoted back: {error}"
    );
}

/// `EXAMPLE` with the file's `sandbox` key set to `word`, loaded from the config file `at`.
fn resolved_from(at: &Path, word: &str, vars: &[(&str, &str)]) -> Resolved {
    let file =
        File::parse(&example_with_sandbox(word), at).unwrap_or_else(|error| panic!("{error}"));
    let loaded = Loaded {
        place: Some(Place {
            path: at.to_path_buf(),
            named: Named::Platform,
        }),
        file: Some(file),
    };
    resolve(&loaded, &Flags::default(), &env(vars)).unwrap_or_else(|error| panic!("{error}"))
}

/// The variables of a chat whose `$HOME` is `folder`.
fn home(folder: &TempDir) -> [(&'static str, &str); 1] {
    [("HOME", folder.path().to_str().expect("utf-8"))]
}

#[cfg(unix)]
#[test]
fn the_kept_places_of_a_chat_here_are_its_config_file_and_state_directory_in_the_current_folder() {
    let here = TempDir::new("config_kept");
    let outside = TempDir::new("config_kept_outside");
    let inside_config = here.path().join("tongs.json");
    let resolved = resolved_from(&inside_config, "work-folder", &home(&outside));
    assert_eq!(
        kept_here(here.path(), &resolved, &env(&home(&outside)), Os::Unix),
        KeptHere::Places(vec![Kept::Config(inside_config.clone())]),
        "the config file in the folder is kept; the state directory, under a HOME outside it, is not"
    );
    // a state directory in the folder is kept too, the config file first
    assert_eq!(
        kept_here(here.path(), &resolved, &env(&home(&here)), Os::Unix),
        KeptHere::Places(vec![
            Kept::Config(inside_config),
            Kept::State(here.path().join(".local/share/tongs")),
        ])
    );
    // a config file outside the folder and a state directory outside it: nothing
    let away = TempDir::new("config_kept_away");
    let outside_config = outside.path().join("config.json");
    let resolved = resolved_from(&outside_config, "work-folder", &home(&outside));
    assert_eq!(
        kept_here(away.path(), &resolved, &env(&home(&outside)), Os::Unix),
        KeptHere::Places(Vec::new())
    );
    // a config file whose path cannot be placed: a chat here would stop, and the line says so by name
    let looped = TempDir::new("config_kept_loop");
    std::os::unix::fs::symlink(looped.path().join("loop"), looped.path().join("loop"))
        .expect("a link to itself");
    let resolved = resolved_from(
        &looped.path().join("loop/tongs.json"),
        "off",
        &home(&outside),
    );
    assert_eq!(
        kept_here(looped.path(), &resolved, &env(&home(&outside)), Os::Unix),
        KeptHere::Unsettled("symlink_loop"),
        "a chat here would stop on this error before its first prompt"
    );
}

/// Linux: Landlock cannot keep a place of tongs's own read-only inside the work folder, so `tongs config` says the
/// chat would run with no sandbox, by that name.
#[cfg(target_os = "linux")]
#[test]
fn a_place_of_tongs_own_in_the_current_folder_shows_the_linux_state_by_name() {
    let kept = KeptHere::Places(vec![Kept::Config(PathBuf::from("/w/tongs.json"))]);
    let unset = shown_kept(&landlock(), EXAMPLE, &Flags::default(), &[], &kept);
    assert_eq!(
        sandbox_lines(&unset)[2],
        "sandbox_state no sandbox (sandbox_protected_inside_write_root)"
    );
    assert_eq!(
        sandbox_lines(&unset)[3],
        "sandbox_machine landlock ABI 3",
        "the machine itself can enforce; the place is what cannot be"
    );
    let named = shown_kept(
        &landlock(),
        &example_with_sandbox("work-folder"),
        &Flags::default(),
        &[],
        &kept,
    );
    assert_eq!(
        sandbox_lines(&named)[2],
        "sandbox_state refused (sandbox_protected_inside_write_root)"
    );
    let off = shown_kept(
        &landlock(),
        &example_with_sandbox("off"),
        &Flags::default(),
        &[],
        &kept,
    );
    assert_eq!(sandbox_lines(&off)[2], "sandbox_state off");
}

/// macOS: the profile keeps the place, so the state stays enforced and says so.
#[cfg(target_os = "macos")]
#[test]
fn a_place_of_tongs_own_in_the_current_folder_stays_enforced_on_macos_and_the_state_says_it() {
    let kept = KeptHere::Places(vec![Kept::Config(PathBuf::from("/w/tongs.json"))]);
    let named = shown_kept(
        &Probe::ready(Engine::Seatbelt),
        &example_with_sandbox("work-folder"),
        &Flags::default(),
        &[],
        &kept,
    );
    assert_eq!(
        sandbox_lines(&named)[2],
        "sandbox_state work-folder, enforced by seatbelt (the tongs config file in the work folder is read-only to commands)"
    );
}

#[test]
fn a_place_that_cannot_be_placed_shows_the_state_as_unsettled_by_name() {
    let text = shown_kept(
        &landlock(),
        EXAMPLE,
        &Flags::default(),
        &[],
        &KeptHere::Unsettled("symlink_loop"),
    );
    assert_eq!(
        sandbox_lines(&text)[2],
        "sandbox_state unsettled (symlink_loop)"
    );
}

#[test]
fn the_table_the_help_is_written_from_is_the_lines_the_command_writes() {
    let table: BTreeSet<&str> = LINES.iter().map(|(key, _)| *key).collect();
    assert_eq!(table.len(), LINES.len(), "no key twice");
    // The default engine's lines, and the engine named with the variable exported (which adds `tongs_endpoint`).
    let ignored = Flags {
        engine: Some("zai"),
        ..Flags::default()
    };
    let mut text = shown(EXAMPLE, &Flags::default(), &[]);
    text.push_str(&shown(
        EXAMPLE,
        &ignored,
        &[("TONGS_ENDPOINT", "http://env:1")],
    ));
    // The last line of `tongs config` is not the report's: the work folder's.
    project_line(&mut text, &PathBuf::from("w"));
    let written: BTreeSet<String> = text
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(key, _)| {
            // `allow.0` and `deny.0` stand for the Nth rule of their list, as `mcp.files.…` for a server.
            let key = key.replace("files", "NAME");
            match key.split_once('.') {
                Some((list @ ("allow" | "deny"), index))
                    if index.chars().all(|c| c.is_ascii_digit()) =>
                {
                    format!("{list}.N")
                }
                Some(_) | None => key,
            }
        })
        .collect();
    let wanted: BTreeSet<String> = table.iter().map(|key| (*key).to_owned()).collect();
    // `config_file`'s other value, `created`, is `--init`'s; every other key is written by one of the two.
    assert_eq!(
        written, wanted,
        "the help lists what is written and nothing else"
    );
}

/// A temporary folder of the test's own.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("tongs-cli-show-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap_or_else(|error| panic!("{error}"));
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // A leftover folder in the temp directory is harmless.
        fs::remove_dir_all(&self.0).ok();
    }
}

/// `tongs config` run with `args` and `vars` in the current directory `folder`.
fn run_in(
    args: &ConfigArgs,
    vars: &[(&str, &str)],
    folder: &Path,
) -> (Result<Exit, Failure>, String) {
    let mut out = Vec::new();
    let here = || Ok(folder.to_path_buf());
    let exit = show(args, &env(vars), &here, Os::Unix, &mut out, &mut Vec::new());
    (exit, String::from_utf8_lossy(&out).into_owned())
}

/// `tongs config` run in a new empty folder: never the folder the test binary was started in.
fn run(args: &ConfigArgs, vars: &[(&str, &str)]) -> (Result<Exit, Failure>, String) {
    let folder = TempDir::new("config-here");
    run_in(args, vars, folder.path())
}

#[test]
fn show_reads_the_file_the_flag_names_and_prints_its_path_first() {
    let dir = Dir::new("read");
    let path = dir.0.join("c.json");
    fs::write(&path, EXAMPLE).unwrap_or_else(|error| panic!("{error}"));
    let (exit, out) = run(
        &ConfigArgs {
            config: Some(path.clone()),
            ..ConfigArgs::default()
        },
        &[],
    );
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert!(
        out.starts_with(&format!(
            "config_path {}\nconfig_file found\nengine local\n",
            path.display()
        )),
        "{out}"
    );
}

#[test]
fn show_with_an_engine_the_file_lacks_is_the_refusal_that_lists_the_engines() {
    let dir = Dir::new("engine");
    let path = dir.0.join("c.json");
    fs::write(&path, EXAMPLE).unwrap_or_else(|error| panic!("{error}"));
    let (exit, out) = run(
        &ConfigArgs {
            config: Some(path),
            engine: Some("nope".to_owned()),
            ..ConfigArgs::default()
        },
        &[],
    );
    let Err(failure) = exit else {
        panic!("an engine the file lacks");
    };
    assert!(
        failure.to_string().ends_with("the engines are local, zai"),
        "{failure}"
    );
    assert_eq!(out, "", "nothing is printed before a refusal");
}

#[test]
fn init_writes_the_starter_and_says_where_and_a_second_init_refuses() {
    let dir = Dir::new("init");
    let path = dir.0.join("sub").join("c.json");
    let args = ConfigArgs {
        config: Some(path.clone()),
        init: true,
        ..ConfigArgs::default()
    };
    let (exit, out) = run(&args, &[]);
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert_eq!(
        out,
        format!("config_path {}\nconfig_file created\n", path.display())
    );
    let written = fs::read_to_string(&path).unwrap_or_else(|error| panic!("{error}"));
    assert!(written.contains("\"default\": \"local\""), "{written}");
    let (second, out) = run(&args, &[]);
    let Err(failure) = second else {
        panic!("a second init");
    };
    assert!(
        failure.to_string().starts_with("config_exists: "),
        "{failure}"
    );
    assert_eq!(failure.exit(), Exit::Config);
    assert_eq!(out, "");
    assert_eq!(
        fs::read_to_string(&path).unwrap_or_default(),
        written,
        "the file is as it was"
    );
}

#[test]
fn show_with_no_file_and_no_place_prints_the_absent_lines_and_exits_zero() {
    let (exit, out) = run(&ConfigArgs::default(), &[]);
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert!(
        out.starts_with("config_path -\nconfig_file absent\n"),
        "{out}"
    );
}

/// What `project_line` writes for `folder`.
fn project_line_of(folder: &std::path::Path) -> String {
    let mut out = String::new();
    project_line(&mut out, folder);
    out
}

#[test]
fn the_project_file_line_names_the_path_and_whether_the_file_is_there() {
    let dir = TempDir::new("config-project-line");
    let path = dir.path().join("AGENTS.md");
    assert_eq!(
        project_line_of(dir.path()),
        format!("project_file {} absent\n", path.display())
    );
    dir.write("AGENTS.md", "rules");
    assert_eq!(
        project_line_of(dir.path()),
        format!("project_file {} found\n", path.display())
    );
}

#[test]
fn a_project_file_a_session_would_refuse_is_shown_refused_with_the_refusals_name() {
    let dir = TempDir::new("config-project-refused");
    let path = dir.path().join("AGENTS.md");
    dir.write("AGENTS.md", vec![b'a'; 40_000]);
    assert_eq!(
        project_line_of(dir.path()),
        format!(
            "project_file {} refused (project_file_too_large)\n",
            path.display()
        )
    );
    dir.write("AGENTS.md", [0xff, 0xfe]);
    assert_eq!(
        project_line_of(dir.path()),
        format!(
            "project_file {} refused (project_file_not_utf8)\n",
            path.display()
        )
    );
}

#[cfg(unix)]
#[test]
fn a_link_to_nothing_is_shown_refused_not_absent() {
    let dir = TempDir::new("config-project-dangling");
    let path = dir.path().join("AGENTS.md");
    std::os::unix::fs::symlink("CLAUDE.md", &path)
        .unwrap_or_else(|error| panic!("symlink: {error}"));
    assert_eq!(
        project_line_of(dir.path()),
        format!(
            "project_file {} refused (project_file_dangling_link)\n",
            path.display()
        ),
        "the name is there in `ls`, so the line must not say absent"
    );
}

#[test]
fn show_ends_with_the_project_file_line_of_the_current_directory_the_command_was_given() {
    let folder = TempDir::new("config-last-line");
    let last = |folder: &TempDir| {
        let (exit, out) = run_in(&ConfigArgs::default(), &[], folder.path());
        assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
        out.lines().last().unwrap_or_default().to_owned()
    };
    let path = folder.path().join("AGENTS.md");
    assert_eq!(
        last(&folder),
        format!("project_file {} absent", path.display()),
        "the folder the command was given holds none"
    );
    folder.write("AGENTS.md", "rules");
    assert_eq!(
        last(&folder),
        format!("project_file {} found", path.display())
    );
}

#[test]
fn the_vision_of_the_chosen_engine_is_shown_as_true_false_or_the_dash() {
    let text = r#"{
  "default": "sees",
  "engines": {
    "sees": { "endpoint": "http://127.0.0.1:8080", "vision": true },
    "blind": { "endpoint": "http://127.0.0.1:8081", "vision": false },
    "silent": { "endpoint": "http://127.0.0.1:8082" }
  }
}"#;
    // 2026-12-11 (vision port): the `reasoning` line, which the engine's entry gained first, sits between `compact_at`
    // and `vision`; the assertion is the same, from the line that now precedes `vision`.
    // 2026-12-12 (rebase of the system text): the `system` and `system_source` lines follow `vision` and
    // precede `theme` (`report` writes the window lines, then the system lines, then the theme), so each expected line
    // gains those two, same values; red first: the merged tree failed this test on `vision true\ntheme` alone.
    for (engine, line) in [
        (
            None,
            "reasoning send\nvision true\nsystem default\nsystem_source -\ntheme",
        ),
        (
            Some("blind"),
            "reasoning send\nvision false\nsystem default\nsystem_source -\ntheme",
        ),
        (
            Some("silent"),
            "reasoning send\nvision -\nsystem default\nsystem_source -\ntheme",
        ),
    ] {
        let report = shown(
            text,
            &Flags {
                engine,
                ..Flags::default()
            },
            &[],
        );
        assert!(
            report.contains(line),
            "{engine:?}: the lines after reasoning, before theme: {report}"
        );
    }
}

#[test]
fn the_window_and_the_share_are_shown_as_the_chosen_engine_gives_them() {
    let text = r#"{
  "default": "big",
  "engines": {
    "big": { "endpoint": "http://127.0.0.1:8080", "context": 131072, "compact_at": 60 },
    "manual": { "endpoint": "http://127.0.0.1:8081", "compact_at": "off" }
  }
}"#;
    let big = shown(text, &Flags::default(), &[]);
    assert!(
        big.contains(
            "key_env_status -\ncontext 131072\ncompact_at 60\nreasoning send\nvision -\nsystem default\nsystem_source -\ntheme",
        ),
        "the window in tokens and the share in percent, after the key: {big}"
    );
    let manual = shown(
        text,
        &Flags {
            engine: Some("manual"),
            ..Flags::default()
        },
        &[],
    );
    assert!(
        manual.contains("context -\ncompact_at off\n"),
        "no window shown as the dash every unset setting has, and off as the word: {manual}"
    );
}

#[test]
fn the_system_setting_is_shown_with_where_it_came_from_and_the_flag_wins_over_the_file() {
    let word = shown(r#"{"system": "default"}"#, &Flags::default(), &[]);
    assert!(
        word.contains("system default\nsystem_source system\n"),
        "the file's word, and the key as its source: {word}"
    );
    let path = shown(r#"{"system": "notes/mine.md"}"#, &Flags::default(), &[]);
    assert!(
        path.contains("system notes/mine.md\nsystem_source system\n"),
        "a path as written: {path}"
    );
    let given = system::Source::None;
    let flag = shown(
        r#"{"system": "notes/mine.md"}"#,
        &Flags {
            system: Some(&given),
            ..Flags::default()
        },
        &[],
    );
    assert!(
        flag.contains("system none\nsystem_source flag\n"),
        "the flag, and what it chose: {flag}"
    );
}

#[test]
fn the_sandbox_line_says_it_holds_a_prompt_run_s_commands_as_well_as_the_chat_s() {
    let (_, what) = LINES
        .iter()
        .find(|(key, _)| *key == "sandbox")
        .copied()
        .unwrap_or_else(|| panic!("`tongs config` has no sandbox line"));
    assert!(
        what.contains("tongs run PROMPT"),
        "a prompt run's commands are held by it too: {what}"
    );
    for (key, what) in LINES {
        assert!(
            !what.contains("no tools yet"),
            "`{key}`: a run of a prompt has tools: {what}"
        );
    }
}
