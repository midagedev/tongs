//! `tongs config`: the exact lines for the example of the design, that nothing secret is printed, and that the table
//! `--help` is written from is the lines the command writes.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use super::{LINES, project_line, report, show};
use crate::app::tests::dir::TempDir;
use crate::args::ConfigArgs;
use crate::config::file::File;
use crate::config::load::Loaded;
use crate::config::path::{Named, Place};
use crate::config::resolve::{Flags, resolve};
use crate::exit::Exit;
use crate::failure::Failure;
use crate::state_dir::Os;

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

/// The report for `text` under `flags` and the variables `vars`.
fn shown(text: &str, flags: &Flags<'_>, vars: &[(&str, &str)]) -> String {
    let file = loaded(text);
    let resolved = resolve(&file, flags, &env(vars)).unwrap_or_else(|error| panic!("{error}"));
    report(&file, &resolved, &env(vars))
}

// 2026-12-11 (tongs130, T7): every report below gains one line, `reasoning`, after `compact_at`: the engine key it shows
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
theme dark
reduced_motion false
reduced_motion_source -
notify bell
history on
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
                "reduced_motion_source -\nnotify {shown_word}\nhistory on\nallow_rules"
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
            out.contains(&format!("notify bell\nhistory {shown_word}\nallow_rules")),
            "{text}: the line follows notify's:\n{out}"
        );
    }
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
theme -
reduced_motion false
reduced_motion_source -
notify bell
history on
allow_rules 0
deny_rules 0
mcp_servers 0
"
    );
    let absent = Loaded::default();
    let resolved = resolve(&absent, &Flags::default(), &env(&[])).unwrap_or_else(|e| panic!("{e}"));
    let text = report(&absent, &resolved, &env(&[]));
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
    let exit = show(args, &env(vars), &here, Os::Unix, &mut out);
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
            init: false,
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
        engine: None,
        init: true,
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
    for (engine, line) in [
        (None, "reasoning send\nvision true\ntheme"),
        (Some("blind"), "reasoning send\nvision false\ntheme"),
        (Some("silent"), "reasoning send\nvision -\ntheme"),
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
            "{engine:?}: the line after reasoning, before theme: {report}"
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
            "key_env_status -\ncontext 131072\ncompact_at 60\nreasoning send\nvision -\ntheme",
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
