use std::ffi::OsString;
use std::fmt;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::PathBuf;

use tongs_core::entry::EnvName;
use tongs_core::ids::{ParseIdError, SessionId};
use tongs_core::text::cut_chars;
use tongs_core::tools::{AllPermit, ApprovalMode, FrozenMode, Protected};

use crate::adddir::{AddDir, Empty};
use crate::completions::Shell;

use crate::config::{Flags, Skills, normalize_sha256};
use crate::effort::Effort;
use crate::language::Language;
use crate::launch::RESUME_TOKEN;
use crate::system;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verb {
    Run,
    Chat,
    Sessions,
    Memory,
    Config,
    Doctor,
    Server,
    Send,
    Completions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attached {
    Terminal,
    Elsewhere,
}

impl Verb {
    pub(crate) const ALL: [Self; 9] = [
        Self::Run,
        Self::Chat,
        Self::Sessions,
        Self::Memory,
        Self::Config,
        Self::Doctor,
        Self::Server,
        Self::Send,
        Self::Completions,
    ];

    fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|verb| verb.word() == word)
    }

    pub(crate) const fn topic(self) -> Topic {
        match self {
            Self::Run => Topic::Run,
            Self::Chat => Topic::Chat,
            Self::Sessions => Topic::Sessions,
            Self::Memory => Topic::Memory,
            Self::Config => Topic::Config,
            Self::Doctor => Topic::Doctor,
            Self::Server => Topic::Server,
            Self::Send => Topic::Send,
            Self::Completions => Topic::Completions,
        }
    }

    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Chat => "chat",
            Self::Sessions => "sessions",
            Self::Memory => "memory",
            Self::Config => "config",
            Self::Doctor => "doctor",
            Self::Server => "server",
            Self::Send => "send",
            Self::Completions => "completions",
        }
    }

    pub(crate) const fn flags(self) -> &'static [Flag] {
        match self {
            Self::Run => &RUN_FLAGS,
            Self::Chat => &CHAT_FLAGS,
            Self::Sessions => &SESSIONS_FLAGS,
            Self::Memory => &MEMORY_FLAGS,
            Self::Config => &CONFIG_FLAGS,
            Self::Doctor => &DOCTOR_FLAGS,
            Self::Server => &SERVER_FLAGS,
            Self::Send => &SEND_FLAGS,
            Self::Completions => &COMPLETIONS_FLAGS,
        }
    }
}

pub(crate) struct Flag {
    pub(crate) name: &'static str,
    pub(crate) short: Option<&'static str>,
    pub(crate) value: Option<&'static str>,
    pub(crate) about: &'static str,
}

pub(crate) const RUN_FLAGS: [Flag; 42] = [
    Flag {
        name: "--endpoint",
        short: None,
        value: Some("URL"),
        about: "the server's address, e.g. http://127.0.0.1:8080 (tongs adds /v1/chat/completions), or a hosted API's base ending in its version, e.g. https://host/api/v4 (required unless $TONGS_ENDPOINT or the chosen engine gives one)",
    },
    Flag {
        name: "--script",
        short: None,
        value: Some("FILE"),
        about: "the file of directives to run (format below); give this, --prompt or a PROMPT, one of the three",
    },
    Flag {
        name: "--prompt",
        short: Some("-p"),
        value: Some("TEXT"),
        about: "run this one user turn with no tools and no script file (rules below): the answer goes to stdout and the outcome line to stderr; standard input, when it is not a terminal, is read to its end and put after the text. `tongs run PROMPT` is the same turn with the chat's tools",
    },
    Flag {
        name: "--engine",
        short: None,
        value: Some("NAME"),
        about: "an entry of `engines` in the config file; without it, the file's `default` (rule below); with it, $TONGS_ENDPOINT is not read",
    },
    Flag {
        name: "--config",
        short: None,
        value: Some("FILE"),
        about: "the config file (place below)",
    },
    Flag {
        name: "--model",
        short: None,
        value: Some("NAME"),
        about: "the model to ask for; without it, the one the server serves",
    },
    Flag {
        name: "--reuse",
        short: None,
        value: Some("SPEC"),
        about: "the reuse fact that backs a floor (forms below); without it every verdict with counts is no_floor",
    },
    Flag {
        name: "--exclusive",
        short: None,
        value: None,
        about: "tongs is the server's only client, so a request below its floor is `missed`, not `unknown`",
    },
    Flag {
        name: "--state-dir",
        short: None,
        value: Some("DIR"),
        about: "where the journal lives (default below)",
    },
    Flag {
        name: "--key-env",
        short: None,
        value: Some("NAME"),
        about: "the environment variable that holds the bearer key; the key itself is never a flag",
    },
    Flag {
        name: "--show",
        short: None,
        value: None,
        about: "also print the answer's text to stdout as it streams (with --prompt this is always on)",
    },
    Flag {
        name: "--events",
        short: None,
        value: None,
        about: "also print every event as a JSON line to stderr (schema below)",
    },
    Flag {
        name: "--no-project-file",
        short: None,
        value: None,
        about: "with -p or a PROMPT, do not read the project file (rules below); a script run never reads it, so with --script this changes nothing",
    },
    Flag {
        name: "--system",
        short: None,
        value: Some("SETTING"),
        about: "with -p or a PROMPT, the system text of the new session (rules below): default, none, or the path of a text file that replaces the default text; without it, the config file's `system`, else default; a script writes its own `system` line, so with --script this is refused",
    },
    Flag {
        name: "--language",
        short: None,
        value: Some("NAME"),
        about: "with a PROMPT: the language the model answers in, free text you write (Korean, Spanish, Brazilian Portuguese): one line of 1 to 40 characters with no control character, white space around it cut, a bad one refused by name before any request (exit 64); the new session's system text then says to answer in it, whatever language the files, tool results and notes are in, with code, commands and quoted output left as they are; without it, the config file's `language`, else the built-in text's `Answer in the user's language.`; a session opened again keeps the language it was made with; with a `system` file of yours the sentence is added as its last line, and with `system` none it adds nothing (given with `--system none` here it is refused); no language is taken from the locale",
    },
    Flag {
        name: "--mode",
        short: None,
        value: Some("MODE"),
        about: "with a PROMPT: how much a call may do without asking, one of ask (the default), edits, plan or all (as the chat's /mode; `all` asks about nothing); a call that would ask is not run, and the model is told by name",
    },
    Flag {
        name: "--max-turns",
        short: None,
        value: Some("N"),
        about: "with a PROMPT: the most model turns the run takes before it stops as turn_limit (exit 79); default 500, the harness's own limit; at the limit the model is asked once more, with no call allowed (bounds below)",
    },
    Flag {
        name: "--timeout",
        short: None,
        value: Some("SECONDS"),
        about: "with a PROMPT: stop the whole run after this many seconds, counted from the first request, or from the question whether the server takes a thinking budget where an effort rests on its answer (the MCP servers' start has its own bound): the request and the tool running are stopped, and the exit is 81; default none",
    },
    Flag {
        name: "--idle-timeout",
        short: None,
        value: Some("SECONDS"),
        about: "with a PROMPT: how long a stream that began may say nothing between two pieces before the request is stopped and sent again under the retry rule (with a `waiting` row; the retries end as exit 75 when the server stays silent); default 300; the wait before the first piece is not under it",
    },
    Flag {
        name: "--json",
        short: None,
        value: None,
        about: "with a PROMPT: one JSON object a line on stdout for every event (schema below), the last a `result`; no row and no summary line on stderr, which still takes a refusal's line, a `no sandbox` line, a `shell_env_not_set` line and the lines about the MCP servers",
    },
    Flag {
        name: "--json-deltas",
        short: None,
        value: Some("WORD"),
        about: "with --json, WORD is on or off: `on` (the default) writes a text_delta or thought_delta line for every piece the engine streams; `off` writes one for each finished block of text or reasoning, holding all of it, so a long answer is a few lines instead of thousands. Every other event and the result are the same either way",
    },
    Flag {
        name: "--quiet",
        short: None,
        value: None,
        about: "with a PROMPT: write the final text to stdout and nothing else (no progress rows, no summary line); a refusal and a `no sandbox` line still print",
    },
    Flag {
        name: "--work",
        short: None,
        value: Some("DIR"),
        about: "with a PROMPT: the folder the tools may read and change; without it, the current directory",
    },
    Flag {
        name: "--session",
        short: None,
        value: Some("ID"),
        about: "with a PROMPT: go on in this session, as `tongs chat --session ID` would reopen it (a session of another folder is refused unless --here is given); the prompt extends its prefix",
    },
    Flag {
        name: "--here",
        short: None,
        value: None,
        about: "with --session: open a session of another folder (or one with no recorded folder) in this one, on purpose",
    },
    Flag {
        name: "--continue",
        short: Some("-c"),
        value: None,
        about: "with a PROMPT: go on in the session of this folder used last, as `tongs chat -c` would",
    },
    Flag {
        name: "--no-tools",
        short: None,
        value: None,
        about: "with a PROMPT: list no tools: the model only talks (no MCP server is started either); the run is then one request",
    },
    Flag {
        name: "--no-mcp",
        short: None,
        value: None,
        about: "with a PROMPT: start none of the MCP servers the config file lists; the built-in tools stay",
    },
    Flag {
        name: "--no-memory",
        short: None,
        value: None,
        about: "with a PROMPT: do not tell the session the notes earlier sessions saved, list no remember or forget tool, and read and write no notes file (the config file's `memory` is `off` for the one command)",
    },
    Flag {
        name: "--no-skills",
        short: None,
        value: None,
        about: "with a PROMPT: do not discover Agent Skills, omit the `# Skills` system block, and do not register the `skill` tool (the config file's `skills` is `off` for the one command)",
    },
    Flag {
        name: "--no-hooks",
        short: None,
        value: None,
        about: "with a PROMPT: disable all configured lifecycle hooks for this command (the config file's `hooks` is `off` for the one command)",
    },
    Flag {
        name: "--trust-project-hooks",
        short: None,
        value: Some("SHA256"),
        about: "with a PROMPT: trust this repository's hooks file when its exact SHA-256 matches SHA256 (64 hex characters); headless runs skip untrusted repository hooks without prompting",
    },
    Flag {
        name: "--trust-folder-config",
        short: None,
        value: Some("SHA256"),
        about: "with a PROMPT: apply the work folder's .tongs/config.json keys that wait for trust (checks, stop_checks, mcpServers, permissions.allow, add_dirs, shell_env, sandbox) when the file's exact SHA-256 matches SHA256, for this run",
    },
    Flag {
        name: "--inbox",
        short: None,
        value: Some("FILE"),
        about: "with a PROMPT: a text file the one who started this run appends messages to, one JSON object a line, `{\"from\":\"NAME\",\"text\":\"...\"}` (`tongs send --inbox FILE` writes one); the run reads it before each request, never in the middle of one, and goes on instead of ending when a message is waiting at its end (rules below)",
    },
    Flag {
        name: "--outbox",
        short: None,
        value: Some("FILE"),
        about: "with a PROMPT: a text file the model's `tell` tool appends one JSON line to, `{\"at\":...,\"session\":...,\"turn\":...,\"text\":...}`, for whoever started this run to read while it works; without it the model has no such tool (a new session only: rules below)",
    },
    Flag {
        name: "--output-schema",
        short: None,
        value: Some("FILE"),
        about: "with a PROMPT: a JSON Schema file the final answer must match (two-phase: tools run unconstrained, then the final answer is validated with at most one bounded repair turn; a mismatch exits 79 as `schema_mismatch`)",
    },
    Flag {
        name: "--sandbox",
        short: None,
        value: Some("NAME"),
        about: "with a PROMPT: work-folder or off, as `tongs chat --sandbox`: work-folder lets a command the model runs write only in the work folder and the session's temp folder ($TMPDIR), and reads, the network and MCP servers are not confined; without it, the config file's `sandbox`, else work-folder where this machine can enforce it (where it cannot, the run says so once on stderr and in the result, and commands run unconfined; with the word given by name, the run ends before its first model turn, exit 78)",
    },
    Flag {
        name: "--shell-env",
        short: None,
        value: Some("NAME"),
        about: "with a PROMPT: pass the variable NAME of tongs's own environment to the commands the model runs with shell, and to the MCP servers, which get the same variables beside their own; repeat the flag for more; the config file's `shell_env` lists names too, and the two add up. Only the name is ever recorded, never a value; a name that is not set is skipped and said once on stderr. The session's first note tells the model which names the shell has, so it does not look for others",
    },
    Flag {
        name: "--effort",
        short: None,
        value: Some("WORD"),
        about: "with a PROMPT: how much the model is asked to reason, as `tongs chat --effort`: off, low, medium, high, xhigh or max, sent the way the engine's `effort_field` (and `budget_field`, default `reasoning_budget`) in the config file says; a value the engine's entry does not declare it takes is refused before the first turn (exit 64), never dropped; with none, the file's `effort`, else nothing is sent, except for an engine whose `effort_field` is reasoning_budget or that sets `budget_field` (or that declares no field and whose server declares at /props, or whose kept facts say, that it takes a budget: `reasoning_budget` as `request`), which asks for medium (4096 tokens of thinking); where none of those says it, the first start probes the server once (one request of one answer token carrying the budget field, unless $TONGS_ASK_BUDGET or the file's `ask_budget` is off) and keeps the answer: a 2xx gives no sign the server read the field and asks for the budget with a plain unconfirmed note (set `budget_field` if the server reads another name), a 400 or 422 is kept as `refused` and none is sent, with an effort asked for a busy server is asked again for at most 75 s, any other answer keeps nothing and sends none, a row says which (`thinking_budget_asked`, `thinking_budget_refused`, `thinking_budget_unknown`), and an --effort where none is sent is refused naming why (exit 64, or 75 where the server was busy or silent; `tongs doctor` shows what the server declares and makes the same probe)",
    },
    Flag {
        name: "--add-dir",
        short: None,
        value: Some("PATH"),
        about: "with a PROMPT: also let the file tools read, list and search the folder PATH, and write and edit in it, beside the work folder; `PATH:ro` for reading only (a write or an edit in it is refused by name); repeat the flag for more; a relative PATH starts at the work folder; the config file's `add_dirs` lists folders too, and the two add up. The folder is recorded in the session, so a saved one is granted the same again, and a start that gives others is refused by name. A command the model runs with shell is held to the writable ones by the sandbox (`--sandbox off` leaves commands unconfined and holds nothing, and does not widen the file tools)",
    },
    Flag {
        name: "--freeze",
        short: None,
        value: Some("GLOB"),
        about: "with a PROMPT: mark matching paths as protected (`protected: frozen path`) so writes, edits and moves are never allowed without approval in any mode, including `all` (in `tongs run`, refused to the model as `frozen: <path> is read-only in this run` while the run continues, counted under `refusals: frozen N`); on macOS Seatbelt denies shell writes to frozen globs too, and on every OS tongs captures a bounded baseline at run start and undoes post-call changes (`frozen: the command changed <path>; it was put back`); repeat the flag for more; a glob is relative to the work folder (`tests/**`, `*.lock`), a `!` before one carves a path out, and the last match wins; the config file's `permissions.frozen` lists globs too, and the two add up, the flag's after the file's",
    },
    Flag {
        name: "--freeze-detect-only",
        short: None,
        value: None,
        about: "with a PROMPT: detect changes to frozen paths by SHA-256 without keeping restoration copies (allows frozen sets over the default 10,000-file or 64 MiB bound; changed frozen paths are reported to the model as frozen and not put back)",
    },
];

