//! The command line, parsed by hand from one table (no argument-parsing crate: the grammar is small and every refusal
//! names its flag and its next step). The table also writes `--help`, so a flag exists in the parser and in the help
//! text or in neither.
//!
//! ```text
//! tongs run (--script FILE | -p TEXT) [--endpoint URL] [--engine NAME] [--config FILE] [--model NAME]
//!           [--reuse SPEC] [--exclusive] [--state-dir DIR] [--key-env NAME] [--show] [--events]
//!           [--no-project-file] [--system SETTING]
//! tongs run (PROMPT | -) [--mode MODE] [--max-turns N] [--timeout SECONDS] [--idle-timeout SECONDS] [--json | --quiet]
//!           [--work DIR]
//!           [--session ID [--here] | -c] [--no-tools] [--no-mcp] [--sandbox NAME] [--endpoint URL] [--engine NAME]
//!           [--config FILE] [--model NAME] [--reuse SPEC] [--exclusive] [--state-dir DIR] [--key-env NAME]
//!           [--no-project-file] [--system SETTING] [--language NAME] [--no-memory] [--no-page-check] [--freeze GLOB]...
//! tongs chat [--endpoint URL] [--engine NAME] [--config FILE] [--session ID [--here] | --new | -c] [--work DIR]
//!            [--no-tools] [--theme NAME] [--reduced-motion] [--sandbox NAME] [--model NAME] [--reuse SPEC]
//!            [--exclusive] [--state-dir DIR] [--key-env NAME] [--no-project-file] [--system SETTING] [--language NAME]
//!            [--no-mcp] [--allow-all] [--no-memory] [--no-page-check] [--freeze GLOB]...
//! tongs memory [--edit [--user]] [--work DIR] [--state-dir DIR]
//! tongs config [--config FILE] [--engine NAME] [--init | --system [--no-tools]]
//! tongs doctor [--endpoint URL | --engine NAME] [--config FILE] [--model NAME] [--key-env NAME] [--state-dir DIR]
//!              [--json] [--save] [--hosted-cache]
//! tongs config (get KEY | set KEY VALUE | unset KEY) [--config FILE]
//! tongs sessions ([list] | export ID [--format WORD] [--head NAME]) [--state-dir DIR]
//! tongs --help | -h | help        tongs --version | -V        tongs run --help        tongs chat --help
//! ```
//!
//! A value is the next argument or follows an `=` (`--model=NAME`); a value that starts with `--` is taken only after
//! an `=`, so a forgotten value is a refusal, not a model called `--script`. A flag may have a one-letter form (`-p`),
//! which takes its value the same two ways.

use std::ffi::OsString;
use std::fmt;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::PathBuf;

use tongs_core::entry::EnvName;
use tongs_core::ids::{ParseIdError, SessionId};
use tongs_core::tools::{AllPermit, ApprovalMode, Protected};

use crate::adddir::{AddDir, Empty};
use crate::completions::Shell;

use crate::config::{Flags, PageCheck, Skills, normalize_sha256};
use crate::effort::Effort;
use crate::language::Language;
use crate::system;

/// A command that takes flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verb {
    /// `tongs run`.
    Run,
    /// `tongs chat`.
    Chat,
    /// `tongs sessions`: the list, or one session written out.
    Sessions,
    /// `tongs memory`.
    Memory,
    /// `tongs config`.
    Config,
    /// `tongs doctor`.
    Doctor,
    /// `tongs send`.
    Send,
    /// `tongs completions`.
    Completions,
}

/// Where the person who typed the command is: at a terminal, or not. Read once where the process is built (R18), and the
/// one fact the parser needs from outside the arguments: `tongs` typed alone means the chat only where there is a
/// person to draw it for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attached {
    /// Standard input and output are both a terminal.
    Terminal,
    /// A pipe, a file, a script or a service: nobody is there to type.
    Elsewhere,
}

impl Verb {
    /// Every command that takes flags, in the order the texts list them: the one table the parser, `tongs help
    /// COMMAND`, the refusal of an unknown command and the top help read.
    pub(crate) const ALL: [Self; 8] = [
        Self::Run,
        Self::Chat,
        Self::Sessions,
        Self::Memory,
        Self::Config,
        Self::Doctor,
        Self::Send,
        Self::Completions,
    ];

    /// The command typed as `word`, if there is one.
    fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|verb| verb.word() == word)
    }

    /// The help text of the command.
    pub(crate) const fn topic(self) -> Topic {
        match self {
            Self::Run => Topic::Run,
            Self::Chat => Topic::Chat,
            Self::Sessions => Topic::Sessions,
            Self::Memory => Topic::Memory,
            Self::Config => Topic::Config,
            Self::Doctor => Topic::Doctor,
            Self::Send => Topic::Send,
            Self::Completions => Topic::Completions,
        }
    }

    /// The command as typed.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Chat => "chat",
            Self::Sessions => "sessions",
            Self::Memory => "memory",
            Self::Config => "config",
            Self::Doctor => "doctor",
            Self::Send => "send",
            Self::Completions => "completions",
        }
    }

    /// The command's flags, in the order `--help` lists them.
    pub(crate) const fn flags(self) -> &'static [Flag] {
        match self {
            Self::Run => &RUN_FLAGS,
            Self::Chat => &CHAT_FLAGS,
            Self::Sessions => &SESSIONS_FLAGS,
            Self::Memory => &MEMORY_FLAGS,
            Self::Config => &CONFIG_FLAGS,
            Self::Doctor => &DOCTOR_FLAGS,
            Self::Send => &SEND_FLAGS,
            Self::Completions => &COMPLETIONS_FLAGS,
        }
    }
}

