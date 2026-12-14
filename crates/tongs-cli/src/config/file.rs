//! The config file's text read into typed values (design §11.2).
//!
//! The text is read to a JSON value (a key given twice is refused, [`super::json`]) and walked by hand, so every
//! refusal names the key as a person wrote it (`engines.zai.endpoint`) and never quotes a value: the file may hold
//! something private. The one exception is a rule of `permissions`, which a refusal shows (cut to one line) with the
//! column of its fault: a rule is a policy a person wrote to be read back, and the position is what finds the typo. A key that is not listed for its place is refused by name, never ignored.
//!
//! ```json
//! {
//!   "default": "local",
//!   "engines": { "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true } },
//!   "mcpServers": { "files": { "command": "some-mcp-server", "args": ["--root", "."], "env": { "TOKEN": "x" } } },
//!   "permissions": { "allow": ["read", "shell(git status)", "shell(cargo test *)"], "deny": ["shell(rm *)", "mcp__files__*"] },
//!   "system": "default",
//!   "language": "Korean",
//!   "theme": "dark",
//!   "reduced_motion": false,
//!   "notify": "bell",
//!   "keyboard_probe": 1000,
//!   "history": "on",
//!   "memory": "on",
//!   "page_check": "on",
//!   "browser": "/usr/bin/chromium",
//!   "browser_gpu": "on",
//!   "ask_budget": "on",
//!   "sandbox": "work-folder",
//!   "max_turns": 40,
//!   "timeout": 600,
//!   "idle_timeout": 300,
//!   "show": { "speed": ["decode", "first_token"], "meter": false },
//!   "checks": { "lua": ["luac", "-p"], "sh": [] },
//!   "stop_checks": [ { "name": "build", "command": "cargo check", "when": "**/*.rs" } ]
//! }
//! ```

use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::fmt;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::Path;

use serde_json::{Map, Value};

use tongs_core::entry::EnvName;
use tongs_core::hooks::{HookConfigError, HookEvent, HookSpec, MAX_HOOKS_PER_EVENT, MAX_TIMEOUT};
use tongs_core::tools::{
    BUILTIN, CheckTable, HOOK_TOOLS, Protected, Rules, Sandbox, ShellConfig, StopCheckError,
    StopChecks, TableError, ToolMatcher,
};
use tongs_core::units::Millis;
use tongs_core::wire::{BudgetField, ReasoningBudget, ReasoningEffort, ReasoningRule, WireError};
use tongs_tui::{Form, Notify, Show, ShowKey};

use crate::adddir::{AddDir, Empty};
use crate::effort::{Budgets, Effort, EffortField};

use super::ask_budget::AskBudget;
use super::browser_gpu::BrowserGpu;
use super::error::Error;
use super::history::History;
use super::json;
use super::keyboard_probe::{Bound, KeyboardProbe};
use super::memory::Memory;
use super::overview::Overview;
use super::page_check::PageCheck;
use super::percent::Percent;
use super::resolve::Pick;
use super::skills::Skills;
use super::todo::{TodoListing, TodoNudge};
use crate::language::Language;
use crate::system;

/// The keys a place in the file may hold with what each is, and what the place is called in a refusal. The table also
/// writes `--help`, so a key exists in the parser and in the help text or in neither.
#[derive(Debug)]
pub(crate) struct Shape {
    /// The place, as a noun phrase.
    pub(crate) of: &'static str,
    /// Each key with what it says, in the order a refusal and `--help` list them.
    pub(crate) keys: &'static [(&'static str, &'static str)],
}

impl Shape {
    /// Whether `name` is one of the keys.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.keys.iter().any(|(key, _)| *key == name)
    }

    /// The keys' names.
    pub(crate) fn names(&self) -> Vec<&'static str> {
        self.keys.iter().map(|(key, _)| *key).collect()
    }
}

/// The file's top level.
pub(crate) const TOP: Shape = Shape {
    of: "the file",
    keys: &[
        (
            "default",
            "the engine used when --engine is not given: a name under `engines`",
        ),
        (
            "engines",
            "named engines: NAME is an engine, with the keys of an engine below",
        ),
        (
            "mcpServers",
            "named MCP servers: NAME is a server (1 to 32 of a-z, 0-9 and `_`, no `-`), with the keys of an MCP server below; started by tongs chat and by tongs run PROMPT (--no-mcp starts none); tongs run -p and --script have no tools and start none",
        ),
        (
            "permissions",
            "rules that settle a tool call before the mode and the person do, for tongs chat and tongs run PROMPT (which has no one to ask, so a call no rule allows and the mode does not run is refused and the model is told): allow and deny lists and the frozen list of globs, with the keys below (rules in `tongs chat --help` and `tongs run --help`)",
        ),
        (
            "system",
            "the system text of a new session, for tongs chat and tongs run (not --script): default (the built-in text, printed by `tongs config --system`), none (no text of its own: the project file alone, if there is one) or the path of a text file that replaces the default text; --system wins; exactly `default` and `none` are the words, any other value is a path, read from the folder tongs is started in, so a file named none is `./none`",
        ),
        (
            "language",
            "the language the model answers in, for tongs chat and tongs run PROMPT (not -p, not --script): free text you write, such as Korean, Spanish or Brazilian Portuguese, one line of 1 to 40 characters with no control character (white space around it is cut); --language wins; a new session's system text then says to answer in it, whatever language the files, tool results and notes are in, with code, commands and quoted output left as they are, and a session opened again keeps the language it was made with; with a `system` file of yours the sentence is added as its last line, and with `system` none it adds nothing; no language is ever taken from the locale",
        ),
        (
            "theme",
            "dark, light, or a curated scheme (forge, tokyo-night, catppuccin, rose-pine, mono, with optional -dark/-light), for tongs chat",
        ),
        (
            "reduced_motion",
            "true turns --reduced-motion on, for tongs chat",
        ),
        (
            "notify",
            "how tongs chat calls you back to a window you left when a turn ends or an approval waits: bell (the default), osc9 (a desktop notification by the terminal's OSC 9) or off; reduced_motion does not silence it",
        ),
        (
            "keyboard_probe",
            "off, or a whole number of milliseconds from 1 to 10000 (1000 when it says nothing), for tongs chat: at start tongs asks the terminal whether it speaks the kitty keyboard protocol (Shift-Enter then adds a line) and waits for the answer at most this long, and at once when the terminal's device answer arrives; a terminal that has not answered by then is read as one without the protocol, which loses nothing it had; off asks nothing and writes nothing to the terminal before the first frame; $TONGS_KEYBOARD_PROBE wins",
        ),
        (
            "history",
            "on (the default) or off, for tongs chat: on keeps each prompt you send, in plain text, in a history file of the project's folder under the state directory, and Up and Ctrl-R reach the earlier ones; off reads and writes no file",
        ),
        (
            "memory",
            "on (the default) or off, for tongs chat and tongs run PROMPT: on tells a new session the notes earlier sessions saved (plain text files you can read and edit, `tongs memory` lists them) and lists the remember and forget tools; off writes no note into the session, lists no tool, and reads and writes no notes file; --no-memory turns it off for one command",
        ),
        (
            "skills",
            "on (the default) or off, for tongs chat and tongs run PROMPT: on discovers Agent Skills (`SKILL.md`) from the project and user folders, adds a `# Skills` block to a new session's system text when at least one skill is found, and lists the `skill` tool; off reads no skills folder and adds nothing; --no-skills turns it off for one command",
        ),
        (
            "overview",
            "on (the default) or off, for tongs chat and tongs run PROMPT: on shows a new session with tools the work folder's top level in its first context note (the entries `list` shows, at most 40 lines and about 1 KB, then how many more), once when its first run starts and never again; off leaves it out, and the model lists the folder itself",
        ),
        (
            "todo",
            "on (the default) or off, for tongs chat and tongs run PROMPT: on lists the todo tool in a new session with tools, so the model can keep a short checklist of a task's steps (the chat draws it above the status rule while a run works on it, and /todo shows and changes it); off leaves the tool out of the request and draws no part of the list",
        ),
        (
            "todo_nudge",
            "off (the default) or once, for tongs chat and tongs run PROMPT: once asks the model one more time, in the same run, when it ends the run with todo items left (it is shown the list and asked to go on or say why the task stops); off by default because what it does to a run has not been measured",
        ),
        (
            "page_check",
            "on (the default) or off, for tongs chat and tongs run PROMPT: on opens each page (.html or .htm) the session wrote or edited in a headless browser before a turn ends, and hands what it shows back to the model at most twice in your turn; off opens none; --no-page-check turns it off for one command; the model's own page tool works either way",
        ),
        (
            "browser",
            "the program the page tool and the page check open pages in: a Chrome, Chromium, Edge or Brave program, by its path; $TONGS_BROWSER wins; without either tongs looks on PATH for chromium, google-chrome, microsoft-edge, brave-browser and the like, and on macOS in Applications",
        ),
        (
            "browser_gpu",
            "off (the default) or on, for the page tool and the page check: on asks the browser, once per run (Linux), to draw WebGL on the machine's graphics card, and under the sandbox lets it open the graphics device nodes it finds (`/dev/dri/*`, `/dev/nvidia*`: each as one file, for writing) to reach it (`docs/permissions.md`); where the browser draws in software anyway, finds no node, or does not start with the request, the look is the software look it was, the report says the card was asked for and not used, and the run does not ask again; off never asks and opens no node, so the browser draws as it does with no request, in software on a machine with no card; $TONGS_BROWSER_GPU wins; macOS and Windows are not asked either way",
        ),
        (
            "sandbox",
            "work-folder or off: work-folder lets a command the model runs write only in the work folder and the session's temp folder ($TMPDIR), in tongs chat and in tongs run PROMPT; reads, the network, MCP servers and your own `!` lines are not confined; without the key it is on where this machine can enforce it, and where it cannot the chat and the run start and say so, while a `work-folder` written here runs no command there; off confines nothing. A `work-folder` written here also ends tongs run PROMPT, and tongs run -p and --script (which have no tools to confine), before the first model turn where this machine cannot enforce it, or where on Linux the run's folder holds tongs's own config file or state directory (exit 78)",
        ),
        (
            "max_turns",
            "a whole number of turns, 1 or more: the most model turns `tongs run PROMPT` takes before it stops as turn_limit (exit 79); --max-turns wins; the harness's own limit when it says nothing; the chat has no such bound",
        ),
        (
            "timeout",
            "a whole number of seconds, 1 or more: stop `tongs run PROMPT` after this long, counted from its first request (exit 81); --timeout wins; no bound when it says nothing",
        ),
        (
            "idle_timeout",
            "a whole number of seconds, 1 or more: how long a stream that began may say nothing between two pieces before tongs stops the request and sends it again under the retry rule (a `waiting` row; the retries end as exit 75 when the server stays silent); `tongs run PROMPT --idle-timeout` wins; 300 when it says nothing; the wait before the first piece is not under it",
        ),
        (
            "shell_env",
            "an array of environment variable names: the variables of tongs's own environment that the commands the model runs with shell and the MCP servers are given besides the default seven (PATH, HOME, LANG, LC_ALL, TERM, TMPDIR and USER; PATH, PATHEXT, SYSTEMROOT, COMSPEC, TEMP, TMP and USERPROFILE on Windows), for tongs chat and tongs run PROMPT; `--shell-env NAME` adds one for a command. Names only: no value is written here, in a journal or in a note, and a name that is not set is skipped and said once",
        ),
        (
            "add_dirs",
            "an array of folders, each `PATH` or `PATH:ro`: the folders the file tools may read, list and search beside the work folder, and write and edit in unless the path ends in `:ro`, for tongs chat and tongs run PROMPT; `--add-dir PATH` adds one for a command, and the two add up; a relative path starts at the work folder; the folder is recorded in each session started with it, so a saved session is granted the same again; a shell command is held to the writable ones by the sandbox",
        ),
        (
            "checks",
            "an object of file extensions to the command that parses files of that kind, for tongs chat and tongs run PROMPT: after a write or an edit tongs reads the file with a built-in scan of brackets, strings and comments, and, when the command is on this machine, runs it on the file (the path is added after its last word) and puts what it says in the tool's result; a command runs for two seconds at most, with the environment and the sandbox of the model's shell commands, and is never installed. The built-in rows (node --check for .js, .mjs, .cjs and the scripts of .html, a Python compile for .py, sh -n for .sh, bash -n for .bash) are the default; a row written here replaces one, and an empty array takes a built-in row away, so the built-in scan alone reads that kind; the file is read as `path:LINE: message` lines",
        ),
        (
            "stop_checks",
            "an array of checks tongs runs before a model's turn ends, for tongs chat and tongs run PROMPT, each an object with the keys of a stop check below: when a file the row's `when` glob names is written, edited or moved, tongs runs the row's command with sh -c before it accepts the end of the model's turn, under the sandbox, the environment and the permission of a shell call (mode all, or an allow rule such as shell(cargo check); in ask and edits a row no rule allows is not run and is said as not checked), for `timeout` seconds (120 when absent, 600 at most), and hands a non-zero exit back to the model at most twice in your turn; a row is due when a file its glob names changed since the last check or any shell command or MCP call of the model's ran, so after a shell call every named check runs",
        ),
        (
            "hooks",
            "\"off\", or an object mapping lifecycle events (`session_start`, `user_prompt`, `pre_tool`, `post_tool`, `stop`, `pre_compact`, `session_end`, `notify`) to arrays of hook objects (keys of a hook below), for tongs chat and tongs run PROMPT: runs configured commands at lifecycle boundaries with structured JSON on stdin and stdout; --no-hooks turns them off for one command",
        ),
        (
            "trusted_project_hooks",
            "an object mapping canonical repository folder paths to `{\"sha256\": \"<64-hex>\", \"trusted\": true|false}`: remembers your trust decision for repository hook files (`.tongs/hooks.json` or compatible read-only files), managed by the startup prompt and `/hooks trust` or `/hooks untrust`; any change to a hooks file changes its SHA-256 and asks again",
        ),
        (
            "effort",
            "off, low, medium, high, xhigh or max: how much the model is asked to reason, for tongs chat and tongs run PROMPT, sent the way the engine's `effort_field` says; it applies to an engine that declares it takes the value (the engine's own `effort` wins over this one, and `--effort` over both); a value the engine does not declare is refused by name when the session starts, never dropped",
        ),
        (
            "ask_budget",
            "on (the default) or off, for tongs chat and tongs run PROMPT (not tongs run -p, --script or tongs config): on lets a start that has no other word on whether its server takes a thinking budget (the engine's entry declares no `effort_field`, the server's /props declares none and no fact is kept for the engine) ask it once, by one request of one answer token that carries `reasoning_budget`, before the first turn, and keep what the answer says for the engine (accepted: a budget of the engine's default is sent from then on, which a server that ignores the field takes with no effect; refused with 400 or 422: none is sent, and it is not asked again; any other answer or none keeps nothing and sends none); off makes no such request and sends a budget only where something else says the server takes one; $TONGS_ASK_BUDGET wins",
        ),
        (
            "show",
            "what the chat and the run's summary show, with the keys below; every key is optional and without them everything is shown; a refusal, an error, an approval, the sandbox state and a wait before a retry are never a choice here",
        ),
    ],
};

