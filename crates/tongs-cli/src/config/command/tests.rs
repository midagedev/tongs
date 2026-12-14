//! `tongs config`: the exact lines for the example of the design, that nothing secret is printed, and that the table
//! `--help` is written from is the lines the command writes.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use tongs_core::tools::{Engine, Kept, Located, Probe, Search, Unavailable};

use super::{KeptHere, kept_here, lines, project_line, report, show};
use crate::app::tests::dir::TempDir;
use crate::args::ConfigArgs;
use crate::config::file::File;
use crate::config::load::Loaded;
use crate::config::path::{Named, Place};
use crate::config::resolve::{Flags, Resolved, resolve};
use crate::exit::Exit;
use crate::failure::Failure;
use crate::language::Language;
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

/// A machine with no browser and no `PATH` to look in: the answer the reports are made under, so a test's lines do not
/// depend on the browsers of the machine it runs on.
// RE-PIN(2026-12-13): every golden of this file that held `browser -` and `browser_source -` now holds the two lines
// `browser_found -` and `browser_found_source not found: looked for ...` after them: `tongs config` says which program pages
// open in, as the search finds it, and a search with no `PATH` finds none. Derivation: the lines are new keys, nothing else
// moved. FAIL-first, observed: with the two lines not written, eight tests of this module were red (the example of the
// design, the file with nothing in it, history, memory, notify, the table against the help, and the two new ones).
fn no_browser() -> Located {
    Search::default().locate()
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
    report(&file, &resolved, &env(vars), probe, kept, &no_browser())
}

/// The report for `text` under `flags` and the variables `vars`.
fn shown(text: &str, flags: &Flags<'_>, vars: &[(&str, &str)]) -> String {
    shown_on(&landlock(), text, flags, vars)
}

// 2026-12-11: every report below gains one line, `reasoning`, after `compact_at`: the engine key it shows
// (send where the file says nothing) did not exist before, and no other line moved.
// RE-PIN(2026-12-12): every report below gains the `KEY_source` line of each setting that had none (model, context,
// compact_at, reasoning, vision, theme, notify, history, memory), and the lines of the keys `max_turns`, `timeout` and
// `show.*`, each with its source, after `sandbox_machine`: a setting's value and where it came from are now both on
// every key. No line that was there changed or moved. FAIL-first: this test against the tree before the lines.
// RE-PIN(2026-12-12): and one line, `effort_field`, after `effort_source`, beside `effort`, `effort_levels` and `add_dirs`: the
// keys they show are new, none moved. Pre-edited with the keys, no red run of the old goldens.
// RE-PIN(2026-12-12): and one line, `effort_budgets`, after `effort_levels`: `-` where the engine takes no budget. No line moved.
// FAIL-first: `every_key_of_the_file_has_its_line_in_the_report_and_its_row_in_the_help` read `the engine key
// `effort_budgets` has no line in `tongs config`` before the line was written.
// RE-PIN(2026-12-13): and two lines, `stop_checks` and `stop_checks_source`, after `checks`: the checks the file's `stop_checks`
// names and where they came from, `-` when it names none (the key is new, no line moved). Pre-edited with the lines, no red
// run of the old goldens.
// RE-PIN(2026-12-12): and one line, `checks`, after `shell_env`: the rows the file adds to the parsers run after a write, `-` when it
// adds none (the key is new, no line moved). FAIL-first, observed: with the line written and these goldens not yet edited,
// `the_example_of_the_design_is_shown_line_by_line` and `a_file_with_nothing_in_it_and_no_file_show_what_is_not_set` were red
// (and `tongs_config_prints_the_resolved_settings_as_key_value_lines` in tests/cli.rs).
// RE-PIN(2026-12-13): and two lines, `idle_timeout` and `idle_timeout_source`, after `timeout_source`: the key is new (300 s
// until the flag or the file says otherwise), no line moved. FAIL-first, observed: with the lines written and the goldens not
// yet edited, `a_file_with_nothing_in_it_and_no_file_show_what_is_not_set`, `the_example_of_the_design_is_shown_line_by_line`
// and tests/cli.rs `tongs_config_prints_the_resolved_settings_as_key_value_lines` were red.
// RE-PIN(2026-12-13): and two lines, `browser_gpu` and `browser_gpu_source`, after `browser_found_source`: the key is new
// (off until `$TONGS_BROWSER_GPU` or the file says otherwise), no line moved. FAIL-first, observed: with the lines written and
// the goldens not yet edited, `a_file_with_nothing_in_it_and_no_file_show_what_is_not_set` and
// `the_example_of_the_design_is_shown_line_by_line` were red.
// RE-PIN(2026-12-13): and two lines, `ask_budget` and `ask_budget_source`, after `effort_budgets`: the key is new (on until
// `$TONGS_ASK_BUDGET` or the file says otherwise), no line moved. FAIL-first, observed: with the lines written and the goldens
// not yet edited, `a_file_with_nothing_in_it_and_no_file_show_what_is_not_set` and `the_example_of_the_design_is_shown_line_by_line`
// were red.
// RE-PIN(2026-12-13): and two lines, `keyboard_probe` and `keyboard_probe_source`, after `notify_source`: the key is new (1000
// ms until `$TONGS_KEYBOARD_PROBE` or the file says otherwise), no line moved. FAIL-first, observed: with the lines written and
// the goldens not yet edited, `a_file_with_nothing_in_it_and_no_file_show_what_is_not_set`,
// `the_example_of_the_design_is_shown_line_by_line`, `notify_is_the_files_word_and_the_bell_when_the_file_says_nothing` and
// `history_is_the_files_word_and_on_when_the_file_says_nothing` were red (and tests/cli.rs
// `tongs_config_prints_the_resolved_settings_as_key_value_lines`).
// RE-PIN(2026-12-13): and six lines: after `overview_source`, `todo` with `todo_source` and `todo_nudge` with
// `todo_nudge_source` (whether a new session with tools lists the todo tool, on until the file says off, and whether a run
// the model ends with todo items left asks it once more, off until the file says once), and after `show.endpoint_source`,
// `show.todo` with `show.todo_source` (whether the chat draws the todo checklist). The keys are new, no line moved.
// FAIL-first, observed: with the lines written and the goldens not yet edited, `a_file_with_nothing_in_it_and_no_file_show_what_is_not_set`,
// `the_example_of_the_design_is_shown_line_by_line`, `history_is_the_files_word_and_on_when_the_file_says_nothing`,
// `notify_is_the_files_word_and_the_bell_when_the_file_says_nothing` and
// `memory_is_the_files_word_and_on_when_the_file_says_nothing_and_the_flag_turns_it_off` were red (and tests/cli.rs
// `tongs_config_prints_the_resolved_settings_as_key_value_lines`).
#[test]
fn the_example_of_the_design_is_shown_line_by_line() {
    let turns = tongs_core::run::Limits::default().turns;
    assert_eq!(
        shown(EXAMPLE, &Flags::default(), &[]),
        format!(
            "\
config_path /home/u/.config/tongs/config.json
config_file found
engine local
engine_source default
endpoint http://127.0.0.1:8080
endpoint_source engines.local.endpoint
model -
model_source -
reuse live-append:1
exclusive true
key_env -
key_env_status -
context -
context_source -
compact_at 75
compact_at_source -
reasoning send
reasoning_source -
vision -
vision_source -
system default
system_source -
language -
language_source -
theme dark
theme_source theme
reduced_motion false
reduced_motion_source -
notify bell
notify_source -
keyboard_probe 1000
keyboard_probe_source -
history on
history_source -
memory on
memory_source -
skills on
skills_source -
overview on
overview_source -
todo on
todo_source -
todo_nudge off
todo_nudge_source -
page_check on
page_check_source -
browser -
browser_source -
browser_found -
browser_found_source not found: looked for chromium, chromium-browser, google-chrome, google-chrome-stable, chrome, microsoft-edge, microsoft-edge-stable, brave-browser, chrome-headless-shell on PATH
browser_gpu off
browser_gpu_source -
sandbox -
sandbox_source -
sandbox_state work-folder, enforced by landlock ABI 3
sandbox_machine landlock ABI 3
max_turns {turns}
max_turns_source -
timeout -
timeout_source -
idle_timeout 300
idle_timeout_source -
show.speed all
show.speed_source -
show.meter true
show.meter_source -
show.thinking full
show.thinking_source -
show.notes true
show.notes_source -
show.splash true
show.splash_source -
show.eyes true
show.eyes_source -
show.endpoint true
show.endpoint_source -
show.todo true
show.todo_source -
show.surfaces true
show.surfaces_source -
show.title true
show.title_source -
shell_env -
checks -
stop_checks -
stop_checks_source -
hooks -
hooks_source -
trusted_project_hooks -
effort -
effort_source -
effort_field -
effort_levels -
effort_budgets -
budget_field -
ask_budget on
ask_budget_source -
add_dirs -
allow_rules 1
allow.0 read
deny_rules 1
deny.0 shell(rm *)
frozen_globs 0
mcp_servers 1
mcp.files.command some-mcp-server
mcp.files.args 2
mcp.files.env TOKEN_ENV
"
        )
    );
}