/// One flag of a command.
pub(crate) struct Flag {
    /// The flag as typed, with its dashes.
    pub(crate) name: &'static str,
    /// Its one-letter form with its dash (`-p`), when it has one.
    pub(crate) short: Option<&'static str>,
    /// The placeholder of its value, or `None` for a switch.
    pub(crate) value: Option<&'static str>,
    /// What it is, as a noun phrase: `--help` prints it and a missing flag's refusal quotes it.
    pub(crate) about: &'static str,
}

/// Every flag of `tongs run`, in the order `--help` lists them.
pub(crate) const RUN_FLAGS: [Flag; 41] = [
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
        about: "with a PROMPT: the most model turns the run takes before it stops as turn_limit (exit 79); default 100, the harness's own limit; at the limit the model is asked once more, with no call allowed (bounds below)",
    },
    Flag {
        name: "--timeout",
        short: None,
        value: Some("SECONDS"),
        about: "with a PROMPT: stop the whole run after this many seconds, counted from the first request (the MCP servers' start has its own bound): the request and the tool running are stopped, and the exit is 81; default none",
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
        name: "--no-page-check",
        short: None,
        value: None,
        about: "with a PROMPT: do not open the pages the session wrote or edited in a headless browser before the run ends (the config file's `page_check` is `off` for the one command); the page tool stays",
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
        about: "with a PROMPT: how much the model is asked to reason, as `tongs chat --effort`: off, low, medium, high, xhigh or max, sent the way the engine's `effort_field` (and `budget_field`, default `reasoning_budget`) in the config file says; a value the engine's entry does not declare it takes is refused before the first request (exit 64), never dropped; with none, the file's `effort`, else nothing is sent, except for an engine whose `effort_field` is reasoning_budget or that sets `budget_field` (or that declares no field and whose server declares at /props, or whose kept facts say, that it takes a budget: `reasoning_budget` as `request`), which asks for medium (4096 tokens of thinking); where none of those says it, the first start probes the server once (one request of one answer token carrying the budget field, unless $TONGS_ASK_BUDGET or the file's `ask_budget` is off) and keeps the answer: a 2xx gives no sign the server read the field and asks for the budget with a plain unconfirmed note (set `budget_field` if the server reads another name), a 400 or 422 is kept as `refused` and none is sent, any other answer keeps nothing and sends none, a row says which (`thinking_budget_asked`, `thinking_budget_refused`, `thinking_budget_unknown`), and an --effort where none is sent is refused naming why (`tongs doctor` shows what the server declares and makes the same probe)",
    },
    Flag {
        name: "--add-dir",
        short: None,
        value: Some("PATH"),
        about: "with a PROMPT: also let the file tools read, list and search the folder PATH, and write and edit in it, beside the work folder; `PATH:ro` for reading only (a write, an edit or a move into or out of it is refused by name); repeat the flag for more; a relative PATH starts at the work folder; the config file's `add_dirs` lists folders too, and the two add up. The folder is recorded in the session, so a saved one is granted the same again, and a start that gives others is refused by name. A command the model runs with shell is held to the writable ones by the sandbox (`--sandbox off` leaves commands unconfined and holds nothing, and does not widen the file tools)",
    },
    Flag {
        name: "--freeze",
        short: None,
        value: Some("GLOB"),
        about: "with a PROMPT: mark matching paths as protected (`protected: frozen path`) so writes, edits and moves are never allowed without approval in any mode, including `all` (in `tongs run`, refused to the model as `frozen: <path> is read-only in this run` while the run continues, counted under `refusals: frozen N`); repeat the flag for more; a glob is relative to the work folder (`tests/**`, `*.lock`), a `!` before one carves a path out, and the last match wins; the config file's `permissions.frozen` lists globs too, and the two add up, the flag's after the file's",
    },
];

/// Every flag of `tongs chat`, in the order `--help` lists them. The server's flags are `tongs run`'s.
pub(crate) const CHAT_FLAGS: [Flag; 33] = [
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
        name: "--no-page-check",
        short: None,
        value: None,
        about: "do not open the pages a session wrote or edited in a headless browser before a turn ends (the config file's `page_check` is `off` for this chat); the page tool stays",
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
        name: "--allow-all",
        short: None,
        value: None,
        about: "let /mode all be chosen in this chat (mode all asks about nothing; rules below); a new chat still starts in ask and no key enters it, a session opened inside the chat keeps the chat's mode, and a reopened session that was left in all is in all again only with this flag",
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
        about: "how much the model is asked to reason: off, low, medium, high, xhigh or max, sent the way the engine's `effort_field` (and `budget_field`, default `reasoning_budget`) in the config file says (`reasoning_effort` for a level; `thinking` or `template_kwargs` for off; `reasoning_budget` or `budget_field` for a level as a count of tokens of thinking, low 1024, medium 4096, high 16384, xhigh 32768, max -1 for no cap, and for off as `template_kwargs` does); a value the engine's entry does not declare it takes is refused before the chat starts, never dropped; with none, the engine's `effort` in the file, else the file's `effort`, else nothing is sent, except for an engine whose `effort_field` is reasoning_budget or that sets `budget_field` (or that declares no field and whose server declares at /props, or whose kept facts say, that it takes a budget: `reasoning_budget` as `request`), which asks for medium (4096) and says so once without claiming the server confirmed it; where none of those says it, the first start probes the server once (one request of one answer token carrying the budget field, unless $TONGS_ASK_BUDGET or the file's `ask_budget` is off) and keeps the answer: a 2xx gives no sign the server read the field and asks for the budget with a plain unconfirmed note (set `budget_field` if the server reads another name), a 400 or 422 is kept as `refused` and none is sent, any other answer keeps nothing and sends none, a row says which (`thinking_budget_asked`, `thinking_budget_refused`, `thinking_budget_unknown`), and an --effort where none is sent is refused naming why (`tongs doctor` shows what the server declares and makes the same probe); a `/model` switch applies the other engine's own `effort`, never this flag",
    },
    Flag {
        name: "--add-dir",
        short: None,
        value: Some("PATH"),
        about: "also let the file tools read, list and search the folder PATH, and write and edit in it, beside the work folder; `PATH:ro` for reading only (a write, an edit or a move into or out of it is refused by name); repeat the flag for more; a relative PATH starts at the work folder; the config file's `add_dirs` lists folders too, and the two add up. The folder is recorded in the session, so a saved one is granted the same again, and a start that gives others is refused by name. A command the model runs with shell is held to the writable ones by the sandbox (`--sandbox off` leaves commands unconfined and holds nothing, and does not widen the file tools)",
    },
    Flag {
        name: "--freeze",
        short: None,
        value: Some("GLOB"),
        about: "mark matching paths as protected (`protected: frozen path`) so writes, edits and moves ask one-shot in every mode, including `all` (never offering `always`); repeat the flag for more; a glob is relative to the work folder (`tests/**`, `*.lock`), a `!` before one carves a path out, and the last match wins; the config file's `permissions.frozen` lists globs too, and the two add up, the flag's after the file's",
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

/// The flags of `tongs sessions`. `--format` and `--head` are `export`'s alone: with the listing, or with no word at all,
/// each is refused by name.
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
        about: "with export: md (or markdown) writes a Markdown document and json one JSON object; without it, md",
    },
    Flag {
        name: "--head",
        short: None,
        value: Some("NAME"),
        about: "with export: the head whose path is written; without it, the active head",
    },
];