/// The `show` object: one key for each choice of [`ShowKey`], written as the table says.
pub(crate) const SHOW: Shape = Shape {
    of: "show",
    keys: ShowKey::TABLE,
};

/// The `permissions` object.
pub(crate) const PERMISSIONS: Shape = Shape {
    of: "permissions",
    keys: &[
        (
            "allow",
            "an array of rules; a call one of them matches runs without asking (unless a deny rule or plan mode refuses it first)",
        ),
        (
            "deny",
            "an array of rules; a call one of them matches is refused, and the model is told which rule",
        ),
        (
            "frozen",
            "an array of globs of paths relative to the work folder (`tests/**`, `*.lock`): a write, an edit or a move touching a matching path asks one-shot as `protected: frozen path` in every mode including `all` (in `tongs run PROMPT`, refused to the model as `frozen: <path> is read-only in this run` while the run continues, counted under `refusals: frozen N`); a `!` before a glob carves a path out, the last match wins, and --freeze GLOB adds globs after these",
        ),
    ],
};

/// The keys of an engine entry: one row per key, generating both [`EngineKey`] and [`ENGINE`] so the parser,
/// `--help`, `docs/config.md`, and `tongs config get|set|unset` all read one table.
macro_rules! engine_keys {
    ($($variant:ident: $word:literal, $about:literal;)+) => {
        /// One key of an engine's entry under `engines.NAME`, one variant per row of [`ENGINE`].
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum EngineKey {
            $($variant,)+
        }

        const ENGINE_KEYS: usize = [$($word),+].len();

        impl EngineKey {
            /// Every key of an engine, in the order [`ENGINE`] lists them.
            pub(crate) const ALL: [Self; ENGINE_KEYS] = [$(Self::$variant),+];

            /// The word the key is written with in an engine's entry.
            pub(crate) const fn word(self) -> &'static str {
                match self {
                    $(Self::$variant => $word,)+
                }
            }

            /// The key `word` names, when it names one.
            pub(crate) fn parse(word: &str) -> Option<Self> {
                Self::ALL.into_iter().find(|key| key.word() == word)
            }
        }

        /// One entry of `engines`.
        pub(crate) const ENGINE: Shape = Shape {
            of: "an engine",
            keys: &[$(($word, $about)),+],
        };
    };
}

engine_keys! {
    Endpoint: "endpoint", "the server's address, as --endpoint";
    Model: "model", "the model to ask for, as --model";
    Reuse: "reuse", "the reuse fact, as --reuse; llama-server and bloomery-serve both want live-append:1";
    Exclusive: "exclusive", "true when tongs is the server's only client, as --exclusive; llama-server and bloomery-serve both want it, or a request below its floor is unknown and not missed";
    KeyEnv: "key_env", "the variable that holds the bearer key, as --key-env; the key itself is never in the file";
    Context: "context", "the server's context window in tokens (a whole number from 1 to 1000000000), for tongs chat and tongs run PROMPT: tongs chat shows how full the context is and lets either compact on its own; with none written, tongs chat reads it from the server's /props (llama-server and bloomery-serve both report it) and says where the number came from, while a tongs run PROMPT compacts by itself only with a window written here; a window written here that differs from the server's is shown by name, and this one is used; with neither, the chat shows the count alone and nothing compacts on its own";
    CompactAt: "compact_at", "the share of `context` (a whole number from 1 to 99, in percent) at which tongs chat compacts on its own between turns, and tongs run PROMPT after a whole answer, or \"off\"; 75 when it says nothing; needs `context`";
    Reasoning: "reasoning", "send (the default) or drop: whether a model's reasoning text goes back to the server with the answer it came in, for sessions started on this engine; drop is for a server that refuses the field (a session keeps the rule it started with)";
    Effort: "effort", "off, low, medium, high, xhigh or max: what this engine's requests ask for when `--effort` says none; wins over the top-level `effort`; must be a value the engine declares it takes (`effort_field`, and for a level `effort_levels`)";
    EffortLevels: "effort_levels", "an array of the words low, medium, high, xhigh and max: the values of `reasoning_effort` this server is known to take, which only the person who set the engine up can say (no server is asked); read when `effort_field` is reasoning_effort, and with none listed a level is refused by name";
    EffortField: "effort_field", "reasoning_effort, thinking, template_kwargs or reasoning_budget: how this server takes an effort, declared and never guessed from the address: reasoning_effort sends the request field of that name for each level in `effort_levels`; thinking sends `\"thinking\":{\"type\":\"disabled\"}` for `off`; template_kwargs writes `{\"enable_thinking\":false}` as the session's render settings (`chat_template_kwargs`) for `off`, in the first header, so only a session's start can ask for it; reasoning_budget sends the request field of that name, a count of tokens of thinking for each level (`effort_budgets`, and `-1` for no cap), and takes `off` as template_kwargs does; with none declared `--effort` is refused by name, unless the server's own /props declares reasoning_budget as request at the start, or the engine's kept facts say it takes a budget (`tongs doctor --save` of such a server, or the one request a start made, see `ask_budget`), which reads as reasoning_budget where the entry declares no field (and with none of those the start asks the server once, and where that settles nothing no budget is sent and the start says so once); and an engine that takes reasoning_budget and has no effort set is asked for `medium`";
    EffortBudgets: "effort_budgets", "an object of the levels low, medium, high, xhigh and max, each a whole number of tokens of thinking from 0, or -1 for no cap: the thinking budget each level asks for, over the defaults (low 1024, medium 4096, high 16384, xhigh 32768, max -1); the merged table must rise with the level, -1 counting above every number and only for the last; read when `effort_field` is reasoning_budget (or `budget_field` is set), and refused by name where it is not";
    BudgetField: "budget_field", "the JSON request field name that carries a thinking budget on the wire (1 to 64 ASCII letters, digits, `_` or `-`, not a reserved request key; `reasoning_budget` when absent): set for a server that reads another name (for example `reasoning_budget_tokens` for Strata); accepted when `effort_field` is reasoning_budget or omitted (omitted reads as taking a thinking budget under this field), and refused by name when `effort_field` is another";
    Vision: "vision", "true when the server takes images, false when it does not (then no image is sent to it); a server that declares it (llama-server and bloomery do, at /props) is believed over true, and false here wins over its declaration; with none, no image is sent and the read tool says how to set this";
}