pub(crate) const CHAT_FLAGS: [Flag; 35] = [
    Flag {
        name: "--endpoint",
        short: None,
        value: Some("URL"),
        about: "the server's base URL, e.g. http://127.0.0.1:8080; without it, the endpoint of the engine --engine names, else $TONGS_ENDPOINT, else the file's default engine's",
    },
    Flag {
        name: "--engine",
        short: None,
        value: Some("NAME"),
        about: "an entry of `engines` in the config file; without it, the file's `default` (rule below); with it, $TONGS_ENDPOINT is not read",
    },
    Flag {
        name: "--config",
        short: None,
        value: Some("FILE"),
        about: "the config file (place below)",
    },
    Flag {
        name: "--session",
        short: None,
        value: Some("ID"),
        about: "reopen this session: its transcript comes back and the next prompt goes on from it; a session started in another folder, or one whose folder was not recorded, is refused unless --here is given",
    },
    Flag {
        name: "--here",
        short: None,
        value: None,
        about: "with --session: open a session of another folder (or one with no recorded folder) in this one, on purpose: its tools may then touch this run's --work folder, and its recorded folder does not change",
    },
    Flag {
        name: "--new",
        short: None,
        value: None,
        about: "start a new session (the default)",
    },
    Flag {
        name: "--continue",
        short: Some("-c"),
        value: None,
        about: "reopen the session used last among those started in this folder (the --work folder), as --session ID would (\"last\" is below)",
    },
    Flag {
        name: "--work",
        short: None,
        value: Some("DIR"),
        about: "the folder the tools may read and change; without it, the current directory",
    },
    Flag {
        name: "--no-tools",
        short: None,
        value: None,
        about: "list no tools: the model only talks (no MCP server is started either)",
    },
    Flag {
        name: "--no-mcp",
        short: None,
        value: None,
        about: "start none of the MCP servers the config file lists, and say nothing of them; the built-in tools stay",
    },
    Flag {
        name: "--no-memory",
        short: None,
        value: None,
        about: "do not tell a new session the notes earlier sessions saved, list no remember or forget tool, and read and write no notes file (the config file's `memory` is `off` for this chat)",
    },
    Flag {
        name: "--no-skills",
        short: None,
        value: None,
        about: "do not discover Agent Skills, omit the `# Skills` system block, and do not register the `skill` tool (the config file's `skills` is `off` for this chat)",
    },
    Flag {
        name: "--no-hooks",
        short: None,
        value: None,
        about: "disable all configured lifecycle hooks for this chat (the config file's `hooks` is `off` for this chat)",
    },
    Flag {
        name: "--trust-project-hooks",
        short: None,
        value: Some("SHA256"),
        about: "trust this repository's hooks file when its exact SHA-256 matches SHA256 (64 hex characters) without prompting at startup",
    },
    Flag {
        name: "--trust-folder-config",
        short: None,
        value: Some("SHA256"),
        about: "apply the work folder's .tongs/config.json keys that wait for trust (checks, stop_checks, mcpServers, permissions.allow, add_dirs, shell_env, sandbox) when the file's exact SHA-256 matches SHA256, for this chat",
    },
    Flag {
        name: "--allow-all",
        short: None,
        value: None,
        about: "let mode all be chosen in this chat (by /mode all or --mode all; mode all asks about nothing; rules below); without --mode, a new chat still starts in ask and no key enters it, a session opened inside the chat keeps the chat's mode, and a reopened session that was left in all is in all again only with this flag",
    },
    Flag {
        name: "--mode",
        short: None,
        value: Some("MODE"),
        about: "start this chat in permission mode ask (the default), edits, plan or all; all still requires --allow-all (refused without it); command-line flag only (no config key); not with --no-tools; on -c or --session overrides the session's saved mode",
    },
    Flag {
        name: "--no-project-file",
        short: None,
        value: None,
        about: "do not read the project file (rules below) into a new session's system text",
    },
    Flag {
        name: "--system",
        short: None,
        value: Some("SETTING"),
        about: "the system text of a new session (rules below): default, none, or the path of a text file that replaces the default text; without it, the config file's `system`, else default",
    },
    Flag {
        name: "--language",
        short: None,
        value: Some("NAME"),
        about: "the language the model answers in, free text you write (Korean, Spanish, Brazilian Portuguese): one line of 1 to 40 characters with no control character, white space around it cut, a bad one refused by name before the terminal is taken (exit 64); a new session's system text then says to answer in it, whatever language the files, tool results and notes are in, with code, commands and quoted output left as they are, and the first screen shows it; without it, the config file's `language`, else the built-in text's `Answer in the user's language.`; a session opened again keeps the language it was made with; with a `system` file of yours the sentence is added as its last line, and with `system` none it adds nothing (given with `--system none` here it is refused); no language is taken from the locale",
    },
    Flag {
        name: "--theme",
        short: None,
        value: Some("NAME"),
        about: "dark, light, or a curated scheme (forge, tokyo-night, catppuccin, rose-pine, mono, with optional -dark/-light); without it, the config file's `theme`, else dark",
    },
    Flag {
        name: "--reduced-motion",
        short: None,
        value: None,
        about: "nothing moves on screen; the counters alone show time passing (the config file's `reduced_motion` and $TONGS_REDUCED_MOTION can set it too)",
    },
    Flag {
        name: "--inbox",
        short: None,
        value: Some("FILE"),
        about: "a text file the one who started this chat appends messages to, one JSON object a line, `{\"from\":\"NAME\",\"text\":\"...\"}` (`tongs send --inbox FILE` writes one); the chat's model reads it before each request, never in the middle of one, and goes on instead of ending its turn when a message is waiting at its end (rules below)",
    },
    Flag {
        name: "--outbox",
        short: None,
        value: Some("FILE"),
        about: "a text file the model's `tell` tool appends one JSON line to, `{\"at\":...,\"session\":...,\"turn\":...,\"text\":...}`, for whoever started this chat to read while it works; without it the model has no such tool (a new session only: rules below)",
    },
    Flag {
        name: "--sandbox",
        short: None,
        value: Some("NAME"),
        about: "work-folder or off: work-folder lets a command the model runs write only in the work folder and the session's temp folder ($TMPDIR), and reads, the network, MCP servers and your own `!` lines are not confined; without it, the config file's `sandbox`, else work-folder where this machine can enforce it (where it cannot, the chat starts, says so, and commands run unconfined; with the word given by name, no command runs there)",
    },
    Flag {
        name: "--shell-env",
        short: None,
        value: Some("NAME"),
        about: "pass the variable NAME of tongs's own environment to the commands the model runs with shell, and to the MCP servers, which get the same variables beside their own; repeat the flag for more; the config file's `shell_env` lists names too, and the two add up. Only the name is ever recorded, never a value; a name that is not set is skipped and said once on stderr. The session's first note tells the model which names the shell has, so it does not look for others",
    },
    Flag {
        name: "--effort",
        short: None,
        value: Some("WORD"),
        about: "how much the model is asked to reason: off, low, medium, high, xhigh or max, sent the way the engine's `effort_field` (and `budget_field`, default `reasoning_budget`) in the config file says (`reasoning_effort` for a level; `thinking` or `template_kwargs` for off; `reasoning_budget` or `budget_field` for a level as a count of tokens of thinking, low 1024, medium 4096, high 16384, xhigh 32768, max -1 for no cap, and for off as `template_kwargs` does); a value the engine's entry does not declare it takes is refused before the chat starts, never dropped; with none, the engine's `effort` in the file, else the file's `effort`, else nothing is sent, except for an engine whose `effort_field` is reasoning_budget or that sets `budget_field` (or that declares no field and whose server declares at /props, or whose kept facts say, that it takes a budget: `reasoning_budget` as `request`), which asks for medium (4096) and says so once without claiming the server confirmed it; where none of those says it, the first start probes the server once (one request of one answer token carrying the budget field, unless $TONGS_ASK_BUDGET or the file's `ask_budget` is off) and keeps the answer: a 2xx gives no sign the server read the field and asks for the budget with a plain unconfirmed note (set `budget_field` if the server reads another name), a 400 or 422 is kept as `refused` and none is sent, with an effort asked for a busy server is asked again for at most 75 s, any other answer keeps nothing and sends none, a row says which (`thinking_budget_asked`, `thinking_budget_refused`, `thinking_budget_unknown`), and an --effort where none is sent is refused naming why (exit 64, or 75 where the server was busy or silent; `tongs doctor` shows what the server declares and makes the same probe); a `/model` switch applies the other engine's own `effort`, never this flag",
    },
    Flag {
        name: "--add-dir",
        short: None,
        value: Some("PATH"),
        about: "also let the file tools read, list and search the folder PATH, and write and edit in it, beside the work folder; `PATH:ro` for reading only (a write or an edit in it is refused by name); repeat the flag for more; a relative PATH starts at the work folder; the config file's `add_dirs` lists folders too, and the two add up. The folder is recorded in the session, so a saved one is granted the same again, and a start that gives others is refused by name. A command the model runs with shell is held to the writable ones by the sandbox (`--sandbox off` leaves commands unconfined and holds nothing, and does not widen the file tools)",
    },
    Flag {
        name: "--freeze",
        short: None,
        value: Some("GLOB"),
        about: "mark matching paths as protected (`protected: frozen path`) so writes, edits and moves ask one-shot in every mode, including `all` (never offering `always`); on macOS Seatbelt denies shell writes to frozen globs too, and on every OS tongs captures a bounded baseline at run start and undoes unapproved post-call changes (`frozen: the command changed <path>; it was put back`); repeat the flag for more; a glob is relative to the work folder (`tests/**`, `*.lock`), a `!` before one carves a path out, and the last match wins; the config file's `permissions.frozen` lists globs too, and the two add up, the flag's after the file's",
    },
    Flag {
        name: "--freeze-detect-only",
        short: None,
        value: None,
        about: "detect changes to frozen paths by SHA-256 without keeping restoration copies (allows frozen sets over the default 10,000-file or 64 MiB bound; changed frozen paths are reported as frozen and not put back)",
    },
    Flag {
        name: "--model",
        short: None,
        value: Some("NAME"),
        about: "the model to ask for; without it, the one the server serves",
    },
    Flag {
        name: "--reuse",
        short: None,
        value: Some("SPEC"),
        about: "the reuse fact that backs each turn's floor (tongs run --help lists the forms); without it, no_floor",
    },
    Flag {
        name: "--exclusive",
        short: None,
        value: None,
        about: "tongs is the server's only client, so a request below its floor is `missed`, not `unknown`",
    },
    Flag {
        name: "--state-dir",
        short: None,
        value: Some("DIR"),
        about: "where the journals live (default as for tongs run)",
    },
    Flag {
        name: "--key-env",
        short: None,
        value: Some("NAME"),
        about: "the environment variable that holds the bearer key; the key itself is never a flag",
    },
];