/// The flags of `tongs memory`.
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

/// The flags of `tongs send`.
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

/// The flags of `tongs completions`.
pub(crate) const COMPLETIONS_FLAGS: [Flag; 0] = [];

/// The flags of `tongs config`.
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

/// The flags of `tongs doctor`: the server's flags are `tongs run`'s, and the ones that say what else to ask and what to do
/// with what was found.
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
        about: "print one JSON object with the same facts instead of the rows",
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

/// The arguments of `tongs doctor`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DoctorArgs {
    /// `--endpoint`, when given; the environment or the chosen engine may give it instead.
    pub(crate) endpoint: Option<String>,
    /// `--engine`.
    pub(crate) engine: Option<String>,
    /// `--config`.
    pub(crate) config: Option<PathBuf>,
    /// `--model`.
    pub(crate) model: Option<String>,
    /// `--key-env`.
    pub(crate) key_env: Option<String>,
    /// `--state-dir`.
    pub(crate) state_dir: Option<PathBuf>,
    /// `--json`.
    pub(crate) json: bool,
    /// `--save`.
    pub(crate) save: bool,
    /// `--hosted-cache`.
    pub(crate) hosted_cache: bool,
}

impl DoctorArgs {
    /// What the flags say of the settings.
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

/// The arguments of `tongs config`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConfigArgs {
    /// `--config`.
    pub(crate) config: Option<PathBuf>,
    /// `--engine`.
    pub(crate) engine: Option<String>,
    /// `--init`.
    pub(crate) init: bool,
    /// `--system`: print the system text a new session would send.
    pub(crate) system: bool,
    /// `--no-tools`: for that text, a session with no tools.
    pub(crate) no_tools: bool,
    /// `get`, `set` or `unset` with its words; `None` for the command that shows the settings.
    pub(crate) edit: Option<ConfigEdit>,
}

/// What `tongs config get`, `set` and `unset` were asked to do, with the words typed after them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConfigEdit {
    /// `get KEY`: the value in force.
    Get { key: String },
    /// `set KEY VALUE`: write the key in the config file.
    Set { key: String, value: String },
    /// `unset KEY`: remove the key from the config file.
    Unset { key: String },
}

/// The arguments of `tongs memory`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MemoryArgs {
    /// `--edit`: open a notes file in the person's editor.
    pub(crate) edit: bool,
    /// `--user`: with `--edit`, the file of every folder.
    pub(crate) user: bool,
    /// `--work`.
    pub(crate) work: Option<PathBuf>,
    /// `--state-dir`.
    pub(crate) state_dir: Option<PathBuf>,
}

/// The arguments of `tongs sessions`: the listing, or one session written out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionsArgs {
    /// What was asked for: the list, or an export.
    pub(crate) action: SessionsAction,
}

/// What `tongs sessions` does: list the sessions, or write one out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SessionsAction {
    /// `tongs sessions [list]`: one line a session.
    List(SessionsListArgs),
    /// `tongs sessions export ID`: one session's path, as a document.
    Export(SessionsExportArgs),
}

/// The arguments of `tongs sessions list`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionsListArgs {
    /// `--state-dir`.
    pub(crate) state_dir: Option<PathBuf>,
}

/// The arguments of `tongs sessions export ID`, checked for shape; the session and the head are looked for where it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionsExportArgs {
    /// `ID`: the session to write out.
    pub(crate) id: SessionId,
    /// `--format`; `md` when not given.
    pub(crate) format: ExportFormat,
    /// `--head`, when given; the session's active head when not.
    pub(crate) head: Option<String>,
    /// `--state-dir`.
    pub(crate) state_dir: Option<PathBuf>,
}

/// The form `tongs sessions export` writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ExportFormat {
    /// `--format md` (or `markdown`): a Markdown document, the default.
    #[default]
    Markdown,
    /// `--format json`: one JSON object.
    Json,
}

/// Whether a new session reads the project's instruction file into its system text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectFile {
    /// The default of a chat and a prompt: read the folder's project file, when it has one.
    Read,
    /// `--no-project-file`, and the only way of a script run: do not look for it.
    Skip,
}

impl ProjectFile {
    /// What the command line says: the switch given or not.
    fn of(given: &Given) -> Self {
        if given.has("--no-project-file") {
            Self::Skip
        } else {
            Self::Read
        }
    }
}