/// The `effort_budgets` object of an engine: one key for each level, in the order of the levels.
pub(crate) const EFFORT_BUDGETS: Shape = Shape {
    of: "effort_budgets",
    keys: &[
        ("low", "the tokens of thinking `low` asks for"),
        ("medium", "the tokens of thinking `medium` asks for"),
        ("high", "the tokens of thinking `high` asks for"),
        ("xhigh", "the tokens of thinking `xhigh` asks for"),
        (
            "max",
            "the tokens of thinking `max` asks for; -1 for no cap",
        ),
    ],
};

/// One entry of `mcpServers`: the fields other harnesses' MCP configs use for a server tongs starts.
pub(crate) const MCP_SERVER: Shape = Shape {
    of: "an MCP server",
    keys: &[
        ("command", "the program to start (required)"),
        ("args", "an array of strings, passed to it"),
        (
            "env",
            "an object of variable names and the values it is started with; `tongs config` shows the names only",
        ),
    ],
};

/// The longest name.
// PIN(2026-12-10): design value; a name is typed after `--engine` and is one word in a `tongs config` line.
const NAME_LEN: usize = 64;

/// Why a name is refused, as a refusal finishes the sentence `<key> …`.
const NAME_RULE: &str = "is not a name: use 1 to 64 letters, digits, `-` or `_`";

/// The longest name of an MCP server.
// PIN(2026-12-10): lead's rule; the name becomes part of a tool name, so it has no `-` and stays short.
const SERVER_NAME_LEN: usize = 32;

/// Why a server's name is refused, as a refusal finishes the sentence `<key> …`.
const SERVER_NAME_RULE: &str = "is not a server name: use 1 to 32 lowercase letters, digits or `_` (a name becomes part of a tool name, so no `-`)";

/// `text` as the name of an MCP server: 1 to 32 of `a`-`z`, `0`-`9` and `_`. The rule is written here and nowhere
/// else, so the core's server-name type can take its place.
///
/// # Errors
///
/// The rule, as a refusal finishes its sentence.
fn mcp_server_name(text: &str) -> Result<String, &'static str> {
    let fits = (1..=SERVER_NAME_LEN).contains(&text.chars().count())
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if fits {
        Ok(text.to_owned())
    } else {
        Err(SERVER_NAME_RULE)
    }
}

/// What an engine is called: 1 to 64 letters, digits, `-` or `_`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Name(String);

impl Name {
    /// `text` as a name.
    ///
    /// # Errors
    ///
    /// What is wrong with `text`, as a refusal finishes its sentence.
    pub(crate) fn new(text: &str) -> Result<Self, &'static str> {
        let fits = (1..=NAME_LEN).contains(&text.chars().count())
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if fits {
            Ok(Self(text.to_owned()))
        } else {
            Err(NAME_RULE)
        }
    }

    /// The name as typed.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for Name {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One entry of `engines`: the fields `--endpoint`, `--model`, `--reuse`, `--exclusive` and `--key-env` give, and the
/// four the file alone gives: the context window, when to compact, whether reasoning goes back and whether the server
/// takes images.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Engine {
    pub(crate) endpoint: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<String>,
    pub(crate) exclusive: bool,
    /// The variable that holds the bearer key; the key itself is never in the file.
    pub(crate) key_env: Option<String>,
    /// The server's context window in tokens, as the file says it; no engine reports it on the wire the harness reads, so
    /// it is never guessed.
    pub(crate) context: Option<u64>,
    /// When the chat compacts on its own, as the file says it; `None` when the file says nothing.
    pub(crate) compact_at: Option<CompactAt>,
    /// Whether reasoning goes back to the server, as the file says it; `None` when the file says nothing, which is
    /// `send`.
    pub(crate) reasoning: Option<ReasoningRule>,
    /// Whether the server takes images, as the file says it; `None` when the file says nothing. The session decides its
    /// sight from this and from what the server declares.
    pub(crate) vision: Option<bool>,
    /// This engine's own `effort`, as the file says it.
    pub(crate) effort: Option<Effort>,
    /// How the engine takes an effort, as the file declares it.
    pub(crate) effort_field: Option<EffortField>,
    /// The levels of `reasoning_effort` the engine is declared to take, in the order the file lists them; none when it
    /// lists none.
    pub(crate) effort_levels: Vec<ReasoningEffort>,
    /// The tokens each level asks for when the engine takes a thinking budget: the file's `effort_budgets`
    /// merged over the defaults and checked as a whole; `None` when the entry gives none.
    pub(crate) effort_budgets: Option<Budgets>,
    /// The JSON field name that carries a thinking budget on the wire when not the default (`reasoning_budget`).
    pub(crate) budget_field: Option<BudgetField>,
}

/// `budgets` as `level=tokens` pairs, comma-separated, lowest level first: the form `tongs config` and `tongs config
/// get engines.NAME.effort_budgets` print and `tongs config set` takes back.
pub(crate) fn budget_pairs(budgets: Budgets) -> String {
    ReasoningEffort::ALL
        .iter()
        .map(|level| format!("{}={}", level.word(), budgets.of(*level).wire()))
        .collect::<Vec<_>>()
        .join(",")
}

impl Engine {
    /// The printed value of `key` on this engine and whether the entry itself sets it (rather than a default holding).
    pub(crate) fn value(&self, key: EngineKey) -> (String, bool) {
        let optional = |text: Option<&str>| {
            text.map_or_else(|| ("-".to_owned(), false), |value| (value.to_owned(), true))
        };
        match key {
            EngineKey::Endpoint => optional(self.endpoint.as_deref()),
            EngineKey::Model => optional(self.model.as_deref()),
            EngineKey::Reuse => optional(self.reuse.as_deref()),
            EngineKey::Exclusive => (self.exclusive.to_string(), self.exclusive),
            EngineKey::KeyEnv => optional(self.key_env.as_deref()),
            EngineKey::Context => self.context.map_or_else(
                || ("-".to_owned(), false),
                |tokens| (tokens.to_string(), true),
            ),
            EngineKey::CompactAt => self.compact_at.map_or_else(
                || (CompactAt::DEFAULT.words(), false),
                |share| (share.words(), true),
            ),
            EngineKey::Reasoning => self.reasoning.map_or_else(
                || (ReasoningRule::default().word().to_owned(), false),
                |rule| (rule.word().to_owned(), true),
            ),
            EngineKey::Effort => self.effort.map_or_else(
                || ("-".to_owned(), false),
                |effort| (effort.word().to_owned(), true),
            ),
            EngineKey::EffortLevels => {
                if self.effort_levels.is_empty() {
                    ("-".to_owned(), false)
                } else {
                    let levels = self
                        .effort_levels
                        .iter()
                        .map(|level| level.word())
                        .collect::<Vec<_>>()
                        .join(",");
                    (levels, true)
                }
            }
            EngineKey::EffortField => self.effort_field.map_or_else(
                || ("-".to_owned(), false),
                |field| (field.word().to_owned(), true),
            ),
            EngineKey::EffortBudgets => match self.effort_budgets {
                Some(budgets) => (budget_pairs(budgets), true),
                None if self.effort_field == Some(EffortField::ReasoningBudget)
                    || self.budget_field.is_some() =>
                {
                    (budget_pairs(Budgets::standard()), false)
                }
                None => ("-".to_owned(), false),
            },
            EngineKey::BudgetField => match self.budget_field.as_ref() {
                Some(field) => (field.as_str().to_owned(), true),
                None if self.effort_field == Some(EffortField::ReasoningBudget) => {
                    (BudgetField::DEFAULT.to_owned(), false)
                }
                None => ("-".to_owned(), false),
            },
            EngineKey::Vision => self
                .vision
                .map_or_else(|| ("-".to_owned(), false), |flag| (flag.to_string(), true)),
        }
    }

    /// The printed value of `effort_budgets.<level>` on this engine and whether the entry's `effort_budgets` table sets it.
    pub(crate) fn budget_value(&self, level: ReasoningEffort) -> (String, bool) {
        match self.effort_budgets {
            Some(budgets) => (budgets.of(level).wire().to_string(), true),
            None if self.effort_field == Some(EffortField::ReasoningBudget)
                || self.budget_field.is_some() =>
            {
                (Budgets::standard().of(level).wire().to_string(), false)
            }
            None => ("-".to_owned(), false),
        }
    }
}

/// The largest context window the file may name, in tokens: a typo's guard (a count with an extra digit), not a claim
/// about any server.
// PIN(2026-12-11): design value; a whole number of tokens a person types, far above any window a server offers today.
pub(crate) const CONTEXT_MAX: u64 = 1_000_000_000;

/// What an engine's `compact_at` says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompactAt {
    /// Compact between turns once the last request's prompt is at least this share of the window.
    Percent(Percent),
    /// Never on its own: only `/compact` compacts.
    Off,
}

