use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;

use tongs_core::skills::SkillName;
use tongs_core::tools::{Kept, Probe, Protected, Rules, SandboxState, Sense};
use tongs_core::workfolder::WorkFolder;
use tongs_tui::ShowKey;

use super::edit::{self, Op, Target};
use super::error::{EditRefused, Error};
use super::file::{Engine, File, budget_pairs, extra_body_text};
use super::keys::{Listed, listed};
use super::load::{self, Loaded};
use super::path::{self, Named, Place};
use super::resolve::{Flags, Origin, Pick, Resolved, named, resolve, show_key};
use crate::adddir::AddDir;
use crate::app::project::{Presence, Project};
use crate::app::{Env, Here};
use crate::args::{ConfigArgs, ConfigEdit, ProjectFile};
use crate::chat;
use crate::effort::EffortField;
use crate::exit::Exit;
use crate::failure::{Asker, Failure};
use crate::printed::{as_written, inert};
use crate::starter_skills::{self, Wrote};
use crate::state_dir::{self, Os};
use crate::system::{self, Base, Carry, Listing, Parts};

const LINES_BEFORE_SHOW: &[(&str, &str)] = &[
    ("config_path", "where the config file is, or would be"),
    (
        "config_file",
        "found, or absent; created after --init wrote it",
    ),
    (
        "folder_config",
        "the current folder's .tongs/config.json, or absent; in parentheses the keys it holds that were not applied, or why it was not read",
    ),
    (
        "folder_trust",
        "- when the folder's file holds no key that waits for trust; else trusted, trusted by --trust-folder-config, not trusted, changed since it was trusted, or declined, with the file's sha256",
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
        "cache_release",
        "off or end: whether tongs chat asks the chosen engine's server to drop a session's cache when it leaves the session (the file's `cache_release`; off when it says nothing); only a server that declares `cache_release` at /props is asked, and tongs run asks one at its end whatever this says",
    ),
    (
        "cache_release_source",
        "the key of the file it came from; - when nothing set it",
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
        "sandbox_devices",
        "the GPU device nodes this machine holds that the Linux sandbox lets a shell command open for writing (`/dev/nvidia*`, `/dev/dri/renderD*`, beside `/dev/null`), comma-separated; - when none are found or the sandbox is not Landlock",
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

const LINES_AFTER_SHOW: &[(&str, &str)] = &[
    (
        "skills_off",
        "the names, comma-separated, of the Agent Skills the file's `skills_off` keeps from a new session; - when it names none",
    ),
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
    (
        "trusted_folder_configs",
        "stored per-folder trust decisions for a folder's .tongs/config.json (`-` when none, else comma-separated `FOLDER=trusted|declined`)",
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
        "extra_body",
        "the request fields the engine's `extra_body` adds to every chat request sent to it, as compact JSON in the order they are sent; - when the entry names none, and for an engine named by --endpoint alone",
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
        return edited(edit, args, env, here, os, out, err);
    }
    let text = if args.init {
        initialized(args, env, os)?
    } else {
        let folder = here().map_err(|error| Failure::CurrentDir {
            error,
            asker: Asker::Config,
        })?;
        let loaded = load::load(os, args.config.as_deref(), env)
            .map_err(Failure::ConfigFile)?
            .in_folder(Some(&folder));
        let flags = Flags {
            engine: args.engine.as_deref(),
            folder: Some(&folder),
            ..Flags::default()
        };
        let resolved = resolve(&loaded, &flags, env).map_err(Failure::ConfigFile)?;
        let kept = kept_here(&folder, &resolved, env, os);
        let mut text = report(&loaded, &resolved, env, &Probe::detect(), &kept);
        project_line(&mut text, &folder);
        text
    };
    out.write_all(text.as_bytes()).map_err(Failure::Output)?;
    Ok(Exit::Ok)
}

fn edited(
    edit: &ConfigEdit,
    args: &ConfigArgs,
    env: Env<'_>,
    here: Here<'_>,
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
        ConfigEdit::Trust { trusted } => trust_folder(*trusted, args, env, here, os, out),
    }
}

fn trust_folder(
    trusted: bool,
    args: &ConfigArgs,
    env: Env<'_>,
    here: Here<'_>,
    os: Os,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let refused = Failure::ConfigFile;
    let folder = here().map_err(|error| Failure::CurrentDir {
        error,
        asker: Asker::Config,
    })?;
    let loaded = load::load(os, args.config.as_deref(), env)
        .map_err(refused)?
        .in_folder(Some(&folder));
    let path = folder.join(load::FOLDER_FILE);
    let Some(file) = loaded.folder() else {
        let why = loaded
            .place()
            .is_some_and(|place| place.path == path)
            .then(|| {
                "it is the config file --config names, yours, which needs no trust".to_owned()
            });
        return Err(refused(Error::NoFolderFile { path, why }));
    };
    let read = file.read.as_ref().map_err(|why| {
        refused(Error::NoFolderFile {
            path: file.path.clone(),
            why: Some(why.clone()),
        })
    })?;
    let place = path::resolve(os, args.config.as_deref(), env)
        .map_err(|error| refused(Error::NoPlace(error)))?;
    // WHY: the file is shown, as it is, before the decision is written, so a trust is never recorded for text
    // that was not put in front of the person.
    if trusted {
        for row in read.text.lines() {
            writeln!(out, "  {}", as_written(row)).map_err(Failure::Output)?;
        }
        out.flush().map_err(Failure::Output)?;
    }
    edit::save_trust(
        &place,
        "trusted_folder_configs",
        &file.key,
        &read.sha256,
        trusted,
    )
    .map_err(refused)?;
    let held = if read.held.is_empty() {
        "no key that waits for trust".to_owned()
    } else {
        named(&read.held)
    };
    let said = if trusted {
        format!(
            "trusted {} at sha256 {}: {held} now apply in this folder; a change to the file needs `tongs config trust` again",
            file.path.display(),
            read.sha256
        )
    } else {
        format!(
            "declined {} at sha256 {}: {held} do not apply in this folder",
            file.path.display(),
            read.sha256
        )
    };
    writeln!(out, "{}", inert(&said)).map_err(Failure::Output)?;
    writeln!(
        out,
        "recorded under trusted_folder_configs in {}",
        place.path.display()
    )
    .map_err(Failure::Output)?;
    Ok(Exit::Ok)
}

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
        folder: None,
    };
    let resolved = resolve(&loaded, &Flags::default(), &|_| None)
        .map_err(|error| refuse(error.to_string()))?;
    resolved
        .sandbox_choice()
        .map_err(|error| refuse(error.to_string()))?;
    chat::theme(resolved.theme.as_ref()).map_err(|error| refuse(error.to_string()))?;
    Ok(())
}