/// Whether `tongs chat` and `tongs run PROMPT` start the MCP servers the config file lists (`tongs run -p` and `--script` have
/// no tools, so they start none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum McpUse {
    /// The file's servers are started (the default).
    Listed,
    /// `--no-mcp`: none is started and nothing is said of them.
    Off,
}

impl McpUse {
    /// What the switch `--no-mcp` says: given, none is started.
    fn of(given: &Given) -> Self {
        if given.has("--no-mcp") {
            Self::Off
        } else {
            Self::Listed
        }
    }
}

/// Whether `tongs chat` and `tongs run PROMPT` leave memory to the config file or turn it off for this one command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemoryUse {
    /// The config file's `memory` decides, and it is on when the file says nothing (the default).
    Config,
    /// `--no-memory`: no note, no tool, and no notes file read or written, whatever the file says.
    Off,
}

impl MemoryUse {
    /// What the switch `--no-memory` says: given, memory is off for this command.
    fn of(given: &Given) -> Self {
        if given.has("--no-memory") {
            Self::Off
        } else {
            Self::Config
        }
    }

    /// Whether the command line turned memory off: the one fact the settings' resolution reads of it.
    pub(crate) const fn is_off(self) -> bool {
        matches!(self, Self::Off)
    }
}

/// Whether `tongs chat` and `tongs run PROMPT` leave Agent Skills to the config file or turn them off for this command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkillsUse {
    /// The config file's `skills` decides, and it is on when the file says nothing (the default).
    Config,
    /// `--no-skills`: no discovery, no `# Skills` block, and no `skill` tool, whatever the file says.
    Off,
}

impl SkillsUse {
    /// What the switch `--no-skills` says: given, skills are off for this command.
    fn of(given: &Given) -> Self {
        if given.has("--no-skills") {
            Self::Off
        } else {
            Self::Config
        }
    }

    /// Whether the command line turned skills off: the one fact the settings' resolution reads of it.
    pub(crate) const fn is_off(self) -> bool {
        matches!(self, Self::Off)
    }
}

/// Whether `tongs chat` and `tongs run PROMPT` leave the page check to the config file or turn it off for this command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageCheckUse {
    /// The config file's `page_check` decides, and it is on when the file says nothing (the default).
    Config,
    /// `--no-page-check`: no page is opened before a turn ends, whatever the file says.
    Off,
}

impl PageCheckUse {
    /// What the switch `--no-page-check` says: given, the check is off for this command.
    fn of(given: &Given) -> Self {
        if given.has("--no-page-check") {
            Self::Off
        } else {
            Self::Config
        }
    }

    /// Whether the command line turned the check off: the one fact the settings' resolution reads of it.
    pub(crate) const fn is_off(self) -> bool {
        matches!(self, Self::Off)
    }
}

/// Whether `tongs chat` and `tongs run PROMPT` leave lifecycle hooks to the config file or turn them off for this command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HooksUse {
    /// The config file's `hooks` decides, and none run when the file says nothing (the default).
    #[default]
    Config,
    /// `--no-hooks`: no lifecycle hook runs, whatever the file says.
    Off,
}

impl HooksUse {
    /// What the switch `--no-hooks` says: given, hooks are off for this command.
    fn of(given: &Given) -> Self {
        if given.has("--no-hooks") {
            Self::Off
        } else {
            Self::Config
        }
    }

    /// Whether the command line turned hooks off.
    pub(crate) const fn is_off(self) -> bool {
        matches!(self, Self::Off)
    }
}

/// What `tongs run` runs: exactly one of the two ways to say it, and what each says of the project file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunSource {
    /// `--script FILE`: the file of directives. A script is the measuring tool, so the bytes it sends do not depend on
    /// the folder it is run from: it never reads the project file, and holds no choice about it. A script that wants
    /// text in its system message says it in a `system` line.
    Script(PathBuf),
    /// `--prompt TEXT`: one user turn, the text as typed (standard input is put after it when the run starts, because
    /// whether it is a terminal is a fact of the process, not of the command line). It reads the project file unless
    /// `--no-project-file` says not to.
    Prompt { text: String, project: ProjectFile },
}

/// Where the prompt of `tongs run PROMPT` comes from: the one word typed after the flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Said {
    /// The word is the prompt. Standard input is not read, so a script that has none to give cannot hang on it.
    Text(String),
    /// The word is `-`: the prompt is standard input, read to its end.
    Stdin,
}

/// What `tongs run PROMPT` writes where: the text, the rows beside it, or the events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Output {
    /// The final text on stdout; one row a tool call and a summary line on stderr (the default).
    Human,
    /// `--json`: every event as a JSON line on stdout, the last the `result`; stderr holds refusals only.
    Json,
    /// `--quiet`: the final text on stdout and nothing else.
    Quiet,
}

/// How `--json` writes the text a model streams.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum JsonDeltas {
    /// `--json-deltas on`, and what `--json` has always done: one `text_delta` or `thought_delta` line a piece the engine
    /// sent.
    #[default]
    On,
    /// `--json-deltas off`: one `text_delta` or `thought_delta` line a finished block, holding all of its text.
    Off,
}

/// Which tools `tongs run PROMPT` lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tooling {
    /// `--no-tools`: none, and no MCP server is started.
    Off,
    /// `--no-mcp`: the built-in tools only.
    Builtin,
    /// The built-in tools and the config file's MCP servers (the default).
    Listed,
}

impl Tooling {
    /// Whether no tool is listed.
    pub(crate) const fn no_tools(self) -> bool {
        matches!(self, Self::Off)
    }

    /// What this says of the MCP servers: started unless `--no-mcp` or `--no-tools` said not to.
    pub(crate) const fn mcp(self) -> McpUse {
        match self {
            Self::Off | Self::Builtin => McpUse::Off,
            Self::Listed => McpUse::Listed,
        }
    }
}