impl Default for CompactAt {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl CompactAt {
    /// The share the chat compacts at when the file says nothing: [`Percent::DEFAULT`].
    pub(crate) const DEFAULT: Self = Self::Percent(Percent::DEFAULT);

    /// The words the setting is printed and read as: the percent as a number, or `off`.
    pub(crate) fn words(self) -> String {
        match self {
            Self::Percent(percent) => percent.get().to_string(),
            Self::Off => "off".to_owned(),
        }
    }
}

/// The `hooks` object: lifecycle event names mapped to arrays of hooks.
pub(crate) const HOOKS: Shape = Shape {
    of: "hooks",
    keys: &[
        (
            "session_start",
            "hooks run when a new, resumed or freshly compacted session starts its turn",
        ),
        (
            "user_prompt",
            "hooks run before a user prompt enters the journal; may add context or block",
        ),
        (
            "pre_tool",
            "hooks run after a tool call is planned and before the approval gate; may deny, force an ask, or pass (never widen admission)",
        ),
        (
            "post_tool",
            "hooks run after a tool call finishes; may attach bounded feedback for the model",
        ),
        (
            "stop",
            "hooks run before a model turn ends; may send the model back at most twice per run",
        ),
        (
            "pre_compact",
            "hooks run before a compaction summary request is built; may append a bounded instruction line",
        ),
        (
            "session_end",
            "hooks run when a session closes; observe only",
        ),
        (
            "notify",
            "hooks run detached when tongs starts waiting for the person (approval, question, unfocused turn end, headless run end); observe only, output ignored, default 5 s timeout",
        ),
    ],
};

/// One entry of a `hooks.<event>` array, written as the table says.
pub(crate) const HOOK: Shape = Shape {
    of: "a hook",
    keys: &[
        (
            "name",
            "what rows and events call the hook by: 1 to 32 characters with no control characters; defaults to `<event>[<index>]`",
        ),
        (
            "matcher",
            "only on `pre_tool` and `post_tool`: a tool rule in the same grammar as `permissions` (or `*` for every tool); omitted matches every tool",
        ),
        (
            "command",
            "an array of strings, program first then arguments (required); started directly with no shell",
        ),
        (
            "timeout",
            "a whole number of seconds, 1 to 60, the hook may run before its process group is ended; 10 when absent (5 for `notify`)",
        ),
        (
            "env",
            "an object of variable names and values passed beside tongs's allow-listed environment; `tongs config` shows the names only",
        ),
    ],
};

/// What the config file's `hooks` key says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum HooksConfig {
    /// Key omitted in the file (zero hooks).
    #[default]
    Absent,
    /// Explicitly disabled via `"hooks": "off"`.
    Off,
    /// Configured hooks in lifecycle-event and config array order.
    Enabled(Vec<HookSpec>),
}

/// A row of `stop_checks`, written as the table says.
pub(crate) const STOP_CHECK: Shape = Shape {
    of: "a stop check",
    keys: &[
        (
            "name",
            "what a line and a note call the check by: 1 to 32 of letters, digits, `_` and `-`, once in the file (required)",
        ),
        (
            "command",
            "the command tongs runs with sh -c in the work folder (required)",
        ),
        (
            "when",
            "a glob of the files whose change makes the check due, relative to the work folder, as grep takes its glob: src/**, **/*.rs, Cargo.toml (required)",
        ),
        (
            "timeout",
            "a whole number of seconds, 1 to 600, the command may run before it is ended; 120 when absent",
        ),
    ],
};

/// One entry of `mcpServers`, as `tongs-core`'s MCP client is handed it (`crate::mcp`).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct McpServer {
    /// Checked by [`mcp_server_name`].
    pub(crate) name: String,
    /// The program to start.
    pub(crate) command: String,
    pub(crate) args: Vec<String>,
    /// The variables the program is started with, by name.
    pub(crate) env: Vec<(String, String)>,
}

impl fmt::Debug for McpServer {
    /// The names of the variables and not their values: a server's `env` is where its token goes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.env.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("McpServer")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args.len())
            .field("env", &names)
            .finish()
    }
}

/// What the file's top-level keys that are one fixed word and have no flag say: `memory`, `overview`, `todo`,
/// `ask_budget` and `browser_gpu` (`on` or `off`) and `todo_nudge` (`off` or `once`); `None` where the file says nothing.
struct Switches {
    memory: Option<Memory>,
    skills: Option<Skills>,
    overview: Option<Overview>,
    todo: Option<TodoListing>,
    todo_nudge: Option<TodoNudge>,
    ask_budget: Option<AskBudget>,
    browser_gpu: Option<BrowserGpu>,
}

/// The file's values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct File {
    /// The engine used when none is named and no server is given by hand.
    pub(crate) default: Option<Name>,
    pub(crate) engines: BTreeMap<Name, Engine>,
    /// Sorted by name.
    pub(crate) mcp_servers: Vec<McpServer>,
    /// The allow and deny rules, parsed; none when the file says nothing.
    pub(crate) rules: Rules,
    /// The globs of `permissions.frozen`, each as written; none when the file says nothing.
    pub(crate) frozen: Vec<String>,
    /// The `system` setting; `None` when the file says nothing, which is the default text.
    pub(crate) system: Option<system::Source>,
    /// The `language` setting; `None` when the file says nothing, which adds no sentence to the system text.
    pub(crate) language: Option<Language>,
    pub(crate) theme: Option<String>,
    pub(crate) reduced_motion: bool,
    /// How the chat calls the person back; `None` when the file says nothing, which is the bell.
    pub(crate) notify: Option<Notify>,
    /// How the chat asks its terminal about the keyboard protocol; `None` when the file says nothing, which is
    /// [`KeyboardProbe::DEFAULT`].
    pub(crate) keyboard_probe: Option<KeyboardProbe>,
    /// Whether the chat keeps the prompts sent; `None` when the file says nothing, which is on.
    pub(crate) history: Option<History>,
    /// Whether sessions read and save notes; `None` when the file says nothing, which is on.
    pub(crate) memory: Option<Memory>,
    /// Whether sessions load Agent Skills; `None` when the file says nothing, which is on.
    pub(crate) skills: Option<Skills>,
    /// Whether a new session's place note shows the work folder's top level; `None` when the file says nothing, which is
    /// on.
    pub(crate) overview: Option<Overview>,
    /// Whether a new session lists the `todo` tool; `None` when the file says nothing, which is on.
    pub(crate) todo: Option<TodoListing>,
    /// Whether a run the model ends with todo items left asks it once more; `None` when the file says nothing, which is
    /// off.
    pub(crate) todo_nudge: Option<TodoNudge>,
    /// Whether the harness opens changed pages before a turn ends; `None` when the file says nothing, which is on.
    pub(crate) page_check: Option<PageCheck>,
    /// The browser program pages open in, as the file wrote it; `None` when it says nothing, and tongs looks for one.
    pub(crate) browser: Option<String>,
    /// Whether a start may ask its server whether it takes a thinking budget; `None` when the file says nothing, which is on.
    pub(crate) ask_budget: Option<AskBudget>,
    /// Whether the page tool's browser is asked for the graphics card; `None` when the file says nothing, which is the
    /// default (`browser_gpu::DEFAULT`).
    pub(crate) browser_gpu: Option<BrowserGpu>,
    /// How far the model's shell commands are confined; `None` when the file says nothing, which is on where the machine
    /// can enforce it.
    pub(crate) sandbox: Option<Sandbox>,
    /// The most model turns of `tongs run PROMPT`, as the file says it; `None` when it says nothing.
    pub(crate) max_turns: Option<NonZeroU32>,
    /// The bound of `tongs run PROMPT` in seconds, as the file says it; `None` when it says nothing.
    pub(crate) timeout: Option<NonZeroU64>,
    /// How long a stream that began may say nothing, in seconds, as the file says it; `None` when it says nothing.
    pub(crate) idle_timeout: Option<NonZeroU64>,
    /// The choices of `show` the file makes, each with the words it wrote it as, in the order [`ShowKey::ALL`] lists them;
    /// a key the file does not make is not here and keeps its default.
    pub(crate) show: Vec<(ShowKey, String)>,
    /// The names of the variables `shell` and the MCP servers are given besides the default ones; none when the file says
    /// nothing.
    pub(crate) shell_env: Vec<String>,
    /// The `effort` every engine without its own is asked for; none when the file says nothing.
    pub(crate) effort: Option<Effort>,
    /// The folders granted beside the work folder; none when the file says nothing.
    pub(crate) add_dirs: Vec<AddDir>,
    /// The parsers the file adds to the built-in ones, or takes away; none when the file says nothing.
    pub(crate) checks: CheckTable,
    /// The checks the harness runs before it accepts the end of a turn (design §7.10); none when the file says nothing.
    pub(crate) stop_checks: StopChecks,
    /// User-configured lifecycle hooks; absent when the file says nothing.
    pub(crate) hooks: HooksConfig,
    /// Per-folder trust decisions for repository hook files, keyed by canonical folder path.
    pub(crate) trusted_project_hooks: BTreeMap<String, TrustedProjectHook>,
}

/// One persisted trust decision for a repository's hooks file under `trusted_project_hooks`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrustedProjectHook {
    /// Lowercase 64-character hex SHA-256 digest of the hooks file at decision time.
    pub(crate) sha256: String,
    /// Whether the person trusted (`true`) or declined (`false`) this file hash.
    pub(crate) trusted: bool,
}

/// Normalizes a 64-character ASCII hex SHA-256 digest to lowercase; returns `None` if malformed.
pub(crate) fn normalize_sha256(raw: &str) -> Option<String> {
    if raw.len() == 64 && raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(raw.to_ascii_lowercase())
    } else {
        None
    }
}

/// One entry of `trusted_project_hooks`.
const TRUSTED_PROJECT_HOOK: Shape = Shape {
    of: "a trusted_project_hooks entry",
    keys: &[
        (
            "sha256",
            "the 64-character hex SHA-256 digest of the repository hooks file",
        ),
        (
            "trusted",
            "true when trusted at this digest, false when declined",
        ),
    ],
};

