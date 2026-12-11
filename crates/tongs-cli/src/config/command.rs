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

use tongs_core::tools::{Kept, Probe, Protected, Rules, SandboxState, Sense};
use tongs_core::workfolder::WorkFolder;

use super::load::{self, Loaded};
use super::resolve::{Flags, Origin, Pick, Resolved, resolve};
use crate::app::project::{Presence, Project};
use crate::app::{Env, Here};
use crate::args::{ConfigArgs, ProjectFile};
use crate::exit::Exit;
use crate::failure::{Asker, Failure};
use crate::printed::inert;
use crate::state_dir::{self, Os};
use crate::system::{self, Base, Listing, Parts};

/// The lines of `tongs config`, in order, with what each says; `mcp.NAME.…` repeats for each server. The table also
/// writes `--help`, and a test holds it to what [`report`] writes.
pub(crate) const LINES: &[(&str, &str)] = &[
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
        "compact_at",
        "the percent of that window at which tongs chat compacts on its own between turns, or off (the file's `compact_at`; 75 when it says nothing); it compacts on its own only with a `context`",
    ),
    (
        "reasoning",
        "send or drop: whether a new session on the chosen engine sends a model's reasoning back with its answer (the file's `reasoning`; send when it says nothing)",
    ),
    (
        "vision",
        "true or false: whether the chosen engine takes images (the file's `vision`); - when it says nothing, and the session then believes what the server declares at /props, and with none sends no image",
    ),
    (
        "system",
        "default, none or the path as written: what the system text of a new session of chat or run (not --script) is chosen by (the file's `system`; default when it says nothing); `tongs config --system` prints the text",
    ),
    (
        "system_source",
        "the key of the file the setting came from; - when nothing set it and the built-in default text is in force",
    ),
    ("theme", "dark or light, for tongs chat"),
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
        "history",
        "on or off, for tongs chat: whether the prompts you send are kept in the project's history file (the file's history; on when it says nothing)",
    ),
    (
        "memory",
        "on or off, for tongs chat and tongs run PROMPT: whether a new session is told the notes earlier sessions saved and lists the remember and forget tools (the file's memory; on when it says nothing)",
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
        let mut text = report(&loaded, &resolved, env, &Probe::detect(), &kept);
        project_line(&mut text, &folder);
        text
    };
    out.write_all(text.as_bytes()).map_err(Failure::Output)?;
    Ok(Exit::Ok)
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
    let parts = Parts::new(base, project);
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
            let state = match &presence {
                Presence::Found(_) => "found".to_owned(),
                Presence::Absent { .. } => "absent".to_owned(),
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

/// The chosen engine's context window and the share of it at which `tongs chat` compacts, as the two lines the report
/// prints for them: `-` for a window the file does not name.
fn window_lines(out: &mut String, resolved: &Resolved) {
    optional(
        out,
        "context",
        resolved.context.map(|tokens| tokens.to_string()).as_deref(),
    );
    line(out, "compact_at", &resolved.compact_at.words());
    line(out, "reasoning", resolved.reasoning.word());
    optional(
        out,
        "vision",
        resolved.vision.map(|vision| vision.to_string()).as_deref(),
    );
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

/// The `tongs config` text for what was `loaded` and `resolved`; `env` tells whether the key's variable is set, `probe`
/// what this machine can enforce, and `kept` what the work folder of a chat here holds of tongs's own.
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
    optional(&mut out, "model", resolved.model.as_deref());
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
    window_lines(&mut out, resolved);
    system_lines(&mut out, resolved);
    optional(
        &mut out,
        "theme",
        resolved
            .theme
            .as_ref()
            .map(|setting| setting.value.as_str()),
    );
    line(
        &mut out,
        "reduced_motion",
        &resolved.reduced_motion.to_string(),
    );
    optional(
        &mut out,
        "reduced_motion_source",
        resolved
            .reduced_motion_origin
            .as_ref()
            .map(source)
            .as_deref(),
    );
    line(&mut out, "notify", resolved.notify.name());
    line(&mut out, "history", resolved.history.name());
    line(&mut out, "memory", resolved.memory.name());
    sandbox_lines(&mut out, resolved, probe, kept);
    rule_lines(&mut out, &resolved.rules);
    line(
        &mut out,
        "mcp_servers",
        &resolved.mcp_servers.len().to_string(),
    );
    mcp_lines(&mut out, resolved);
    out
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