/// `tongs run PROMPT`: the chat's tool loop with nobody to ask. What the command line says of it, checked for shape; the
/// values are checked where they are used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Agent {
    /// `--endpoint`, when given; the environment or the chosen engine may give it instead.
    pub(crate) endpoint: Option<String>,
    pub(crate) engine: Option<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<String>,
    pub(crate) exclusive: bool,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) key_env: Option<String>,
    /// The prompt, or that it is standard input.
    pub(crate) said: Said,
    /// `--mode`: what runs without asking; `ask` when not given.
    pub(crate) mode: ApprovalMode,
    /// `--max-turns`; `None` is the harness's own limit.
    pub(crate) max_turns: Option<NonZeroU32>,
    /// `--timeout`, in seconds; `None` is no bound.
    pub(crate) timeout: Option<NonZeroU64>,
    /// `--idle-timeout`, in seconds; `None` is the file's `idle_timeout`, else the harness's default.
    pub(crate) idle_timeout: Option<NonZeroU64>,
    pub(crate) output: Output,
    /// `--json-deltas`: with `--json`, whether each streamed piece of text is a line or each finished block is.
    pub(crate) json_deltas: JsonDeltas,
    /// A new session, or the one `--session` or `-c` names.
    pub(crate) opening: Opening,
    /// `--work`, when given.
    pub(crate) work: Option<PathBuf>,
    pub(crate) tooling: Tooling,
    /// `--no-memory`: no notes in, no memory tools, no notes file read or written.
    pub(crate) memory: MemoryUse,
    /// `--no-skills`: no Agent Skills discovered, no `# Skills` block, no `skill` tool.
    pub(crate) skills: SkillsUse,
    /// `--no-page-check`: no page opened before a turn ends.
    pub(crate) page_check: PageCheckUse,
    /// `--no-hooks`: leave hooks to the file or turn them off for this command.
    pub(crate) hooks: HooksUse,
    /// `--trust-project-hooks=<sha256>`: exact 64-hex SHA-256 to trust for this run's repository hooks.
    pub(crate) trust_project_hooks: Option<String>,
    /// `--sandbox`, as written; its word is checked where it is used.
    pub(crate) sandbox: Option<String>,
    /// Every `--shell-env`, in the order given: names of variables of tongs's own environment, each already a variable name.
    pub(crate) shell_env: Vec<String>,
    /// `--effort`: the level asked for; checked against the engine where the session starts.
    pub(crate) effort: Option<Effort>,
    /// Every `--add-dir`, in the order given.
    pub(crate) add_dirs: Vec<AddDir>,
    /// Every `--freeze`, in the order given: globs of paths no tool may change, after the config file's list.
    pub(crate) freeze: Vec<String>,
    /// What a new session's system text reads of the project file.
    pub(crate) project: ProjectFile,
    /// `--system`, when given: the config file's `system` and then the default stand behind it.
    pub(crate) system: Option<system::Source>,
    /// `--language`, when given: the config file's `language` stands behind it.
    pub(crate) language: Option<Language>,
    /// `--inbox`, as written: the file whose lines the run reads as messages.
    pub(crate) inbox: Option<PathBuf>,
    /// `--outbox`, as written: the file the `tell` tool appends to; with it the tool is listed.
    pub(crate) outbox: Option<PathBuf>,
    /// `--output-schema`, as written: JSON Schema file validated against the final answer in phase 2.
    pub(crate) output_schema: Option<PathBuf>,
}

/// The arguments of `tongs run`, checked for shape; their values are checked where they are used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunArgs {
    /// `--endpoint`, when given; the environment or the chosen engine may give it instead.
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
    /// `--system`, when given; only a `-p` run has it (a script writes its own `system` line).
    pub(crate) system: Option<system::Source>,
}

impl RunArgs {
    /// What the run's flags say of the settings.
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
    /// What the run's flags say of the settings.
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
            page_check: self.page_check.is_off().then_some(PageCheck::Off),
            hooks: self.hooks,
            max_turns: self.max_turns,
            timeout: self.timeout,
            idle_timeout: self.idle_timeout,
            effort: self.effort,
            add_dirs: &self.add_dirs,
            freeze: &self.freeze,
            ..Flags::default()
        }
    }
}

/// What `--session` does with a session that was not started in this folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placing {
    /// The session must belong to this folder: one of another folder, or one whose folder was not recorded, is refused
    /// by name before the terminal is taken (the default).
    OnlyHere,
    /// `--here`: the session is opened in this folder whatever folder it was started in, on purpose.
    HereAnyway,
}

/// Which session `tongs chat` talks in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    /// A new session (`--new`, the default).
    New,
    /// The session with this id, as typed (`--session ID`), and whether another folder's may be opened.
    Resume { id: String, placing: Placing },
    /// The session used last among those of this folder (`--continue`, `-c`): which one that is, is read from the
    /// state directory.
    Continue,
}