impl File {
    /// The values of the file `path` that holds `text`.
    ///
    /// # Errors
    ///
    /// [`Error::Json`] for text that is not one JSON object's worth, a repeated key included; then, in the order
    /// `engines`, `default`, `mcpServers`, `permissions`, `system`, `language`, `theme`, `reduced_motion`, `notify`, `keyboard_probe`, `history`, `memory`, `overview`, `todo`, `todo_nudge`, `ask_budget`, `browser_gpu`, `sandbox`, `max_turns`, `timeout`, `show`, `shell_env`, `effort`, `add_dirs`, `checks`, the first key that is unknown, of the wrong
    /// type or with an unusable value, and a `default` that names no engine.
    pub(crate) fn parse(text: &str, path: &Path) -> Result<Self, Error> {
        // A byte order mark is what some Windows editors put before UTF-8 text.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let value = json::parse(text).map_err(|error| Error::Json {
            path: path.to_path_buf(),
            error,
        })?;
        Reader { path }.file(&value)
    }
}

/// A key's place in the file as a person writes it: `engines.zai.endpoint`, `mcpServers.files.args[1]`.
#[derive(Clone, Debug)]
struct Key(String);

impl Key {
    const fn root() -> Self {
        Self(String::new())
    }

    fn child(&self, name: &str) -> Self {
        if self.0.is_empty() {
            Self(name.to_owned())
        } else {
            Self(format!("{}.{name}", self.0))
        }
    }

    fn item(&self, index: usize) -> Self {
        Self(format!("{}[{index}]", self.0))
    }
}

/// What kind of value `value` is, as a refusal says it.
const fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Walks a [`Value`] for the file at `path`.
struct Reader<'a> {
    path: &'a Path,
}