#[test]
fn browser_gpu_shows_what_set_it_as_the_address_does() {
    let by_variable = shown("{}", &Flags::default(), &[("TONGS_BROWSER_GPU", "on")]);
    assert!(
        by_variable.contains("browser_gpu on\nbrowser_gpu_source $TONGS_BROWSER_GPU\n"),
        "{by_variable}"
    );
    let by_file = shown(r#"{"browser_gpu": "on"}"#, &Flags::default(), &[]);
    assert!(
        by_file.contains("browser_gpu on\nbrowser_gpu_source browser_gpu\n"),
        "{by_file}"
    );
    let over_file = shown(
        r#"{"browser_gpu": "on"}"#,
        &Flags::default(),
        &[("TONGS_BROWSER_GPU", "0")],
    );
    assert!(
        over_file.contains("browser_gpu off\nbrowser_gpu_source $TONGS_BROWSER_GPU\n"),
        "{over_file}"
    );
}

#[test]
fn ask_budget_shows_what_set_it_as_the_address_does() {
    let by_variable = shown("{}", &Flags::default(), &[("TONGS_ASK_BUDGET", "0")]);
    assert!(
        by_variable.contains("ask_budget off\nask_budget_source $TONGS_ASK_BUDGET\n"),
        "{by_variable}"
    );
    let by_file = shown(r#"{"ask_budget": "off"}"#, &Flags::default(), &[]);
    assert!(
        by_file.contains("ask_budget off\nask_budget_source ask_budget\n"),
        "{by_file}"
    );
    let over_file = shown(
        r#"{"ask_budget": "off"}"#,
        &Flags::default(),
        &[("TONGS_ASK_BUDGET", "on")],
    );
    assert!(
        over_file.contains("ask_budget on\nask_budget_source $TONGS_ASK_BUDGET\n"),
        "{over_file}"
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
    for (text, shown_word, source) in [
        (r#"{"notify": "osc9"}"#, "osc9", "notify"),
        (r#"{"notify": "off"}"#, "off", "notify"),
        (r#"{"notify": "bell"}"#, "bell", "notify"),
        ("{}", "bell", "-"),
    ] {
        let out = shown(text, &Flags::default(), &[]);
        assert!(
            out.contains(&format!(
                "reduced_motion_source -\nnotify {shown_word}\nnotify_source {source}\nkeyboard_probe 1000\nkeyboard_probe_source -\nhistory on\nhistory_source -\nmemory on\nmemory_source -\nskills on\nskills_source -\noverview on\noverview_source -\ntodo on\ntodo_source -\ntodo_nudge off\ntodo_nudge_source -\npage_check on\npage_check_source -\nbrowser -\nbrowser_source -\nbrowser_found -\nbrowser_found_source not found: looked for chromium, chromium-browser, google-chrome, google-chrome-stable, chrome, microsoft-edge, microsoft-edge-stable, brave-browser, chrome-headless-shell on PATH\nbrowser_gpu off\nbrowser_gpu_source -\nsandbox -"
            )),
            "{text}: the line follows the motion's:\n{out}"
        );
    }
}

#[test]
fn history_is_the_files_word_and_on_when_the_file_says_nothing() {
    for (text, shown_word, source) in [
        (r#"{"history": "off"}"#, "off", "history"),
        (r#"{"history": "on"}"#, "on", "history"),
        ("{}", "on", "-"),
    ] {
        let out = shown(text, &Flags::default(), &[]);
        assert!(
            out.contains(&format!(
                "notify bell\nnotify_source -\nkeyboard_probe 1000\nkeyboard_probe_source -\nhistory {shown_word}\nhistory_source {source}\nmemory on\nmemory_source -\nskills on\nskills_source -\noverview on\noverview_source -\ntodo on\ntodo_source -\ntodo_nudge off\ntodo_nudge_source -\npage_check on\npage_check_source -\nbrowser -\nbrowser_source -\nbrowser_found -\nbrowser_found_source not found: looked for chromium, chromium-browser, google-chrome, google-chrome-stable, chrome, microsoft-edge, microsoft-edge-stable, brave-browser, chrome-headless-shell on PATH\nbrowser_gpu off\nbrowser_gpu_source -\nsandbox -"
            )),
            "{text}: the line follows keyboard_probe's:\n{out}"
        );
    }
}

// 2026-12-12: every report gains one line, `memory`, after `history`: the setting did not exist before, and no
// other line moved.
#[test]
fn memory_is_the_files_word_and_on_when_the_file_says_nothing_and_the_flag_turns_it_off() {
    for (text, shown_word, source) in [
        (r#"{"memory": "off"}"#, "off", "memory"),
        (r#"{"memory": "on"}"#, "on", "memory"),
        ("{}", "on", "-"),
    ] {
        let out = shown(text, &Flags::default(), &[]);
        assert!(
            out.contains(&format!(
                "history_source -\nmemory {shown_word}\nmemory_source {source}\nskills on\nskills_source -\noverview on\noverview_source -\ntodo on\ntodo_source -\ntodo_nudge off\ntodo_nudge_source -\npage_check on\npage_check_source -\nbrowser -\nbrowser_source -\nbrowser_found -\nbrowser_found_source not found: looked for chromium, chromium-browser, google-chrome, google-chrome-stable, chrome, microsoft-edge, microsoft-edge-stable, brave-browser, chrome-headless-shell on PATH\nbrowser_gpu off\nbrowser_gpu_source -\nsandbox -"
            )),
            "{text}: the line follows history's:\n{out}"
        );
    }
    let flagged = Flags {
        no_memory: true,
        ..Flags::default()
    };
    let out = shown(r#"{"memory": "on"}"#, &flagged, &[]);
    assert!(
        out.contains("history_source -\nmemory off\nmemory_source flag\nskills on\nskills_source -\noverview on\noverview_source -\ntodo on\ntodo_source -\ntodo_nudge off\ntodo_nudge_source -\npage_check on\npage_check_source -\nbrowser -\nbrowser_source -\nbrowser_found -\nbrowser_found_source not found: looked for chromium, chromium-browser, google-chrome, google-chrome-stable, chrome, microsoft-edge, microsoft-edge-stable, brave-browser, chrome-headless-shell on PATH\nbrowser_gpu off\nbrowser_gpu_source -\nsandbox -"),
        "--no-memory wins over the file, and the source says so:\n{out}"
    );
}

// 2026-12-13: every report gains `skills` and `skills_source` after `memory`: the setting did not exist before.
#[test]
fn skills_is_the_files_word_and_on_when_the_file_says_nothing_and_the_flag_turns_it_off() {
    for (text, shown_word, source) in [
        (r#"{"skills": "off"}"#, "off", "skills"),
        (r#"{"skills": "on"}"#, "on", "skills"),
        ("{}", "on", "-"),
    ] {
        let out = shown(text, &Flags::default(), &[]);
        assert!(
            out.contains(&format!(
                "memory_source -\nskills {shown_word}\nskills_source {source}\noverview on\n"
            )),
            "{text}: the line follows memory's:\n{out}"
        );
    }
    let flagged = Flags {
        skills: Some(crate::config::Skills::Off),
        ..Flags::default()
    };
    let out = shown(r#"{"skills": "on"}"#, &flagged, &[]);
    assert!(
        out.contains("memory_source -\nskills off\nskills_source flag\noverview on\n"),
        "--no-skills wins over the file, and the source says so:\n{out}"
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
fn a_hooks_env_variable_values_are_never_printed() {
    let text = shown(
        r#"{"hooks": {"pre_tool": [{"name": "guard", "matcher": "shell(git *)", "command": ["/bin/true"], "timeout": 15, "env": {"API_SECRET": "super-secret-value", "TOKEN": "tok-999"}}]}}"#,
        &Flags::default(),
        &[],
    );
    assert!(
        text.contains(
            "hooks pre_tool:guard[shell(git *)]=/bin/true (15 s; env API_SECRET+TOKEN)\n"
        ) && text.contains("hooks_source hooks\n"),
        "{text}"
    );
    for secret in ["super-secret-value", "tok-999"] {
        assert!(!text.contains(secret), "{secret} is printed: {text}");
    }
}

#[test]
fn a_file_with_nothing_in_it_shows_what_is_not_set() {
    let empty = shown("{}", &Flags::default(), &[]);
    let turns = tongs_core::run::Limits::default().turns;
    assert_eq!(
        empty,
        format!(
            "\
config_path /home/u/.config/tongs/config.json
config_file found
engine -
engine_source -
endpoint -
endpoint_source -
model -
model_source -
reuse -
exclusive false
key_env -
key_env_status -
context -
context_source -
compact_at 75
compact_at_source -
reasoning send
reasoning_source -
vision -
vision_source -
system default
system_source -
language -
language_source -
theme -
theme_source -
reduced_motion false
reduced_motion_source -
notify bell
notify_source -
keyboard_probe 1000
keyboard_probe_source -
history on
history_source -
memory on
memory_source -
skills on
skills_source -
overview on
overview_source -
todo on
todo_source -
todo_nudge off
todo_nudge_source -
page_check on
page_check_source -
browser -
browser_source -
browser_found -
browser_found_source not found: looked for chromium, chromium-browser, google-chrome, google-chrome-stable, chrome, microsoft-edge, microsoft-edge-stable, brave-browser, chrome-headless-shell on PATH
browser_gpu off
browser_gpu_source -
sandbox -
sandbox_source -
sandbox_state work-folder, enforced by landlock ABI 3
sandbox_machine landlock ABI 3
max_turns {turns}
max_turns_source -
timeout -
timeout_source -
idle_timeout 300
idle_timeout_source -
show.speed all
show.speed_source -
show.meter true
show.meter_source -
show.thinking full
show.thinking_source -
show.notes true
show.notes_source -
show.splash true
show.splash_source -
show.eyes true
show.eyes_source -
show.endpoint true
show.endpoint_source -
show.todo true
show.todo_source -
show.surfaces true
show.surfaces_source -
show.title true
show.title_source -
shell_env -
checks -
stop_checks -
stop_checks_source -
hooks -
hooks_source -
trusted_project_hooks -
effort -
effort_source -
effort_field -
effort_levels -
effort_budgets -
budget_field -
ask_budget on
ask_budget_source -
add_dirs -
allow_rules 0
deny_rules 0
frozen_globs 0
mcp_servers 0
"
        )
    );
}

#[test]
fn no_file_shows_what_is_not_set() {
    let absent = Loaded::default();
    let resolved = resolve(&absent, &Flags::default(), &env(&[])).unwrap_or_else(|e| panic!("{e}"));
    let text = report(
        &absent,
        &resolved,
        &env(&[]),
        &landlock(),
        &KeptHere::Places(Vec::new()),
        &no_browser(),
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
    let rows = lines();
    let table: BTreeSet<&str> = rows.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(table.len(), rows.len(), "no key twice");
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
    // 2026-12-13: a language beside `system` none adds `language_ignored`, as the engine named with the variable exported
    // adds `tongs_endpoint`: a third report, so the table's row for it is held to a line that is written.
    text.push_str(&shown(
        r#"{"system": "none", "language": "Korean", "permissions": {"frozen": ["tests/**"]}}"#,
        &Flags::default(),
        &[],
    ));
    // The last line of `tongs config` is not the report's: the work folder's.
    project_line(&mut text, &PathBuf::from("w"));
    let written: BTreeSet<String> = text
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(key, _)| {
            // `allow.0`, `deny.0` and `frozen.0` stand for the Nth item of their list, as `mcp.files.…` for a server.
            let key = key.replace("files", "NAME");
            match key.split_once('.') {
                Some((list @ ("allow" | "deny" | "frozen"), index))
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
fn the_project_file_line_names_the_claude_md_a_session_would_read_and_the_one_it_would_leave() {
    let dir = TempDir::new("config-project-claude");
    let agents = dir.path().join("AGENTS.md");
    let claude = dir.path().join("CLAUDE.md");
    dir.write("CLAUDE.md", "rules");
    assert_eq!(
        project_line_of(dir.path()),
        format!("project_file {} found\n", claude.display()),
        "no AGENTS.md: the file a session reads is the CLAUDE.md, and the line names it"
    );
    dir.write("AGENTS.md", "rules");
    assert_eq!(
        project_line_of(dir.path()),
        format!(
            "project_file {} found (CLAUDE.md is also there and was not read)\n",
            agents.display()
        ),
        "both: the AGENTS.md is read and the line names the file left unread"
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
    // 2026-12-13 (reply language): the `language` and `language_source` lines follow `system_source` and precede `theme`;
    // each expected line gains those two, unset (`-`), same values otherwise; the old expectation (`system_source -\ntheme`)
    // is the report without the two lines, which no report has now.
    for (engine, line) in [
        // RE-PIN(2026-12-12): each fragment gains the `reasoning_source` and `vision_source` lines (the engine key's file
        // path, or `-`); the values are the same.
        (
            None,
            "reasoning send\nreasoning_source -\nvision true\nvision_source engines.sees.vision\nsystem default\nsystem_source -\nlanguage -\nlanguage_source -\ntheme",
        ),
        (
            Some("blind"),
            "reasoning send\nreasoning_source -\nvision false\nvision_source engines.blind.vision\nsystem default\nsystem_source -\nlanguage -\nlanguage_source -\ntheme",
        ),
        (
            Some("silent"),
            "reasoning send\nreasoning_source -\nvision -\nvision_source -\nsystem default\nsystem_source -\nlanguage -\nlanguage_source -\ntheme",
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
            "key_env_status -\ncontext 131072\ncontext_source engines.big.context\ncompact_at 60\ncompact_at_source engines.big.compact_at\nreasoning send\nreasoning_source -\nvision -\nvision_source -\nsystem default\nsystem_source -\nlanguage -\nlanguage_source -\ntheme",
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
        manual.contains("context -\ncontext_source -\ncompact_at off\n"),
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
fn the_language_setting_is_a_dash_when_unset_and_is_shown_with_its_source_and_the_flag_wins() {
    let unset = shown("{}", &Flags::default(), &[]);
    assert!(
        unset.contains("language -\nlanguage_source -\n") && !unset.contains("language_ignored"),
        "nothing sets it: {unset}"
    );
    let file = shown(r#"{"language": "한국어"}"#, &Flags::default(), &[]);
    assert!(
        file.contains("language 한국어\nlanguage_source language\n"),
        "the file's value, and the key as its source: {file}"
    );
    let given = Language::parse("Brazilian Portuguese").unwrap();
    let flag = shown(
        r#"{"language": "한국어"}"#,
        &Flags {
            language: Some(&given),
            ..Flags::default()
        },
        &[],
    );
    assert!(
        flag.contains("language Brazilian Portuguese\nlanguage_source flag\n"),
        "the flag wins, and says it did: {flag}"
    );
}

#[test]
fn with_system_none_the_report_says_the_language_adds_nothing_and_with_any_other_it_does_not() {
    let none = shown(
        r#"{"system": "none", "language": "Korean"}"#,
        &Flags::default(),
        &[],
    );
    assert!(
        none.contains("language Korean\nlanguage_source language\nlanguage_ignored the system setting is none\n"),
        "{none}"
    );
    for text in [
        r#"{"system": "default", "language": "Korean"}"#,
        r#"{"system": "notes/mine.md", "language": "Korean"}"#,
        r#"{"language": "Korean"}"#,
    ] {
        let said = shown(text, &Flags::default(), &[]);
        assert!(!said.contains("language_ignored"), "{text}: {said}");
    }
    let (_, what) = super::lines()
        .into_iter()
        .find(|(key, _)| key == "language_ignored")
        .unwrap_or_else(|| panic!("`language_ignored` has no row of `--help`"));
    assert!(what.contains("`system` is none"), "{what}");
}

#[test]
fn the_sandbox_line_says_it_holds_a_prompt_run_s_commands_as_well_as_the_chat_s() {
    let rows = lines();
    let (_, what) = rows
        .iter()
        .find(|(key, _)| key == "sandbox")
        .unwrap_or_else(|| panic!("`tongs config` has no sandbox line"));
    assert!(
        what.contains("tongs run PROMPT"),
        "a prompt run's commands are held by it too: {what}"
    );
    for (key, what) in &rows {
        assert!(
            !what.contains("no tools yet"),
            "`{key}`: a run of a prompt has tools: {what}"
        );
    }
}

/// A file that sets every key a person sets by one word, so each line of the report has a value and a source.
const FULL: &str = r#"{
  "default": "local",
  "engines": {
    "local": {
      "endpoint": "http://127.0.0.1:8080", "model": "m", "context": 8192, "compact_at": 60,
      "reasoning": "drop", "vision": true, "reuse": "live-append:1", "exclusive": true
    }
  },
  "system": "none",
  "theme": "light",
  "reduced_motion": true,
  "notify": "osc9",
  "history": "off",
  "memory": "off",
  "sandbox": "off",
  "max_turns": 7,
  "timeout": 90,
  "show": { "speed": ["decode", "prompt"], "meter": false, "thinking": false, "notes": false, "splash": false }
}"#;

/// The lines of `report` as `(key, rest)`.
fn lines_of(report: &str) -> Vec<(&str, &str)> {
    report
        .lines()
        .map(|line| line.split_once(' ').unwrap_or((line, "")))
        .collect()
}

#[test]
fn every_setting_the_chat_lists_is_a_line_and_a_source_line_of_the_report_and_says_the_same() {
    use std::num::NonZeroU32;
    let cases: [(&str, Flags<'_>); 3] = [
        (EXAMPLE, Flags::default()),
        ("{}", Flags::default()),
        (
            FULL,
            Flags {
                model: Some("flagged"),
                no_memory: true,
                max_turns: NonZeroU32::new(3),
                ..Flags::default()
            },
        ),
    ];
    let mut checked = 0_usize;
    for (text, flags) in cases {
        let file = loaded(text);
        let resolved = resolve(&file, &flags, &env(&[])).unwrap_or_else(|error| panic!("{error}"));
        let out = report(
            &file,
            &resolved,
            &env(&[]),
            &landlock(),
            &KeptHere::Places(vec![]),
            &no_browser(),
        );
        let lines = lines_of(&out);
        for row in crate::config::listed(&resolved) {
            let value = lines.iter().find(|(key, _)| *key == row.key);
            assert_eq!(
                value.map(|(_, rest)| *rest),
                Some(row.value.as_str()),
                "`{}` is listed by /config and is a line of `tongs config`: {out}",
                row.key
            );
            let name = format!("{}_source", row.key);
            let source = lines.iter().find(|(key, _)| *key == name);
            assert_eq!(
                source.map(|(_, rest)| *rest),
                Some(row.source.as_deref().unwrap_or("-")),
                "`{name}` says what /config says: {out}"
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 60,
        "{checked} rows were compared: the walk reads nothing"
    );
}

/// The value and the source of the report's `browser_found` lines for `text` under `vars`, with `located` as the answer of the
/// search.
fn found_lines(text: &str, vars: &[(&str, &str)], located: &Located) -> (String, String) {
    let file = loaded(text);
    let resolved = resolve(&file, &Flags::default(), &env(vars)).unwrap_or_else(|e| panic!("{e}"));
    let out = report(
        &file,
        &resolved,
        &env(vars),
        &landlock(),
        &KeptHere::Places(vec![]),
        located,
    );
    let lines = lines_of(&out);
    let rest = |key: &str| {
        let Some((_, rest)) = lines.iter().find(|(line, _)| *line == key) else {
            panic!("no `{key}` line: {out}");
        };
        (*rest).to_owned()
    };
    (rest("browser_found"), rest("browser_found_source"))
}

#[test]
fn the_browser_found_is_a_line_with_what_found_it_or_the_names_tried() {
    use tongs_core::tools::{Browser, FoundBy};
    let found = |path: &str, by: FoundBy| Located::Found {
        browser: Browser::chromium(PathBuf::from(path)),
        by,
    };
    // The program the variable names, and the one the file names: the source says which, as `browser_source` does.
    assert_eq!(
        found_lines(
            "{}",
            &[("TONGS_BROWSER", "/opt/chrome")],
            &found("/opt/chrome", FoundBy::Named)
        ),
        ("/opt/chrome".to_owned(), "$TONGS_BROWSER".to_owned())
    );
    assert_eq!(
        found_lines(
            r#"{"browser": "/opt/chrome"}"#,
            &[],
            &found("/opt/chrome", FoundBy::Named)
        ),
        ("/opt/chrome".to_owned(), "browser".to_owned())
    );
    // Neither names one: the name on `PATH`, or the bundle in Applications.
    assert_eq!(
        found_lines(
            "{}",
            &[],
            &found("/usr/bin/chromium", FoundBy::OnPath("chromium"))
        ),
        (
            "/usr/bin/chromium".to_owned(),
            "chromium on PATH".to_owned()
        )
    );
    assert_eq!(
        found_lines(
            "{}",
            &[],
            &found(
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                FoundBy::Bundle("Google Chrome.app")
            )
        ),
        (
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_owned(),
            "Google Chrome.app in Applications".to_owned()
        )
    );
    // None found: `-` and what was tried, a named program that is no program and a browser of another family included.
    let (value, source) = found_lines(
        "{}",
        &[("TONGS_BROWSER", "/opt/gone")],
        &Search {
            named: Some(PathBuf::from("/opt/gone")),
            ..Search::default()
        }
        .locate(),
    );
    assert_eq!(value, "-");
    assert_eq!(source, "not found: looked for /opt/gone (named)");
    let (value, source) = found_lines("{}", &[], &no_browser());
    assert_eq!(value, "-");
    assert!(
        source.starts_with("not found: looked for chromium, chromium-browser, ")
            && source.ends_with(" on PATH"),
        "{source}"
    );
}

#[cfg(unix)]
#[test]
fn the_report_finds_the_browser_the_page_tool_would_with_the_same_search() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TempDir::new("config-browser-path");
    let program = dir.write("chromium", "#!/bin/sh\n");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|error| panic!("{error}"));
    let path = dir.path().display().to_string();
    let vars = [("PATH", path.as_str())];
    let file = loaded("{}");
    let resolved = resolve(&file, &Flags::default(), &env(&vars)).unwrap_or_else(|e| panic!("{e}"));
    // The one search the page tool is made with: what `tongs config` says is what a start finds.
    let search = resolved.browser_search(&env(&vars));
    assert_eq!(
        search.find(),
        tongs_core::tools::Browsers::Found(tongs_core::tools::Browser::chromium(program.clone())),
        "the page tool's browser"
    );
    assert_eq!(
        found_lines("{}", &vars, &search.locate()),
        (program.display().to_string(), "chromium on PATH".to_owned())
    );
}

#[test]
fn every_key_of_the_file_has_its_line_in_the_report_and_its_row_in_the_help() {
    use crate::config::{ENGINE, SHOW, TOP};
    let file = loaded(FULL);
    let resolved =
        resolve(&file, &Flags::default(), &env(&[])).unwrap_or_else(|error| panic!("{error}"));
    let out = report(
        &file,
        &resolved,
        &env(&[]),
        &landlock(),
        &KeptHere::Places(vec![]),
        &no_browser(),
    );
    let lines = lines_of(&out);
    let has = |key: &str| lines.iter().any(|(line, _)| *line == key);
    let rows = super::lines();
    let table: BTreeSet<&str> = rows.iter().map(|(key, _)| key.as_str()).collect();
    // A key whose line has another name: the engine's `default` is the line `engine`; a table of several values is its
    // count line (`mcp_servers`, `allow_rules`) and the rows under it.
    let line_of = |key: &str| match key {
        "default" | "engines" => "engine".to_owned(),
        "mcpServers" => "mcp_servers".to_owned(),
        "permissions" => "allow_rules".to_owned(),
        "show" => "show.speed".to_owned(),
        other => other.to_owned(),
    };
    for key in TOP.names() {
        let line = line_of(key);
        assert!(
            has(&line),
            "the file's key `{key}` has no line `{line}` in `tongs config`: {out}"
        );
        assert!(
            table.contains(line.as_str()),
            "`{line}` is a line of the report and no row of `--help`"
        );
    }
    for key in SHOW.names() {
        let line = format!("show.{key}");
        assert!(
            has(&line) && has(&format!("{line}_source")),
            "`{line}` and its source: {out}"
        );
        assert!(
            table.contains(line.as_str()),
            "`{line}` has no row of `--help`"
        );
    }
    for key in ENGINE.names() {
        // An engine's keys are lines of the chosen engine (`endpoint`, `model`, ...): the file's name for the engine's
        // `key_env` and `reuse` is the same line.
        assert!(
            has(key),
            "the engine key `{key}` has no line in `tongs config`: {out}"
        );
    }
}

/// `tongs config get|set|unset` on the file `path`, with what it wrote to standard output and standard error.
fn edit_run(
    change: crate::args::ConfigEdit,
    path: &Path,
) -> (Result<Exit, Failure>, String, String) {
    let args = ConfigArgs {
        config: Some(path.to_path_buf()),
        edit: Some(change),
        ..ConfigArgs::default()
    };
    let folder = TempDir::new("config-edit-here");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let here = || Ok(folder.path().to_path_buf());
    let exit = show(&args, &env(&[]), &here, Os::Unix, &mut out, &mut err);
    (
        exit,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

// 2026-12-13: `language` is a key of the file like the others: `set` writes it as text, `get` names the file's key as its
// source, `unset` removes it, and a value the file cannot use is refused by the key and writes nothing.
#[test]
fn language_is_set_read_unset_and_a_bad_value_is_refused_by_its_key_and_writes_nothing() {
    use crate::args::ConfigEdit::{Get, Set, Unset};
    let dir = Dir::new("edit-language");
    let path = dir.0.join("c.json");
    let original = "{\n  \"theme\": \"dark\"\n}\n";
    fs::write(&path, original).unwrap_or_else(|error| panic!("{error}"));
    let key = || "language".to_owned();

    let (exit, _, _) = edit_run(
        Set {
            key: key(),
            value: "Brazilian Portuguese".to_owned(),
        },
        &path,
    );
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert_eq!(
        fs::read_to_string(&path).unwrap_or_default(),
        "{\n  \"theme\": \"dark\",\n  \"language\": \"Brazilian Portuguese\"\n}\n"
    );
    let (_, out, err) = edit_run(Get { key: key() }, &path);
    assert_eq!(
        (out.as_str(), err.as_str()),
        (
            "Brazilian Portuguese\n",
            format!("language: set in {}\n", path.display()).as_str()
        )
    );
    let written = fs::read_to_string(&path).unwrap_or_default();
    for bad in ["", "   ", &"x".repeat(41), "a\nb"] {
        let (exit, _, _) = edit_run(
            Set {
                key: key(),
                value: bad.to_owned(),
            },
            &path,
        );
        let Err(failure) = exit else {
            panic!("{bad:?}: a value the file cannot use was written");
        };
        assert!(
            failure.to_string().contains("language"),
            "{bad:?}: the refusal names the key: {failure}"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap_or_default(),
            written,
            "{bad:?}: nothing was written"
        );
    }
    let (exit, _, _) = edit_run(Unset { key: key() }, &path);
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert_eq!(
        fs::read_to_string(&path).unwrap_or_default(),
        original,
        "unset leaves the file as it was"
    );
    let (_, out, err) = edit_run(Get { key: key() }, &path);
    assert_eq!(
        (out.as_str(), err.as_str()),
        ("-\n", "language: not set: the default holds\n")
    );
}

#[test]
fn set_get_and_unset_change_the_file_by_one_key_and_get_names_what_set_the_value() {
    use crate::args::ConfigEdit::{Get, Set, Unset};
    let dir = Dir::new("edit-cycle");
    let path = dir.0.join("c.json");
    let original = "{\n  // my notes\n  \"theme\": \"dark\"\n}\n";
    fs::write(&path, original).unwrap_or_else(|error| panic!("{error}"));
    let key = |name: &str| name.to_owned();

    let (exit, out, _) = edit_run(
        Set {
            key: key("show.speed"),
            value: "decode,first_token".to_owned(),
        },
        &path,
    );
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert_eq!(
        out,
        format!(
            "show.speed [\"decode\",\"first_token\"] written to {}\n",
            path.display()
        )
    );
    let written = fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        written,
        "{\n  // my notes\n  \"theme\": \"dark\",\n  \"show\": {\n    \"speed\": [\"decode\",\"first_token\"]\n  }\n}\n",
        "only the member and its table were added: the comment and the other key are the same bytes"
    );

    let (exit, out, err) = edit_run(Get { key: key("speed") }, &path);
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert_eq!(
        out, "decode,first_token\n",
        "the value in force, alone on standard output"
    );
    assert_eq!(
        err,
        format!("show.speed: set in {}\n", path.display()),
        "and what set it on standard error"
    );
    let (_, out, err) = edit_run(
        Get {
            key: key("show.meter"),
        },
        &path,
    );
    assert_eq!(
        (out.as_str(), err.as_str()),
        ("true\n", "show.meter: not set: the default holds\n")
    );

    let (exit, _, _) = edit_run(
        Unset {
            key: key("show.speed"),
        },
        &path,
    );
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert_eq!(
        fs::read_to_string(&path).unwrap_or_default(),
        "{\n  // my notes\n  \"theme\": \"dark\",\n  \"show\": {\n  }\n}\n",
        "the table stays, empty, and the rest is as it was"
    );
    let (exit, _, _) = edit_run(
        Unset {
            key: key("show.speed"),
        },
        &path,
    );
    let Err(failure) = exit else {
        panic!("removing a key that is not there");
    };
    assert!(
        failure.to_string().starts_with("config_edit_not_set: "),
        "{failure}"
    );
}

#[test]
fn a_change_that_cannot_be_made_is_refused_by_name_and_the_file_is_not_touched() {
    use crate::args::ConfigEdit::Set;
    let dir = Dir::new("edit-refused");
    let path = dir.0.join("c.json");
    let original = "{\n  \"theme\": \"dark\"\n}\n";
    fs::write(&path, original).unwrap_or_else(|error| panic!("{error}"));
    for (key, value, name) in [
        ("show.speed", "fast", "config_edit_refused"),
        ("show.meter", "maybe", "config_edit_refused"),
        ("max_turns", "0", "config_edit_refused"),
        ("theme", "purple", "config_edit_refused"),
        ("sandbox", "wide", "config_edit_refused"),
        ("engines", "x", "config_edit_key"),
        ("show", "x", "config_edit_key"),
        ("colour", "x", "config_edit_key"),
        ("theme", "[1]", "config_edit_value"),
    ] {
        let (exit, out, _) = edit_run(
            Set {
                key: key.to_owned(),
                value: value.to_owned(),
            },
            &path,
        );
        let Err(failure) = exit else {
            panic!("set {key} {value} was accepted");
        };
        assert!(
            failure.to_string().starts_with(&format!("{name}: ")),
            "set {key} {value}: {failure}"
        );
        assert_eq!(out, "", "nothing is said of a change that was not made");
        assert_eq!(
            fs::read_to_string(&path).unwrap_or_default(),
            original,
            "set {key} {value} left the file as it was"
        );
    }
}

#[test]
fn set_makes_the_platforms_file_when_it_is_not_there_and_unset_has_nothing_to_remove() {
    use crate::args::ConfigEdit::{Set, Unset};
    let dir = Dir::new("edit-platform");
    let home = dir.0.to_string_lossy().into_owned();
    let vars = [("XDG_CONFIG_HOME", home.as_str())];
    let run_edit = |edit| {
        let args = ConfigArgs {
            edit: Some(edit),
            ..ConfigArgs::default()
        };
        let folder = TempDir::new("config-edit-platform-here");
        let mut out = Vec::new();
        let here = || Ok(folder.path().to_path_buf());
        show(
            &args,
            &env(&vars),
            &here,
            Os::Unix,
            &mut out,
            &mut Vec::new(),
        )
    };
    assert!(
        run_edit(Unset {
            key: "memory".to_owned()
        })
        .is_err()
    );
    let made = run_edit(Set {
        key: "memory".to_owned(),
        value: "off".to_owned(),
    });
    assert!(matches!(made, Ok(Exit::Ok)), "{made:?}");
    assert_eq!(
        fs::read_to_string(dir.0.join("tongs").join("config.json")).unwrap_or_default(),
        "{\n  \"memory\": \"off\"\n}\n"
    );
}

#[test]
fn a_named_file_that_is_missing_is_a_mistake_for_set_and_for_get() {
    use crate::args::ConfigEdit::{Get, Set};
    let dir = Dir::new("edit-missing");
    let path = dir.0.join("new").join("c.json");
    let (exit, _, _) = edit_run(
        Set {
            key: "memory".to_owned(),
            value: "off".to_owned(),
        },
        &path,
    );
    assert!(
        exit.is_err(),
        "a file a person named that is not there is a mistake, as everywhere else: {exit:?}"
    );
    assert!(!path.exists(), "nothing was made");
    let (exit, _, _) = edit_run(
        Get {
            key: "memory".to_owned(),
        },
        &path,
    );
    assert!(exit.is_err(), "{exit:?}");
}

// 2026-12-12: `shell_env` is the one line this report gained for the variables the shell is handed besides the default
// ones: the names alone, comma-separated, and `-` when none.
#[test]
fn the_shell_env_line_shows_the_names_the_file_and_the_flags_add_and_never_a_value() {
    let with = EXAMPLE.replace(
        "\"reduced_motion\": false",
        "\"reduced_motion\": false, \"shell_env\": [\"SSH_AUTH_SOCK\", \"CARGO_HOME\"]",
    );
    let flags = ["GH_TOKEN".to_owned()];
    let text = shown(
        &with,
        &Flags {
            shell_env: &flags,
            ..Flags::default()
        },
        &[("GH_TOKEN", "ghp_never_shown")],
    );
    assert!(
        text.lines()
            .any(|line| line == "shell_env SSH_AUTH_SOCK,CARGO_HOME,GH_TOKEN"),
        "{text}"
    );
    assert!(!text.contains("ghp_never_shown"), "no value is shown");
    assert!(
        shown(EXAMPLE, &Flags::default(), &[])
            .lines()
            .any(|line| line == "shell_env -"),
        "none asked: a dash"
    );
}

// 2026-12-12: `checks` is the one line this report gained for the parsers the file adds after a write: each `EXTENSION=PROGRAM`
// (`EXTENSION=-` for a built-in row it takes away), and `-` when it adds none.
#[test]
fn the_checks_line_shows_the_rows_the_file_adds_or_takes_away() {
    let with = EXAMPLE.replace(
        "\"reduced_motion\": false",
        "\"reduced_motion\": false, \"checks\": {\"lua\": [\"luac\", \"-p\"], \"sh\": []}",
    );
    assert!(
        shown(&with, &Flags::default(), &[])
            .lines()
            .any(|line| line == "checks lua=luac,sh=-"),
        "the rows by extension, a dash for the one taken away"
    );
    assert!(
        shown(EXAMPLE, &Flags::default(), &[])
            .lines()
            .any(|line| line == "checks -"),
        "none added: a dash"
    );
}

// 2026-12-12: the three `effort` lines say what the requests ask for, where that came from and what the engine lists.
#[test]
fn the_effort_lines_show_the_level_in_force_its_source_and_the_engines_levels() {
    let with = EXAMPLE.replace(
        "\"local\": {",
        "\"local\": { \"effort\": \"high\", \"effort_field\": \"reasoning_effort\", \"effort_levels\": [\"low\", \"high\"],",
    );
    let text = shown(&with, &Flags::default(), &[]);
    assert!(text.lines().any(|line| line == "effort high"), "{text}");
    assert!(
        text.lines()
            .any(|line| line.starts_with("effort_source ") && line.contains("engines.local.effort")),
        "{text}"
    );
    assert!(
        text.lines().any(|line| line == "effort_levels low,high"),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line == "effort_field reasoning_effort"),
        "{text}"
    );
}

// 2026-12-12: an engine that takes a thinking budget shows the table its requests use, the entry's own over the defaults.
#[test]
fn the_budgets_line_shows_the_table_in_force_for_an_engine_that_takes_a_budget_and_a_dash_for_another()
 {
    use crate::effort::Budgets;

    let with = EXAMPLE.replace(
        "\"local\": {",
        "\"local\": { \"effort_field\": \"reasoning_budget\", \"effort_budgets\": { \"low\": 2048 },",
    );
    let text = shown(&with, &Flags::default(), &[]);
    assert!(
        text.lines().any(|line| line
            == "effort_budgets low=2048,medium=4096,high=16384,xhigh=32768,max=-1"),
        "{text}"
    );
    let plain = shown(EXAMPLE, &Flags::default(), &[]);
    assert!(
        plain.lines().any(|line| line == "effort_budgets -"),
        "an engine that takes no budget has none: {plain}"
    );
    let defaults = shown(
        &EXAMPLE.replace(
            "\"local\": {",
            "\"local\": { \"effort_field\": \"reasoning_budget\",",
        ),
        &Flags::default(),
        &[],
    );
    assert!(
        defaults.lines().any(|line| line
            == format!(
                "effort_budgets {}",
                Budgets::standard()
                    .words()
                    .replace(", ", ",")
                    .replace(' ', "=")
            )),
        "with no table of its own the defaults are shown: {defaults}"
    );
    assert!(
        defaults
            .lines()
            .any(|line| line == "budget_field reasoning_budget"),
        "default budget_field is reasoning_budget when the engine takes a budget: {defaults}"
    );
    assert!(
        plain.lines().any(|line| line == "budget_field -"),
        "an engine that declares no budget shows a dash: {plain}"
    );
    let strata = shown(
        &EXAMPLE.replace(
            "\"local\": {",
            "\"local\": { \"budget_field\": \"reasoning_budget_tokens\",",
        ),
        &Flags::default(),
        &[],
    );
    assert!(
        strata
            .lines()
            .any(|line| line == "budget_field reasoning_budget_tokens")
            && strata
                .lines()
                .any(|line| line.starts_with("effort_budgets low=1024")),
        "a configured budget_field is shown and enables the budget table: {strata}"
    );
}

// 2026-12-12: `tongs config get effort` answers with the effort in force and what set it, as `/config` lists it: a key of
// the file that `get` reads from the listed rows and finds none would say `-` and "not set" for a value that is set.
#[test]
fn get_effort_says_the_level_in_force_and_where_it_was_written() {
    use crate::args::ConfigEdit::Get;
    let dir = Dir::new("get-effort");
    let path = dir.0.join("c.json");
    fs::write(
        &path,
        r#"{
  "default": "local",
  "engines": { "local": { "endpoint": "http://127.0.0.1:8080", "effort": "off", "effort_field": "thinking" } }
}
"#,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let (exit, out, err) = edit_run(
        Get {
            key: "effort".to_owned(),
        },
        &path,
    );
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert_eq!(
        out, "off\n",
        "the effort in force, alone on standard output"
    );
    assert_eq!(
        err,
        format!("effort: set in {}\n", path.display()),
        "and what set it"
    );
    fs::write(&path, "{}\n").unwrap_or_else(|error| panic!("{error}"));
    let (exit, out, err) = edit_run(
        Get {
            key: "effort".to_owned(),
        },
        &path,
    );
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert_eq!(out, "-\n", "none in force");
    assert_eq!(err, "effort: not set: the default holds\n");
}

#[test]
fn every_documented_engine_key_round_trips_through_set_get_and_unset() {
    use crate::args::ConfigEdit::{Get, Set, Unset};
    use crate::config::ENGINE;

    let dir = Dir::new("edit-engine-roundtrip");
    let path = dir.0.join("c.json");
    let original = r#"{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080" },
    "glm": {}
  }
}
"#;
    fs::write(&path, original).unwrap_or_else(|error| panic!("{error}"));

    // Ordered so `context` precedes `compact_at` and `effort_field` precedes `effort_budgets`.
    let cases: &[(&str, &str, &str)] = &[
        (
            "endpoint",
            "https://api.example.com/v1",
            "https://api.example.com/v1",
        ),
        ("model", "glm-5.4", "glm-5.4"),
        ("reuse", "live-append:1", "live-append:1"),
        ("exclusive", "true", "true"),
        ("key_env", "ZAI_API_KEY", "ZAI_API_KEY"),
        ("context", "1000000", "1000000"),
        ("compact_at", "80", "80"),
        ("reasoning", "drop", "drop"),
        ("effort", "high", "high"),
        ("effort_levels", "low,high", "low,high"),
        ("effort_field", "reasoning_budget", "reasoning_budget"),
        (
            "effort_budgets",
            "low=2048,max=65536",
            "low=2048,medium=4096,high=16384,xhigh=32768,max=65536",
        ),
        (
            "budget_field",
            "reasoning_budget_tokens",
            "reasoning_budget_tokens",
        ),
        ("vision", "true", "true"),
    ];
    let tested: BTreeSet<&str> = cases.iter().map(|(field, _, _)| *field).collect();
    let documented: BTreeSet<&str> = ENGINE.names().into_iter().collect();
    assert_eq!(
        tested, documented,
        "every key of ENGINE is tested in the round-trip table"
    );

    for &(field, value, want) in cases {
        let full = format!("engines.glm.{field}");
        let (exit, out, _) = edit_run(
            Set {
                key: full.clone(),
                value: value.to_owned(),
            },
            &path,
        );
        assert!(matches!(exit, Ok(Exit::Ok)), "set {full} {value}: {exit:?}");
        assert!(out.contains(&full), "set output names {full}: {out}");

        let (exit, out, err) = edit_run(Get { key: full.clone() }, &path);
        assert!(matches!(exit, Ok(Exit::Ok)), "get {full}: {exit:?}");
        assert_eq!(
            out,
            format!("{want}\n"),
            "get {full} reads back what was set"
        );
        assert_eq!(
            err,
            format!("{full}: set in {}\n", path.display()),
            "get {full} names the config file as source"
        );
    }

    // Unset every key in reverse order (so `effort_budgets` leaves before `effort_field` and `compact_at` before `context`).
    for &(field, _, _) in cases.iter().rev() {
        let full = format!("engines.glm.{field}");
        let (exit, _, _) = edit_run(Unset { key: full.clone() }, &path);
        assert!(matches!(exit, Ok(Exit::Ok)), "unset {full}: {exit:?}");
        let (exit, _, err) = edit_run(Get { key: full.clone() }, &path);
        assert!(
            matches!(exit, Ok(Exit::Ok)),
            "get after unset {full}: {exit:?}"
        );
        assert_eq!(
            err,
            format!("{full}: not set: the default holds\n"),
            "after unset {full} falls back to default"
        );
    }
}

#[test]
fn effort_budgets_round_trips_as_json_object_and_per_level_key() {
    use crate::args::ConfigEdit::{Get, Set, Unset};

    let dir = Dir::new("edit-engine-budgets");
    let path = dir.0.join("c.json");
    let original =
        "{\n  \"engines\": {\n    \"glm\": { \"effort_field\": \"reasoning_budget\" }\n  }\n}\n";
    fs::write(&path, original).unwrap_or_else(|error| panic!("{error}"));

    let (exit, _, _) = edit_run(
        Set {
            key: "engines.glm.effort_budgets".to_owned(),
            value: r#"{"low": 512, "max": -1}"#.to_owned(),
        },
        &path,
    );
    assert!(
        matches!(exit, Ok(Exit::Ok)),
        "json effort_budgets: {exit:?}"
    );
    let (_, out, _) = edit_run(
        Get {
            key: "engines.glm.effort_budgets.low".to_owned(),
        },
        &path,
    );
    assert_eq!(out, "512\n", "get effort_budgets.low reads the level");

    let (exit, _, _) = edit_run(
        Set {
            key: "engines.glm.effort_budgets.low".to_owned(),
            value: "2048".to_owned(),
        },
        &path,
    );
    assert!(
        matches!(exit, Ok(Exit::Ok)),
        "set effort_budgets.low: {exit:?}"
    );
    let (_, out, _) = edit_run(
        Get {
            key: "engines.glm.effort_budgets.low".to_owned(),
        },
        &path,
    );
    assert_eq!(out, "2048\n", "get effort_budgets.low reads updated value");

    let (exit, _, _) = edit_run(
        Unset {
            key: "engines.glm.effort_budgets.low".to_owned(),
        },
        &path,
    );
    assert!(
        matches!(exit, Ok(Exit::Ok)),
        "unset effort_budgets.low: {exit:?}"
    );
    let (_, out, _) = edit_run(
        Get {
            key: "engines.glm.effort_budgets.low".to_owned(),
        },
        &path,
    );
    assert_eq!(out, "1024\n", "after unset, the default budget holds");
}

#[test]
fn setting_one_engine_key_changes_no_other_byte_of_a_file_with_two_engines() {
    use crate::args::ConfigEdit::{Set, Unset};

    let dir = Dir::new("edit-engine-bytes");
    let path = dir.0.join("c.json");
    let original = r#"{
  // default engine
  "default": "local",
  "engines": {
    "local": {
      "endpoint": "http://127.0.0.1:8080",
      // local stays untouched
      "reuse": "live-append:1",
      "exclusive": true
    },
    "glm": {
      "endpoint": "https://api.example.com/v1",
      "model": "glm-4"
    }
  },
  // trailing setting
  "theme": "dark"
}
"#;
    fs::write(&path, original).unwrap_or_else(|error| panic!("{error}"));

    let (exit, _, _) = edit_run(
        Set {
            key: "engines.glm.context".to_owned(),
            value: "1000000".to_owned(),
        },
        &path,
    );
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    let after_add = fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        after_add,
        original.replace(
            "      \"model\": \"glm-4\"\n",
            "      \"model\": \"glm-4\",\n      \"context\": 1000000\n"
        ),
        "adding one key to glm changes no other byte of the two-engine file"
    );

    let (exit, _, _) = edit_run(
        Set {
            key: "engines.glm.model".to_owned(),
            value: "glm-5.4".to_owned(),
        },
        &path,
    );
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    let after_replace = fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        after_replace,
        after_add.replace("\"model\": \"glm-4\"", "\"model\": \"glm-5.4\""),
        "updating one key in glm changes only its value bytes"
    );

    let (exit, _, _) = edit_run(
        Unset {
            key: "engines.glm.context".to_owned(),
        },
        &path,
    );
    assert!(matches!(exit, Ok(Exit::Ok)), "{exit:?}");
    assert_eq!(
        fs::read_to_string(&path).unwrap_or_default(),
        original.replace("\"model\": \"glm-4\"", "\"model\": \"glm-5.4\""),
        "unsetting the added key leaves every other byte intact"
    );
}

#[test]
fn an_unknown_engine_key_is_refused_naming_the_closest_valid_keys() {
    use crate::args::ConfigEdit::Set;

    let dir = Dir::new("edit-engine-unknown");
    let path = dir.0.join("c.json");
    let original = "{\n  \"engines\": {\n    \"glm\": { \"endpoint\": \"https://api.example.com/v1\" }\n  }\n}\n";
    fs::write(&path, original).unwrap_or_else(|error| panic!("{error}"));

    for (key, expected_closest) in [
        ("engines.glm.contxt", "engines.glm.context"),
        ("engines.glm.compact", "engines.glm.compact_at"),
        ("engines.glm.budget", "engines.glm.effort_budgets"),
        (
            "engines.glm.effort_budgets.med",
            "engines.glm.effort_budgets.medium",
        ),
        ("context", "engines.NAME.context"),
        ("engine.glm.context", "engines.glm.context"),
    ] {
        let (exit, out, _) = edit_run(
            Set {
                key: key.to_owned(),
                value: "1".to_owned(),
            },
            &path,
        );
        let Err(failure) = exit else {
            panic!("set {key} was accepted");
        };
        let said = failure.to_string();
        assert!(
            said.starts_with("config_edit_key: ") && said.contains(expected_closest),
            "set {key} refusal must start with config_edit_key and name `{expected_closest}`: {said}"
        );
        assert_eq!(out, "", "nothing printed on stdout for refused {key}");
        assert_eq!(
            fs::read_to_string(&path).unwrap_or_default(),
            original,
            "refused {key} left the file unchanged"
        );
    }

    for (key, must_contain) in [
        ("engines.glm", "engines.glm.endpoint"),
        ("engines.bad name.context", "1 to 64"),
    ] {
        let (exit, _, _) = edit_run(
            Set {
                key: key.to_owned(),
                value: "1".to_owned(),
            },
            &path,
        );
        let Err(failure) = exit else {
            panic!("set {key} was accepted");
        };
        let said = failure.to_string();
        assert!(
            said.starts_with("config_edit_key: ") && said.contains(must_contain),
            "set {key}: {said}"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap_or_default(),
            original,
            "refused {key} left the file unchanged"
        );
    }
}

#[test]
fn a_bad_engine_value_is_refused_with_the_loaders_message_and_the_file_stays_unchanged() {
    use crate::args::ConfigEdit::Set;

    let dir = Dir::new("edit-engine-bad-values");
    let path = dir.0.join("c.json");
    let plain = "{\n  \"engines\": {\n    \"glm\": { \"endpoint\": \"https://api.example.com/v1\" }\n  }\n}\n";
    fs::write(&path, plain).unwrap_or_else(|error| panic!("{error}"));

    for (key, value, loader_phrase) in [
        (
            "engines.glm.context",
            "0",
            "is not a whole number of tokens from 1 to 1000000000",
        ),
        (
            "engines.glm.context",
            "1000000001",
            "is not a whole number of tokens from 1 to 1000000000",
        ),
        ("engines.glm.context", "big", "must be a whole number"),
        ("engines.glm.compact_at", "80", "is a share of `context`"),
        ("engines.glm.reasoning", "keep", "is not send or drop"),
        ("engines.glm.vision", "maybe", "must be true or false"),
        ("engines.glm.exclusive", "yes", "must be true or false"),
        (
            "engines.glm.effort",
            "extreme",
            "is not off, low, medium, high, xhigh or max",
        ),
        (
            "engines.glm.effort_field",
            "guess",
            "is not reasoning_effort, thinking, template_kwargs or reasoning_budget",
        ),
        (
            "engines.glm.effort_levels",
            "low,bogus",
            "is not low, medium, high, xhigh or max",
        ),
        ("engines.glm.effort_budgets", "low=2048", "reasoning_budget"),
        ("engines.glm.endpoint", "", "is empty"),
    ] {
        let (exit, out, _) = edit_run(
            Set {
                key: key.to_owned(),
                value: value.to_owned(),
            },
            &path,
        );
        let Err(failure) = exit else {
            panic!("set {key} {value} was accepted");
        };
        let said = failure.to_string();
        assert!(
            said.starts_with("config_edit_refused: ") && said.contains(loader_phrase),
            "set {key} {value} must refuse with loader phrase `{loader_phrase}`: {said}"
        );
        assert_eq!(
            out, "",
            "nothing printed on stdout for refused {key} {value}"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap_or_default(),
            plain,
            "refused {key} {value} left the file unchanged"
        );
    }

    // With `context` and `effort_field: reasoning_budget` set, test range and ordering checks.
    let budgeted = "{\n  \"engines\": {\n    \"glm\": { \"context\": 32768, \"effort_field\": \"reasoning_budget\" }\n  }\n}\n";
    fs::write(&path, budgeted).unwrap_or_else(|error| panic!("{error}"));
    for (key, value, loader_phrase) in [
        ("engines.glm.compact_at", "100", "1 to 99"),
        (
            "engines.glm.effort_budgets",
            "low=8192",
            "each level must take more tokens",
        ),
        (
            "engines.glm.effort_budgets.low",
            "-2",
            "is not a whole number of tokens from 0 to 4294967295, or -1 for no cap",
        ),
    ] {
        let (exit, _, _) = edit_run(
            Set {
                key: key.to_owned(),
                value: value.to_owned(),
            },
            &path,
        );
        let Err(failure) = exit else {
            panic!("set {key} {value} was accepted");
        };
        let said = failure.to_string();
        assert!(
            said.starts_with("config_edit_refused: ") && said.contains(loader_phrase),
            "set {key} {value} must refuse with loader phrase `{loader_phrase}`: {said}"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap_or_default(),
            budgeted,
            "refused {key} {value} left the file unchanged"
        );
    }
}

#[test]
fn setting_a_bad_budget_field_or_one_beside_a_non_budget_effort_field_is_refused() {
    use crate::args::ConfigEdit::Set;

    let dir = Dir::new("edit-bad-budget-field");
    let path = dir.0.join("c.json");
    let plain =
        "{\n  \"engines\": {\n    \"glm\": { \"effort_field\": \"reasoning_budget\" }\n  }\n}\n";
    fs::write(&path, plain).unwrap_or_else(|error| panic!("{error}"));
    for (value, loader_phrase) in [
        ("model", "names a reserved request field"),
        ("has space", "is not a valid budget field name"),
    ] {
        let (exit, _, _) = edit_run(
            Set {
                key: "engines.glm.budget_field".to_owned(),
                value: value.to_owned(),
            },
            &path,
        );
        let Err(failure) = exit else {
            panic!("set budget_field {value} was accepted");
        };
        let said = failure.to_string();
        assert!(
            said.starts_with("config_edit_refused: ") && said.contains(loader_phrase),
            "set budget_field {value} must refuse with `{loader_phrase}`: {said}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap_or_default(), plain);
    }

    let switch = "{\n  \"engines\": {\n    \"glm\": { \"effort_field\": \"thinking\" }\n  }\n}\n";
    fs::write(&path, switch).unwrap_or_else(|error| panic!("{error}"));
    let (exit, _, _) = edit_run(
        Set {
            key: "engines.glm.budget_field".to_owned(),
            value: "reasoning_budget_tokens".to_owned(),
        },
        &path,
    );
    let Err(failure) = exit else {
        panic!("set budget_field beside thinking effort_field was accepted");
    };
    let said = failure.to_string();
    assert!(
        said.starts_with("config_edit_refused: ") && said.contains("reasoning_budget"),
        "refusal names reasoning_budget: {said}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap_or_default(), switch);
}