fn initialized(args: &ConfigArgs, env: Env<'_>, os: Os) -> Result<String, Failure> {
    let (path, file, exists) = match load::init(os, args.config.as_deref(), env) {
        Ok(place) => (place.path, Wrote::Created, None),
        Err(Error::Exists { path }) => (path.clone(), Wrote::Kept, Some(Error::Exists { path })),
        Err(error) => return Err(Failure::ConfigFile(error)),
    };
    let off = match &exists {
        Some(_) => load::load(os, args.config.as_deref(), env)
            .map_err(Failure::ConfigFile)?
            .found()
            .map(|(_, file)| file.skills_off.clone())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let root = path::dir(os, env).map(|dir| dir.join("skills"));
    let skills = match &root {
        Some(root) => starter_skills::write(root, &off).map_err(|not| {
            Failure::ConfigFile(Error::Write {
                path: not.path,
                error: not.error,
            })
        })?,
        None => Vec::new(),
    };
    if let Some(exists) = exists
        && skills.iter().all(|(_, wrote)| *wrote != Wrote::Created)
    {
        return Err(Failure::ConfigFile(exists));
    }
    let mut text = String::new();
    line(&mut text, "config_path", &path.display().to_string());
    line(&mut text, "config_file", file.word());
    if let Some(root) = &root {
        line(&mut text, "skills_path", &root.display().to_string());
    }
    for (name, wrote) in skills {
        line(&mut text, "skill", &format!("{name} {}", wrote.word()));
    }
    Ok(text)
}

fn show_system(
    args: &ConfigArgs,
    env: Env<'_>,
    here: Here<'_>,
    os: Os,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    let folder = here().map_err(|error| Failure::CurrentDir {
        error,
        asker: Asker::Config,
    })?;
    let loaded = load::load(os, args.config.as_deref(), env)
        .map_err(Failure::ConfigFile)?
        .in_folder(Some(&folder));
    let flags = Flags {
        engine: args.engine.as_deref(),
        folder: Some(&folder),
        ..Flags::default()
    };
    let resolved = resolve(&loaded, &flags, env).map_err(Failure::ConfigFile)?;
    let source = resolved
        .system
        .as_ref()
        .map_or(system::Source::Default, |setting| setting.value.clone());
    let base = Base::read(&source).map_err(Failure::SystemFile)?;
    let project = Project::read(ProjectFile::Read, &folder).map_err(Failure::ProjectFile)?;
    let catalog = crate::skills::discover(
        resolved.skills,
        &resolved.skills_off,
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

fn line(out: &mut String, key: &str, text: &str) {
    writeln!(out, "{key} {}", inert(text)).ok();
}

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

fn optional(out: &mut String, key: &str, text: Option<&str>) {
    line(out, key, text.unwrap_or("-"));
}

fn source(origin: &Origin) -> String {
    match origin {
        Origin::Flag => "flag".to_owned(),
        Origin::Env(var) => format!("${}", var.name()),
        Origin::File(at) => at.shown(),
    }
}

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

fn language_lines(out: &mut String, resolved: &Resolved, rows: &[Listed]) {
    pair_lines(out, rows, "language");
    if resolved.language.is_some() && resolved.system_source() == system::Source::None {
        line(out, "language_ignored", "the system setting is none");
    }
}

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
    line(out, "cache_release", resolved.cache_release.name());
    source_line(out, rows, "cache_release");
}

fn source_line(out: &mut String, rows: &[Listed], key: &str) {
    let source = rows
        .iter()
        .find(|row| row.key == key)
        .and_then(|row| row.source.as_deref());
    optional(out, &format!("{key}_source"), source);
}

fn pair_lines(out: &mut String, rows: &[Listed], key: &str) {
    if let Some(row) = rows.iter().find(|row| row.key == key) {
        line(out, key, &row.value);
    }
    source_line(out, rows, key);
}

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

fn list_lines(out: &mut String, prefix: &str, items: &[String]) {
    line(out, &format!("{prefix}_globs"), &items.len().to_string());
    for (index, item) in items.iter().enumerate() {
        line(out, &format!("{prefix}.{index}"), item);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum KeptHere {
    Places(Vec<Kept>),
    Unsettled(&'static str),
}

fn kept_here(folder: &Path, resolved: &Resolved, env: Env<'_>, os: Os) -> KeptHere {
    let config = resolved.config_path.as_ref().map(|path| {
        if path.is_absolute() {
            path.clone()
        } else {
            folder.join(path)
        }
    });
    // WHY: with no state directory to use a chat is refused as `no_state_dir` before it starts; there is then
    // no state place for this line to keep.
    let state = state_dir::resolve(os, None, env).ok();
    let placed = WorkFolder::new([folder])
        .and_then(|work| Protected::new(&work, config.as_deref(), state.as_deref()));
    match placed {
        Ok(protected) => KeptHere::Places(Kept::of(&protected)),
        Err(error) => KeptHere::Unsettled(error.name()),
    }
}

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
    let devices = probe.devices();
    let shown_devices = (!devices.is_empty()).then(|| {
        devices
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(", ")
    });
    optional(out, "sandbox_devices", shown_devices.as_deref());
}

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

fn folder_lines(out: &mut String, loaded: &Loaded, resolved: &Resolved) {
    line(out, "folder_config", &folder_words(loaded));
    line(
        out,
        "folder_trust",
        &resolved
            .folder_file
            .as_ref()
            .map_or_else(|| "-".to_owned(), |note| note.trust.words()),
    );
}

fn folder_words(loaded: &Loaded) -> String {
    let Some(folder) = loaded.folder() else {
        return "absent".to_owned();
    };
    let path = folder.path.display();
    match &folder.read {
        Ok(read) if read.left.is_empty() => format!("{path}"),
        Ok(read) => format!("{path} (not applied: {})", named(&read.left)),
        Err(why) => format!("{path} (not read: {why})"),
    }
}

fn report(
    loaded: &Loaded,
    resolved: &Resolved,
    env: Env<'_>,
    probe: &Probe,
    kept: &KeptHere,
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
    folder_lines(&mut out, loaded, resolved);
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
    sandbox_lines(&mut out, resolved, probe, kept);
    for key in ["max_turns", "timeout", "idle_timeout"] {
        pair_lines(&mut out, &rows, key);
    }
    for choice in ShowKey::ALL {
        pair_lines(&mut out, &rows, show_key(choice));
    }
    let skills_off: Vec<&str> = resolved.skills_off.iter().map(SkillName::as_str).collect();
    let skills_off = skills_off.join(",");
    optional(
        &mut out,
        "skills_off",
        (!skills_off.is_empty()).then_some(skills_off.as_str()),
    );
    let shell_env = resolved.shell_env.join(",");
    optional(
        &mut out,
        "shell_env",
        (!shell_env.is_empty()).then_some(shell_env.as_str()),
    );
    checks_line(&mut out, resolved);
    stop_checks_lines(&mut out, resolved);
    hooks_lines(&mut out, resolved);
    trust_lines(&mut out, resolved);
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

fn trust_line(
    out: &mut String,
    key: &str,
    stored: &std::collections::BTreeMap<String, crate::config::TrustedProjectHook>,
) {
    if stored.is_empty() {
        optional(out, key, None);
        return;
    }
    let entries: Vec<String> = stored
        .iter()
        .map(|(folder, entry)| {
            let state = if entry.trusted { "trusted" } else { "declined" };
            format!("{folder}={state}")
        })
        .collect();
    line(out, key, &entries.join(","));
}

fn trust_lines(out: &mut String, resolved: &Resolved) {
    trust_line(
        out,
        "trusted_project_hooks",
        &resolved.trusted_project_hooks,
    );
    trust_line(
        out,
        "trusted_folder_configs",
        &resolved.trusted_folder_configs,
    );
}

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
    optional(
        out,
        "extra_body",
        extra_body_text(&resolved.extra_body).as_deref(),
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