impl Reader<'_> {
    fn wrong(&self, key: &Key, wanted: &'static str, found: &Value) -> Error {
        Error::WrongType {
            path: self.path.to_path_buf(),
            key: key.0.clone(),
            wanted,
            found: kind(found),
        }
    }

    fn bad(&self, key: &Key, why: &'static str) -> Error {
        Error::BadValue {
            path: self.path.to_path_buf(),
            key: key.0.clone(),
            why,
        }
    }

    /// The object at `key` whose keys are all in `shape`.
    fn object<'v>(
        &self,
        value: &'v Value,
        key: &Key,
        shape: &'static Shape,
    ) -> Result<&'v Map<String, Value>, Error> {
        let map = self.members(value, key)?;
        match map.keys().find(|name| !shape.has(name)) {
            Some(unknown) => Err(Error::UnknownKey {
                path: self.path.to_path_buf(),
                key: key.child(unknown).0,
                shape,
            }),
            None => Ok(map),
        }
    }

    /// The object at `key`, whatever its keys.
    fn members<'v>(&self, value: &'v Value, key: &Key) -> Result<&'v Map<String, Value>, Error> {
        let Value::Object(map) = value else {
            return Err(self.wrong(key, "an object", value));
        };
        Ok(map)
    }

    /// A string that is not empty and holds no control character, so it is one line wherever it is shown.
    fn text(&self, value: &Value, key: &Key) -> Result<String, Error> {
        let Value::String(text) = value else {
            return Err(self.wrong(key, "a string", value));
        };
        if text.trim().is_empty() {
            return Err(self.bad(key, "is empty"));
        }
        if text.chars().any(char::is_control) {
            return Err(self.bad(key, "holds a control character"));
        }
        Ok(text.clone())
    }

    /// Any string: what a program is handed is not tongs's to judge.
    fn argument(&self, value: &Value, key: &Key) -> Result<String, Error> {
        let Value::String(text) = value else {
            return Err(self.wrong(key, "a string", value));
        };
        Ok(text.clone())
    }

    fn flag(&self, value: &Value, key: &Key) -> Result<bool, Error> {
        let Value::Bool(flag) = value else {
            return Err(self.wrong(key, "true or false", value));
        };
        Ok(*flag)
    }

    /// The string at `name` of `map`, when there is one.
    /// The top-level `name`, `on` or `off` as `word` reads it; `None` when the file says nothing. Another word is refused
    /// by key path.
    fn on_off<T>(
        &self,
        map: &Map<String, Value>,
        name: &str,
        parent: &Key,
        word: fn(&str) -> Option<T>,
    ) -> Result<Option<T>, Error> {
        self.worded(map, name, parent, word, "is not on or off")
    }

    /// The string at top-level `name` as `word` reads it; `None` when the file says nothing, and a word `word` does not
    /// read refused by key path with `not`.
    fn worded<T>(
        &self,
        map: &Map<String, Value>,
        name: &str,
        parent: &Key,
        word: fn(&str) -> Option<T>,
        not: &'static str,
    ) -> Result<Option<T>, Error> {
        self.optional_text(map, name, parent)?
            .map(|text| word(&text).ok_or_else(|| self.bad(&parent.child(name), not)))
            .transpose()
    }

    fn optional_text(
        &self,
        map: &Map<String, Value>,
        name: &str,
        parent: &Key,
    ) -> Result<Option<String>, Error> {
        map.get(name)
            .map(|value| self.text(value, &parent.child(name)))
            .transpose()
    }

    /// The members of the object at `key`, each under a name that `rule` accepts.
    fn named<'v, N>(
        &self,
        value: &'v Value,
        key: &Key,
        rule: impl Fn(&str) -> Result<N, &'static str>,
    ) -> Result<Vec<(N, Key, &'v Value)>, Error> {
        self.members(value, key)?
            .iter()
            .map(|(name, member)| {
                let at = key.child(name);
                let name = rule(name).map_err(|why| self.bad(&at, why))?;
                Ok((name, at, member))
            })
            .collect()
    }

    fn file(&self, root: &Value) -> Result<File, Error> {
        let root_key = Key::root();
        let map = self.object(root, &root_key, &TOP)?;
        let engines = match map.get("engines") {
            Some(value) => self.engines(value, &root_key.child("engines"))?,
            None => BTreeMap::new(),
        };
        let default = map
            .get("default")
            .map(|value| self.default(value, &root_key.child("default"), &engines))
            .transpose()?;
        let mcp_servers = match map.get("mcpServers") {
            Some(value) => self.mcp_servers(value, &root_key.child("mcpServers"))?,
            None => Vec::new(),
        };
        let (rules, frozen) = match map.get("permissions") {
            Some(value) => self.permissions(value, &root_key.child("permissions"))?,
            None => (Rules::none(), Vec::new()),
        };
        let (system, language) = self.system_text(map, &root_key)?;
        let theme = self.optional_text(map, "theme", &root_key)?;
        let reduced_motion = map
            .get("reduced_motion")
            .map(|value| self.flag(value, &root_key.child("reduced_motion")))
            .transpose()?
            .unwrap_or(false);
        let notify = self.optional_word(
            map,
            "notify",
            &root_key,
            Notify::word,
            "is not bell, osc9 or off",
        )?;
        let keyboard_probe = self.keyboard_probe(map, &root_key)?;
        let history =
            self.optional_word(map, "history", &root_key, History::word, "is not on or off")?;
        let switches = self.switches(map, &root_key)?;
        let (page_check, browser) = self.page(map, &root_key)?;
        let sandbox = self.optional_word(
            map,
            "sandbox",
            &root_key,
            Sandbox::parse,
            "is not work-folder or off",
        )?;
        let max_turns = map
            .get("max_turns")
            .map(|value| {
                self.count(value, &root_key.child("max_turns"), |number| {
                    u32::try_from(number).ok().and_then(NonZeroU32::new)
                })
            })
            .transpose()?;
        let timeout = map
            .get("timeout")
            .map(|value| self.count(value, &root_key.child("timeout"), NonZeroU64::new))
            .transpose()?;
        let idle_timeout = map
            .get("idle_timeout")
            .map(|value| self.count(value, &root_key.child("idle_timeout"), NonZeroU64::new))
            .transpose()?;
        let show = match map.get("show") {
            Some(value) => self.show(value, &root_key.child("show"))?,
            None => Vec::new(),
        };
        let shell_env = match map.get("shell_env") {
            Some(value) => self.env_names(value, &root_key.child("shell_env"))?,
            None => Vec::new(),
        };
        let effort = map
            .get("effort")
            .map(|value| self.effort(value, &root_key.child("effort")))
            .transpose()?;
        let add_dirs = match map.get("add_dirs") {
            Some(value) => self.add_dirs(value, &root_key.child("add_dirs"))?,
            None => Vec::new(),
        };
        let checks = match map.get("checks") {
            Some(value) => self.checks(value, &root_key.child("checks"))?,
            None => CheckTable::default(),
        };
        Ok(File {
            default,
            engines,
            mcp_servers,
            rules,
            frozen,
            system,
            language,
            theme,
            reduced_motion,
            notify,
            keyboard_probe,
            history,
            memory: switches.memory,
            skills: switches.skills,
            overview: switches.overview,
            todo: switches.todo,
            todo_nudge: switches.todo_nudge,
            page_check,
            browser,
            ask_budget: switches.ask_budget,
            browser_gpu: switches.browser_gpu,
            sandbox,
            max_turns,
            timeout,
            idle_timeout,
            show,
            shell_env,
            effort,
            add_dirs,
            checks,
            stop_checks: self.opt_stop_checks(map, &root_key)?,
            hooks: self.opt_hooks(map, &root_key)?,
            trusted_project_hooks: self.opt_trusted_project_hooks(map, &root_key)?,
        })
    }

    fn opt_stop_checks(
        &self,
        map: &Map<String, Value>,
        root_key: &Key,
    ) -> Result<StopChecks, Error> {
        match map.get("stop_checks") {
            Some(value) => self.stop_checks(value, &root_key.child("stop_checks")),
            None => Ok(StopChecks::default()),
        }
    }

    fn opt_hooks(&self, map: &Map<String, Value>, root_key: &Key) -> Result<HooksConfig, Error> {
        match map.get("hooks") {
            Some(value) => self.hooks(value, &root_key.child("hooks")),
            None => Ok(HooksConfig::Absent),
        }
    }

    fn opt_trusted_project_hooks(
        &self,
        map: &Map<String, Value>,
        root_key: &Key,
    ) -> Result<BTreeMap<String, TrustedProjectHook>, Error> {
        let Some(value) = map.get("trusted_project_hooks") else {
            return Ok(BTreeMap::new());
        };
        let key = root_key.child("trusted_project_hooks");
        let members = self.members(value, &key)?;
        let mut out = BTreeMap::new();
        for (folder, entry) in members {
            let at = key.child(folder);
            if folder.is_empty() || folder.chars().any(char::is_control) {
                return Err(self.bad(&at, "is not a valid folder path"));
            }
            let row = self.object(entry, &at, &TRUSTED_PROJECT_HOOK)?;
            let raw_hash = match row.get("sha256") {
                Some(v) => self.text(v, &at.child("sha256"))?,
                None => {
                    return Err(Error::MissingKey {
                        path: self.path.to_path_buf(),
                        key: at.child("sha256").0,
                    });
                }
            };
            let Some(sha256) = normalize_sha256(&raw_hash) else {
                return Err(self.bad(
                    &at.child("sha256"),
                    "is not a 64-character hex SHA-256 digest",
                ));
            };
            let trusted = match row.get("trusted") {
                Some(v) => self.flag(v, &at.child("trusted"))?,
                None => {
                    return Err(Error::MissingKey {
                        path: self.path.to_path_buf(),
                        key: at.child("trusted").0,
                    });
                }
            };
            out.insert(folder.clone(), TrustedProjectHook { sha256, trusted });
        }
        Ok(out)
    }

    /// Reads an optional string key and parses it with `parse`, returning `why` when it fails.
    fn optional_word<T>(
        &self,
        map: &Map<String, Value>,
        name: &str,
        root_key: &Key,
        parse: fn(&str) -> Option<T>,
        why: &'static str,
    ) -> Result<Option<T>, Error> {
        self.optional_text(map, name, root_key)?
            .map(|word| parse(&word).ok_or_else(|| self.bad(&root_key.child(name), why)))
            .transpose()
    }

    /// The two keys that decide the system text: `system` (a choice of text, not empty) and `language` (the reply language:
    /// one line of 1 to 40 characters, no control character).
    fn system_text(
        &self,
        map: &Map<String, Value>,
        root_key: &Key,
    ) -> Result<(Option<system::Source>, Option<Language>), Error> {
        let system = self
            .optional_text(map, "system", root_key)?
            .map(|text| {
                system::Source::parse(&text)
                    .map_err(|system::EmptySource| self.bad(&root_key.child("system"), "is empty"))
            })
            .transpose()?;
        let language = self
            .optional_text(map, "language", root_key)?
            .map(|text| {
                Language::parse(&text)
                    .map_err(|refusal| self.bad(&root_key.child("language"), refusal.why()))
            })
            .transpose()?;
        Ok((system, language))
    }

    /// The top-level keys that are one fixed word and have no flag to keep them apart ([`Switches`]); `None` where the
    /// file says nothing.
    fn switches(&self, map: &Map<String, Value>, root_key: &Key) -> Result<Switches, Error> {
        Ok(Switches {
            memory: self.on_off(map, "memory", root_key, Memory::word)?,
            skills: self.on_off(map, "skills", root_key, Skills::word)?,
            overview: self.on_off(map, "overview", root_key, Overview::word)?,
            todo: self.on_off(map, "todo", root_key, TodoListing::word)?,
            todo_nudge: self.worded(
                map,
                "todo_nudge",
                root_key,
                TodoNudge::word,
                "is not off or once",
            )?,
            ask_budget: self.on_off(map, "ask_budget", root_key, AskBudget::word)?,
            browser_gpu: self.on_off(map, "browser_gpu", root_key, BrowserGpu::word)?,
        })
    }

    /// The keys of the page tool and the page check: `page_check` (on or off) and `browser` (a path, not empty).
    fn page(
        &self,
        map: &Map<String, Value>,
        root_key: &Key,
    ) -> Result<(Option<PageCheck>, Option<String>), Error> {
        let page_check = self.optional_text(map, "page_check", root_key)?;
        let page_check = page_check
            .map(|word| {
                PageCheck::word(&word)
                    .ok_or_else(|| self.bad(&root_key.child("page_check"), "is not on or off"))
            })
            .transpose()?;
        let browser = self.optional_text(map, "browser", root_key)?;
        if browser.as_deref().is_some_and(str::is_empty) {
            return Err(self.bad(&root_key.child("browser"), "is empty"));
        }
        Ok((page_check, browser))
    }

    /// A whole number of at least 1, made into `T` by `make` (which refuses 0), or the refusal that names the key.
    fn count<T>(
        &self,
        value: &Value,
        key: &Key,
        make: impl Fn(u64) -> Option<T>,
    ) -> Result<T, Error> {
        let Value::Number(number) = value else {
            return Err(self.wrong(key, "a whole number", value));
        };
        number
            .as_u64()
            .and_then(make)
            .ok_or_else(|| self.bad(key, "is not a whole number of 1 or more"))
    }

    /// The choices of the `show` object at `key`, each as the words the setting is written with. The types are checked
    /// here; whether the words are a value of the choice is [`Show::set`]'s to say, the one place that knows.
    fn show(&self, value: &Value, key: &Key) -> Result<Vec<(ShowKey, String)>, Error> {
        let map = self.object(value, key, &SHOW)?;
        let mut made = Vec::new();
        for choice in ShowKey::ALL {
            let Some(member) = map.get(choice.word()) else {
                continue;
            };
            let at = key.child(choice.word());
            let words = self.show_words(choice, member, &at)?;
            Show::default()
                .set(choice, &words)
                .map_err(|why| self.bad(&at, why))?;
            made.push((choice, words));
        }
        Ok(made)
    }

    /// The words a `show` member is written with: a boolean for a row, a word for `thinking` (or the boolean an older
    /// file wrote), and for `speed` a string or an array of strings (joined by commas, which is how a list is typed in
    /// the chat). A string is `all` or `off`: a list is never a string.
    fn show_words(&self, choice: ShowKey, value: &Value, key: &Key) -> Result<String, Error> {
        match (choice.form(), value) {
            (Form::Parts, Value::String(word)) if matches!(word.as_str(), "all" | "off") => {
                Ok(word.clone())
            }
            (Form::Parts, Value::String(_)) => Err(self.bad(
                key,
                "is a word that is neither all nor off: a list of parts is an array, [\"decode\", \"prompt\"]",
            )),
            (Form::Parts, Value::Array(items)) => {
                if items.is_empty() {
                    return Err(self.bad(key, "is an empty list: write \"off\" for none"));
                }
                let words: Vec<String> = items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| self.argument(item, &key.item(index)))
                    .collect::<Result<_, _>>()?;
                Ok(words.join(","))
            }
            (Form::Parts, other) => {
                Err(self.wrong(key, "a string or an array of strings", other))
            }
            // `thinking` is a word, or the boolean an older file wrote: `Show::set` reads `true` as `line`.
            (Form::Row | Form::Thinking, Value::Bool(flag)) => Ok(flag.to_string()),
            (Form::Row, other) => Err(self.wrong(key, "true or false", other)),
            (Form::Thinking, Value::String(word)) => Ok(word.clone()),
            (Form::Thinking, other) => Err(self.wrong(key, "line, full, off, true or false", other)),
        }
    }

    /// The rules and frozen globs of the `permissions` object at `key`: every item a string, then each rule parsed against
    /// the built-in tools' names (this host has no tool of its own), the first that does not parse named by its place
    /// (`permissions.allow[2]`), and each glob checked by the core's pattern parser the same way (`permissions.frozen[1]`).
    fn permissions(&self, value: &Value, key: &Key) -> Result<(Rules, Vec<String>), Error> {
        let map = self.object(value, key, &PERMISSIONS)?;
        let list = |name: &str| match map.get(name) {
            // Any string: the rule's own parser judges it, so an empty one is its refusal, at its column.
            Some(value) => self.arguments(value, &key.child(name)),
            None => Ok(Vec::new()),
        };
        let allow = list("allow")?;
        let deny = list("deny")?;
        let frozen = list("frozen")?;
        for (index, glob) in frozen.iter().enumerate() {
            if let Err(error) = Protected::git_only().with_frozen_globs([&glob.as_str()]) {
                return Err(Error::BadFrozenGlob {
                    path: self.path.to_path_buf(),
                    key: key.child("frozen").item(index).0,
                    error,
                });
            }
        }
        let rules = Rules::parse(&allow, &deny, &BUILTIN).map_err(|bad| Error::BadRule {
            path: self.path.to_path_buf(),
            key: key.child(bad.sense.word()).item(bad.index).0,
            error: bad.error,
        })?;
        Ok((rules, frozen))
    }

    fn default(
        &self,
        value: &Value,
        key: &Key,
        engines: &BTreeMap<Name, Engine>,
    ) -> Result<Name, Error> {
        let text = self.text(value, key)?;
        let name = Name::new(&text).map_err(|why| self.bad(key, why))?;
        if engines.contains_key(&name) {
            Ok(name)
        } else {
            Err(Error::UnknownEngine {
                path: self.path.to_path_buf(),
                name: text,
                known: engines.keys().cloned().collect(),
                pick: Pick::Default,
            })
        }
    }

    fn engines(&self, value: &Value, key: &Key) -> Result<BTreeMap<Name, Engine>, Error> {
        self.named(value, key, Name::new)?
            .into_iter()
            .map(|(name, at, member)| Ok((name, self.engine(member, &at)?)))
            .collect()
    }

    fn engine(&self, value: &Value, key: &Key) -> Result<Engine, Error> {
        let map = self.object(value, key, &ENGINE)?;
        let context = map
            .get("context")
            .map(|value| self.context(value, &key.child("context")))
            .transpose()?;
        let compact_at = map
            .get("compact_at")
            .map(|value| self.compact_at(value, &key.child("compact_at")))
            .transpose()?;
        let effort_field = map
            .get("effort_field")
            .map(|value| self.effort_field(value, &key.child("effort_field")))
            .transpose()?;
        let budget_field = map
            .get("budget_field")
            .map(|value| self.budget_field(value, &key.child("budget_field"), effort_field))
            .transpose()?;
        let budget_mode =
            effort_field.or_else(|| budget_field.as_ref().map(|_| EffortField::ReasoningBudget));
        // A share of a window nobody named is a setting that does nothing: refused by name, never quietly ignored.
        if let (Some(CompactAt::Percent(_)), None) = (compact_at, context) {
            return Err(self.bad(
                &key.child("compact_at"),
                "is a share of `context`, which this engine does not name: add `context`, or use \"off\"",
            ));
        }
        Ok(Engine {
            endpoint: self.optional_text(map, "endpoint", key)?,
            model: self.optional_text(map, "model", key)?,
            reuse: self.optional_text(map, "reuse", key)?,
            exclusive: map
                .get("exclusive")
                .map(|value| self.flag(value, &key.child("exclusive")))
                .transpose()?
                .unwrap_or(false),
            key_env: self.optional_text(map, "key_env", key)?,
            context,
            compact_at,
            reasoning: map
                .get("reasoning")
                .map(|value| self.reasoning(value, &key.child("reasoning")))
                .transpose()?,
            vision: map
                .get("vision")
                .map(|value| self.flag(value, &key.child("vision")))
                .transpose()?,
            effort: map
                .get("effort")
                .map(|value| self.effort(value, &key.child("effort")))
                .transpose()?,
            effort_levels: match map.get("effort_levels") {
                Some(value) => self.effort_levels(value, &key.child("effort_levels"))?,
                None => Vec::new(),
            },
            effort_field,
            effort_budgets: map
                .get("effort_budgets")
                .map(|value| self.effort_budgets(value, &key.child("effort_budgets"), budget_mode))
                .transpose()?,
            budget_field,
        })
    }

    /// An effort: one of the words `off`, `low`, `medium`, `high`, `xhigh` and `max`.
    fn effort(&self, value: &Value, key: &Key) -> Result<Effort, Error> {
        let word = self.text(value, key)?;
        Effort::from_word(&word)
            .ok_or_else(|| self.bad(key, "is not off, low, medium, high, xhigh or max"))
    }

    /// A level of reasoning effort: one of the words `low`, `medium`, `high`, `xhigh` and `max`.
    fn level(&self, value: &Value, key: &Key) -> Result<ReasoningEffort, Error> {
        let word = self.text(value, key)?;
        ReasoningEffort::from_word(&word)
            .ok_or_else(|| self.bad(key, "is not low, medium, high, xhigh or max"))
    }

    /// How an engine takes an effort: one of the words `reasoning_effort`, `thinking`, `template_kwargs` and
    /// `reasoning_budget`.
    fn effort_field(&self, value: &Value, key: &Key) -> Result<EffortField, Error> {
        let word = self.text(value, key)?;
        EffortField::from_word(&word).ok_or_else(|| {
            self.bad(
                key,
                "is not reasoning_effort, thinking, template_kwargs or reasoning_budget",
            )
        })
    }

    /// The JSON field name that carries a thinking budget on the wire: accepted when `effort_field` is
    /// `reasoning_budget` or omitted, and refused by name when `effort_field` names another mechanism.
    fn budget_field(
        &self,
        value: &Value,
        key: &Key,
        field: Option<EffortField>,
    ) -> Result<BudgetField, Error> {
        if field.is_some_and(|declared| declared != EffortField::ReasoningBudget) {
            return Err(self.bad(
                key,
                "is read when this engine takes a thinking budget (`effort_field` reasoning_budget or omitted), and this engine's `effort_field` is another: change `effort_field`, or take this out",
            ));
        }
        let word = self.text(value, key)?;
        BudgetField::new(&word).map_err(|error| {
            let why = match error {
                WireError::BadBudgetField {
                    why: "names a reserved request field",
                    ..
                } => "names a reserved request field that tongs writes itself",
                WireError::BadBudgetField { .. }
                | WireError::BadExtraField { .. }
                | WireError::NotJson { .. }
                | WireError::NotAnArray { .. }
                | WireError::NotAnObject { .. }
                | WireError::LineBreak
                | WireError::NotFinite { .. } => {
                    "is not a valid budget field name: use 1 to 64 ASCII letters, digits, `_` or `-`"
                }
            };
            self.bad(key, why)
        })
    }

    /// The tokens each level asks for, as an engine whose `effort_field` is `field` is given them: the levels written, over
    /// the defaults, and the whole table checked. A setting that does nothing is refused by name: a table for an engine
    /// that does not take `reasoning_budget` is never read.
    fn effort_budgets(
        &self,
        value: &Value,
        key: &Key,
        field: Option<EffortField>,
    ) -> Result<Budgets, Error> {
        if field != Some(EffortField::ReasoningBudget) {
            return Err(self.bad(
                key,
                "is read when this engine's `effort_field` is reasoning_budget, and it is not: set that, or take this out",
            ));
        }
        let map = self.object(value, key, &EFFORT_BUDGETS)?;
        let mut given = Vec::new();
        for level in ReasoningEffort::ALL {
            if let Some(value) = map.get(level.word()) {
                given.push((level, self.budget(value, &key.child(level.word()))?));
            }
        }
        Budgets::with(&given).map_err(|error| Error::BadBudgets {
            path: self.path.to_path_buf(),
            key: key.0.clone(),
            error,
        })
    }

    /// A budget of thinking: a whole number of tokens from 0 to 4294967295, or -1 for no cap.
    fn budget(&self, value: &Value, key: &Key) -> Result<ReasoningBudget, Error> {
        let Value::Number(number) = value else {
            return Err(self.wrong(key, "a whole number", value));
        };
        number
            .as_i64()
            .and_then(ReasoningBudget::from_wire)
            .ok_or_else(|| {
                self.bad(
                    key,
                    "is not a whole number of tokens from 0 to 4294967295, or -1 for no cap",
                )
            })
    }

    /// An array of levels, each named by its place when it is not one.
    fn effort_levels(&self, value: &Value, key: &Key) -> Result<Vec<ReasoningEffort>, Error> {
        let Value::Array(items) = value else {
            return Err(self.wrong(key, "an array", value));
        };
        items
            .iter()
            .enumerate()
            .map(|(index, item)| self.level(item, &key.item(index)))
            .collect()
    }

    /// Whether reasoning goes back: the word `send` or `drop`.
    fn reasoning(&self, value: &Value, key: &Key) -> Result<ReasoningRule, Error> {
        let word = self.text(value, key)?;
        ReasoningRule::from_word(&word).ok_or_else(|| self.bad(key, "is not send or drop"))
    }

    /// A context window: a whole number of tokens from 1 to [`CONTEXT_MAX`].
    fn context(&self, value: &Value, key: &Key) -> Result<u64, Error> {
        let Value::Number(number) = value else {
            return Err(self.wrong(key, "a whole number", value));
        };
        match number.as_u64() {
            Some(tokens) if (1..=CONTEXT_MAX).contains(&tokens) => Ok(tokens),
            Some(_) | None => {
                Err(self.bad(key, "is not a whole number of tokens from 1 to 1000000000"))
            }
        }
    }

    /// When to compact: a whole number of percent from 1 to 99, or the word `off`.
    fn compact_at(&self, value: &Value, key: &Key) -> Result<CompactAt, Error> {
        const RULE: &str =
            "is not a whole number from 1 to 99 (percent of the context), or \"off\"";
        match value {
            Value::String(word) if word == "off" => Ok(CompactAt::Off),
            Value::String(_) => Err(self.bad(key, RULE)),
            Value::Number(number) => match number
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .and_then(Percent::new)
            {
                Some(percent) => Ok(CompactAt::Percent(percent)),
                None => Err(self.bad(key, RULE)),
            },
            other @ (Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_)) => {
                Err(self.wrong(key, "a number or \"off\"", other))
            }
        }
    }

    /// How the start asks the terminal about the keyboard protocol: a whole number of milliseconds from 1 to
    /// [`Bound::MAX`], or the word `off`; `None` where the file says nothing.
    fn keyboard_probe(
        &self,
        map: &Map<String, Value>,
        parent: &Key,
    ) -> Result<Option<KeyboardProbe>, Error> {
        const RULE: &str = "is not a whole number of milliseconds from 1 to 10000, or \"off\"";
        let key = parent.child("keyboard_probe");
        map.get("keyboard_probe")
            .map(|value| match value {
                Value::String(word) if word == "off" => Ok(KeyboardProbe::Off),
                Value::String(_) => Err(self.bad(&key, RULE)),
                Value::Number(number) => number
                    .as_u64()
                    .and_then(Bound::new)
                    .map(KeyboardProbe::Within)
                    .ok_or_else(|| self.bad(&key, RULE)),
                other @ (Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_)) => {
                    Err(self.wrong(&key, "a number or \"off\"", other))
                }
            })
            .transpose()
    }

    fn mcp_servers(&self, value: &Value, key: &Key) -> Result<Vec<McpServer>, Error> {
        // Sorted by name, whatever order the file lists them in.
        let servers: BTreeMap<String, McpServer> = self
            .named(value, key, mcp_server_name)?
            .into_iter()
            .map(|(name, at, member)| Ok((name.clone(), self.mcp_server(name, member, &at)?)))
            .collect::<Result<_, Error>>()?;
        Ok(servers.into_values().collect())
    }

    fn mcp_server(&self, name: String, value: &Value, key: &Key) -> Result<McpServer, Error> {
        let map = self.object(value, key, &MCP_SERVER)?;
        let command = match map.get("command") {
            Some(value) => self.text(value, &key.child("command"))?,
            None => {
                return Err(Error::MissingKey {
                    path: self.path.to_path_buf(),
                    key: key.child("command").0,
                });
            }
        };
        let args = match map.get("args") {
            Some(value) => self.arguments(value, &key.child("args"))?,
            None => Vec::new(),
        };
        let env = match map.get("env") {
            Some(value) => self.variables(value, &key.child("env"))?,
            None => Vec::new(),
        };
        Ok(McpServer {
            name,
            command,
            args,
            env,
        })
    }

    /// An array of folders, each `PATH` or `PATH:ro`, the first that names nothing named by its place (`add_dirs[1]`).
    fn add_dirs(&self, value: &Value, key: &Key) -> Result<Vec<AddDir>, Error> {
        let Value::Array(items) = value else {
            return Err(self.wrong(key, "an array", value));
        };
        items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let at = key.item(index);
                let text = self.text(item, &at)?;
                AddDir::parse(&text).map_err(|Empty| {
                    self.bad(
                        &at,
                        "is not a folder: it names no path, `PATH` or `PATH:ro`",
                    )
                })
            })
            .collect()
    }

    /// The `checks` object: each member an extension and the command that parses files of it, whose last word the file's
    /// path follows; an empty command takes a built-in row away. A refusal names the member.
    fn checks(&self, value: &Value, key: &Key) -> Result<CheckTable, Error> {
        let mut table = CheckTable::default();
        for (extension, member) in self.members(value, key)? {
            let at = key.child(extension);
            let command = self.arguments(member, &at)?;
            table = table
                .with(extension, &command)
                .map_err(|error| match error {
                    TableError::Extension { .. } => self.bad(
                        &at,
                        "is not an extension: write it without the dot, letters and digits only",
                    ),
                    TableError::Program { .. } => {
                        self.bad(&at, "starts with an empty word: name the program first")
                    }
                })?;
        }
        Ok(table)
    }

    /// The `stop_checks` array: each row a check the stop check runs before a turn ends. The rules are the table's
    /// (`StopChecks::with`); a refusal names the row's key.
    fn stop_checks(&self, value: &Value, key: &Key) -> Result<StopChecks, Error> {
        let Value::Array(items) = value else {
            return Err(self.wrong(key, "an array", value));
        };
        let mut checks = StopChecks::none();
        for (index, item) in items.iter().enumerate() {
            let at = key.item(index);
            let row = self.object(item, &at, &STOP_CHECK)?;
            let text = |field: &str| match row.get(field) {
                Some(value) => self.text(value, &at.child(field)),
                None => Err(Error::MissingKey {
                    path: self.path.to_path_buf(),
                    key: at.child(field).0,
                }),
            };
            let timeout = match row.get("timeout") {
                Some(value) => Some(Millis::new(
                    self.count(value, &at.child("timeout"), NonZeroU64::new)?
                        .get()
                        .saturating_mul(1000),
                )),
                None => None,
            };
            checks = checks
                .with(
                    &text("name")?,
                    &text("command")?,
                    &text("when")?,
                    timeout.unwrap_or(ShellConfig::DEFAULT_TIMEOUT),
                )
                .map_err(|error| {
                    self.bad(&at.child(stop_check_key(&error)), stop_check_why(&error))
                })?;
        }
        Ok(checks)
    }

    /// The `hooks` setting: `"off"` or an object mapping canonical [`HookEvent`] names to arrays of hook specs.
    fn hooks(&self, value: &Value, key: &Key) -> Result<HooksConfig, Error> {
        match value {
            Value::String(word) if word == "off" => return Ok(HooksConfig::Off),
            Value::String(_) => {
                return Err(self.bad(key, "is not \"off\" or an object of hook events"));
            }
            Value::Object(_) => {}
            other @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_)) => {
                return Err(self.wrong(key, "\"off\" or an object", other));
            }
        }
        let map = self.object(value, key, &HOOKS)?;
        let mut specs = Vec::new();
        for event in HookEvent::ALL {
            let Some(raw_list) = map.get(event.name()) else {
                continue;
            };
            let list_key = key.child(event.name());
            let Value::Array(items) = raw_list else {
                return Err(self.wrong(&list_key, "an array", raw_list));
            };
            if items.len() > MAX_HOOKS_PER_EVENT {
                return Err(self.bad(
                    &list_key,
                    "lists more than 16 hooks for one event: at most 16 are allowed per event",
                ));
            }
            for (index, item) in items.iter().enumerate() {
                specs.push(self.hook_spec(event, index, item, &list_key.item(index))?);
            }
        }
        Ok(HooksConfig::Enabled(specs))
    }

    /// One hook object under `hooks.<event>[<index>]`.
    fn hook_spec(
        &self,
        event: HookEvent,
        index: usize,
        value: &Value,
        at: &Key,
    ) -> Result<HookSpec, Error> {
        let row = self.object(value, at, &HOOK)?;
        let command = match row.get("command") {
            Some(cmd_val) => {
                let cmd_key = at.child("command");
                let words = self.arguments(cmd_val, &cmd_key)?;
                let Some(first) = words.first() else {
                    return Err(self.bad(&cmd_key, "is empty: name the program first"));
                };
                if first.trim().is_empty() || first.chars().any(char::is_control) {
                    return Err(self.bad(
                        &cmd_key.item(0),
                        "is empty or holds a control character: name the program first",
                    ));
                }
                words
            }
            None => {
                return Err(Error::MissingKey {
                    path: self.path.to_path_buf(),
                    key: at.child("command").0,
                });
            }
        };
        let name = match row.get("name") {
            Some(val) => self.text(val, &at.child("name"))?,
            None => format!("{}[{index}]", event.name()),
        };
        let matcher = match row.get("matcher") {
            Some(val) => {
                let mkey = at.child("matcher");
                if !event.takes_matcher() {
                    return Err(self.bad(&mkey, "is only allowed on pre_tool and post_tool hooks"));
                }
                let text = self.text(val, &mkey)?;
                let parsed =
                    ToolMatcher::parse(&text, &HOOK_TOOLS).map_err(|error| Error::BadRule {
                        path: self.path.to_path_buf(),
                        key: mkey.0,
                        error,
                    })?;
                Some(parsed)
            }
            None => None,
        };
        let timeout = match row.get("timeout") {
            Some(val) => {
                let tkey = at.child("timeout");
                let secs = self.count(val, &tkey, NonZeroU64::new)?.get();
                let max_secs = MAX_TIMEOUT.get() / 1_000;
                if secs > max_secs {
                    return Err(self.bad(
                        &tkey,
                        "is over what a hook may take: write a whole number of seconds from 1 to 60",
                    ));
                }
                Millis::new(secs.saturating_mul(1_000))
            }
            None => event.default_timeout(),
        };
        let env = match row.get("env") {
            Some(val) => self.variables(val, &at.child("env"))?,
            None => Vec::new(),
        };
        HookSpec::new(name, event, matcher, command, timeout, env).map_err(|error| {
            let (field, why) = hook_spec_error(&error);
            self.bad(&at.child(field), why)
        })
    }

    /// The names of an array of environment variables: every item a string that is a variable name, the first that is not
    /// named by its place (`shell_env[1]`).
    fn env_names(&self, value: &Value, key: &Key) -> Result<Vec<String>, Error> {
        let Value::Array(items) = value else {
            return Err(self.wrong(key, "an array", value));
        };
        items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let at = key.item(index);
                let name = self.argument(item, &at)?;
                if EnvName::new(&name).is_err() {
                    return Err(self.bad(
                        &at,
                        "is not a variable name: it is empty, too long or holds `=` or NUL",
                    ));
                }
                Ok(name)
            })
            .collect()
    }

    fn arguments(&self, value: &Value, key: &Key) -> Result<Vec<String>, Error> {
        let Value::Array(items) = value else {
            return Err(self.wrong(key, "an array", value));
        };
        items
            .iter()
            .enumerate()
            .map(|(index, item)| self.argument(item, &key.item(index)))
            .collect()
    }

    /// The variables of a server's `env`, sorted by name.
    fn variables(&self, value: &Value, key: &Key) -> Result<Vec<(String, String)>, Error> {
        self.members(value, key)?
            .iter()
            .map(|(name, member)| {
                let at = key.child(name);
                if name.is_empty() || name.contains(['=', '\0']) {
                    return Err(self.bad(&at, "is not a variable name: it is empty or holds `=`"));
                }
                Ok((name.clone(), self.argument(member, &at)?))
            })
            .collect()
    }
}

