//! `tongs config`: where the config file is, whether it is there, and the settings a command would run with, as
//! `key value` lines (`-` for a setting that is not set). Nothing secret is printed: a key is shown by the name of the
//! variable that holds it and whether that is set, and an MCP server by its command, the count of its arguments and the
//! names of its variables.
//!
//! The last line says whether the current directory holds a project file (`AGENTS.md`), which a new session of
//! `tongs chat` or `tongs run -p` in it would read into its system text (a script run never reads it).
//!
//! `tongs config --init` writes the starter file where the config goes, only if there is none.
//!
//! `tongs config --system` prints the system text a new session started here would send: to standard output exactly its
//! bytes and nothing else, and to standard error one line for each part it is made of, with where it comes from and its
//! byte length. `--no-tools` prints the text of a session with no tools.

use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;

use tongs_core::tools::{FoundBy, Kept, Located, Probe, Protected, Rules, SandboxState, Sense};
use tongs_core::workfolder::WorkFolder;
use tongs_tui::ShowKey;

use super::edit::{self, Op, Target};
use super::error::{EditRefused, Error};
use super::file::{Engine, File, budget_pairs};
use super::keys::{Listed, listed};
use super::load::{self, Loaded};
use super::path::{self, Named, Place};
use super::resolve::{Flags, Origin, Pick, Resolved, resolve, show_key};
use crate::adddir::AddDir;
use crate::app::project::{Presence, Project};
use crate::app::{Env, Here};
use crate::args::{ConfigArgs, ConfigEdit, ProjectFile};
use crate::chat;
use crate::effort::EffortField;
use crate::exit::Exit;
use crate::failure::{Asker, Failure};
use crate::printed::inert;
use crate::state_dir::{self, Os};
use crate::system::{self, Base, Carry, Listing, Parts};