/// The arguments of `tongs chat`, checked for shape; their values are checked where they are used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatArgs {
    /// `--endpoint`, when given.
    pub(crate) endpoint: Option<String>,
    pub(crate) engine: Option<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) opening: Opening,
    pub(crate) work: Option<PathBuf>,
    pub(crate) no_tools: bool,
    /// Whether the config file's MCP servers are started.
    pub(crate) mcp: McpUse,
    /// `--no-memory`: no notes in, no memory tools, no notes file read or written.
    pub(crate) memory: MemoryUse,
    /// `--no-skills`: no Agent Skills discovered, no `# Skills` block, no `skill` tool.
    pub(crate) skills: SkillsUse,
    /// `--no-page-check`: no page opened before a turn ends.
    pub(crate) page_check: PageCheckUse,
    /// `--no-hooks`: leave hooks to the file or turn them off for this command.
    pub(crate) hooks: HooksUse,
    /// `--trust-project-hooks=<sha256>`: exact 64-hex SHA-256 to trust for this run's repository hooks.
    pub(crate) trust_project_hooks: Option<String>,
    /// `--allow-all`: whether `/mode all` can be chosen in this chat.
    pub(crate) all: AllPermit,
    pub(crate) theme: Option<String>,
    pub(crate) reduced_motion: bool,
    /// `--sandbox`, as written; its word is checked where it is used.
    pub(crate) sandbox: Option<String>,
    /// Every `--shell-env`, in the order given: names of variables of tongs's own environment, each already a variable name.
    pub(crate) shell_env: Vec<String>,
    /// `--effort`: the level asked for; checked against the engine where the session starts.
    pub(crate) effort: Option<Effort>,
    /// Every `--add-dir`, in the order given.
    pub(crate) add_dirs: Vec<AddDir>,
    /// Every `--freeze`, in the order given: globs of paths no tool may change, after the config file's list.
    pub(crate) freeze: Vec<String>,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<String>,
    pub(crate) exclusive: bool,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) key_env: Option<String>,
    pub(crate) project: ProjectFile,
    /// `--system`, when given.
    pub(crate) system: Option<system::Source>,
    /// `--language`, when given: the config file's `language` stands behind it.
    pub(crate) language: Option<Language>,
    /// `--inbox`, as written: the file whose lines the chat's sessions read as messages.
    pub(crate) inbox: Option<PathBuf>,
    /// `--outbox`, as written: the file the `tell` tool appends to; with it the tool is listed.
    pub(crate) outbox: Option<PathBuf>,
}

impl ChatArgs {
    /// What the chat's flags say of the settings.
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
            page_check: self.page_check.is_off().then_some(PageCheck::Off),
            hooks: self.hooks,
            effort: self.effort,
            add_dirs: &self.add_dirs,
            freeze: &self.freeze,
            ..Flags::default()
        }
    }
}

/// The arguments of `tongs send`, checked for shape; their values are checked where they are used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SendArgs {
    /// Where the message goes: a session's inbox by id, or a file.
    pub(crate) to: Destination,
    /// `--from`, as written; `user` when not given.
    pub(crate) from: Option<String>,
    /// `--state-dir`, when given.
    pub(crate) state_dir: Option<PathBuf>,
    /// The message, or that it is standard input.
    pub(crate) said: Said,
}

/// Where `tongs send` writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Destination {
    /// `--to ID`: the inbox the session's journal records.
    Session(String),
    /// `--inbox FILE`.
    File(PathBuf),
}

/// Which help text to print.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Topic {
    /// `tongs --help`.
    Top,
    /// `tongs run --help`.
    Run,
    /// `tongs chat --help`.
    Chat,
    /// `tongs sessions --help`.
    Sessions,
    /// `tongs memory --help`.
    Memory,
    /// `tongs config --help`.
    Config,
    /// `tongs doctor --help`.
    Doctor,
    /// `tongs send --help`.
    Send,
    /// `tongs completions --help`.
    Completions,
}

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// Print the version.
    Version,
    /// Print a help text.
    Help(Topic),
    /// Run a script, or one prompt with no tools.
    Run(RunArgs),
    /// Run one prompt with the chat's tools and nobody to ask.
    Agent(Box<Agent>),
    /// Chat in the terminal.
    Chat(Box<ChatArgs>),
    /// List the sessions, or write one out.
    Sessions(SessionsArgs),
    /// Show the notes earlier sessions saved, or open a notes file in the person's editor.
    Memory(MemoryArgs),
    /// Show the config file and the settings it gives, or write a starter.
    Config(ConfigArgs),
    /// Ask the server what it can do, and say what tongs will do about each gap.
    Doctor(DoctorArgs),
    /// Append one message to an inbox.
    Send(SendArgs),
    /// Print a shell completion script.
    Completions(Shell),
}