/// The key of a stop check's row that a refusal of the row is about.
fn stop_check_key(error: &StopCheckError) -> &'static str {
    match error {
        StopCheckError::Name { .. } | StopCheckError::Twice { .. } => "name",
        StopCheckError::Command { .. } => "command",
        StopCheckError::When { .. } | StopCheckError::Exclude { .. } => "when",
        StopCheckError::Timeout { .. } => "timeout",
    }
}

/// What is wrong with a row of stop checks, as its key's refusal says it.
fn stop_check_why(error: &StopCheckError) -> &'static str {
    match error {
        StopCheckError::Name { .. } => {
            "is not a name for a stop check: write 1 to 32 of letters, digits, `_` or `-`"
        }
        StopCheckError::Twice { .. } => {
            "is a name the file gives twice: each stop check has a name of its own"
        }
        StopCheckError::Command { .. } => "is empty",
        StopCheckError::When { .. } => {
            "is not a glob grep takes: write it like src/**, **/*.rs or Cargo.toml"
        }
        StopCheckError::Exclude { .. } => {
            "starts with `!`, which leaves files out: write the files the check is due for"
        }
        StopCheckError::Timeout { .. } => {
            "is over what a shell call may take: write a whole number of seconds from 1 to 600"
        }
    }
}

/// Maps a core [`HookConfigError`] to the hook field name and refusal message.
fn hook_spec_error(error: &HookConfigError) -> (&'static str, &'static str) {
    match error {
        HookConfigError::BadName { .. } => (
            "name",
            "is not a valid hook name: write 1 to 32 characters with no control characters",
        ),
        HookConfigError::EmptyCommand => ("command", "is empty: name the program first"),
        HookConfigError::UnexpectedMatcher { .. } => {
            ("matcher", "is only allowed on pre_tool and post_tool hooks")
        }
        HookConfigError::BadTimeout { .. } => (
            "timeout",
            "is over what a hook may take: write a whole number of seconds from 1 to 60",
        ),
        HookConfigError::BadEnvName { .. } => (
            "env",
            "has an invalid variable name: names must not be empty or hold `=` or NUL",
        ),
        HookConfigError::TooManyHooks { .. } => (
            "hooks",
            "lists more than 16 hooks for one event: at most 16 are allowed per event",
        ),
    }
}

#[cfg(test)]
mod tests;