/// The lines of `tongs config` before those of `show`, in order, with what each says; `mcp.NAME.…` repeats for each
/// server. [`lines`] is the whole table.
const LINES_BEFORE_SHOW: &[(&str, &str)] = &[
    ("config_path", "where the config file is, or would be"),
    (
        "config_file",
        "found, or absent; created after --init wrote it",
    ),
    ("engine", "the chosen engine's name"),
    (
        "engine_source",
        "flag when --engine chose it, default when the file's `default` did",
    ),
    ("endpoint", "the server's address"),
    (
        "endpoint_source",
        "$TONGS_ENDPOINT, or the key of the file it came from",
    ),
    (
        "tongs_endpoint",
        "only when $TONGS_ENDPOINT is set and not used because --engine names an engine: `ignored (an engine is named)`",
    ),
    ("model", "the model to ask for"),
    (
        "model_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    ("reuse", "the reuse fact"),
    ("exclusive", "true or false"),
    (
        "key_env",
        "the name of the variable that holds the key, never the key",
    ),
    (
        "key_env_status",
        "set or unset: whether that variable holds a value",
    ),
    (
        "context",
        "the chosen engine's context window in tokens, for tongs chat (the file's `context`); - when it names none",
    ),
    (
        "context_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "compact_at",
        "the percent of that window at which tongs chat compacts on its own between turns, or off (the file's `compact_at`; 75 when it says nothing); it compacts on its own only with a `context`",
    ),
    (
        "compact_at_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "reasoning",
        "send or drop: whether a new session on the chosen engine sends a model's reasoning back with its answer (the file's `reasoning`; send when it says nothing)",
    ),
    (
        "reasoning_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "vision",
        "true or false: whether the chosen engine takes images (the file's `vision`); - when it says nothing, and the session then believes what the server declares at /props, and with none sends no image",
    ),
    (
        "vision_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "system",
        "default, none or the path as written: what the system text of a new session of chat or run (not --script) is chosen by (the file's `system`; default when it says nothing); `tongs config --system` prints the text",
    ),
    (
        "system_source",
        "the key of the file the setting came from; - when nothing set it and the built-in default text is in force",
    ),
    (
        "language",
        "the language a new session of chat or run PROMPT is told to answer in (--language, or the file's `language`); - when nothing sets it, and the built-in text then says only `Answer in the user's language.`; a -p run and a script are never told one",
    ),
    (
        "language_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "language_ignored",
        "only when `language` is set and `system` is none: `the system setting is none`; the language is a sentence of the system text, and none has no text of its own to carry it (a file of your own gets the sentence as its last line, unless the file is blank)",
    ),
    (
        "theme",
        "dark, light, or a curated scheme (forge, tokyo-night, catppuccin, rose-pine, mono, with optional -dark/-light), for tongs chat",
    ),
    (
        "theme_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    ("reduced_motion", "true or false, for tongs chat"),
    (
        "reduced_motion_source",
        "$TONGS_REDUCED_MOTION (1, true, on or yes for on; 0, false, off or no for off; empty for not given), or the key of the file it came from; - when nothing set it",
    ),
    (
        "notify",
        "bell, osc9 or off, for tongs chat: how it calls you back to a window you left (the file's notify; bell when it says nothing)",
    ),
    (
        "notify_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "keyboard_probe",
        "off, or the milliseconds tongs chat waits at start for the terminal to say whether it speaks the kitty keyboard protocol (the file's keyboard_probe; 1000 when it says nothing); the answer ends the wait at once, and off asks nothing",
    ),
    (
        "keyboard_probe_source",
        "$TONGS_KEYBOARD_PROBE (off or a whole number of milliseconds from 1 to 10000; empty for not given), or the key of the file it came from; - when nothing set it",
    ),
    (
        "history",
        "on or off, for tongs chat: whether the prompts you send are kept in the project's history file (the file's history; on when it says nothing)",
    ),
    (
        "history_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "memory",
        "on or off, for tongs chat and tongs run PROMPT: whether a new session is told the notes earlier sessions saved and lists the remember and forget tools (the file's memory; on when it says nothing)",
    ),
    (
        "memory_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "skills",
        "on or off, for tongs chat and tongs run PROMPT: whether a new session loads Agent Skills from project and user folders and lists the skill tool (--no-skills, else the file's skills; on when neither says)",
    ),
    (
        "skills_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "overview",
        "on or off, for tongs chat and tongs run PROMPT: whether a new session with tools is shown the work folder's top level in its first context note (the file's overview; on when it says nothing)",
    ),
    (
        "overview_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "todo",
        "on or off, for tongs chat and tongs run PROMPT: whether a new session with tools lists the todo tool (the file's todo; on when it says nothing)",
    ),
    (
        "todo_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "todo_nudge",
        "off or once, for tongs chat and tongs run PROMPT: whether a run the model ends with todo items left asks it once more (the file's todo_nudge; off when it says nothing)",
    ),
    (
        "todo_nudge_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "page_check",
        "on or off, for tongs chat and tongs run PROMPT: whether the pages a session wrote or edited are opened in a headless browser before a turn ends (--no-page-check, else the file's page_check; on when neither says)",
    ),
    (
        "page_check_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "browser",
        "the browser program pages open in, as $TONGS_BROWSER or the file's browser names it; - when neither does, and tongs looks for one on PATH (and in Applications on macOS)",
    ),
    (
        "browser_source",
        "$TONGS_BROWSER, or the key of the file it came from; - when nothing set it",
    ),
    (
        "browser_found",
        "the browser program the page tool and the page check open pages in, as tongs finds it now: the one `browser` names, else the first Chrome, Chromium, Edge or Brave program on PATH (and in Applications on macOS); - when none is found. It looks at the file system and starts no process",
    ),
    (
        "browser_found_source",
        "what found it: $TONGS_BROWSER, browser (the file's key), NAME on PATH, or APP in Applications; `not found: looked for NAMES` with the names tried (and a browser of another family found and not driven) when `browser_found` is -",
    ),
    (
        "browser_gpu",
        "on or off, for the page tool and the page check: whether the browser is asked, once per run (Linux), to draw WebGL on the machine's graphics card; where it draws in software anyway, or does not start with the request, the look runs as it did and the run does not ask again (off when nothing says; on also opens the graphics device nodes to the browser, `docs/permissions.md`)",
    ),
    (
        "browser_gpu_source",
        "$TONGS_BROWSER_GPU (1, true, on or yes for on; 0, false, off or no for off; empty for not given), or the key of the file it came from; - when nothing set it",
    ),
    (
        "sandbox",
        "work-folder or off, as --sandbox or the file's `sandbox` wrote it, for tongs chat and tongs run PROMPT; - when neither did, which is work-folder where this machine can enforce it",
    ),
    (
        "sandbox_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "sandbox_state",
        "what a chat started here, in the current directory, runs its shell commands under: off; work-folder (and the engine that enforces it, and the places of tongs's own in the folder it keeps); no sandbox (and the named reason) when nothing was asked and this machine cannot enforce it here, so commands run unconfined; refused (and the named reason) when work-folder was asked by name and it cannot, so no command runs; invalid (and the word) for a flag word that is no level; unsettled (and the name) when the places in the folder cannot be found",
    ),
    (
        "sandbox_machine",
        "what this machine can enforce for the sandbox: the engine, or unavailable and the named reason in full",
    ),
    (
        "max_turns",
        "the most model turns `tongs run PROMPT` takes (--max-turns, else the file's `max_turns`, else the harness's own limit); the chat has no such bound",
    ),
    (
        "max_turns_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "timeout",
        "the seconds `tongs run PROMPT` is bounded to (--timeout, else the file's `timeout`); - for no bound",
    ),
    (
        "timeout_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
    (
        "idle_timeout",
        "the seconds a stream that began may say nothing before the request is sent again (--idle-timeout for `tongs run PROMPT`, else the file's `idle_timeout`, else 300)",
    ),
    (
        "idle_timeout_source",
        "flag, or the key of the file it came from; - when nothing set it",
    ),
];

/// The lines of `tongs config` after those of `show`.
const LINES_AFTER_SHOW: &[(&str, &str)] = &[
    (
        "shell_env",
        "the names, comma-separated and never the values, of the variables of tongs's own environment the file's `shell_env` (and --shell-env) hands the shell and the MCP servers besides the default ones, for tongs chat and tongs run PROMPT; - when none",
    ),
    (
        "checks",
        "the rows the file's `checks` adds to the built-in parsers of the files the model writes, comma-separated, each EXTENSION=PROGRAM (EXTENSION=- when the row was taken away), for tongs chat and tongs run PROMPT; - when the file adds none",
    ),
    (
        "effort",
        "the reasoning effort the requests ask for: off, low, medium, high, xhigh or max, from --effort, the engine's `effort` or the file's `effort` (the file's only when the engine lists it in `effort_levels`); - when none is asked for, and then the request has no `reasoning_effort` field (an engine whose effort_field is reasoning_budget is asked for medium when none is set, which is not an `effort` and says so on the first screen)",
    ),
    (
        "stop_checks",
        "the checks the file's `stop_checks` names, comma-separated, each NAME=COMMAND after WHEN; TIMEOUT s, which tongs runs with sh -c before it accepts the end of a model's turn when a file the glob names changed, for tongs chat and tongs run PROMPT; - when the file names none",
    ),
    (
        "stop_checks_source",
        "the key of the file the checks came from; - when nothing set it",
    ),
    (
        "hooks",
        "the lifecycle hooks the file's `hooks` configures (`off` when disabled, `-` when none, else comma-separated EVENT:NAME[matcher]=PROGRAM; timeout Ss with env variable names only and never values), for tongs chat and tongs run PROMPT",
    ),
    (
        "hooks_source",
        "flag (--no-hooks) or the key of the file `hooks` came from; - when nothing set it",
    ),
    (
        "trusted_project_hooks",
        "stored per-folder repository hook trust decisions (`-` when none, else comma-separated `FOLDER=trusted|declined`)",
    ),
    ("effort_source", "where `effort` came from; - when none"),
    (
        "effort_field",
        "how the engine's entry declares it takes an effort: reasoning_effort, thinking, template_kwargs or reasoning_budget; - when it declares none, which this command, that asks no server, cannot go beyond: a start then reads the server's own /props declaration of a thinking budget (`reasoning_budget` as `request`), then the engine's kept facts, then asks the server once (`ask_budget`), and says which row it used; with none of them no budget is sent, a row says so, and --effort is refused by name",
    ),
    (
        "effort_levels",
        "the levels the engine's `effort_levels` lists, comma-separated; - when it lists none, and then a level is refused by name",
    ),
    (
        "effort_budgets",
        "the tokens each level asks for where the engine takes a thinking budget, as level=tokens comma-separated (-1 is no cap), the table's own with the engine's `effort_budgets` over it; - when the engine takes no budget",
    ),
    (
        "budget_field",
        "the JSON request field name that carries a thinking budget where the engine takes one (`reasoning_budget` by default, or the engine's `budget_field`, such as `reasoning_budget_tokens` for Strata); - when the engine's entry declares no budget",
    ),
    (
        "ask_budget",
        "on or off, for tongs chat and tongs run PROMPT: whether a start may ask its server once, by one request of one answer token, whether it takes a thinking budget, when the engine's entry declares no `effort_field`, the server declares none and no fact is kept (on when nothing says)",
    ),
    (
        "ask_budget_source",
        "$TONGS_ASK_BUDGET (1, true, on or yes for on; 0, false, off or no for off; empty for not given), or the key of the file it came from; - when nothing set it",
    ),
    (
        "add_dirs",
        "the folders `--add-dir` and the file's `add_dirs` grant the file tools beside the work folder, as written (`PATH` or `PATH:ro`), comma-separated; - when none",
    ),
    ("allow_rules", "how many allow rules `permissions` lists"),
    ("deny_rules", "how many deny rules `permissions` lists"),
    (
        "allow.N",
        "the Nth allow rule as written (from 0), one line each; repeats for each rule",
    ),
    (
        "deny.N",
        "the Nth deny rule as written (from 0), one line each; repeats for each rule",
    ),
    (
        "frozen_globs",
        "how many frozen globs `permissions.frozen` lists, with those of --freeze",
    ),
    (
        "frozen.N",
        "the Nth frozen glob as written (from 0), one line each; repeats for each glob",
    ),
    ("mcp_servers", "how many MCP servers the file lists"),
    ("mcp.NAME.command", "the program to start"),
    (
        "mcp.NAME.args",
        "how many arguments it is given, never the arguments",
    ),
    (
        "mcp.NAME.env",
        "the names of the variables it is started with, comma-separated, never the values",
    ),
    (
        "project_file",
        "the current directory's AGENTS.md (path first): found, absent, or refused (and its name), as a new session of chat or run -p would meet it",
    ),
];

/// The lines of `tongs config`, in order, with what each says. A choice of `show` has two, its value and its source,
/// written from [`ShowKey::ALL`]. The table also writes `--help`, and a test holds it to what [`report`] writes.
pub(crate) fn lines() -> Vec<(String, String)> {
    let owned = |(key, about): &(&str, &str)| ((*key).to_owned(), (*about).to_owned());
    let shown = ShowKey::ALL.into_iter().flat_map(|choice| {
        let path = show_key(choice);
        [
            (
                path.to_owned(),
                format!(
                    "what the chat and `tongs run PROMPT` show of it (the file's `{path}`; the default shows it); \
                     `docs/config.md` lists the values"
                ),
            ),
            (
                format!("{path}_source"),
                "the key of the file it came from; - when nothing set it".to_owned(),
            ),
        ]
    });
    LINES_BEFORE_SHOW
        .iter()
        .map(owned)
        .chain(shown)
        .chain(LINES_AFTER_SHOW.iter().map(owned))
        .collect()
}

/// Runs `tongs config`.
///
/// # Errors
///
/// [`Failure::ConfigFile`] when the file cannot be found, read or used, or `--init` cannot write; [`Failure::Output`]
/// when a line cannot be written; with `--system`, [`Failure::SystemFile`] for a file the setting names that cannot be
/// used and [`Failure::ProjectFile`] for a project file that cannot.
pub(crate) fn show(
    args: &ConfigArgs,
    env: Env<'_>,
    here: Here<'_>,
    os: Os,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    if args.system {
        return show_system(args, env, here, os, out, err);
    }
    if let Some(edit) = &args.edit {
        return edited(edit, args, env, os, out, err);
    }
    let text = if args.init {
        let place = load::init(os, args.config.as_deref(), env).map_err(Failure::ConfigFile)?;
        let mut text = String::new();
        line(&mut text, "config_path", &place.path.display().to_string());
        line(&mut text, "config_file", "created");
        text
    } else {
        let loaded = load::load(os, args.config.as_deref(), env).map_err(Failure::ConfigFile)?;
        let flags = Flags {
            engine: args.engine.as_deref(),
            ..Flags::default()
        };
        let resolved = resolve(&loaded, &flags, env).map_err(Failure::ConfigFile)?;
        let folder = here().map_err(|error| Failure::CurrentDir {
            error,
            asker: Asker::Config,
        })?;
        let kept = kept_here(&folder, &resolved, env, os);
        let browser = resolved.browser_search(env).locate();
        let mut text = report(&loaded, &resolved, env, &Probe::detect(), &kept, &browser);
        project_line(&mut text, &folder);
        text
    };
    out.write_all(text.as_bytes()).map_err(Failure::Output)?;
    Ok(Exit::Ok)
}

/// `tongs config get|set|unset`: one key read, written or removed. `get` prints the value in force alone on `out` and what
/// set it on `err`; `set` and `unset` change the config file by a splice (`edit`), and say what they did on `out`.
fn edited(
    edit: &ConfigEdit,
    args: &ConfigArgs,
    env: Env<'_>,
    os: Os,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    let refused = Failure::ConfigFile;
    match edit {
        ConfigEdit::Get { key } => {
            let target = Target::parse(key).map_err(refused)?;
            let path = target.path();
            let loaded = load::load(os, args.config.as_deref(), env).map_err(refused)?;
            let (value, source) = read_setting(&target, &path, &loaded, env).map_err(refused)?;
            writeln!(out, "{}", inert(&value)).map_err(Failure::Output)?;
            let said = match (source.as_deref(), loaded.found()) {
                (None, _) => "not set: the default holds".to_owned(),
                (Some(variable), _) if variable.starts_with('$') => format!("set by {variable}"),
                (Some(_), Some((place, _))) => format!("set in {}", place.path.display()),
                (Some(key), None) => format!("set by {key}"),
            };
            writeln!(err, "{path}: {said}").map_err(Failure::Output)?;
            Ok(Exit::Ok)
        }
        ConfigEdit::Set { key, value } => {
            let target = Target::parse(key).map_err(refused)?;
            let path = target.path();
            let literal = edit::literal(&target, value).map_err(refused)?;
            let place = path::resolve(os, args.config.as_deref(), env)
                .map_err(|error| refused(Error::NoPlace(error)))?;
            let existing = edit::read_text(&place).map_err(refused)?;
            let text = edit::changed(
                existing.as_deref(),
                &path,
                &Op::Set(literal.clone()),
                &place.path,
                key,
            )
            .map_err(refused)?;
            resolves(&text, &place.path, key)?;
            edit::write_atomic(&place, &text).map_err(refused)?;
            writeln!(out, "{path} {literal} written to {}", place.path.display())
                .map_err(Failure::Output)?;
            Ok(Exit::Ok)
        }
        ConfigEdit::Unset { key } => {
            let target = Target::parse(key).map_err(refused)?;
            let path = target.path();
            let place = path::resolve(os, args.config.as_deref(), env)
                .map_err(|error| refused(Error::NoPlace(error)))?;
            let existing = edit::read_text(&place).map_err(refused)?;
            let text = edit::changed(existing.as_deref(), &path, &Op::Unset, &place.path, key)
                .map_err(refused)?;
            edit::write_atomic(&place, &text).map_err(refused)?;
            writeln!(out, "{path} removed from {}", place.path.display())
                .map_err(Failure::Output)?;
            Ok(Exit::Ok)
        }
    }
}

/// The value and source `tongs config get` prints for `target`.
fn read_setting(
    target: &Target,
    path: &str,
    loaded: &Loaded,
    env: Env<'_>,
) -> Result<(String, Option<String>), Error> {
    match target {
        Target::Engine { name, key } => {
            let default_engine = Engine::default();
            let engine = loaded
                .found()
                .and_then(|(_, file)| file.engines.get(name))
                .unwrap_or(&default_engine);
            let (value, is_set) = engine.value(*key);
            Ok((value, is_set.then(|| path.to_owned())))
        }
        Target::EngineBudget { name, level } => {
            let default_engine = Engine::default();
            let engine = loaded
                .found()
                .and_then(|(_, file)| file.engines.get(name))
                .unwrap_or(&default_engine);
            let (value, is_set) = engine.budget_value(*level);
            Ok((value, is_set.then(|| path.to_owned())))
        }
        Target::Top("default") => {
            let named = loaded
                .found()
                .and_then(|(place, file)| file.default.as_ref().map(|name| (place, name)));
            Ok((
                named.map_or("-", |(_, name)| name.as_str()).to_owned(),
                named.map(|_| "default".to_owned()),
            ))
        }
        Target::Top(_) | Target::Show(_) => {
            let resolved = resolve(loaded, &Flags::default(), env)?;
            let row = listed(&resolved).into_iter().find(|row| row.key == path);
            Ok((
                row.as_ref()
                    .map_or_else(|| "-".to_owned(), |row| row.value.clone()),
                row.and_then(|row| row.source),
            ))
        }
    }
}

/// Whether the settings the file `text` would be (at `path`) resolve and pass the checks a command makes of them when it
/// uses them: the sandbox word and the theme. The file's shape is already checked; these are its values. No environment
/// variable takes part, so a fault of the environment is not the change's.
fn resolves(text: &str, path: &Path, key: &str) -> Result<(), Failure> {
    let refuse = |why: String| {
        Failure::ConfigFile(Error::EditRefused(EditRefused::Result {
            key: key.to_owned(),
            error: why,
        }))
    };
    let file = File::parse(text, path).map_err(|error| refuse(error.to_string()))?;
    let loaded = Loaded {
        place: Some(Place {
            path: path.to_path_buf(),
            named: Named::Flag,
        }),
        file: Some(file),
    };
    let resolved = resolve(&loaded, &Flags::default(), &|_| None)
        .map_err(|error| refuse(error.to_string()))?;
    resolved
        .sandbox_choice()
        .map_err(|error| refuse(error.to_string()))?;
    chat::theme(resolved.theme.as_ref()).map_err(|error| refuse(error.to_string()))?;
    Ok(())
}

/// `tongs config --system`: the bytes a new session started here would send as its system text on `out`, and a line a
/// part on `err`. The text is what [`Parts::text`] makes of the setting and this folder's project file, so it is the text
/// the first request of a new chat or `tongs run` in this folder carries, byte for byte.
fn show_system(
    args: &ConfigArgs,
    env: Env<'_>,
    here: Here<'_>,
    os: Os,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    let loaded = load::load(os, args.config.as_deref(), env).map_err(Failure::ConfigFile)?;
    let flags = Flags {
        engine: args.engine.as_deref(),
        ..Flags::default()
    };
    let resolved = resolve(&loaded, &flags, env).map_err(Failure::ConfigFile)?;
    let folder = here().map_err(|error| Failure::CurrentDir {
        error,
        asker: Asker::Config,
    })?;
    let source = resolved
        .system
        .as_ref()
        .map_or(system::Source::Default, |setting| setting.value.clone());
    let base = Base::read(&source).map_err(Failure::SystemFile)?;
    let project = Project::read(ProjectFile::Read, &folder).map_err(Failure::ProjectFile)?;
    let catalog = crate::skills::discover(
        resolved.skills,
        args.no_tools,
        &folder,
        ProjectFile::Read,
        os,
        env,
    );
    let parts = Parts::new(base, project, resolved.language().cloned())
        .with_skills(catalog.system_block(), catalog.listed.len());
    let tools = if args.no_tools {
        Listing::NoTools
    } else {
        Listing::Tools
    };
    let pieces = parts.pieces(tools);
    let mut lines = String::new();
    for piece in &pieces {
        // Writing to a `String` cannot fail.
        writeln!(lines, "{}: {} bytes", inert(&piece.from), piece.bytes).ok();
    }
    if pieces.is_empty() {
        lines.push_str("no system text: the setting is none and there is no project file\n");
    }
    if matches!(parts.carry(), Some(Carry::Nothing(_))) {
        lines.extend(parts.language_notice().map(|note| format!("{note}\n")));
    }
    err.write_all(lines.as_bytes()).map_err(Failure::Output)?;
    if let Some(text) = parts.text(tools) {
        out.write_all(text.as_bytes()).map_err(Failure::Output)?;
    }
    Ok(Exit::Ok)
}

/// One `key value` line; `text` with a control character in it is written with that character escaped
/// ([`inert`]), so a line is always one line.
fn line(out: &mut String, key: &str, text: &str) {
    // Writing to a `String` cannot fail.
    writeln!(out, "{key} {}", inert(text)).ok();
}

/// The `project_file` line for the work folder `folder`: where its project file is, and what a new session would find:
/// `found`, `absent`, or `refused (NAME)` with the refusal's name, whose full text a chat or run prints.
fn project_line(out: &mut String, folder: &Path) {
    let (path, state) = match Presence::look(folder) {
        Ok(presence) => {
            let state = match (&presence, presence.unread()) {
                (Presence::Found(_), Some(other)) => {
                    format!("found ({} is also there and was not read)", other.file())
                }
                (Presence::Found(_), None) => "found".to_owned(),
                (Presence::Absent { .. }, _) => "absent".to_owned(),
            };
            (presence.path().to_path_buf(), state)
        }
        Err(error) => (
            error.path().to_path_buf(),
            format!("refused ({})", error.name()),
        ),
    };
    line(out, "project_file", &format!("{} {state}", path.display()));
}

/// A line for a setting that may not be set.
fn optional(out: &mut String, key: &str, text: Option<&str>) {
    line(out, key, text.unwrap_or("-"));
}

/// Where a setting's value came from, as `*_source` lines name it.
fn source(origin: &Origin) -> String {
    match origin {
        Origin::Flag => "flag".to_owned(),
        Origin::Env(var) => format!("${}", var.name()),
        Origin::File(at) => at.key.clone(),
    }
}

/// The `key_env` line and the `key_env_status` line: the variable's name, and whether it holds a key now.
fn key_lines(out: &mut String, resolved: &Resolved, env: Env<'_>) {
    let key_env = resolved
        .key_env
        .as_ref()
        .map(|setting| setting.value.as_str());
    optional(out, "key_env", key_env);
    optional(
        out,
        "key_env_status",
        key_env.map(|name| {
            if env(name).is_some_and(|value| !value.is_empty()) {
                "set"
            } else {
                "unset"
            }
        }),
    );
}

/// The `system` setting as the two lines the report prints for it: what it is (`default` when nothing sets it) and what
/// set it (`-` for nothing).
fn system_lines(out: &mut String, resolved: &Resolved) {
    line(
        out,
        "system",
        &resolved.system.as_ref().map_or_else(
            || system::Source::Default.to_string(),
            |setting| setting.value.to_string(),
        ),
    );
    optional(
        out,
        "system_source",
        resolved
            .system
            .as_ref()
            .map(|setting| source(&setting.origin))
            .as_deref(),
    );
}

/// The `language` setting as the lines the report prints for it: what it is (`-` for nothing) and what set it, and, when
/// the system text has none of its own to carry it (`system` is none), the line that says so.
fn language_lines(out: &mut String, resolved: &Resolved, rows: &[Listed]) {
    pair_lines(out, rows, "language");
    if resolved.language.is_some() && resolved.system_source() == system::Source::None {
        line(out, "language_ignored", "the system setting is none");
    }
}

/// The chosen engine's context window and the share of it at which `tongs chat` compacts, as the two lines the report
/// prints for them: `-` for a window the file does not name.
fn window_lines(out: &mut String, resolved: &Resolved, rows: &[Listed]) {
    optional(
        out,
        "context",
        resolved.context.map(|tokens| tokens.to_string()).as_deref(),
    );
    source_line(out, rows, "context");
    line(out, "compact_at", &resolved.compact_at.words());
    source_line(out, rows, "compact_at");
    line(out, "reasoning", resolved.reasoning.word());
    source_line(out, rows, "reasoning");
    optional(
        out,
        "vision",
        resolved.vision.map(|vision| vision.to_string()).as_deref(),
    );
    source_line(out, rows, "vision");
}

/// The `KEY_source` line of the setting `key`: what set it, or `-` for nothing. The rows are the ones `/config` lists, so
/// the two say the same.
fn source_line(out: &mut String, rows: &[Listed], key: &str) {
    let source = rows
        .iter()
        .find(|row| row.key == key)
        .and_then(|row| row.source.as_deref());
    optional(out, &format!("{key}_source"), source);
}

/// The `KEY` line and the `KEY_source` line of the setting `key`, both from the rows `/config` lists.
fn pair_lines(out: &mut String, rows: &[Listed], key: &str) {
    if let Some(row) = rows.iter().find(|row| row.key == key) {
        line(out, key, &row.value);
    }
    source_line(out, rows, key);
}

/// The lines of the `permissions` rules: each list's count, then each rule as written, one line each.
fn rule_lines(out: &mut String, rules: &Rules) {
    for sense in [Sense::Allow, Sense::Deny] {
        let listed = rules.of(sense);
        line(
            out,
            &format!("{}_rules", sense.word()),
            &listed.len().to_string(),
        );
        for (index, rule) in listed.iter().enumerate() {
            line(out, &format!("{}.{index}", sense.word()), rule.source());
        }
    }
}

/// The lines of a list of globs as written: `PREFIX_globs` is its count, then `PREFIX.N` is each one, in order.
fn list_lines(out: &mut String, prefix: &str, items: &[String]) {
    line(out, &format!("{prefix}_globs"), &items.len().to_string());
    for (index, item) in items.iter().enumerate() {
        line(out, &format!("{prefix}.{index}"), item);
    }
}

/// What the work folder of a chat started here holds of tongs's own, for the `sandbox_state` line.
#[derive(Clone, Debug, PartialEq, Eq)]
enum KeptHere {
    /// The config file and the state directory that lie in it, maybe none.
    Places(Vec<Kept>),
    /// A chat here would stop on this named error before its first prompt, not being able to place a place.
    Unsettled(&'static str),
}

/// The places of tongs's own that the work folder of a chat started here (the current directory, as a new chat takes
/// it) holds: the config file in force, as the chat is given it, and the state directory no flag names, placed as the
/// chat places them ([`Protected::new`]).
fn kept_here(folder: &Path, resolved: &Resolved, env: Env<'_>, os: Os) -> KeptHere {
    let config = resolved.config_path.as_ref().map(|path| {
        if path.is_absolute() {
            path.clone()
        } else {
            folder.join(path)
        }
    });
    // R4 reason: with no state directory to use a chat is refused as `no_state_dir` before it starts; there is then
    // no state place for this line to keep.
    let state = state_dir::resolve(os, None, env).ok();
    let placed = WorkFolder::new([folder])
        .and_then(|work| Protected::new(&work, config.as_deref(), state.as_deref()));
    match placed {
        Ok(protected) => KeptHere::Places(Kept::of(&protected)),
        Err(error) => KeptHere::Unsettled(error.name()),
    }
}

/// The four `sandbox` lines: the word and where it came from, what a chat here would run under, and what `probe` says
/// this machine can enforce.
fn sandbox_lines(out: &mut String, resolved: &Resolved, probe: &Probe, kept: &KeptHere) {
    let word = resolved
        .sandbox
        .as_ref()
        .map(|setting| setting.value.as_str());
    optional(out, "sandbox", word);
    optional(
        out,
        "sandbox_source",
        resolved
            .sandbox
            .as_ref()
            .map(|setting| source(&setting.origin))
            .as_deref(),
    );
    let state = match resolved.sandbox_choice() {
        Ok(choice) => match kept {
            KeptHere::Places(places) => SandboxState::resolve(choice, probe, None, places).words(),
            KeptHere::Unsettled(name) => format!("unsettled ({name})"),
        },
        Err(_) => format!("invalid ({})", word.unwrap_or("-")),
    };
    line(out, "sandbox_state", &state);
    let machine = match probe.answer() {
        Ok(engine) => engine.words(),
        Err(why) => format!("unavailable, {why}"),
    };
    line(out, "sandbox_machine", &machine);
}

/// The `browser_found` and `browser_found_source` lines: the program pages open in as the search finds it, and what found
/// it; `-` and the names tried when none is found. The `browser` lines beside them are the setting as the file or the
/// variable names it, which the chat's `/config` lists too; these are what the search made of it. The search only reads
/// the file system, as a start's does.
fn browser_found_lines(out: &mut String, resolved: &Resolved, browser: &Located) {
    match browser {
        Located::Found { browser, by } => {
            line(out, "browser_found", &browser.path().display().to_string());
            let source = match by {
                FoundBy::Named => resolved
                    .browser
                    .as_ref()
                    .map_or_else(|| "named".to_owned(), |given| source(&given.origin)),
                FoundBy::OnPath(name) => format!("{name} on PATH"),
                FoundBy::Bundle(app) => format!("{app} in Applications"),
            };
            line(out, "browser_found_source", &source);
        }
        Located::Missing(missing) => {
            line(out, "browser_found", "-");
            line(
                out,
                "browser_found_source",
                &format!("not found: {}", missing.tried()),
            );
        }
    }
}

/// The lines of the look: `theme` and its source, `reduced_motion` and its source.
fn look_lines(out: &mut String, resolved: &Resolved, rows: &[Listed]) {
    optional(
        out,
        "theme",
        resolved
            .theme
            .as_ref()
            .map(|setting| setting.value.as_str()),
    );
    source_line(out, rows, "theme");
    line(out, "reduced_motion", &resolved.reduced_motion.to_string());
    optional(
        out,
        "reduced_motion_source",
        resolved
            .reduced_motion_origin
            .as_ref()
            .map(source)
            .as_deref(),
    );
}

/// The `tongs config` text for what was `loaded` and `resolved`; `env` tells whether the key's variable is set, `probe`
/// what this machine can enforce, `kept` what the work folder of a chat here holds of tongs's own, and `browser` what the
/// search for the browser pages open in came to.
fn report(
    loaded: &Loaded,
    resolved: &Resolved,
    env: Env<'_>,
    probe: &Probe,
    kept: &KeptHere,
    browser: &Located,
) -> String {
    let mut out = String::new();
    let place = loaded.place();
    optional(
        &mut out,
        "config_path",
        place
            .map(|place| place.path.display().to_string())
            .as_deref(),
    );
    line(
        &mut out,
        "config_file",
        if loaded.found().is_some() {
            "found"
        } else {
            "absent"
        },
    );
    optional(
        &mut out,
        "engine",
        resolved.engine.as_ref().map(|chosen| chosen.name.as_str()),
    );
    optional(
        &mut out,
        "engine_source",
        resolved.engine.as_ref().map(|chosen| match chosen.pick {
            Pick::Flag => "flag",
            Pick::Default => "default",
        }),
    );
    optional(
        &mut out,
        "endpoint",
        resolved
            .endpoint
            .as_ref()
            .map(|setting| setting.value.as_str()),
    );
    optional(
        &mut out,
        "endpoint_source",
        resolved
            .endpoint
            .as_ref()
            .map(|setting| source(&setting.origin))
            .as_deref(),
    );
    if resolved.endpoint_var_ignored {
        line(&mut out, "tongs_endpoint", "ignored (an engine is named)");
    }
    let rows = listed(resolved);
    optional(&mut out, "model", resolved.model.as_deref());
    source_line(&mut out, &rows, "model");
    optional(
        &mut out,
        "reuse",
        resolved
            .reuse
            .as_ref()
            .map(|setting| setting.value.as_str()),
    );
    line(&mut out, "exclusive", &resolved.exclusive.to_string());
    key_lines(&mut out, resolved, env);
    window_lines(&mut out, resolved, &rows);
    system_lines(&mut out, resolved);
    language_lines(&mut out, resolved, &rows);
    look_lines(&mut out, resolved, &rows);
    line(&mut out, "notify", resolved.notify.name());
    source_line(&mut out, &rows, "notify");
    line(&mut out, "keyboard_probe", &resolved.keyboard_probe.words());
    source_line(&mut out, &rows, "keyboard_probe");
    line(&mut out, "history", resolved.history.name());
    source_line(&mut out, &rows, "history");
    line(&mut out, "memory", resolved.memory.name());
    source_line(&mut out, &rows, "memory");
    line(&mut out, "skills", resolved.skills.name());
    source_line(&mut out, &rows, "skills");
    line(&mut out, "overview", resolved.overview.name());
    source_line(&mut out, &rows, "overview");
    line(&mut out, "todo", resolved.todo.name());
    source_line(&mut out, &rows, "todo");
    line(&mut out, "todo_nudge", resolved.todo_nudge.name());
    source_line(&mut out, &rows, "todo_nudge");
    for key in ["page_check", "browser"] {
        pair_lines(&mut out, &rows, key);
    }
    browser_found_lines(&mut out, resolved, browser);
    pair_lines(&mut out, &rows, "browser_gpu");
    sandbox_lines(&mut out, resolved, probe, kept);
    for key in ["max_turns", "timeout", "idle_timeout"] {
        pair_lines(&mut out, &rows, key);
    }
    for choice in ShowKey::ALL {
        pair_lines(&mut out, &rows, show_key(choice));
    }
    let shell_env = resolved.shell_env.join(",");
    optional(
        &mut out,
        "shell_env",
        (!shell_env.is_empty()).then_some(shell_env.as_str()),
    );
    checks_line(&mut out, resolved);
    stop_checks_lines(&mut out, resolved);
    hooks_lines(&mut out, resolved);
    trusted_project_hooks_line(&mut out, resolved);
    granted_lines(&mut out, &rows, resolved);
    rule_lines(&mut out, &resolved.rules);
    list_lines(&mut out, "frozen", &resolved.frozen);
    line(
        &mut out,
        "mcp_servers",
        &resolved.mcp_servers.len().to_string(),
    );
    mcp_lines(&mut out, resolved);
    out
}

/// The `checks` line: the rows the file adds to the parsers run after a write, each `EXTENSION=PROGRAM` (`EXTENSION=-` for a
/// built-in row it takes away), comma-separated; `-` when it adds none.
fn checks_line(out: &mut String, resolved: &Resolved) {
    let checks = resolved
        .checks
        .rows()
        .map(|(extension, program)| format!("{extension}={}", program.unwrap_or("-")))
        .collect::<Vec<_>>()
        .join(",");
    optional(
        out,
        "checks",
        (!checks.is_empty()).then_some(checks.as_str()),
    );
}

/// The two `stop_checks` lines: each check the file names as `NAME=COMMAND after WHEN; TIMEOUT s`, comma-separated, and
/// where they came from; `-` when the file names none.
fn stop_checks_lines(out: &mut String, resolved: &Resolved) {
    let checks: Vec<String> = resolved
        .stop_checks
        .rows()
        .map(|row| {
            format!(
                "{}={} after {}; {} s",
                row.name(),
                row.command(),
                row.glob(),
                row.timeout().get() / 1000
            )
        })
        .collect();
    if checks.is_empty() {
        optional(out, "stop_checks", None);
        optional(out, "stop_checks_source", None);
    } else {
        line(out, "stop_checks", &checks.join(","));
        line(out, "stop_checks_source", "stop_checks");
    }
}

/// The two `hooks` lines: `off`, `-` when none, or each configured hook formatted with its event, name, matcher,
/// program, timeout, and env variable names (never values!), plus where `hooks` came from.
fn hooks_lines(out: &mut String, resolved: &Resolved) {
    let origin = resolved.origins.of("hooks").map(source);
    let specs = match &resolved.hooks {
        super::HooksConfig::Off => {
            line(out, "hooks", "off");
            optional(out, "hooks_source", origin.as_deref());
            return;
        }
        super::HooksConfig::Absent => {
            optional(out, "hooks", None);
            optional(out, "hooks_source", origin.as_deref());
            return;
        }
        super::HooksConfig::Enabled(specs) if specs.is_empty() => {
            optional(out, "hooks", None);
            optional(out, "hooks_source", origin.as_deref());
            return;
        }
        super::HooksConfig::Enabled(specs) => specs,
    };
    let items: Vec<String> = specs
        .iter()
        .map(|spec| {
            let matcher = spec
                .matcher()
                .map_or(String::new(), |m| format!("[{}]", m.source()));
            let prog = spec.command().first().map_or("", String::as_str);
            let args = spec.command().len().saturating_sub(1);
            let mut parts = vec![format!("{} s", spec.timeout().get() / 1_000)];
            if args > 0 {
                parts.push(format!("{args} args"));
            }
            if !spec.env().is_empty() {
                let env_names: Vec<&str> = spec.env().iter().map(|(k, _)| k.as_str()).collect();
                parts.push(format!("env {}", env_names.join("+")));
            }
            format!(
                "{}:{}{matcher}={prog} ({})",
                spec.event().name(),
                spec.name(),
                parts.join("; ")
            )
        })
        .collect();
    line(out, "hooks", &items.join(","));
    optional(out, "hooks_source", origin.as_deref());
}

/// The `trusted_project_hooks` line: `-` when none, else comma-separated `FOLDER=trusted|declined`.
fn trusted_project_hooks_line(out: &mut String, resolved: &Resolved) {
    if resolved.trusted_project_hooks.is_empty() {
        optional(out, "trusted_project_hooks", None);
        return;
    }
    let entries: Vec<String> = resolved
        .trusted_project_hooks
        .iter()
        .map(|(folder, entry)| {
            let state = if entry.trusted { "trusted" } else { "declined" };
            format!("{folder}={state}")
        })
        .collect();
    line(out, "trusted_project_hooks", &entries.join(","));
}

/// The `effort` lines, the `ask_budget` lines and the `add_dirs` line: what the requests ask for, whether a start may ask the
/// server about a thinking budget, and the folders the file tools reach beside the work folder. `effort` and its source are the row `/config` lists, so `tongs config get effort` says the same.
fn granted_lines(out: &mut String, rows: &[Listed], resolved: &Resolved) {
    pair_lines(out, rows, "effort");
    optional(
        out,
        "effort_field",
        resolved.effort_field.map(EffortField::word),
    );
    let levels = resolved
        .effort_levels
        .iter()
        .map(|level| level.word())
        .collect::<Vec<_>>()
        .join(",");
    optional(
        out,
        "effort_levels",
        (!levels.is_empty()).then_some(levels.as_str()),
    );
    let takes_budget = resolved.effort_field == Some(EffortField::ReasoningBudget)
        || resolved.budget_field.is_some();
    optional(
        out,
        "effort_budgets",
        takes_budget
            .then(|| budget_pairs(resolved.effort_budgets))
            .as_deref(),
    );
    optional(
        out,
        "budget_field",
        takes_budget.then(|| resolved.budget_field_name()),
    );
    pair_lines(out, rows, "ask_budget");
    let dirs = resolved
        .add_dirs
        .iter()
        .map(AddDir::text)
        .collect::<Vec<_>>()
        .join(",");
    optional(out, "add_dirs", (!dirs.is_empty()).then_some(dirs.as_str()));
}

/// The three lines of each MCP server the file names: its command, how many arguments it has, and the names (never the
/// values) of the variables it is given.
fn mcp_lines(out: &mut String, resolved: &Resolved) {
    for server in &resolved.mcp_servers {
        let key = |field: &str| format!("mcp.{}.{field}", server.name);
        line(out, &key("command"), &server.command);
        line(out, &key("args"), &server.args.len().to_string());
        let names: Vec<&str> = server.env.iter().map(|(name, _)| name.as_str()).collect();
        optional(
            out,
            &key("env"),
            (!names.is_empty()).then(|| names.join(",")).as_deref(),
        );
    }
}

#[cfg(test)]
mod tests;