/// Why a command line is not accepted; every variant names the flag or word it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArgError {
    /// No argument at all, where there is no terminal to start the chat on.
    NoCommand,
    /// The first argument is not a command.
    UnknownCommand { given: String },
    /// A flag the command does not have.
    UnknownFlag { verb: Verb, flag: String },
    /// A flag the command cannot do without is missing (today the endpoint, which no flag, variable or engine gave).
    MissingFlag {
        flag: &'static str,
        value: &'static str,
        about: &'static str,
    },
    /// A flag that takes a value has none.
    MissingValue {
        flag: &'static str,
        value: &'static str,
    },
    /// A switch was given a value with `=`.
    UnexpectedValue { flag: &'static str },
    /// A flag given twice.
    RepeatedFlag { flag: &'static str },
    /// A word that is not a flag where the command takes only flags.
    UnexpectedArgument { verb: Verb, given: String },
    /// `tongs run` was given neither `--script`, `--prompt` nor a PROMPT.
    NothingToRun,
    /// `tongs run` was given more than one word that is not a flag: `first` and `extra`, `count` words in all.
    SeveralPrompts {
        first: String,
        extra: String,
        count: usize,
    },
    /// `tongs send` was given no message, several, or nowhere to send it.
    Send(SendWords),
    /// `tongs sessions export` was given no session, several, a word that is no session id, or a head the session
    /// does not have.
    Export(Box<ExportWords>),
    /// A flag whose value is not one the flag takes.
    BadValue {
        flag: &'static str,
        given: String,
        expected: &'static str,
    },
    /// A flag of `tongs run PROMPT` given to a `--script` or `-p` run, which has no tools to bound or permit.
    NeedsPrompt { flag: &'static str },
    /// A flag of the measuring runs (`--show`, `--events`) given with a PROMPT.
    PromptRefuses { flag: &'static str },
    /// Two flags that exclude each other were both given.
    ConflictingFlags {
        first: &'static str,
        second: &'static str,
    },
    /// `tongs config get`, `set` or `unset` was given the wrong number of words.
    ConfigWords {
        verb: &'static str,
        usage: &'static str,
        given: usize,
    },
    /// A flag that only goes with another was given without it.
    NeedsFlag {
        flag: &'static str,
        needs: &'static str,
    },
    /// `--help` or `--version` with another argument.
    TooManyArguments { count: usize },
    /// An argument or a value that is not UTF-8 where text is needed.
    NotUnicode { what: String },
    /// `tongs completions` was given no shell name.
    MissingShell,
    /// `tongs completions` was given a shell name other than `bash`, `zsh`, or `fish`.
    UnknownShell { given: String },
}

impl ArgError {
    /// The name a script can match on.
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

/// At most this many characters of an argument are quoted back.
// PIN(2026-12-09): design value; a prompt typed where a flag belongs is quoted for its start only.
const QUOTED: usize = 40;

/// `text`, cut to [`QUOTED`] characters with an ellipsis when longer.
fn quoted(text: &str) -> String {
    let mut shown: String = text.chars().take(QUOTED).collect();
    if text.chars().count() > QUOTED {
        shown.push('…');
    }
    shown
}

/// The refusal of a word that is not a flag, as the command `verb` that was given it says it: what that command takes.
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

/// What `tongs send` was given wrong besides a flag (design §7.8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SendWords {
    /// No message.
    Nothing,
    /// More than one word that is not a flag: `first` and `extra`, `count` words in all.
    Several {
        first: String,
        extra: String,
        count: usize,
    },
    /// Neither `--to` nor `--inbox`.
    NoDestination,
}

impl SendWords {
    /// The refusal's name.
    const fn name(&self) -> &'static str {
        match self {
            Self::Nothing => "nothing_to_send",
            Self::Several { .. } => "several_messages",
            Self::NoDestination => "no_destination",
        }
    }
}

impl fmt::Display for SendWords {
    /// The sentence after the name: what was wrong and the next step.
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

/// What `tongs sessions export` was given wrong besides a flag (design §11.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExportWords {
    /// No word after `export`.
    NoSession,
    /// More than one word after `export`: `first` and `extra`, `count` words in all.
    Several {
        first: String,
        extra: String,
        count: usize,
    },
    /// The word after `export` is not a session id.
    NotSession(ParseIdError),
    /// `--head` names a head the session does not have; `heads` are the ones it has, by name, the active one marked.
    UnknownHead {
        session: SessionId,
        head: String,
        heads: Vec<String>,
    },
}

impl ExportWords {
    /// The refusal's name.
    const fn name(&self) -> &'static str {
        match self {
            Self::NoSession => "no_session_id",
            Self::Several { .. } => "several_session_ids",
            Self::NotSession(_) => "not_hex",
            Self::UnknownHead { .. } => "unknown_head",
        }
    }
}

impl fmt::Display for ExportWords {
    /// The sentence after the name: what was wrong and the next step.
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
        }
    }
}

impl fmt::Display for ArgError {
    /// `<name>: <what> — <next step>` (R3, design §12).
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

/// What was given for each flag: its value, or `None` for a switch that was set.
#[derive(Default)]
struct Given {
    entries: Vec<(&'static Flag, Option<OsString>)>,
    /// The words that are not flags, in order: only `tongs run` and `tongs send` take any (a PROMPT or a message, or `-` for standard input).
    words: Vec<String>,
}

/// The flag of `verb` with this name.
fn flag_named(verb: Verb, name: &str) -> Option<&'static Flag> {
    verb.flags()
        .iter()
        .find(|flag| flag.name == name || flag.short == Some(name))
}

/// The flags that may be given more than once: each occurrence adds a value.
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

    /// Every value of a repeatable flag, in the order given, each of which must be text.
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

    /// A value that must be text.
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

/// The refusal for a flag that takes a value and was not given one.
const fn missing_value(flag: &Flag) -> ArgError {
    ArgError::MissingValue {
        flag: flag.name,
        value: placeholder(flag),
    }
}

/// The placeholder of a flag's value.
const fn placeholder(flag: &Flag) -> &'static str {
    match flag.value {
        Some(value) => value,
        None => "",
    }
}

/// Reads the flags after `tongs <verb>`.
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

/// The flags only `tongs run PROMPT` has, which a script or `-p` run refuses by name.
const AGENT_ONLY: [&str; 27] = [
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
    "--no-page-check",
    "--no-hooks",
    "--trust-project-hooks",
    "--sandbox",
    "--shell-env",
    "--effort",
    "--language",
    "--add-dir",
    "--freeze",
    "--inbox",
    "--outbox",
    "--output-schema",
];

/// The flags only a script or `-p` run has, which `tongs run PROMPT` refuses by name.
const MEASURE_ONLY: [&str; 2] = ["--show", "--events"];

/// A number flag's value: a whole number of at least 1, or the refusal that names the flag, what was given and what is
/// wanted.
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

/// The names `--shell-env` was given, each checked to be a variable name: a name `shell` could never be handed is refused
/// here, by flag, and not as a defect where the session records its variables.
fn shell_env_of(given: &Given) -> Result<Vec<String>, ArgError> {
    let names = given.texts("--shell-env")?;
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

/// The folders `--add-dir` was given, each `PATH` or `PATH:ro`: text with no path in it is refused here, by flag.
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

/// `--trust-project-hooks`: a 64-character hex SHA-256 digest, normalized to lowercase.
fn trust_project_hooks_of(given: &Given) -> Result<Option<String>, ArgError> {
    given
        .text("--trust-project-hooks")?
        .map(|raw| {
            normalize_sha256(&raw).ok_or(ArgError::BadValue {
                flag: "--trust-project-hooks",
                given: raw,
                expected: "a 64-character hex SHA-256 digest",
            })
        })
        .transpose()
}

/// `--effort`: one of the words `off`, `low`, `medium`, `high`, `xhigh` and `max`.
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

/// The globs `--freeze` was given, each checked to be a pattern the core accepts: one that is not is refused here, by
/// flag, and not as a config defect where the session is about to start.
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

/// What `tongs run PROMPT` is, from the one word and the flags.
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
        page_check: PageCheckUse::of(given),
        hooks: HooksUse::of(given),
        trust_project_hooks: trust_project_hooks_of(given)?,
        sandbox: given.text("--sandbox")?,
        shell_env: shell_env_of(given)?,
        effort: effort_of(given)?,
        add_dirs: add_dirs_of(given)?,
        freeze: freeze_of(given)?,
        project: ProjectFile::of(given),
        system: system_of(given)?,
        language: language_of(given)?,
        inbox: given.value("--inbox").map(PathBuf::from),
        outbox: given.value("--outbox").map(PathBuf::from),
        output_schema: given.value("--output-schema").map(PathBuf::from),
    })
}