pub(crate) const SESSIONS_FLAGS: [Flag; 3] = [
    Flag {
        name: "--state-dir",
        short: None,
        value: Some("DIR"),
        about: "where the journals live (default as for tongs run)",
    },
    Flag {
        name: "--format",
        short: None,
        value: Some("WORD"),
        about: "with export: md (or markdown) writes a Markdown document, json one JSON object and atif an ATIF trajectory; without it, md",
    },
    Flag {
        name: "--head",
        short: None,
        value: Some("NAME"),
        about: "with export: the head whose path is written; without it, the active head",
    },
];

pub(crate) const MEMORY_FLAGS: [Flag; 4] = [
    Flag {
        name: "--edit",
        short: None,
        value: None,
        about: "open the notes file of this folder in $VISUAL or $EDITOR (the one named first that is set); with --user, the file of every folder",
    },
    Flag {
        name: "--user",
        short: None,
        value: None,
        about: "with --edit: the notes file for every folder, not this folder's",
    },
    Flag {
        name: "--work",
        short: None,
        value: Some("DIR"),
        about: "the folder whose notes are shown; without it, the current directory",
    },
    Flag {
        name: "--state-dir",
        short: None,
        value: Some("DIR"),
        about: "where the notes live, under DIR/memory (default as for tongs run)",
    },
];

pub(crate) const SEND_FLAGS: [Flag; 4] = [
    Flag {
        name: "--to",
        short: None,
        value: Some("ID"),
        about: "the session whose inbox gets the message: its id, as `tongs sessions` lists it; the file is the one the session was started with --inbox for. Give this or --inbox",
    },
    Flag {
        name: "--inbox",
        short: None,
        value: Some("FILE"),
        about: "the inbox file itself, as `tongs run --inbox FILE` was started with it; the file is made if it is not there. Give this or --to",
    },
    Flag {
        name: "--from",
        short: None,
        value: Some("NAME"),
        about: "who the model is told the message is from (default: `user`); 1 to 64 characters, no control character",
    },
    Flag {
        name: "--state-dir",
        short: None,
        value: Some("DIR"),
        about: "with --to: where the journals live (default as for tongs run)",
    },
];

pub(crate) const COMPLETIONS_FLAGS: [Flag; 0] = [];

pub(crate) const CONFIG_FLAGS: [Flag; 5] = [
    Flag {
        name: "--config",
        short: None,
        value: Some("FILE"),
        about: "the config file to read, or with --init to write (place below)",
    },
    Flag {
        name: "--engine",
        short: None,
        value: Some("NAME"),
        about: "show the settings of this engine instead of the file's `default`",
    },
    Flag {
        name: "--init",
        short: None,
        value: None,
        about: "write a starter config file where the config goes, only if there is none",
    },
    Flag {
        name: "--system",
        short: None,
        value: None,
        about: "print the system text a new session started here would send, to stdout and nothing else (one line a part, with its source and byte length, goes to stderr); it reads the config file's `system` and this folder's project file",
    },
    Flag {
        name: "--no-tools",
        short: None,
        value: None,
        about: "with --system: the text of a session with no tools (the one `tongs chat --no-tools` and `tongs run -p` start with; with a `language` set it holds the sentence for it, which a `-p` run is never told)",
    },
];

pub(crate) const DOCTOR_FLAGS: [Flag; 9] = [
    Flag {
        name: "--endpoint",
        short: None,
        value: Some("URL"),
        about: "the server's address, e.g. http://127.0.0.1:8080; without it, the endpoint of the engine --engine names, else $TONGS_ENDPOINT, else the file's default engine's",
    },
    Flag {
        name: "--engine",
        short: None,
        value: Some("NAME"),
        about: "an entry of `engines` in the config file; without it, the file's `default`; with it, $TONGS_ENDPOINT is not read",
    },
    Flag {
        name: "--config",
        short: None,
        value: Some("FILE"),
        about: "the config file (place below)",
    },
    Flag {
        name: "--model",
        short: None,
        value: Some("NAME"),
        about: "the model to ask about; without it, the one the server serves",
    },
    Flag {
        name: "--key-env",
        short: None,
        value: Some("NAME"),
        about: "the environment variable that holds the bearer key; the key itself is never a flag",
    },
    Flag {
        name: "--state-dir",
        short: None,
        value: Some("DIR"),
        about: "where --save keeps what it measured (default below)",
    },
    Flag {
        name: "--json",
        short: None,
        value: None,
        about: "print one JSON object on one line with the same facts instead of the rows",
    },
    Flag {
        name: "--save",
        short: None,
        value: None,
        about: "keep what was measured (the reuse rule, the prompt rate) as this engine's facts, source probed; without it nothing is written",
    },
    Flag {
        name: "--hosted-cache",
        short: None,
        value: None,
        about: "where the reuse row failed because the repeat reused nothing of its short prompt (no_reuse) or its counts fit no rule (no_rule_fits), send further pairs of one longer prompt, each repeated exactly (at most 32 requests, under the same one-minute bound), to measure a hosted prompt cache's rule granular:MIN:STEP (nothing under MIN tokens, then whole steps of STEP; OpenAI documents 1,024 and 128, larger hosted caches start at 4,096); the row says what came of it, and --save keeps a rule measured; without the flag the four questions are all that is asked",
    },
];

pub(crate) const SERVER_FLAGS: [Flag; 6] = [
    Flag {
        name: "--endpoint",
        short: None,
        value: Some("URL"),
        about: "the server's address, e.g. http://127.0.0.1:8080; without it, the endpoint of the engine --engine names, else $TONGS_ENDPOINT, else the file's default engine's",
    },
    Flag {
        name: "--engine",
        short: None,
        value: Some("NAME"),
        about: "an entry of `engines` in the config file; without it, the file's `default`; with it, $TONGS_ENDPOINT is not read",
    },
    Flag {
        name: "--config",
        short: None,
        value: Some("FILE"),
        about: "the config file (place below)",
    },
    Flag {
        name: "--key-env",
        short: None,
        value: Some("NAME"),
        about: "the environment variable that holds the bearer key; the key itself is never a flag",
    },
    Flag {
        name: "--json",
        short: None,
        value: None,
        about: "print one JSON object on one line with the same facts instead of the rows",
    },
    Flag {
        name: "--watch",
        short: None,
        value: Some("SECONDS"),
        about: "reprint the reading every SECONDS seconds (1 or more) until interrupted (Ctrl-C); with --json one object a reading",
    },
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ServerArgs {
    pub(crate) endpoint: Option<String>,
    pub(crate) engine: Option<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) key_env: Option<String>,
    pub(crate) json: bool,
    pub(crate) watch: Option<NonZeroU64>,
}

impl ServerArgs {
    pub(crate) fn flags(&self) -> Flags<'_> {
        Flags {
            engine: self.engine.as_deref(),
            endpoint: self.endpoint.as_deref(),
            key_env: self.key_env.as_deref(),
            ..Flags::default()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DoctorArgs {
    pub(crate) endpoint: Option<String>,
    pub(crate) engine: Option<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) model: Option<String>,
    pub(crate) key_env: Option<String>,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) json: bool,
    pub(crate) save: bool,
    pub(crate) hosted_cache: bool,
}