/// Reads the arguments after `tongs run`.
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
    // A script writes its own `system` line, and what it sends must not depend on the setting: refused, not ignored.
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

/// Which session a command opens: a new one, or the one `--session` or `--continue` names (with `--here` for a session of
/// another folder). `tongs run` has no `--new`: it is the default.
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

/// The commands of [`Verb::ALL`] as a sentence part: "`run`, `chat`, `sessions` and `config`".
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

/// Reads the arguments after `tongs chat`.
fn parse_chat(args: &[OsString]) -> Result<ChatArgs, ArgError> {
    let given = parse_flags(Verb::Chat, args)?;
    let opening = opening(&given)?;
    if given.has("--no-tools") && given.has("--outbox") {
        return Err(ArgError::ConflictingFlags {
            first: "--no-tools",
            second: "--outbox",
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
        page_check: PageCheckUse::of(&given),
        hooks: HooksUse::of(&given),
        trust_project_hooks: trust_project_hooks_of(&given)?,
        all: if given.has("--allow-all") {
            AllPermit::Granted
        } else {
            AllPermit::Withheld
        },
        theme: given.text("--theme")?,
        reduced_motion: given.has("--reduced-motion"),
        sandbox: given.text("--sandbox")?,
        shell_env: shell_env_of(&given)?,
        effort: effort_of(&given)?,
        add_dirs: add_dirs_of(&given)?,
        freeze: freeze_of(&given)?,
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

/// Reads the arguments after `tongs send`.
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

/// Parses `tongs completions (bash | zsh | fish)`.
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

/// The `--system` flag's value as a choice, when given.
///
/// # Errors
///
/// [`ArgError::BadValue`] for an empty value, which names no choice.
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

/// The `--language` flag's value, when given.
///
/// # Errors
///
/// [`ArgError::BadValue`] for a value that is empty, longer than 40 characters or holds a control character, which names
/// the flag and what was wrong; [`ArgError::ConflictingFlags`] for one given beside `--system none`, because a system
/// text of no text of its own has nowhere to say it.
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

/// Reads the arguments after `tongs memory`.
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

/// Reads the arguments after `tongs sessions`: `export ID` and its flags (in any order), or the listing (`list` may be
/// left out). `list export` is not an export: the word is the listing's alone when it comes first.
fn parse_sessions(args: &[OsString]) -> Result<SessionsArgs, ArgError> {
    let (flags, words) = apart(Verb::Sessions, args)?;
    if words.first().map(String::as_str) == Some("export") {
        parse_export(&flags, words.get(1..).unwrap_or_default())
    } else {
        parse_listing(args)
    }
}

/// Reads the arguments of the listing, `tongs sessions [list]`, which has no use for `export`'s two flags.
fn parse_listing(args: &[OsString]) -> Result<SessionsArgs, ArgError> {
    // `list` is the one listing there is; it may be left out.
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

/// The flags of `tongs sessions` that only `export` takes.
const EXPORT_ONLY: [&str; 2] = ["--format", "--head"];

/// Reads the flags and words after `tongs sessions export`: the id and the flags, in any order.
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
        Some(word) => {
            return Err(ArgError::BadValue {
                flag: "--format",
                given: word.to_owned(),
                expected: "`md` or `json`",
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

/// The flags and the words of `args` after `tongs <verb>`, apart: a flag that takes a value keeps the argument after
/// it, and every other argument is a word. The flags are then read as everywhere ([`parse_flags`]), which refuses the
/// ones the command does not have.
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

/// Reads the arguments after `tongs config`.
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

/// Reads the arguments after `tongs doctor`.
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

/// Reads `tongs config get KEY`, `set KEY VALUE` and `unset KEY`; `None` when the first word is none of the three, so the
/// words are the command that shows the settings (which takes flags only).
fn parse_config_edit(args: &[OsString]) -> Result<Option<ConfigArgs>, ArgError> {
    let (verb, usage) = match args.first().and_then(|word| word.to_str()) {
        Some("get") => ("get", "KEY"),
        Some("set") => ("set", "KEY VALUE"),
        Some("unset") => ("unset", "KEY"),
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

/// The refusal of `tongs run` when no flag, variable or engine gave the server's address: the flag's own entry in the
/// table, so the help and the refusal say the same.
pub(crate) fn missing_endpoint() -> ArgError {
    let about =
        flag_named(Verb::Run, "--endpoint").map_or("the server's address", |flag| flag.about);
    ArgError::MissingFlag {
        flag: "--endpoint",
        value: "URL",
        about,
    }
}

/// Reads the command line, without the program name, typed `attached` as it is.
///
/// `tongs` alone is the chat with its defaults on a terminal, and [`ArgError::NoCommand`] anywhere else: the one place
/// that says which command the bare form means, so no later check can disagree.
///
/// # Errors
///
/// The [`ArgError`] of the first argument that is not accepted, in command-line order; then a pair of flags that
/// exclude each other, or `tongs run` with neither `--script` nor `--prompt`.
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

/// `tongs help` and `tongs help COMMAND`: the help of one command, the same text as `tongs COMMAND --help`. `count` is
/// the number of arguments given, `help` included.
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