impl DoctorArgs {
    pub(crate) fn flags(&self) -> Flags<'_> {
        Flags {
            engine: self.engine.as_deref(),
            endpoint: self.endpoint.as_deref(),
            model: self.model.as_deref(),
            key_env: self.key_env.as_deref(),
            ..Flags::default()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfigArgs {
    pub(crate) config: Option<PathBuf>,
    pub(crate) engine: Option<String>,
    pub(crate) init: bool,
    pub(crate) system: bool,
    pub(crate) no_tools: bool,
    pub(crate) edit: Option<ConfigEdit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConfigEdit {
    Get { key: String },
    Set { key: String, value: String },
    Unset { key: String },
    Trust { trusted: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MemoryArgs {
    pub(crate) edit: bool,
    pub(crate) user: bool,
    pub(crate) work: Option<PathBuf>,
    pub(crate) state_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionsArgs {
    pub(crate) action: SessionsAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SessionsAction {
    List(SessionsListArgs),
    Export(SessionsExportArgs),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionsListArgs {
    pub(crate) state_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionsExportArgs {
    pub(crate) id: SessionId,
    pub(crate) format: ExportFormat,
    pub(crate) head: Option<String>,
    pub(crate) state_dir: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ExportFormat {
    #[default]
    Markdown,
    Json,
    Atif,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectFile {
    Read,
    Skip,
}

impl ProjectFile {
    fn of(given: &Given) -> Self {
        if given.has("--no-project-file") {
            Self::Skip
        } else {
            Self::Read
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum McpUse {
    Listed,
    Off,
}

impl McpUse {
    fn of(given: &Given) -> Self {
        if given.has("--no-mcp") {
            Self::Off
        } else {
            Self::Listed
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemoryUse {
    Config,
    Off,
}

impl MemoryUse {
    fn of(given: &Given) -> Self {
        if given.has("--no-memory") {
            Self::Off
        } else {
            Self::Config
        }
    }

    pub(crate) const fn is_off(self) -> bool {
        matches!(self, Self::Off)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkillsUse {
    Config,
    Off,
}

impl SkillsUse {
    fn of(given: &Given) -> Self {
        if given.has("--no-skills") {
            Self::Off
        } else {
            Self::Config
        }
    }

    pub(crate) const fn is_off(self) -> bool {
        matches!(self, Self::Off)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HooksUse {
    #[default]
    Config,
    Off,
}

impl HooksUse {
    fn of(given: &Given) -> Self {
        if given.has("--no-hooks") {
            Self::Off
        } else {
            Self::Config
        }
    }

    pub(crate) const fn is_off(self) -> bool {
        matches!(self, Self::Off)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunSource {
    Script(PathBuf),
    Prompt { text: String, project: ProjectFile },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Said {
    Text(String),
    Stdin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Output {
    Human,
    Json,
    Quiet,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum JsonDeltas {
    #[default]
    On,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tooling {
    Off,
    Builtin,
    Listed,
}

impl Tooling {
    pub(crate) const fn no_tools(self) -> bool {
        matches!(self, Self::Off)
    }

    pub(crate) const fn mcp(self) -> McpUse {
        match self {
            Self::Off | Self::Builtin => McpUse::Off,
            Self::Listed => McpUse::Listed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Agent {
    pub(crate) endpoint: Option<String>,
    pub(crate) engine: Option<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<String>,
    pub(crate) exclusive: bool,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) key_env: Option<String>,
    pub(crate) said: Said,
    pub(crate) mode: ApprovalMode,
    pub(crate) max_turns: Option<NonZeroU32>,
    pub(crate) timeout: Option<NonZeroU64>,
    pub(crate) idle_timeout: Option<NonZeroU64>,
    pub(crate) output: Output,
    pub(crate) json_deltas: JsonDeltas,
    pub(crate) opening: Opening,
    pub(crate) work: Option<PathBuf>,
    pub(crate) tooling: Tooling,
    pub(crate) memory: MemoryUse,
    pub(crate) skills: SkillsUse,
    pub(crate) hooks: HooksUse,
    pub(crate) trust_project_hooks: Option<String>,
    pub(crate) trust_folder_config: Option<String>,
    pub(crate) sandbox: Option<String>,
    pub(crate) shell_env: Vec<String>,
    pub(crate) effort: Option<Effort>,
    pub(crate) add_dirs: Vec<AddDir>,
    pub(crate) freeze: Vec<String>,
    pub(crate) frozen_mode: FrozenMode,
    pub(crate) project: ProjectFile,
    pub(crate) system: Option<system::Source>,
    pub(crate) language: Option<Language>,
    pub(crate) inbox: Option<PathBuf>,
    pub(crate) outbox: Option<PathBuf>,
    pub(crate) output_schema: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunArgs {
    pub(crate) endpoint: Option<String>,
    pub(crate) source: RunSource,
    pub(crate) engine: Option<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<String>,
    pub(crate) exclusive: bool,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) key_env: Option<String>,
    pub(crate) show: bool,
    pub(crate) events: bool,
    pub(crate) system: Option<system::Source>,
}

impl RunArgs {
    pub(crate) fn flags(&self) -> Flags<'_> {
        Flags {
            engine: self.engine.as_deref(),
            endpoint: self.endpoint.as_deref(),
            model: self.model.as_deref(),
            reuse: self.reuse.as_deref(),
            exclusive: self.exclusive,
            key_env: self.key_env.as_deref(),
            system: self.system.as_ref(),
            ..Flags::default()
        }
    }
}

impl Agent {
    pub(crate) fn flags(&self) -> Flags<'_> {
        Flags {
            engine: self.engine.as_deref(),
            endpoint: self.endpoint.as_deref(),
            model: self.model.as_deref(),
            reuse: self.reuse.as_deref(),
            exclusive: self.exclusive,
            key_env: self.key_env.as_deref(),
            sandbox: self.sandbox.as_deref(),
            shell_env: &self.shell_env,
            system: self.system.as_ref(),
            language: self.language.as_ref(),
            no_memory: self.memory.is_off(),
            skills: self.skills.is_off().then_some(Skills::Off),
            hooks: self.hooks,
            max_turns: self.max_turns,
            timeout: self.timeout,
            idle_timeout: self.idle_timeout,
            effort: self.effort,
            add_dirs: &self.add_dirs,
            freeze: &self.freeze,
            trust_folder: self.trust_folder_config.as_deref(),
            ..Flags::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placing {
    OnlyHere,
    HereAnyway,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    New,
    Resume { id: String, placing: Placing },
    Continue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatArgs {
    pub(crate) endpoint: Option<String>,
    pub(crate) engine: Option<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) opening: Opening,
    pub(crate) work: Option<PathBuf>,
    pub(crate) no_tools: bool,
    pub(crate) mcp: McpUse,
    pub(crate) memory: MemoryUse,
    pub(crate) skills: SkillsUse,
    pub(crate) hooks: HooksUse,
    pub(crate) trust_project_hooks: Option<String>,
    pub(crate) trust_folder_config: Option<String>,
    pub(crate) all: AllPermit,
    pub(crate) mode: Option<ApprovalMode>,
    pub(crate) theme: Option<String>,
    pub(crate) reduced_motion: bool,
    pub(crate) sandbox: Option<String>,
    pub(crate) shell_env: Vec<String>,
    pub(crate) effort: Option<Effort>,
    pub(crate) add_dirs: Vec<AddDir>,
    pub(crate) freeze: Vec<String>,
    pub(crate) frozen_mode: FrozenMode,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<String>,
    pub(crate) exclusive: bool,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) key_env: Option<String>,
    pub(crate) project: ProjectFile,
    pub(crate) system: Option<system::Source>,
    pub(crate) language: Option<Language>,
    pub(crate) inbox: Option<PathBuf>,
    pub(crate) outbox: Option<PathBuf>,
}

impl ChatArgs {
    pub(crate) fn flags(&self) -> Flags<'_> {
        Flags {
            engine: self.engine.as_deref(),
            endpoint: self.endpoint.as_deref(),
            model: self.model.as_deref(),
            reuse: self.reuse.as_deref(),
            exclusive: self.exclusive,
            key_env: self.key_env.as_deref(),
            system: self.system.as_ref(),
            language: self.language.as_ref(),
            theme: self.theme.as_deref(),
            reduced_motion: self.reduced_motion,
            sandbox: self.sandbox.as_deref(),
            shell_env: &self.shell_env,
            no_memory: self.memory.is_off(),
            skills: self.skills.is_off().then_some(Skills::Off),
            hooks: self.hooks,
            effort: self.effort,
            add_dirs: &self.add_dirs,
            freeze: &self.freeze,
            trust_folder: self.trust_folder_config.as_deref(),
            ..Flags::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SendArgs {
    pub(crate) to: Destination,
    pub(crate) from: Option<String>,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) said: Said,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Destination {
    Session(String),
    File(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Topic {
    Top,
    Run,
    Chat,
    Sessions,
    Memory,
    Config,
    Doctor,
    Server,
    Send,
    Completions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Version,
    Help(Topic),
    Run(RunArgs),
    Agent(Box<Agent>),
    Chat(Box<ChatArgs>),
    Sessions(SessionsArgs),
    Memory(MemoryArgs),
    Config(ConfigArgs),
    Doctor(DoctorArgs),
    Server(ServerArgs),
    Send(SendArgs),
    Completions(Shell),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArgError {
    NoCommand,
    UnknownCommand {
        given: String,
    },
    UnknownFlag {
        verb: Verb,
        flag: String,
    },
    MissingFlag {
        flag: &'static str,
        value: &'static str,
        about: &'static str,
    },
    MissingValue {
        flag: &'static str,
        value: &'static str,
    },
    UnexpectedValue {
        flag: &'static str,
    },
    RepeatedFlag {
        flag: &'static str,
    },
    UnexpectedArgument {
        verb: Verb,
        given: String,
    },
    NothingToRun,
    SeveralPrompts {
        first: String,
        extra: String,
        count: usize,
    },
    Send(SendWords),
    Export(Box<ExportWords>),
    BadValue {
        flag: &'static str,
        given: String,
        expected: &'static str,
    },
    NeedsPrompt {
        flag: &'static str,
    },
    PromptRefuses {
        flag: &'static str,
    },
    ConflictingFlags {
        first: &'static str,
        second: &'static str,
    },
    ConfigWords {
        verb: &'static str,
        usage: &'static str,
        given: usize,
    },
    NeedsFlag {
        flag: &'static str,
        needs: &'static str,
    },
    TooManyArguments {
        count: usize,
    },
    NotUnicode {
        what: String,
    },
    MissingShell,
    UnknownShell {
        given: String,
    },
}

impl ArgError {
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::NoCommand => "no_command",
            Self::UnknownCommand { .. } => "unknown_command",
            Self::UnknownFlag { .. } => "unknown_flag",
            Self::MissingFlag { .. } => "missing_flag",
            Self::MissingValue { .. } => "missing_value",
            Self::UnexpectedValue { .. } => "unexpected_value",
            Self::RepeatedFlag { .. } => "repeated_flag",
            Self::UnexpectedArgument { .. } => "unexpected_argument",
            Self::NothingToRun => "nothing_to_run",
            Self::SeveralPrompts { .. } => "several_prompts",
            Self::Send(words) => words.name(),
            Self::Export(words) => words.name(),
            Self::BadValue { .. } => "bad_value",
            Self::NeedsPrompt { .. } => "needs_prompt",
            Self::PromptRefuses { .. } => "prompt_refuses_flag",
            Self::ConflictingFlags { .. } => "conflicting_flags",
            Self::ConfigWords { .. } => "config_words",
            Self::NeedsFlag { .. } => "needs_flag",
            Self::TooManyArguments { .. } => "too_many_arguments",
            Self::NotUnicode { .. } => "not_unicode",
            Self::MissingShell => "missing_shell",
            Self::UnknownShell { .. } => "unknown_shell",
        }
    }
}

// PIN(2026-12-09): design value; a prompt typed where a flag belongs is quoted for its start only.
const QUOTED: usize = 40;

fn quoted(text: &str) -> String {
    cut_chars(text, QUOTED)
}

fn unexpected_argument(verb: Verb, given: &str) -> String {
    match verb {
        Verb::Run => format!(
            "`{}` is not a flag — `tongs run` takes flags and one prompt: write the prompt as one quoted argument, as `-p TEXT`, or in a script file (a `user TEXT` line) with `--script FILE`",
            quoted(given)
        ),
        Verb::Chat => format!(
            "`{}` is not a flag, and `tongs chat` takes flags only — start the chat and type the prompt there",
            quoted(given)
        ),
        Verb::Sessions => format!(
            "`{}` is not `list`, `export` or a flag — `tongs sessions list` lists the sessions, `tongs sessions export ID` writes one out, and `tongs chat --session ID` opens one",
            quoted(given)
        ),
        Verb::Memory => format!(
            "`{}` is not a flag, and `tongs memory` takes flags only — `tongs memory` shows the notes, and `tongs memory --edit` opens this folder's file in your editor",
            quoted(given)
        ),
        Verb::Config => format!(
            "`{}` is not a flag, and `tongs config` takes flags, or `get KEY`, `set KEY VALUE` or `unset KEY` — `tongs config` shows the settings, and `tongs config --init` writes a starter file",
            quoted(given)
        ),
        Verb::Server => format!(
            "`{}` is not a flag, and `tongs server` takes flags only — `tongs server --endpoint URL` shows what the server at URL reports now",
            quoted(given)
        ),
        Verb::Doctor => format!(
            "`{}` is not a flag, and `tongs doctor` takes flags only — `tongs doctor --endpoint URL` asks the server at URL what it can do",
            quoted(given)
        ),
        Verb::Send => format!(
            "`{}` is not a flag — `tongs send` takes flags and one message",
            quoted(given)
        ),
        Verb::Completions => format!(
            "`{}` is not expected here — `tongs completions` takes one shell name: `bash`, `zsh` or `fish`",
            quoted(given)
        ),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SendWords {
    Nothing,
    Several {
        first: String,
        extra: String,
        count: usize,
    },
    NoDestination,
}

impl SendWords {
    const fn name(&self) -> &'static str {
        match self {
            Self::Nothing => "nothing_to_send",
            Self::Several { .. } => "several_messages",
            Self::NoDestination => "no_destination",
        }
    }
}

impl fmt::Display for SendWords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nothing => f.write_str(
                "`tongs send` was given no message — write it as one quoted argument (`tongs send --to ID \"stop after the tests\"`), or `-` to read it from standard input",
            ),
            Self::Several {
                first,
                extra,
                count,
            } => write!(
                f,
                "`tongs send` takes one message, and {count} words were given (`{}` and `{}`…) — put the message in quotes as one argument, or give `-` to read it from standard input",
                quoted(first),
                quoted(extra)
            ),
            Self::NoDestination => f.write_str(
                "`tongs send` was given neither --to nor --inbox — name the session with `--to ID` (its journal records the inbox it was started with), or the file with `--inbox FILE`",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExportWords {
    NoSession,
    Several {
        first: String,
        extra: String,
        count: usize,
    },
    NotSession(ParseIdError),
    UnknownHead {
        session: SessionId,
        head: String,
        heads: Vec<String>,
    },
    NoSteps {
        session: SessionId,
        head: String,
    },
}

impl ExportWords {
    const fn name(&self) -> &'static str {
        match self {
            Self::NoSession => "no_session_id",
            Self::Several { .. } => "several_session_ids",
            Self::NotSession(_) => "not_hex",
            Self::UnknownHead { .. } => "unknown_head",
            Self::NoSteps { .. } => "no_steps",
        }
    }
}

impl fmt::Display for ExportWords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSession => f.write_str(
                "`tongs sessions export` was given no session — name it by its id (`tongs sessions export ID`); `tongs sessions` lists them",
            ),
            Self::Several {
                first,
                extra,
                count,
            } => write!(
                f,
                "`tongs sessions export` takes one session id, and {count} words were given (`{}` and `{}`…) — give the id alone, with the rest as flags (`tongs sessions export ID --format json`)",
                quoted(first),
                quoted(extra)
            ),
            Self::NotSession(ParseIdError::NotHex { what, digits, text }) => write!(
                f,
                "`{text}` is not a {what} ({digits} lowercase hex digits) — copy the value as tongs printed it"
            ),
            Self::UnknownHead {
                session,
                head,
                heads,
            } => write!(
                f,
                "session {session} has no head `{head}` — it has {}; pick one of them, or leave --head out for the active one",
                heads.join(", ")
            ),
            Self::NoSteps { session, head } => write!(
                f,
                "the path of head `{head}` of session {session} has no entry that is an ATIF step, and a trajectory needs one — write it with `--format json` or `--format md`"
            ),
        }
    }
}

impl fmt::Display for ArgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.name())?;
        match self {
            Self::NoCommand => f.write_str(
                "no command was given — type `tongs run PROMPT` to run one prompt with nobody to ask, `tongs chat` for a chat in a terminal (`tongs` alone starts it there), or `tongs --help`",
            ),
            Self::UnknownCommand { given } => write!(
                f,
                "`{}` is not a command — the commands are {}; type `tongs --help`, or `tongs help COMMAND` for one",
                quoted(given),
                commands_in_words()
            ),
            Self::UnknownFlag { verb, flag } => write!(
                f,
                "{} is not a flag of `tongs {}` — type `tongs {} --help` for the flags",
                quoted(flag),
                verb.word(),
                verb.word()
            ),
            Self::MissingFlag { flag, value, about } => {
                write!(f, "{flag} is required — add `{flag} {value}`: {about}")
            }
            Self::MissingValue { flag, value } => write!(
                f,
                "{flag} takes a value — write `{flag} {value}`, or `{flag}={value}` for a value that starts with --"
            ),
            Self::UnexpectedValue { flag } => {
                write!(f, "{flag} takes no value — write `{flag}` alone")
            }
            Self::RepeatedFlag { flag } => write!(f, "{flag} was given twice — give it once"),
            Self::UnexpectedArgument { verb, given } => {
                f.write_str(&unexpected_argument(*verb, given))
            }
            Self::Send(words) => fmt::Display::fmt(words, f),
            Self::Export(words) => fmt::Display::fmt(words, f),
            Self::NothingToRun => f.write_str(
                "`tongs run` was given neither --script nor --prompt nor a prompt — pass `--script FILE` to run a script, `-p TEXT` (`--prompt TEXT`) to run one prompt with no tools, or a PROMPT (`tongs run \"fix the failing test\"`, or `-` to read it from standard input) for the chat's tools; standard input only goes with a prompt",
            ),
            Self::SeveralPrompts {
                first,
                extra,
                count,
            } => write!(
                f,
                "`tongs run` takes one prompt, and {count} words were given (`{}` and `{}`…) — put the prompt in quotes as one argument, or give it as `-p TEXT`, or `-` to read it from standard input",
                quoted(first),
                quoted(extra)
            ),
            Self::BadValue {
                flag,
                given,
                expected,
            } => write!(f, "{flag} takes {expected}, not `{}` — write it as `{flag} VALUE`", quoted(given)),
            Self::NeedsPrompt { flag: "--language" } => f.write_str(
                "--language only goes with a prompt (`tongs run PROMPT`): a -p run is a measurement whose request is pinned and a script writes its own `system` line, so neither is told a language — add the prompt, or leave --language out",
            ),
            Self::NeedsPrompt { flag } => write!(
                f,
                "{flag} only goes with a prompt (`tongs run PROMPT`), whose tools it is about — a --script or -p run has no tools; add the prompt, or leave {flag} out"
            ),
            Self::PromptRefuses { flag } => write!(
                f,
                "{flag} is of --script and -p runs, which print outcome lines — a `tongs run PROMPT` has --json for every event; leave {flag} out"
            ),
            Self::ConfigWords {
                verb,
                usage,
                given,
            } => write!(
                f,
                "{verb} takes {usage}, and was given {given} — for example `tongs config set show.speed off`, `tongs config get show.speed`, `tongs config unset show.speed`"
            ),
            Self::ConflictingFlags { first, second } => {
                write!(f, "{first} and {second} exclude each other — give one of them")
            }
            Self::NeedsFlag { flag, needs } => write!(
                f,
                "{flag} only goes with {needs} — add `{needs} ID` to name the session, or leave {flag} out"
            ),
            Self::TooManyArguments { count } => write!(
                f,
                "{count} arguments were given where one is allowed — type `tongs --help` or `tongs --version` alone"
            ),
            Self::NotUnicode { what } => write!(
                f,
                "{what} is not valid UTF-8 — write it in UTF-8 (a file path may be anything, but a URL, a name and a spec may not)"
            ),
            Self::MissingShell => f.write_str(
                "`tongs completions` needs a shell name — pass `bash`, `zsh` or `fish` (for example `tongs completions zsh`)",
            ),
            Self::UnknownShell { given } => write!(
                f,
                "`{}` is not a supported shell — pass `bash`, `zsh` or `fish`",
                quoted(given)
            ),
        }
    }
}

impl std::error::Error for ArgError {}

#[derive(Default)]
struct Given {
    entries: Vec<(&'static Flag, Option<OsString>)>,
    words: Vec<String>,
}

fn flag_named(verb: Verb, name: &str) -> Option<&'static Flag> {
    verb.flags()
        .iter()
        .find(|flag| flag.name == name || flag.short == Some(name))
}

const REPEATABLE: [&str; 3] = ["--shell-env", "--add-dir", "--freeze"];

impl Given {
    fn set(&mut self, flag: &'static Flag, value: Option<OsString>) -> Result<(), ArgError> {
        if self.has(flag.name) && !REPEATABLE.contains(&flag.name) {
            return Err(ArgError::RepeatedFlag { flag: flag.name });
        }
        self.entries.push((flag, value));
        Ok(())
    }

    fn has(&self, name: &str) -> bool {
        self.entries.iter().any(|(flag, _)| flag.name == name)
    }

    fn value(&self, name: &str) -> Option<&OsString> {
        self.entries
            .iter()
            .find(|(flag, _)| flag.name == name)
            .and_then(|(_, value)| value.as_ref())
    }

    fn texts(&self, name: &str) -> Result<Vec<String>, ArgError> {
        self.entries
            .iter()
            .filter(|(flag, _)| flag.name == name)
            .filter_map(|(_, value)| value.as_ref())
            .map(|value| {
                value
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| ArgError::NotUnicode {
                        what: format!("a value of {name}"),
                    })
            })
            .collect()
    }

    fn text(&self, name: &str) -> Result<Option<String>, ArgError> {
        self.value(name)
            .map(|value| {
                value
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| ArgError::NotUnicode {
                        what: format!("the value of {name}"),
                    })
            })
            .transpose()
    }
}

const fn missing_value(flag: &Flag) -> ArgError {
    ArgError::MissingValue {
        flag: flag.name,
        value: placeholder(flag),
    }
}

const fn placeholder(flag: &Flag) -> &'static str {
    match flag.value {
        Some(value) => value,
        None => "",
    }
}

fn parse_flags(verb: Verb, args: &[OsString]) -> Result<Given, ArgError> {
    let mut given = Given::default();
    let mut awaiting: Option<&'static Flag> = None;
    for arg in args {
        if let Some(flag) = awaiting.take() {
            if arg.to_str().is_some_and(|text| text.starts_with("--")) {
                return Err(missing_value(flag));
            }
            given.set(flag, Some(arg.clone()))?;
            continue;
        }
        let Some(text) = arg.to_str() else {
            return Err(ArgError::NotUnicode {
                what: format!("the argument {}", arg.to_string_lossy()),
            });
        };
        if !text.starts_with('-') || text == "-" {
            if matches!(verb, Verb::Run | Verb::Send) {
                given.words.push(text.to_owned());
                continue;
            }
            return Err(ArgError::UnexpectedArgument {
                verb,
                given: text.to_owned(),
            });
        }
        let (name, inline) = match text.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (text, None),
        };
        let Some(flag) = flag_named(verb, name) else {
            return Err(ArgError::UnknownFlag {
                verb,
                flag: name.to_owned(),
            });
        };
        match (flag.value, inline) {
            (None, None) => given.set(flag, None)?,
            (None, Some(_)) => return Err(ArgError::UnexpectedValue { flag: flag.name }),
            (Some(_), Some(value)) => given.set(flag, Some(OsString::from(value)))?,
            (Some(_), None) => awaiting = Some(flag),
        }
    }
    if let Some(flag) = awaiting {
        return Err(missing_value(flag));
    }
    Ok(given)
}

const AGENT_ONLY: [&str; 28] = [
    "--mode",
    "--max-turns",
    "--timeout",
    "--idle-timeout",
    "--json",
    "--json-deltas",
    "--quiet",
    "--work",
    "--session",
    "--here",
    "--continue",
    "--no-tools",
    "--no-mcp",
    "--no-memory",
    "--no-skills",
    "--no-hooks",
    "--trust-project-hooks",
    "--trust-folder-config",
    "--sandbox",
    "--shell-env",
    "--effort",
    "--language",
    "--add-dir",
    "--freeze",
    "--freeze-detect-only",
    "--inbox",
    "--outbox",
    "--output-schema",
];

const MEASURE_ONLY: [&str; 2] = ["--show", "--events"];

fn count<T: std::str::FromStr>(
    given: &Given,
    flag: &'static str,
    expected: &'static str,
) -> Result<Option<T>, ArgError> {
    let Some(text) = given.text(flag)? else {
        return Ok(None);
    };
    text.parse::<T>().map(Some).map_err(|_| ArgError::BadValue {
        flag,
        given: text,
        expected,
    })
}

fn shell_env_of(given: &Given) -> Result<Vec<String>, ArgError> {
    let names = given.texts("--shell-env")?;
    if let Some(token) = names.iter().find(|name| *name == RESUME_TOKEN) {
        return Err(ArgError::BadValue {
            flag: "--shell-env",
            given: token.clone(),
            expected: "a variable other than the terminal's own token, which no command is given",
        });
    }
    match names
        .iter()
        .find(|name| EnvName::new(name.as_str()).is_err())
    {
        None => Ok(names),
        Some(bad) => Err(ArgError::BadValue {
            flag: "--shell-env",
            given: bad.clone(),
            expected: "the name of an environment variable: 1 to 255 bytes with no `=` and no NUL",
        }),
    }
}

fn add_dirs_of(given: &Given) -> Result<Vec<AddDir>, ArgError> {
    given
        .texts("--add-dir")?
        .into_iter()
        .map(|text| {
            AddDir::parse(&text).map_err(|Empty| ArgError::BadValue {
                flag: "--add-dir",
                given: text,
                expected: "a folder, `PATH` or `PATH:ro`",
            })
        })
        .collect()
}

fn trust_project_hooks_of(given: &Given) -> Result<Option<String>, ArgError> {
    sha256_of(given, "--trust-project-hooks")
}

fn trust_folder_config_of(given: &Given) -> Result<Option<String>, ArgError> {
    sha256_of(given, "--trust-folder-config")
}

fn sha256_of(given: &Given, flag: &'static str) -> Result<Option<String>, ArgError> {
    given
        .text(flag)?
        .map(|raw| {
            normalize_sha256(&raw).ok_or(ArgError::BadValue {
                flag,
                given: raw,
                expected: "a 64-character hex SHA-256 digest",
            })
        })
        .transpose()
}

fn effort_of(given: &Given) -> Result<Option<Effort>, ArgError> {
    given
        .text("--effort")?
        .map(|word| {
            Effort::from_word(&word).ok_or(ArgError::BadValue {
                flag: "--effort",
                given: word,
                expected: "one of off, low, medium, high, xhigh or max",
            })
        })
        .transpose()
}

fn freeze_of(given: &Given) -> Result<Vec<String>, ArgError> {
    let globs = given.texts("--freeze")?;
    for glob in &globs {
        if Protected::git_only()
            .with_frozen_globs([&glob.as_str()])
            .is_err()
        {
            return Err(ArgError::BadValue {
                flag: "--freeze",
                given: glob.clone(),
                expected: "a glob of paths relative to the work folder, for example `tests/**` (a `!` before one carves a path out)",
            });
        }
    }
    Ok(globs)
}

fn parse_agent(given: &Given, said: Said) -> Result<Agent, ArgError> {
    if let Some(flag) = MEASURE_ONLY.iter().find(|flag| given.has(flag)) {
        return Err(ArgError::PromptRefuses { flag });
    }
    if given.has("--json") && given.has("--quiet") {
        return Err(ArgError::ConflictingFlags {
            first: "--json",
            second: "--quiet",
        });
    }
    let tooling = match (given.has("--no-tools"), given.has("--no-mcp")) {
        (true, true) => {
            return Err(ArgError::ConflictingFlags {
                first: "--no-tools",
                second: "--no-mcp",
            });
        }
        (true, false) => Tooling::Off,
        (false, true) => Tooling::Builtin,
        (false, false) => Tooling::Listed,
    };
    if tooling == Tooling::Off && given.has("--outbox") {
        return Err(ArgError::ConflictingFlags {
            first: "--no-tools",
            second: "--outbox",
        });
    }
    if tooling == Tooling::Off && given.has("--mode") {
        return Err(ArgError::ConflictingFlags {
            first: "--no-tools",
            second: "--mode",
        });
    }
    let mode = match given.text("--mode")? {
        None => ApprovalMode::Ask,
        Some(word) => ApprovalMode::parse(&word).ok_or(ArgError::BadValue {
            flag: "--mode",
            given: word,
            expected: "one of ask, edits, plan or all",
        })?,
    };
    if given.has("--json-deltas") && !given.has("--json") {
        return Err(ArgError::NeedsFlag {
            flag: "--json-deltas",
            needs: "--json",
        });
    }
    let json_deltas = match given.text("--json-deltas")?.as_deref() {
        None | Some("on") => JsonDeltas::On,
        Some("off") => JsonDeltas::Off,
        Some(word) => {
            return Err(ArgError::BadValue {
                flag: "--json-deltas",
                given: word.to_owned(),
                expected: "on or off",
            });
        }
    };
    let output = match (given.has("--json"), given.has("--quiet")) {
        (true, _) => Output::Json,
        (false, true) => Output::Quiet,
        (false, false) => Output::Human,
    };
    Ok(Agent {
        endpoint: given.text("--endpoint")?,
        engine: given.text("--engine")?,
        config: given.value("--config").map(PathBuf::from),
        model: given.text("--model")?,
        reuse: given.text("--reuse")?,
        exclusive: given.has("--exclusive"),
        state_dir: given.value("--state-dir").map(PathBuf::from),
        key_env: given.text("--key-env")?,
        said,
        mode,
        max_turns: count(given, "--max-turns", "a whole number of turns, 1 or more")?,
        timeout: count(given, "--timeout", "a whole number of seconds, 1 or more")?,
        idle_timeout: count(
            given,
            "--idle-timeout",
            "a whole number of seconds, 1 or more",
        )?,
        output,
        json_deltas,
        opening: opening(given)?,
        work: given.value("--work").map(PathBuf::from),
        tooling,
        memory: MemoryUse::of(given),
        skills: SkillsUse::of(given),
        hooks: HooksUse::of(given),
        trust_project_hooks: trust_project_hooks_of(given)?,
        trust_folder_config: trust_folder_config_of(given)?,
        sandbox: given.text("--sandbox")?,
        shell_env: shell_env_of(given)?,
        effort: effort_of(given)?,
        add_dirs: add_dirs_of(given)?,
        freeze: freeze_of(given)?,
        frozen_mode: if given.has("--freeze-detect-only") {
            FrozenMode::DetectOnly
        } else {
            FrozenMode::Restore
        },
        project: ProjectFile::of(given),
        system: system_of(given)?,
        language: language_of(given)?,
        inbox: given.value("--inbox").map(PathBuf::from),
        outbox: given.value("--outbox").map(PathBuf::from),
        output_schema: given.value("--output-schema").map(PathBuf::from),
    })
}

fn parse_run(args: &[OsString]) -> Result<Command, ArgError> {
    let given = parse_flags(Verb::Run, args)?;
    let source = match (
        given.value("--script"),
        given.text("--prompt")?,
        given.words.as_slice(),
    ) {
        (_, _, [first, extra, ..]) => {
            return Err(ArgError::SeveralPrompts {
                first: first.clone(),
                extra: extra.clone(),
                count: given.words.len(),
            });
        }
        (Some(_), _, [_]) => {
            return Err(ArgError::ConflictingFlags {
                first: "--script",
                second: "PROMPT",
            });
        }
        (None, Some(_), [_]) => {
            return Err(ArgError::ConflictingFlags {
                first: "--prompt",
                second: "PROMPT",
            });
        }
        (None, None, [word]) => {
            let said = if word == "-" {
                Said::Stdin
            } else {
                Said::Text(word.clone())
            };
            return parse_agent(&given, said).map(|agent| Command::Agent(Box::new(agent)));
        }
        (Some(path), None, []) => RunSource::Script(PathBuf::from(path)),
        (None, Some(text), []) => RunSource::Prompt {
            text,
            project: ProjectFile::of(&given),
        },
        (Some(_), Some(_), []) => {
            return Err(ArgError::ConflictingFlags {
                first: "--script",
                second: "--prompt",
            });
        }
        (None, None, []) => return Err(ArgError::NothingToRun),
    };
    if let Some(flag) = AGENT_ONLY.iter().find(|flag| given.has(flag)) {
        return Err(ArgError::NeedsPrompt { flag });
    }
    if matches!(source, RunSource::Script(_)) && given.has("--system") {
        return Err(ArgError::ConflictingFlags {
            first: "--script",
            second: "--system",
        });
    }
    Ok(Command::Run(RunArgs {
        endpoint: given.text("--endpoint")?,
        source,
        engine: given.text("--engine")?,
        config: given.value("--config").map(PathBuf::from),
        model: given.text("--model")?,
        reuse: given.text("--reuse")?,
        exclusive: given.has("--exclusive"),
        state_dir: given.value("--state-dir").map(PathBuf::from),
        key_env: given.text("--key-env")?,
        show: given.has("--show"),
        events: given.has("--events"),
        system: system_of(&given)?,
    }))
}

fn opening(given: &Given) -> Result<Opening, ArgError> {
    let conflict = |first, second| Err(ArgError::ConflictingFlags { first, second });
    let placing = if given.has("--here") {
        Placing::HereAnyway
    } else {
        Placing::OnlyHere
    };
    match (
        given.text("--session")?,
        given.has("--new"),
        given.has("--continue"),
        placing,
    ) {
        (Some(id), false, false, placing) => Ok(Opening::Resume { id, placing }),
        (None, false | true, false, Placing::OnlyHere) => Ok(Opening::New),
        (None, false, true, Placing::OnlyHere) => Ok(Opening::Continue),
        (Some(_), true, _, _) => conflict("--session", "--new"),
        (Some(_), false, true, _) => conflict("--continue", "--session"),
        (None, true, true, _) => conflict("--continue", "--new"),
        (None, true, false, Placing::HereAnyway) => conflict("--new", "--here"),
        (None, false, true, Placing::HereAnyway) => conflict("--continue", "--here"),
        (None, false, false, Placing::HereAnyway) => Err(ArgError::NeedsFlag {
            flag: "--here",
            needs: "--session",
        }),
    }
}

fn commands_in_words() -> String {
    let words: Vec<String> = Verb::ALL
        .iter()
        .map(|verb| format!("`{}`", verb.word()))
        .collect();
    match words.split_last() {
        Some((last, first)) if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

fn parse_chat(args: &[OsString]) -> Result<ChatArgs, ArgError> {
    let given = parse_flags(Verb::Chat, args)?;
    let opening = opening(&given)?;
    if given.has("--no-tools") && given.has("--outbox") {
        return Err(ArgError::ConflictingFlags {
            first: "--no-tools",
            second: "--outbox",
        });
    }
    if given.has("--no-tools") && given.has("--mode") {
        return Err(ArgError::ConflictingFlags {
            first: "--no-tools",
            second: "--mode",
        });
    }
    let all = if given.has("--allow-all") {
        AllPermit::Granted
    } else {
        AllPermit::Withheld
    };
    let mode = match given.text("--mode")? {
        None => None,
        Some(word) => Some(ApprovalMode::parse(&word).ok_or(ArgError::BadValue {
            flag: "--mode",
            given: word,
            expected: "ask, edits, plan or all",
        })?),
    };
    if mode == Some(ApprovalMode::All) && all == AllPermit::Withheld {
        return Err(ArgError::BadValue {
            flag: "--mode",
            given: "all".to_owned(),
            expected: "ask, edits or plan without --allow-all",
        });
    }
    Ok(ChatArgs {
        endpoint: given.text("--endpoint")?,
        engine: given.text("--engine")?,
        config: given.value("--config").map(PathBuf::from),
        opening,
        work: given.value("--work").map(PathBuf::from),
        no_tools: given.has("--no-tools"),
        mcp: McpUse::of(&given),
        memory: MemoryUse::of(&given),
        skills: SkillsUse::of(&given),
        hooks: HooksUse::of(&given),
        trust_project_hooks: trust_project_hooks_of(&given)?,
        trust_folder_config: trust_folder_config_of(&given)?,
        all,
        mode,
        theme: given.text("--theme")?,
        reduced_motion: given.has("--reduced-motion"),
        sandbox: given.text("--sandbox")?,
        shell_env: shell_env_of(&given)?,
        effort: effort_of(&given)?,
        add_dirs: add_dirs_of(&given)?,
        freeze: freeze_of(&given)?,
        frozen_mode: if given.has("--freeze-detect-only") {
            FrozenMode::DetectOnly
        } else {
            FrozenMode::Restore
        },
        model: given.text("--model")?,
        reuse: given.text("--reuse")?,
        exclusive: given.has("--exclusive"),
        state_dir: given.value("--state-dir").map(PathBuf::from),
        key_env: given.text("--key-env")?,
        project: ProjectFile::of(&given),
        system: system_of(&given)?,
        language: language_of(&given)?,
        inbox: given.value("--inbox").map(PathBuf::from),
        outbox: given.value("--outbox").map(PathBuf::from),
    })
}

fn parse_send(args: &[OsString]) -> Result<SendArgs, ArgError> {
    let given = parse_flags(Verb::Send, args)?;
    let to = match (given.text("--to")?, given.value("--inbox")) {
        (Some(_), Some(_)) => {
            return Err(ArgError::ConflictingFlags {
                first: "--to",
                second: "--inbox",
            });
        }
        (Some(id), None) => Destination::Session(id),
        (None, Some(file)) => Destination::File(PathBuf::from(file)),
        (None, None) => return Err(ArgError::Send(SendWords::NoDestination)),
    };
    if given.has("--state-dir") && !given.has("--to") {
        return Err(ArgError::NeedsFlag {
            flag: "--state-dir",
            needs: "--to",
        });
    }
    let said = match given.words.as_slice() {
        [] => return Err(ArgError::Send(SendWords::Nothing)),
        [word] if word == "-" => Said::Stdin,
        [word] => Said::Text(word.clone()),
        [first, extra, ..] => {
            return Err(ArgError::Send(SendWords::Several {
                first: first.clone(),
                extra: extra.clone(),
                count: given.words.len(),
            }));
        }
    };
    Ok(SendArgs {
        to,
        from: given.text("--from")?,
        state_dir: given.value("--state-dir").map(PathBuf::from),
        said,
    })
}

fn parse_completions(args: &[OsString]) -> Result<Shell, ArgError> {
    let Some((first, rest)) = args.split_first() else {
        return Err(ArgError::MissingShell);
    };
    let word = first.to_str().ok_or_else(|| ArgError::NotUnicode {
        what: "shell name".to_owned(),
    })?;
    if word.starts_with('-') {
        return Err(ArgError::UnknownFlag {
            verb: Verb::Completions,
            flag: word.to_owned(),
        });
    }
    if let Some(extra) = rest.first() {
        let extra = extra.to_string_lossy().into_owned();
        if extra.starts_with('-') {
            return Err(ArgError::UnknownFlag {
                verb: Verb::Completions,
                flag: extra,
            });
        }
        return Err(ArgError::UnexpectedArgument {
            verb: Verb::Completions,
            given: extra,
        });
    }
    Shell::parse(word).ok_or_else(|| ArgError::UnknownShell {
        given: word.to_owned(),
    })
}

fn system_of(given: &Given) -> Result<Option<system::Source>, ArgError> {
    given
        .text("--system")?
        .map(|text| {
            system::Source::parse(&text).map_err(|system::EmptySource| ArgError::BadValue {
                flag: "--system",
                given: text,
                expected: "default, none, or the path of a text file",
            })
        })
        .transpose()
}

fn language_of(given: &Given) -> Result<Option<Language>, ArgError> {
    let Some(text) = given.text("--language")? else {
        return Ok(None);
    };
    let language = Language::parse(&text).map_err(|refusal| ArgError::BadValue {
        flag: "--language",
        given: text,
        expected: refusal.expected(),
    })?;
    if given.text("--system")?.as_deref() == Some(system::NONE_WORD) {
        return Err(ArgError::ConflictingFlags {
            first: "--language",
            second: "--system none",
        });
    }
    Ok(Some(language))
}

fn parse_memory(args: &[OsString]) -> Result<MemoryArgs, ArgError> {
    let given = parse_flags(Verb::Memory, args)?;
    if given.has("--user") && !given.has("--edit") {
        return Err(ArgError::NeedsFlag {
            flag: "--user",
            needs: "--edit",
        });
    }
    Ok(MemoryArgs {
        edit: given.has("--edit"),
        user: given.has("--user"),
        work: given.value("--work").map(PathBuf::from),
        state_dir: given.value("--state-dir").map(PathBuf::from),
    })
}

fn parse_sessions(args: &[OsString]) -> Result<SessionsArgs, ArgError> {
    let (flags, words) = apart(Verb::Sessions, args)?;
    if words.first().map(String::as_str) == Some("export") {
        parse_export(&flags, words.get(1..).unwrap_or_default())
    } else {
        parse_listing(args)
    }
}

fn parse_listing(args: &[OsString]) -> Result<SessionsArgs, ArgError> {
    let flags = args
        .strip_prefix(&[OsString::from("list")][..])
        .unwrap_or(args);
    let given = parse_flags(Verb::Sessions, flags)?;
    if let Some(flag) = EXPORT_ONLY.into_iter().find(|flag| given.has(flag)) {
        return Err(ArgError::NeedsFlag {
            flag,
            needs: "export",
        });
    }
    Ok(SessionsArgs {
        action: SessionsAction::List(SessionsListArgs {
            state_dir: given.value("--state-dir").map(PathBuf::from),
        }),
    })
}

const EXPORT_ONLY: [&str; 2] = ["--format", "--head"];

fn parse_export(flags: &[OsString], words: &[String]) -> Result<SessionsArgs, ArgError> {
    let given = parse_flags(Verb::Sessions, flags)?;
    let id = match words {
        [] => return Err(ArgError::Export(Box::new(ExportWords::NoSession))),
        [one] => one
            .parse::<SessionId>()
            .map_err(|error| ArgError::Export(Box::new(ExportWords::NotSession(error))))?,
        [first, extra, ..] => {
            return Err(ArgError::Export(Box::new(ExportWords::Several {
                first: first.clone(),
                extra: extra.clone(),
                count: words.len(),
            })));
        }
    };
    let format = match given.text("--format")?.as_deref() {
        None | Some("md" | "markdown") => ExportFormat::Markdown,
        Some("json") => ExportFormat::Json,
        Some("atif") => ExportFormat::Atif,
        Some(word) => {
            return Err(ArgError::BadValue {
                flag: "--format",
                given: word.to_owned(),
                expected: "`md`, `json` or `atif`",
            });
        }
    };
    Ok(SessionsArgs {
        action: SessionsAction::Export(SessionsExportArgs {
            id,
            format,
            head: given.text("--head")?,
            state_dir: given.value("--state-dir").map(PathBuf::from),
        }),
    })
}

fn apart(verb: Verb, args: &[OsString]) -> Result<(Vec<OsString>, Vec<String>), ArgError> {
    let mut flags: Vec<OsString> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let Some(text) = arg.to_str() else {
            return Err(ArgError::NotUnicode {
                what: format!("the argument {}", arg.to_string_lossy()),
            });
        };
        if text.starts_with("--") {
            flags.push(arg.clone());
            let name = text.split_once('=').map_or(text, |(name, _)| name);
            let takes = flag_named(verb, name).is_some_and(|flag| flag.value.is_some());
            if takes && !text.contains('=') {
                flags.extend(rest.next().cloned());
            }
        } else {
            words.push(text.to_owned());
        }
    }
    Ok((flags, words))
}

fn parse_config(args: &[OsString]) -> Result<ConfigArgs, ArgError> {
    let given = parse_flags(Verb::Config, args)?;
    if given.has("--init") && given.has("--engine") {
        return Err(ArgError::ConflictingFlags {
            first: "--init",
            second: "--engine",
        });
    }
    if given.has("--init") && given.has("--system") {
        return Err(ArgError::ConflictingFlags {
            first: "--init",
            second: "--system",
        });
    }
    if given.has("--no-tools") && !given.has("--system") {
        return Err(ArgError::NeedsFlag {
            flag: "--no-tools",
            needs: "--system",
        });
    }
    Ok(ConfigArgs {
        config: given.value("--config").map(PathBuf::from),
        engine: given.text("--engine")?,
        init: given.has("--init"),
        system: given.has("--system"),
        no_tools: given.has("--no-tools"),
        edit: None,
    })
}

fn parse_server(args: &[OsString]) -> Result<ServerArgs, ArgError> {
    let given = parse_flags(Verb::Server, args)?;
    let json = given.has("--json");
    let watch = count::<NonZeroU64>(&given, "--watch", "a whole number of seconds, 1 or more")?;
    Ok(ServerArgs {
        endpoint: given.text("--endpoint")?,
        engine: given.text("--engine")?,
        config: given.value("--config").map(PathBuf::from),
        key_env: given.text("--key-env")?,
        json,
        watch,
    })
}

fn parse_doctor(args: &[OsString]) -> Result<DoctorArgs, ArgError> {
    let given = parse_flags(Verb::Doctor, args)?;
    Ok(DoctorArgs {
        endpoint: given.text("--endpoint")?,
        engine: given.text("--engine")?,
        config: given.value("--config").map(PathBuf::from),
        model: given.text("--model")?,
        key_env: given.text("--key-env")?,
        state_dir: given.value("--state-dir").map(PathBuf::from),
        json: given.has("--json"),
        save: given.has("--save"),
        hosted_cache: given.has("--hosted-cache"),
    })
}

fn parse_config_edit(args: &[OsString]) -> Result<Option<ConfigArgs>, ArgError> {
    let (verb, usage) = match args.first().and_then(|word| word.to_str()) {
        Some("get") => ("get", "KEY"),
        Some("set") => ("set", "KEY VALUE"),
        Some("unset") => ("unset", "KEY"),
        Some("trust") => ("trust", ""),
        Some("untrust") => ("untrust", ""),
        Some(_) | None => return Ok(None),
    };
    let mut flags: Vec<OsString> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        let Some(text) = arg.to_str() else {
            return Err(ArgError::NotUnicode {
                what: format!("the argument {}", arg.to_string_lossy()),
            });
        };
        if text.starts_with("--") {
            flags.push(arg.clone());
            let name = text.split_once('=').map_or(text, |(name, _)| name);
            let takes = flag_named(Verb::Config, name).is_some_and(|flag| flag.value.is_some());
            if takes && !text.contains('=') {
                flags.extend(rest.next().cloned());
            }
        } else {
            words.push(text.to_owned());
        }
    }
    let given = parse_flags(Verb::Config, &flags)?;
    for other in ["--engine", "--init", "--system", "--no-tools"] {
        if given.has(other) {
            return Err(ArgError::ConflictingFlags {
                first: verb,
                second: other,
            });
        }
    }
    let edit = match (verb, words.as_slice()) {
        ("get", [key]) => ConfigEdit::Get { key: key.clone() },
        ("unset", [key]) => ConfigEdit::Unset { key: key.clone() },
        ("trust", []) => ConfigEdit::Trust { trusted: true },
        ("untrust", []) => ConfigEdit::Trust { trusted: false },
        ("set", [key, value]) => ConfigEdit::Set {
            key: key.clone(),
            value: value.clone(),
        },
        _ => {
            return Err(ArgError::ConfigWords {
                verb,
                usage,
                given: words.len(),
            });
        }
    };
    Ok(Some(ConfigArgs {
        config: given.value("--config").map(PathBuf::from),
        edit: Some(edit),
        ..ConfigArgs::default()
    }))
}

pub(crate) fn missing_endpoint() -> ArgError {
    let about =
        flag_named(Verb::Run, "--endpoint").map_or("the server's address", |flag| flag.about);
    ArgError::MissingFlag {
        flag: "--endpoint",
        value: "URL",
        about,
    }
}

pub(crate) fn parse(args: &[OsString], attached: Attached) -> Result<Command, ArgError> {
    let Some((first, rest)) = args.split_first() else {
        return match attached {
            Attached::Terminal => parse_chat(&[]).map(Box::new).map(Command::Chat),
            Attached::Elsewhere => Err(ArgError::NoCommand),
        };
    };
    let Some(word) = first.to_str() else {
        return Err(ArgError::UnknownCommand {
            given: first.to_string_lossy().into_owned(),
        });
    };
    match word {
        "--version" | "-V" | "--help" | "-h" if !rest.is_empty() => {
            Err(ArgError::TooManyArguments { count: args.len() })
        }
        "--version" | "-V" => Ok(Command::Version),
        "--help" | "-h" => Ok(Command::Help(Topic::Top)),
        "help" => help_of(rest, args.len()),
        "run" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Run))
        }
        "run" => parse_run(rest),
        "chat" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Chat))
        }
        "chat" => parse_chat(rest).map(Box::new).map(Command::Chat),
        "sessions" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Sessions))
        }
        "sessions" => parse_sessions(rest).map(Command::Sessions),
        "memory" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Memory))
        }
        "memory" => parse_memory(rest).map(Command::Memory),
        "config" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Config))
        }
        "config" => match parse_config_edit(rest)? {
            Some(args) => Ok(Command::Config(args)),
            None => parse_config(rest).map(Command::Config),
        },
        "doctor" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Doctor))
        }
        "doctor" => parse_doctor(rest).map(Command::Doctor),
        "server" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Server))
        }
        "server" => parse_server(rest).map(Command::Server),
        "send" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Send))
        }
        "send" => parse_send(rest).map(Command::Send),
        "completions" if rest.iter().any(|arg| arg == "--help" || arg == "-h") => {
            Ok(Command::Help(Topic::Completions))
        }
        "completions" => parse_completions(rest).map(Command::Completions),
        other => Err(ArgError::UnknownCommand {
            given: other.to_owned(),
        }),
    }
}

fn help_of(rest: &[OsString], count: usize) -> Result<Command, ArgError> {
    match rest {
        [] => Ok(Command::Help(Topic::Top)),
        [word] => match word.to_str() {
            Some("help" | "--help" | "-h") => Ok(Command::Help(Topic::Top)),
            Some(word) => Verb::named(word)
                .map(|verb| Command::Help(verb.topic()))
                .ok_or_else(|| ArgError::UnknownCommand {
                    given: word.to_owned(),
                }),
            None => Err(ArgError::UnknownCommand {
                given: word.to_string_lossy().into_owned(),
            }),
        },
        [_, _, ..] => Err(ArgError::TooManyArguments { count }),
    }
}

#[cfg(test)]
pub(crate) mod tests;
