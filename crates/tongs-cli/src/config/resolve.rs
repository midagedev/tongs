//! The settings a command runs with: the command line, the environment and the chosen engine of the config file,
//! combined by one rule that [`crate::help`] prints and `tongs config` shows the result of.
//!
//! For each setting the command line wins over the chosen engine's field (and a field of the file's top level wins over its
//! default); six settings have an environment variable,
//! which comes between the command line and the file: the server's address (`$TONGS_ENDPOINT`), reduced motion
//! (`$TONGS_REDUCED_MOTION`: on, off or not given by [`Wish`]'s words, and any other value refused by name), whether a
//! start may ask its server about a thinking budget (`$TONGS_ASK_BUDGET`, read as that one is), how the chat asks its
//! terminal about the keyboard protocol (`$TONGS_KEYBOARD_PROBE`: off or a number of milliseconds, empty is unset), whether
//! the page tool's browser is asked for the graphics card (`$TONGS_BROWSER_GPU`, read as `$TONGS_REDUCED_MOTION` is) and the
//! browser pages open in (`$TONGS_BROWSER`, a path; empty is unset). Which
//! engine is chosen: `--engine NAME`; else the file's `default`, unless
//! a server is given by hand (`--endpoint` or `$TONGS_ENDPOINT`), which is a server of its own: no engine's model or
//! key rides along to an address it never named. With `--engine NAME` given, `$TONGS_ENDPOINT` is not applied at all,
//! so a named engine's key goes to the engine's own address, or to one typed as `--endpoint`, and never to an address
//! that only happened to be exported.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::num::{NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};

use tongs_core::tools::{CheckTable, Rules, Sandbox, SandboxChoice, Search, StopChecks};
use tongs_core::wire::{BudgetField, ReasoningEffort, ReasoningRule};
use tongs_tui::{Notify, Show, ShowKey};

use super::ask_budget::AskBudget;
use super::browser_gpu::BrowserGpu;
use super::error::Error;
use super::file::{CompactAt, Engine, File, HooksConfig, McpServer, Name, TrustedProjectHook};
use super::history::History;
use super::keyboard_probe::KeyboardProbe;
use super::load::Loaded;
use super::memory::Memory;
use super::overview::Overview;
use super::page_check::PageCheck;
use super::path::Place;
use super::skills::Skills;
use super::todo::{TodoListing, TodoNudge};
use crate::adddir::{self, AddDir};
use crate::app::Env;
use crate::args::HooksUse;
use crate::effort::{Budgets, Effort, EffortField};
use crate::failure::Failure;
use crate::language::Language;
use crate::system;

/// The variable that names the server's address when `--endpoint` is not given.
pub(crate) const ENDPOINT_VAR: &str = "TONGS_ENDPOINT";

/// The variable that names the browser program pages open in; it wins over the file's `browser`, and empty is unset.
pub(crate) const BROWSER_VAR: &str = "TONGS_BROWSER";

/// The variable that turns reduced motion on or off by [`Wish`]'s words when `--reduced-motion` is not given; empty is
/// as if unset.
pub(crate) const REDUCED_MOTION_VAR: &str = "TONGS_REDUCED_MOTION";

/// The variable that turns the one request that asks a server whether it takes a thinking budget off or on, by [`Wish`]'s
/// words; it wins over the file's `ask_budget`, on is the default, and empty is as if unset.
pub(crate) const ASK_BUDGET_VAR: &str = "TONGS_ASK_BUDGET";

/// The variable that turns the chat's question about the keyboard protocol off, or sets how long the start waits for the
/// answer, in whole milliseconds (see [`KeyboardProbe::word`]); it wins over the file's `keyboard_probe`, and empty is as
/// if unset.
pub(crate) const KEYBOARD_PROBE_VAR: &str = "TONGS_KEYBOARD_PROBE";

/// The variable that turns the page tool's request for the graphics card off or on, by [`Wish`]'s words; it wins over the
/// file's `browser_gpu`, the default is `browser_gpu::DEFAULT`, and empty is as if unset.
pub(crate) const BROWSER_GPU_VAR: &str = "TONGS_BROWSER_GPU";

/// The words of `$TONGS_REDUCED_MOTION` that mean on, ASCII case-insensitive.
const ON_WORDS: [&str; 4] = ["1", "true", "on", "yes"];

/// The words of `$TONGS_REDUCED_MOTION` that mean off, ASCII case-insensitive.
const OFF_WORDS: [&str; 4] = ["0", "false", "off", "no"];

/// The words `$TONGS_REDUCED_MOTION` accepts, as `--help` and the refusal say them; a test holds this text to
/// [`ON_WORDS`] and [`OFF_WORDS`].
pub(crate) const MOTION_WORDS: &str =
    "1, true, on or yes for on; 0, false, off or no for off; empty for not given";

/// What `$TONGS_REDUCED_MOTION` says: one of three things, and never a guess from a word that is none of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wish {
    /// Empty: as if the variable were unset.
    NotGiven,
    /// One of [`ON_WORDS`].
    On,
    /// One of [`OFF_WORDS`].
    Off,
}

impl Wish {
    /// What `value` says; `None` for a value that is not one of the words (or is not text at all).
    fn read(value: &OsStr) -> Option<Self> {
        if value.is_empty() {
            return Some(Self::NotGiven);
        }
        let text = value.to_str()?;
        let is_one_of = |words: &[&str]| words.iter().any(|word| text.eq_ignore_ascii_case(word));
        if is_one_of(&ON_WORDS) {
            Some(Self::On)
        } else if is_one_of(&OFF_WORDS) {
            Some(Self::Off)
        } else {
            None
        }
    }
}

/// An environment variable a setting can come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Var {
    /// `$TONGS_ENDPOINT`.
    Endpoint,
    /// `$TONGS_REDUCED_MOTION`.
    ReducedMotion,
    /// `$TONGS_BROWSER`.
    Browser,
    /// `$TONGS_ASK_BUDGET`.
    AskBudget,
    /// `$TONGS_KEYBOARD_PROBE`.
    KeyboardProbe,
    /// `$TONGS_BROWSER_GPU`.
    BrowserGpu,
}

impl Var {
    /// The variable's name, without the `$`.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Endpoint => ENDPOINT_VAR,
            Self::ReducedMotion => REDUCED_MOTION_VAR,
            Self::Browser => BROWSER_VAR,
            Self::AskBudget => ASK_BUDGET_VAR,
            Self::KeyboardProbe => KEYBOARD_PROBE_VAR,
            Self::BrowserGpu => BROWSER_GPU_VAR,
        }
    }
}

/// What the command line says of the settings; `tongs run` has no look to give, so its `theme` and `reduced_motion`
/// stay as they are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Flags<'a> {
    /// `--engine`.
    pub(crate) engine: Option<&'a str>,
    /// `--endpoint`.
    pub(crate) endpoint: Option<&'a str>,
    /// `--model`.
    pub(crate) model: Option<&'a str>,
    /// `--reuse`.
    pub(crate) reuse: Option<&'a str>,
    /// `--exclusive`; a switch can only turn the setting on.
    pub(crate) exclusive: bool,
    /// `--key-env`.
    pub(crate) key_env: Option<&'a str>,
    /// `--system`, parsed where the command line is.
    pub(crate) system: Option<&'a system::Source>,
    /// `--language`, parsed where the command line is.
    pub(crate) language: Option<&'a Language>,
    /// `--theme`.
    pub(crate) theme: Option<&'a str>,
    /// `--reduced-motion`; a switch can only turn the setting on.
    pub(crate) reduced_motion: bool,
    /// `--sandbox`.
    pub(crate) sandbox: Option<&'a str>,
    /// Every `--shell-env`, in the order given.
    pub(crate) shell_env: &'a [String],
    /// `--no-memory`; a switch can only turn the setting off.
    pub(crate) no_memory: bool,
    /// `--no-skills` as `Some(Skills::Off)`; a switch can only turn the setting off.
    pub(crate) skills: Option<Skills>,
    /// `--no-page-check` as `Some(PageCheck::Off)`; a switch can only turn the setting off.
    pub(crate) page_check: Option<PageCheck>,
    /// `--no-hooks`: leave hooks to the file or turn them off for this command.
    pub(crate) hooks: HooksUse,
    /// `--max-turns`.
    pub(crate) max_turns: Option<NonZeroU32>,
    /// `--timeout`, in seconds.
    pub(crate) timeout: Option<NonZeroU64>,
    /// `--idle-timeout`, in seconds.
    pub(crate) idle_timeout: Option<NonZeroU64>,
    /// `--effort`.
    pub(crate) effort: Option<Effort>,
    /// Every `--add-dir`, in the order given.
    pub(crate) add_dirs: &'a [AddDir],
    /// Every `--freeze`, in the order given.
    pub(crate) freeze: &'a [String],
}

/// Where a setting's value came from, so a refusal names the place to change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// The command line.
    Flag,
    /// An environment variable.
    Env(Var),
    /// A key of the config file.
    File(Box<Located>),
}

/// A key of the config file: the file's path, and the key as its path reads (`engines.zai.endpoint`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Located {
    pub(crate) path: PathBuf,
    pub(crate) key: String,
}

impl Origin {
    /// The key `key` of the file at `path`.
    pub(crate) fn file(path: &Path, key: String) -> Self {
        Self::File(Box::new(Located {
            path: path.to_path_buf(),
            key,
        }))
    }
}

/// A value and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Given<T> {
    pub(crate) value: T,
    pub(crate) origin: Origin,
}

impl<T> Given<T> {
    /// `value`, when there is one, with the origin `origin` makes.
    fn of(value: Option<T>, origin: impl FnOnce() -> Origin) -> Option<Self> {
        value.map(|value| Self {
            value,
            origin: origin(),
        })
    }
}

/// The report key of a choice of `show`: the line `tongs config` prints for it and the key `config set` takes.
pub(crate) const fn show_key(choice: ShowKey) -> &'static str {
    choice.path()
}

/// Where each setting that has no field of its own for it came from: the report key (`memory`, `show.speed`) of every
/// setting the command line or the file set, each with the place. A key that is not here was set by nothing, so its value
/// is the built-in default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Origins(BTreeMap<&'static str, Origin>);

impl Origins {
    /// Where the setting `key` came from; `None` when nothing set it.
    pub(crate) fn of(&self, key: &str) -> Option<&Origin> {
        self.0.get(key)
    }

    /// Records that `origin` set `key`, unless a stronger source already did (the first record wins, so the command line
    /// is recorded before the file).
    fn set(&mut self, key: &'static str, origin: Origin) {
        self.0.entry(key).or_insert(origin);
    }

    /// What the command line set, each recorded as the flag.
    fn of_flags(flags: &Flags<'_>) -> Self {
        let mut origins = Self::default();
        for (key, on) in [
            ("model", flags.model.is_some()),
            ("exclusive", flags.exclusive),
            ("memory", flags.no_memory),
            ("skills", flags.skills.is_some()),
            ("page_check", flags.page_check.is_some()),
            ("hooks", flags.hooks.is_off()),
            ("max_turns", flags.max_turns.is_some()),
            ("timeout", flags.timeout.is_some()),
            ("idle_timeout", flags.idle_timeout.is_some()),
        ] {
            if on {
                origins.set(key, Origin::Flag);
            }
        }
        origins
    }

    /// What the environment set of the settings recorded here (`asking`: `$TONGS_ASK_BUDGET`, `probing`:
    /// `$TONGS_KEYBOARD_PROBE`, `card`: `$TONGS_BROWSER_GPU`), after the command line's: the file's, recorded last, never
    /// replaces it.
    fn of_env(
        mut self,
        asking: Option<AskBudget>,
        probing: Option<KeyboardProbe>,
        card: Option<BrowserGpu>,
    ) -> Self {
        if asking.is_some() {
            self.set("ask_budget", Origin::Env(Var::AskBudget));
        }
        if probing.is_some() {
            self.set("keyboard_probe", Origin::Env(Var::KeyboardProbe));
        }
        if card.is_some() {
            self.set("browser_gpu", Origin::Env(Var::BrowserGpu));
        }
        self
    }

    /// What the file's top-level keys set, each recorded with its key, and the choices of `show` they make.
    fn of_file(&mut self, file: &File, path: &Path) -> Show {
        for (key, set) in [
            ("notify", file.notify.is_some()),
            ("keyboard_probe", file.keyboard_probe.is_some()),
            ("history", file.history.is_some()),
            ("memory", file.memory.is_some()),
            ("skills", file.skills.is_some()),
            ("overview", file.overview.is_some()),
            ("todo", file.todo.is_some()),
            ("todo_nudge", file.todo_nudge.is_some()),
            ("page_check", file.page_check.is_some()),
            ("hooks", !matches!(file.hooks, HooksConfig::Absent)),
            ("ask_budget", file.ask_budget.is_some()),
            ("browser_gpu", file.browser_gpu.is_some()),
            ("max_turns", file.max_turns.is_some()),
            ("timeout", file.timeout.is_some()),
            ("idle_timeout", file.idle_timeout.is_some()),
        ] {
            if set {
                self.set(key, Origin::file(path, key.to_owned()));
            }
        }
        let mut show = Show::default();
        for (choice, words) in &file.show {
            // The words were checked when the file was read, so this cannot refuse; a refusal would keep the default.
            if let Ok(made) = show.set(*choice, words) {
                show = made;
                self.set(
                    show_key(*choice),
                    Origin::file(path, format!("show.{}", choice.word())),
                );
            }
        }
        show
    }

    /// What the chosen engine's entry sets, each recorded with its place under `engines`.
    fn of_engine(&mut self, name: &Name, listed: &Engine, path: &Path) {
        for (key, set) in [
            ("model", listed.model.is_some()),
            ("exclusive", listed.exclusive),
            ("context", listed.context.is_some()),
            ("compact_at", listed.compact_at.is_some()),
            ("reasoning", listed.reasoning.is_some()),
            ("vision", listed.vision.is_some()),
        ] {
            if set {
                self.set(key, Origin::file(path, format!("engines.{name}.{key}")));
            }
        }
    }
}

/// A text setting and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Setting {
    pub(crate) value: String,
    pub(crate) origin: Origin,
}

/// The `system` setting and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SystemSetting {
    pub(crate) value: system::Source,
    pub(crate) origin: Origin,
}

/// The `language` setting and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LanguageSetting {
    pub(crate) value: Language,
    pub(crate) origin: Origin,
}

/// A switch some source set, on or off, and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Switch {
    on: bool,
    origin: Origin,
}

/// How the engine was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    /// `--engine NAME`.
    Flag,
    /// The file's `default`.
    Default,
}

/// The engine that was chosen, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chosen {
    pub(crate) name: Name,
    pub(crate) pick: Pick,
}

/// Where the address of the server came from: the place to change when the address is wrong or nothing answers there.
/// A new type beside [`Origin`] because a refusal of a connect needs more than the key: which engine of the file the
/// address belongs to, and whether the person chose it or the file's `default` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Address {
    /// `--endpoint`.
    Flag,
    /// An environment variable.
    Env(Var),
    /// The `endpoint` of an engine of the config file.
    Engine {
        /// The engine's name in the file.
        name: String,
        /// How the engine was chosen.
        pick: Pick,
        /// The config file.
        file: PathBuf,
    },
}

/// What bounds `tongs run PROMPT`, each as its flag gives it, else as the file's key does.
struct Bounds {
    /// The most model turns.
    max_turns: Option<Given<NonZeroU32>>,
    /// The seconds the run may take.
    timeout: Option<Given<NonZeroU64>>,
    /// The seconds a stream that began may say nothing.
    idle_timeout: Option<Given<NonZeroU64>>,
}

impl Bounds {
    fn of(flags: &Flags<'_>, found: Option<(&Place, &File)>) -> Self {
        let file = |key: &str, of: fn(&File) -> Option<NonZeroU64>| {
            found.and_then(|(place, file)| {
                Given::of(of(file), || Origin::file(&place.path, key.to_owned()))
            })
        };
        Self {
            max_turns: Given::of(flags.max_turns, || Origin::Flag).or_else(|| {
                found.and_then(|(place, file)| {
                    Given::of(file.max_turns, || {
                        Origin::file(&place.path, "max_turns".to_owned())
                    })
                })
            }),
            timeout: Given::of(flags.timeout, || Origin::Flag)
                .or_else(|| file("timeout", |file| file.timeout)),
            idle_timeout: Given::of(flags.idle_timeout, || Origin::Flag)
                .or_else(|| file("idle_timeout", |file| file.idle_timeout)),
        }
    }
}

/// The settings, each as the rule above leaves it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub(crate) engine: Option<Chosen>,
    pub(crate) endpoint: Option<Setting>,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<Setting>,
    pub(crate) exclusive: bool,
    pub(crate) key_env: Option<Setting>,
    /// The system text's setting: the flag, else the file's `system`; `None` when neither says, which is the default text.
    pub(crate) system: Option<SystemSetting>,
    /// The reply language: the flag, else the file's `language`; `None` when neither says, and then the system text says
    /// only what the built-in text always did.
    pub(crate) language: Option<LanguageSetting>,
    pub(crate) theme: Option<Setting>,
    /// How far the model's shell commands are confined, as `--sandbox` or the file's `sandbox` wrote it: `None` when
    /// neither did, which is on where the machine can enforce it. The flag's word is checked where it is used.
    pub(crate) sandbox: Option<Setting>,
    /// The names of the variables `shell` and the MCP servers are given besides the default ones: the file's `shell_env`,
    /// then every `--shell-env`, each name once, in that order. Names only; the values are read where the shell's
    /// environment is made.
    pub(crate) shell_env: Vec<String>,
    /// The parsers the file adds to the built-in ones or takes away; none when it says nothing. The chat and the run lay
    /// them over the built-in rows where the tools are made.
    pub(crate) checks: CheckTable,
    /// The checks the harness runs before it accepts the end of a turn (design §7.10): the file's `stop_checks`, none
    /// when it says nothing. Nothing on the command line changes them.
    pub(crate) stop_checks: StopChecks,
    /// User-configured lifecycle hooks: absent, explicitly off (`--no-hooks` or `"hooks": "off"`), or enabled specs.
    pub(crate) hooks: HooksConfig,
    /// Stored trust decisions for repository hook files, keyed by canonical work folder.
    pub(crate) trusted_project_hooks: BTreeMap<String, TrustedProjectHook>,
    /// Where the config file lives (even if it does not yet exist on disk), for persisting trust decisions.
    pub(crate) config_place: Option<Place>,
    /// Whether reduced motion is on: the command line's switch (on only), else `$TONGS_REDUCED_MOTION`, else the
    /// file's `reduced_motion`.
    pub(crate) reduced_motion: bool,
    /// What set [`Resolved::reduced_motion`], on or off; `None` when nothing did (it is off). Only [`resolve`] builds
    /// a value, so it is `Some` whenever the setting is on.
    pub(crate) reduced_motion_origin: Option<Origin>,
    /// How the chat calls the person back to a window they left: the file's `notify`, else the bell. No flag or variable
    /// sets it.
    pub(crate) notify: Notify,
    /// The chosen engine's context window in tokens, from the file; `None` with no engine chosen or none named. No flag or
    /// variable sets it.
    pub(crate) context: Option<u64>,
    /// When the chat compacts on its own, from the chosen engine's file entry; [`CompactAt::DEFAULT`] where it says nothing
    /// (and with no window named, nothing compacts on its own whatever this says).
    pub(crate) compact_at: CompactAt,
    /// Whether a new session started on the chosen engine sends reasoning back, from the engine's file entry; `send` where
    /// it says nothing. No flag or variable sets it.
    pub(crate) reasoning: ReasoningRule,
    /// Whether the chosen engine takes images, from the file's `vision` of that engine; `None` where it says nothing (the
    /// session then believes the server's declaration, and with none sends no image). No flag or variable sets it.
    pub(crate) vision: Option<bool>,
    /// The level of reasoning effort asked for and where it came from: `--effort`, else the chosen engine's `effort`, else
    /// the file's own when the engine lists it. Whether the engine takes it is [`crate::effort::settle`]'s to say.
    pub(crate) effort: Option<(Effort, Origin)>,
    /// How the chosen engine is declared to take an effort; none when its entry says nothing.
    pub(crate) effort_field: Option<EffortField>,
    /// The levels of `reasoning_effort` the chosen engine is declared to take; none for an engine that lists none and
    /// for an address given alone.
    pub(crate) effort_levels: Vec<ReasoningEffort>,
    /// The tokens each level asks for under `effort_field` `reasoning_budget`: the chosen engine's `effort_budgets` over the
    /// defaults, which are the table when the entry says nothing.
    pub(crate) effort_budgets: Budgets,
    /// The JSON field name that carries a thinking budget on the wire when not the default (`reasoning_budget`).
    pub(crate) budget_field: Option<BudgetField>,
    /// The folders granted beside the work folder: the file's `add_dirs`, then the flags' `--add-dir`, none twice.
    pub(crate) add_dirs: Vec<AddDir>,
    /// The globs of frozen paths: the file's `permissions.frozen`, then the flags' `--freeze`, in that order (the last
    /// match wins, so a flag can carve a path out of a file's glob with `!`).
    pub(crate) frozen: Vec<String>,
    /// How the chat asks its terminal about the keyboard protocol: `$TONGS_KEYBOARD_PROBE`, else the file's
    /// `keyboard_probe`, else [`KeyboardProbe::DEFAULT`]. What set it is [`Resolved::origins`]' `keyboard_probe`.
    pub(crate) keyboard_probe: KeyboardProbe,
    /// Whether the chat keeps the prompts sent: the file's `history`, else on. No flag or variable sets it.
    pub(crate) history: History,
    /// Whether sessions read and save notes (design §7.7): off for `--no-memory`, else the file's `memory`, else on.
    pub(crate) memory: Memory,
    /// Whether sessions load Agent Skills: off for `--no-skills`, else the file's `skills`, else on.
    pub(crate) skills: Skills,
    /// Whether a new session's place note shows the work folder's top level: the file's `overview`, else on. No flag or
    /// variable sets it.
    pub(crate) overview: Overview,
    /// Whether a new session with tools lists the `todo` tool: the file's `todo`, else on. No flag or variable sets it.
    pub(crate) todo: TodoListing,
    /// Whether a run the model ends with todo items left asks it once more: the file's `todo_nudge`, else off. No flag
    /// or variable sets it.
    pub(crate) todo_nudge: TodoNudge,
    /// Whether the harness opens changed pages before a turn ends: off for `--no-page-check`, else the file's
    /// `page_check`, else on.
    pub(crate) page_check: PageCheck,
    /// Whether a start may ask its server once whether it takes a thinking budget: `$TONGS_ASK_BUDGET`, else the file's
    /// `ask_budget`, else on. What set it is [`Resolved::origins`]' `ask_budget`.
    pub(crate) ask_budget: AskBudget,
    /// Whether the page tool's browser is asked for the graphics card: `$TONGS_BROWSER_GPU`, else the file's `browser_gpu`,
    /// else the default (off). What set it is [`Resolved::origins`]' `browser_gpu`.
    pub(crate) browser_gpu: BrowserGpu,
    /// The browser program pages open in: `$TONGS_BROWSER`, else the file's `browser`; `None` when neither names one,
    /// and tongs looks for one.
    pub(crate) browser: Option<Given<PathBuf>>,
    /// What the chat and the run's summary show: the file's `show`, else everything. No flag or variable sets it.
    pub(crate) show: Show,
    /// The most model turns of `tongs run PROMPT`: `--max-turns`, else the file's `max_turns`; `None` is the harness's own
    /// limit.
    pub(crate) max_turns: Option<Given<NonZeroU32>>,
    /// The bound of `tongs run PROMPT` in seconds: `--timeout`, else the file's `timeout`; `None` is no bound.
    pub(crate) timeout: Option<Given<NonZeroU64>>,
    /// How long a stream that began may say nothing, in seconds: `--idle-timeout`, else the file's `idle_timeout`; `None`
    /// is the harness's default.
    pub(crate) idle_timeout: Option<Given<NonZeroU64>>,
    /// Where the settings that have no origin field of their own came from.
    pub(crate) origins: Origins,
    /// The servers the file lists, for the harness's MCP client; nothing on the command line changes them.
    pub(crate) mcp_servers: Vec<McpServer>,
    /// The allow and deny rules the file lists, parsed; nothing on the command line changes them.
    pub(crate) rules: Rules,
    /// `$TONGS_ENDPOINT` is set but not applied, because `--engine` names an engine.
    pub(crate) endpoint_var_ignored: bool,
    /// The names of the engines the file lists, in the order of their names; none when there is no file. The chat's
    /// `/model` tells the person which engines `tongs chat --engine NAME` could start.
    pub(crate) engines: Vec<String>,
    /// Where the config file in force is, or would be (the place a person's `--config` or `$TONGS_CONFIG` or the platform
    /// names, whether or not a file is there yet); `None` when no place could be named. The chat protects this path from
    /// a write by a tool when it lies inside the work folder.
    pub(crate) config_path: Option<PathBuf>,
}

impl Resolved {
    /// The search for the browser pages open in, as this machine and the settings name it: the program `$TONGS_BROWSER` or
    /// the file's `browser` names, else the first Chromium-family program on `PATH`, else (macOS) one in `Applications`.
    /// The one place the search is built, so the page tool and `tongs config` look the same way.
    pub(crate) fn browser_search(&self, env: Env<'_>) -> Search {
        Search {
            named: self.browser.as_ref().map(|given| given.value.clone()),
            path: env("PATH"),
            home: env("HOME").map(PathBuf::from),
            bundles: cfg!(target_os = "macos"),
        }
    }

    /// Where the server's address came from, or `None` when there is none (no address is set, so nothing connects).
    /// The engine of a file's address is the engine that was chosen: the file gives an address only through one.
    pub(crate) fn address(&self) -> Option<Address> {
        let setting = self.endpoint.as_ref()?;
        match &setting.origin {
            Origin::Flag => Some(Address::Flag),
            Origin::Env(var) => Some(Address::Env(*var)),
            Origin::File(at) => {
                let chosen = self.engine.as_ref()?;
                Some(Address::Engine {
                    name: chosen.name.as_str().to_owned(),
                    pick: chosen.pick,
                    file: at.path.clone(),
                })
            }
        }
    }

    /// The level the sandbox was asked for at, or [`SandboxChoice::Default`] when neither `--sandbox` nor the file said.
    ///
    /// # Errors
    ///
    /// [`Failure::Sandbox`] for a flag word that is no level (the file's word was checked when the file was read).
    pub(crate) fn sandbox_choice(&self) -> Result<SandboxChoice, Failure> {
        match &self.sandbox {
            None => Ok(SandboxChoice::Default),
            Some(setting) => Sandbox::parse(&setting.value)
                .map(SandboxChoice::Named)
                .ok_or_else(|| Failure::Sandbox {
                    given: setting.value.clone(),
                    origin: setting.origin.clone(),
                }),
        }
    }

    /// The choice of the system text: what the flag or the file's `system` says, else the default.
    pub(crate) fn system_source(&self) -> system::Source {
        self.system
            .as_ref()
            .map_or(system::Source::Default, |setting| setting.value.clone())
    }

    /// The reply language a new session is told: what the flag or the file's `language` says, else none.
    pub(crate) fn language(&self) -> Option<&Language> {
        self.language.as_ref().map(|setting| &setting.value)
    }

    /// The JSON field name that carries a thinking budget on the wire (`reasoning_budget` by default).
    pub(crate) fn budget_field_name(&self) -> &str {
        self.budget_field
            .as_ref()
            .map_or(BudgetField::DEFAULT, BudgetField::as_str)
    }
}

/// What one source sets; [`Layer::over`] puts them in the order of the rule.
#[derive(Default)]
struct Layer {
    endpoint: Option<Setting>,
    model: Option<String>,
    reuse: Option<Setting>,
    exclusive: bool,
    key_env: Option<Setting>,
    system: Option<SystemSetting>,
    language: Option<LanguageSetting>,
    theme: Option<Setting>,
    sandbox: Option<Setting>,
    reduced_motion: Option<Switch>,
}

impl Layer {
    /// This layer's settings, and where it sets none, `lower`'s.
    fn over(self, lower: Self) -> Self {
        Self {
            endpoint: self.endpoint.or(lower.endpoint),
            model: self.model.or(lower.model),
            reuse: self.reuse.or(lower.reuse),
            exclusive: self.exclusive || lower.exclusive,
            key_env: self.key_env.or(lower.key_env),
            system: self.system.or(lower.system),
            language: self.language.or(lower.language),
            theme: self.theme.or(lower.theme),
            sandbox: self.sandbox.or(lower.sandbox),
            reduced_motion: self.reduced_motion.or(lower.reduced_motion),
        }
    }

    /// What the command line sets.
    fn of_flags(flags: &Flags<'_>) -> Self {
        let given = |value: Option<&str>| {
            value.map(|value| Setting {
                value: value.to_owned(),
                origin: Origin::Flag,
            })
        };
        Self {
            endpoint: given(flags.endpoint),
            model: flags.model.map(str::to_owned),
            reuse: given(flags.reuse),
            exclusive: flags.exclusive,
            key_env: given(flags.key_env),
            system: flags.system.map(|value| SystemSetting {
                value: value.clone(),
                origin: Origin::Flag,
            }),
            language: flags.language.map(|value| LanguageSetting {
                value: value.clone(),
                origin: Origin::Flag,
            }),
            theme: given(flags.theme),
            sandbox: given(flags.sandbox),
            reduced_motion: flags.reduced_motion.then_some(Switch {
                on: true,
                origin: Origin::Flag,
            }),
        }
    }

    /// What `$TONGS_ENDPOINT` and `$TONGS_REDUCED_MOTION` set.
    fn of_env(endpoint: Option<String>, reduced_motion: Option<bool>) -> Self {
        Self {
            endpoint: endpoint.map(|value| Setting {
                value,
                origin: Origin::Env(Var::Endpoint),
            }),
            reduced_motion: reduced_motion.map(|on| Switch {
                on,
                origin: Origin::Env(Var::ReducedMotion),
            }),
            ..Self::default()
        }
    }

    /// What `engine`, as the file at `path` lists it under `name`, sets.
    fn of_engine(name: &Name, engine: &Engine, path: &Path) -> Self {
        let setting = |field: &str, value: &Option<String>| {
            value.as_ref().map(|value| Setting {
                value: value.clone(),
                origin: Origin::file(path, format!("engines.{name}.{field}")),
            })
        };
        Self {
            endpoint: setting("endpoint", &engine.endpoint),
            model: engine.model.clone(),
            reuse: setting("reuse", &engine.reuse),
            exclusive: engine.exclusive,
            key_env: setting("key_env", &engine.key_env),
            ..Self::default()
        }
    }

    /// What the file's top level sets, apart from its engines.
    fn of_top(
        system: Option<&system::Source>,
        language: Option<&Language>,
        theme: Option<&String>,
        sandbox: Option<Sandbox>,
        reduced_motion: bool,
        path: &Path,
    ) -> Self {
        Self {
            system: system.map(|value| SystemSetting {
                value: value.clone(),
                origin: Origin::file(path, "system".to_owned()),
            }),
            language: language.map(|value| LanguageSetting {
                value: value.clone(),
                origin: Origin::file(path, "language".to_owned()),
            }),
            theme: theme.map(|theme| Setting {
                value: theme.clone(),
                origin: Origin::file(path, "theme".to_owned()),
            }),
            sandbox: sandbox.map(|level| Setting {
                value: level.word().to_owned(),
                origin: Origin::file(path, "sandbox".to_owned()),
            }),
            // A file that says `false` (or nothing) sets nothing: the key is a switch that can only turn it on.
            reduced_motion: reduced_motion.then(|| Switch {
                on: true,
                origin: Origin::file(path, "reduced_motion".to_owned()),
            }),
            ..Self::default()
        }
    }
}

/// `$TONGS_REDUCED_MOTION` as a setting: `None` when it is unset or empty, `Some(true)` and `Some(false)` for the words
/// of [`Wish`].
///
/// # Errors
///
/// [`Error::BadReducedMotion`] for any other value: a mistyped word is not guessed at.
fn reduced_motion_var(env: Env<'_>) -> Result<Option<bool>, Error> {
    let Some(value) = env(REDUCED_MOTION_VAR) else {
        return Ok(None);
    };
    match Wish::read(&value) {
        Some(Wish::NotGiven) => Ok(None),
        Some(Wish::On) => Ok(Some(true)),
        Some(Wish::Off) => Ok(Some(false)),
        None => Err(Error::BadReducedMotion { value }),
    }
}

/// [`reduced_motion_var`] unless `--reduced-motion` is given: the flag wins over the variable, so with it the variable is not
/// read, and a value that is no word is no error then.
///
/// # Errors
///
/// [`Error::BadReducedMotion`], as [`reduced_motion_var`] refuses.
fn reduced_motion_unless_flagged(flags: &Flags<'_>, env: Env<'_>) -> Result<Option<bool>, Error> {
    if flags.reduced_motion {
        Ok(None)
    } else {
        reduced_motion_var(env)
    }
}

/// `$TONGS_ASK_BUDGET` as a setting: `None` when it is unset or empty, else what the words of [`Wish`] say.
///
/// # Errors
///
/// [`Error::BadAskBudget`] for any other value: a mistyped word is not guessed at.
fn ask_budget_var(env: Env<'_>) -> Result<Option<AskBudget>, Error> {
    let Some(value) = env(ASK_BUDGET_VAR) else {
        return Ok(None);
    };
    match Wish::read(&value) {
        Some(Wish::NotGiven) => Ok(None),
        Some(Wish::On) => Ok(Some(AskBudget::On)),
        Some(Wish::Off) => Ok(Some(AskBudget::Off)),
        None => Err(Error::BadAskBudget { value }),
    }
}

/// `$TONGS_BROWSER_GPU` as a setting: `None` when it is unset or empty, else what the words of [`Wish`] say.
///
/// # Errors
///
/// [`Error::BadBrowserGpu`] for any other value: a mistyped word is not guessed at.
fn browser_gpu_var(env: Env<'_>) -> Result<Option<BrowserGpu>, Error> {
    let Some(value) = env(BROWSER_GPU_VAR) else {
        return Ok(None);
    };
    match Wish::read(&value) {
        Some(Wish::NotGiven) => Ok(None),
        Some(Wish::On) => Ok(Some(BrowserGpu::On)),
        Some(Wish::Off) => Ok(Some(BrowserGpu::Off)),
        None => Err(Error::BadBrowserGpu { value }),
    }
}

/// Whether the browser is asked for the graphics card: `$TONGS_BROWSER_GPU` (`card`), else the file's `browser_gpu`, else the
/// default.
fn browser_gpu_of(loaded: &Loaded, card: Option<BrowserGpu>) -> BrowserGpu {
    card.or_else(|| loaded.found().and_then(|(_, file)| file.browser_gpu))
        .unwrap_or_default()
}

/// Whether a start may ask its server about a thinking budget: `$TONGS_ASK_BUDGET` (`asking`), else the file's `ask_budget`,
/// else on.
fn ask_budget_of(loaded: &Loaded, asking: Option<AskBudget>) -> AskBudget {
    asking
        .or_else(|| loaded.found().and_then(|(_, file)| file.ask_budget))
        .unwrap_or_default()
}

/// `$TONGS_KEYBOARD_PROBE` as a setting: `None` when it is unset or empty, else what [`KeyboardProbe::word`] says.
///
/// # Errors
///
/// [`Error::BadKeyboardProbe`] for any other value: a mistyped word is not guessed at.
fn keyboard_probe_var(env: Env<'_>) -> Result<Option<KeyboardProbe>, Error> {
    let Some(value) = env(KEYBOARD_PROBE_VAR) else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(None);
    }
    match value.to_str().and_then(KeyboardProbe::word) {
        Some(setting) => Ok(Some(setting)),
        None => Err(Error::BadKeyboardProbe { value }),
    }
}

/// How the chat asks its terminal about the keyboard protocol: `$TONGS_KEYBOARD_PROBE` (`probing`), else the file's
/// `keyboard_probe`, else [`KeyboardProbe::DEFAULT`].
fn keyboard_probe_of(loaded: &Loaded, probing: Option<KeyboardProbe>) -> KeyboardProbe {
    probing
        .or_else(|| loaded.found().and_then(|(_, file)| file.keyboard_probe))
        .unwrap_or_default()
}

/// What `$TONGS_ASK_BUDGET`, `$TONGS_KEYBOARD_PROBE` and `$TONGS_BROWSER_GPU` say: each `None` when it is unset or empty.
struct SettingVars {
    /// `$TONGS_ASK_BUDGET`.
    asking: Option<AskBudget>,
    /// `$TONGS_KEYBOARD_PROBE`.
    probing: Option<KeyboardProbe>,
    /// `$TONGS_BROWSER_GPU`.
    card: Option<BrowserGpu>,
}

impl SettingVars {
    /// The three variables, read in that order.
    ///
    /// # Errors
    ///
    /// The refusal of the first of them that holds a value it does not take ([`Error::BadAskBudget`],
    /// [`Error::BadKeyboardProbe`], [`Error::BadBrowserGpu`]).
    fn read(env: Env<'_>) -> Result<Self, Error> {
        Ok(Self {
            asking: ask_budget_var(env)?,
            probing: keyboard_probe_var(env)?,
            card: browser_gpu_var(env)?,
        })
    }
}

/// `$TONGS_ENDPOINT`, when it is set and not empty.
fn endpoint_var(env: Env<'_>) -> Option<OsString> {
    env(ENDPOINT_VAR).filter(|value| !value.is_empty())
}

/// The engine `flags` choose, or `None` when none is chosen.
fn choose<'l>(
    loaded: &'l Loaded,
    flags: &Flags<'_>,
    by_hand: bool,
) -> Result<Option<(Chosen, &'l Engine)>, Error> {
    let default = loaded.found().and_then(|(_, file)| file.default.as_ref());
    let (name, pick) = match (flags.engine, default) {
        (Some(name), _) => (name, Pick::Flag),
        (None, Some(default)) if !by_hand => (default.as_str(), Pick::Default),
        (None, _) => return Ok(None),
    };
    let Some((place, file)) = loaded.found() else {
        return Err(Error::NoFile {
            place: loaded.place().map(|place| place.path.clone()),
            engine: name.to_owned(),
        });
    };
    match file.engines.get_key_value(name) {
        Some((name, engine)) => Ok(Some((
            Chosen {
                name: name.clone(),
                pick,
            },
            engine,
        ))),
        None => Err(Error::UnknownEngine {
            path: place.path.clone(),
            name: name.to_owned(),
            known: file.engines.keys().cloned().collect(),
            pick,
        }),
    }
}

/// The names of the file, then of the flags, each once.
fn names_merged(file: &[String], flags: &[String]) -> Vec<String> {
    let mut all: Vec<String> = Vec::with_capacity(file.len() + flags.len());
    for name in file.iter().chain(flags) {
        if !all.contains(name) {
            all.push(name.clone());
        }
    }
    all
}

/// The effort the chosen engine's own `effort` key asks for, with the key it was written at.
fn engine_effort(chosen: &Chosen, listed: &Engine, place: &Path) -> Option<(Effort, Origin)> {
    listed.effort.map(|level| {
        let key = format!("engines.{}.effort", chosen.name.as_str());
        (level, Origin::file(place, key))
    })
}

/// The file's own `effort` is the default of the engines that take it: one that does not declare it goes without, and
/// `tongs config` shows the effort in force.
fn file_effort(
    file: &File,
    place: &Path,
    field: Option<EffortField>,
    levels: &[ReasoningEffort],
) -> Option<(Effort, Origin)> {
    file.effort
        .filter(|asked| asked.declared(field, levels))
        .map(|level| (level, Origin::file(place, "effort".to_owned())))
}

/// The lists the file makes for the shell's variables, the folders of the file tools and the parsers run after a write,
/// with the command line's added to the first two: the shell's names and the folders, each once, and the file's `checks`.
fn listed(loaded: &Loaded, flags: &Flags<'_>) -> (Vec<String>, Vec<AddDir>, CheckTable) {
    let Some((_, file)) = loaded.found() else {
        return (
            names_merged(&[], flags.shell_env),
            adddir::merged(&[], flags.add_dirs),
            CheckTable::default(),
        );
    };
    (
        names_merged(&file.shell_env, flags.shell_env),
        adddir::merged(&file.add_dirs, flags.add_dirs),
        file.checks.clone(),
    )
}

/// The frozen globs of a session: the file's `permissions.frozen`, then the flags' `--freeze`, in that order, so the
/// last match wins and a flag can carve a path out of the file's glob with `!`. Each was checked where it was read.
fn frozen_merged(loaded: &Loaded, flags: &Flags<'_>) -> Vec<String> {
    let mut frozen: Vec<String> = loaded
        .found()
        .map(|(_, file)| file.frozen.clone())
        .unwrap_or_default();
    frozen.extend_from_slice(flags.freeze);
    frozen
}

/// Whether a new session's place note shows the work folder's top level: the file's `overview`, else on.
fn overview_of(loaded: &Loaded) -> Overview {
    loaded
        .found()
        .and_then(|(_, file)| file.overview)
        .unwrap_or_default()
}

/// Whether a new session with tools lists the `todo` tool: the file's `todo`, else on.
fn todo_of(loaded: &Loaded) -> TodoListing {
    loaded
        .found()
        .and_then(|(_, file)| file.todo)
        .unwrap_or_default()
}

/// Whether a run the model ends with todo items left asks it once more: the file's `todo_nudge`, else off.
fn todo_nudge_of(loaded: &Loaded) -> TodoNudge {
    loaded
        .found()
        .and_then(|(_, file)| file.todo_nudge)
        .unwrap_or_default()
}

/// The stop checks the harness runs before a turn ends: the file's `stop_checks`; none when it says nothing.
fn stop_checks_of(loaded: &Loaded) -> StopChecks {
    loaded
        .found()
        .map_or_else(StopChecks::default, |(_, file)| file.stop_checks.clone())
}

/// Whether memory is on: off for `--no-memory`, else the file's `memory`, else on.
fn memory_of(loaded: &Loaded, flags: &Flags<'_>) -> Memory {
    if flags.no_memory {
        Memory::Off
    } else {
        loaded
            .found()
            .and_then(|(_, file)| file.memory)
            .unwrap_or_default()
    }
}

/// Whether Agent Skills are on: off for `--no-skills`, else the file's `skills`, else on.
fn skills_of(loaded: &Loaded, flags: &Flags<'_>) -> Skills {
    flags
        .skills
        .or_else(|| loaded.found().and_then(|(_, file)| file.skills))
        .unwrap_or_default()
}

/// Whether the page check is on: off for `--no-page-check`, else the file's `page_check`, else on.
fn page_check_of(loaded: &Loaded, flags: &Flags<'_>) -> PageCheck {
    flags
        .page_check
        .or_else(|| loaded.found().and_then(|(_, file)| file.page_check))
        .unwrap_or_default()
}

/// The browser pages open in: `$TONGS_BROWSER` when it is set and not empty, else the file's `browser`.
fn browser_of(loaded: &Loaded, env: Env<'_>) -> Option<Given<PathBuf>> {
    let exported = env(BROWSER_VAR).filter(|value| !value.is_empty());
    if let Some(value) = exported {
        return Some(Given {
            value: PathBuf::from(value),
            origin: Origin::Env(Var::Browser),
        });
    }
    let (place, file) = loaded.found()?;
    Given::of(file.browser.as_ref().map(PathBuf::from), || {
        Origin::file(&place.path, "browser".to_owned())
    })
}

/// Resolves lifecycle hooks from `--no-hooks` and the config file's `hooks` key.
fn hooks_of(loaded: &Loaded, flags: &Flags<'_>) -> HooksConfig {
    if flags.hooks.is_off() {
        return HooksConfig::Off;
    }
    loaded
        .found()
        .map_or(HooksConfig::Absent, |(_, file)| file.hooks.clone())
}

/// Stored repository-hook trust decisions from the config file, if any.
fn trusted_project_hooks_of(loaded: &Loaded) -> BTreeMap<String, TrustedProjectHook> {
    loaded.found().map_or_else(BTreeMap::new, |(_, file)| {
        file.trusted_project_hooks.clone()
    })
}

/// Reads `$TONGS_ENDPOINT` unless `--engine` or `--endpoint` takes precedence, returning `(from_env, ignored)`.
fn endpoint_from_env(flags: &Flags<'_>, env: Env<'_>) -> Result<(Option<String>, bool), Error> {
    let named = flags.engine.is_some();
    let exported = endpoint_var(env);
    let ignored = named && exported.is_some();
    let from_env = match exported {
        // The flag wins, so with it the variable is not read: a variable that is not text is no error then.
        Some(value) if !named && flags.endpoint.is_none() => {
            Some(value.into_string().map_err(|_| Error::EndpointNotUnicode)?)
        }
        Some(_) | None => None,
    };
    Ok((from_env, ignored))
}

/// The settings for `flags`, the environment and the file `loaded` holds.
///
/// # Errors
///
/// [`Error::EndpointNotUnicode`] when `$TONGS_ENDPOINT` is applied and is not text; [`Error::BadReducedMotion`] when
/// `$TONGS_REDUCED_MOTION` or `$TONGS_ASK_BUDGET` is read and is no word of [`Wish`]; [`Error::BadKeyboardProbe`] when
/// `$TONGS_KEYBOARD_PROBE` is neither `off` nor a number of milliseconds in range; [`Error::UnknownEngine`] when `--engine` names an engine
/// the file lacks, and [`Error::NoFile`] when there is no file to hold one.
pub(crate) fn resolve(loaded: &Loaded, flags: &Flags<'_>, env: Env<'_>) -> Result<Resolved, Error> {
    // A named engine is asked for by name, and an address that was only exported does not go with its key.
    let (from_env, endpoint_var_ignored) = endpoint_from_env(flags, env)?;
    let by_hand = flags.endpoint.is_some() || from_env.is_some();
    let chosen = choose(loaded, flags, by_hand)?;
    let motion = reduced_motion_unless_flagged(flags, env)?;
    let vars = SettingVars::read(env)?;
    let mut layer = Layer::of_flags(flags).over(Layer::of_env(from_env, motion));
    let mut mcp_servers = Vec::new();
    let mut rules = Rules::none();
    let mut engines = Vec::new();
    let mut engine = None;
    let mut notify = Notify::default();
    let mut context = None;
    let mut compact_at = CompactAt::DEFAULT;
    let mut reasoning = ReasoningRule::default();
    let mut vision = None;
    let mut effort = flags.effort.map(|level| (level, Origin::Flag));
    let mut effort_levels = Vec::new();
    let mut effort_field = None;
    let mut effort_budgets = Budgets::standard();
    let mut budget_field = None;
    let mut history = History::default();
    let mut show = Show::default();
    let mut origins = Origins::of_flags(flags).of_env(vars.asking, vars.probing, vars.card);
    let bounds = Bounds::of(flags, loaded.found());
    if let Some((place, file)) = loaded.found() {
        notify = file.notify.unwrap_or_default();
        history = file.history.unwrap_or_default();
        show = origins.of_file(file, &place.path);
        if let Some((picked, listed)) = chosen {
            context = listed.context;
            compact_at = listed.compact_at.unwrap_or(CompactAt::DEFAULT);
            reasoning = listed.reasoning.unwrap_or_default();
            vision = listed.vision;
            origins.of_engine(&picked.name, listed, &place.path);
            effort_levels.clone_from(&listed.effort_levels);
            effort_field = listed.effort_field;
            effort_budgets = listed.effort_budgets.unwrap_or(effort_budgets);
            budget_field.clone_from(&listed.budget_field);
            effort = effort.or_else(|| engine_effort(&picked, listed, &place.path));
            layer = layer.over(Layer::of_engine(&picked.name, listed, &place.path));
            engine = Some(picked);
        }
        layer = layer.over(Layer::of_top(
            file.system.as_ref(),
            file.language.as_ref(),
            file.theme.as_ref(),
            file.sandbox,
            file.reduced_motion,
            &place.path,
        ));
        let effective_field =
            effort_field.or_else(|| budget_field.as_ref().map(|_| EffortField::ReasoningBudget));
        effort = effort.or_else(|| file_effort(file, &place.path, effective_field, &effort_levels));
        mcp_servers.clone_from(&file.mcp_servers);
        rules.clone_from(&file.rules);
        engines = file.engines.keys().map(ToString::to_string).collect();
    }
    let (shell_env, add_dirs, checks) = listed(loaded, flags);
    let (reduced_motion, reduced_motion_origin) = layer
        .reduced_motion
        .map_or((false, None), |switch| (switch.on, Some(switch.origin)));
    Ok(Resolved {
        engine,
        endpoint: layer.endpoint,
        model: layer.model,
        reuse: layer.reuse,
        exclusive: layer.exclusive,
        key_env: layer.key_env,
        system: layer.system,
        language: layer.language,
        theme: layer.theme,
        sandbox: layer.sandbox,
        shell_env,
        checks,
        reduced_motion,
        reduced_motion_origin,
        notify,
        context,
        compact_at,
        reasoning,
        vision,
        effort,
        effort_field,
        effort_levels,
        effort_budgets,
        budget_field,
        add_dirs,
        frozen: frozen_merged(loaded, flags),
        stop_checks: stop_checks_of(loaded),
        hooks: hooks_of(loaded, flags),
        trusted_project_hooks: trusted_project_hooks_of(loaded),
        config_place: loaded.place().cloned(),
        keyboard_probe: keyboard_probe_of(loaded, vars.probing),
        history,
        memory: memory_of(loaded, flags),
        skills: skills_of(loaded, flags),
        overview: overview_of(loaded),
        todo: todo_of(loaded),
        todo_nudge: todo_nudge_of(loaded),
        page_check: page_check_of(loaded, flags),
        ask_budget: ask_budget_of(loaded, vars.asking),
        browser_gpu: browser_gpu_of(loaded, vars.card),
        browser: browser_of(loaded, env),
        show,
        max_turns: bounds.max_turns,
        timeout: bounds.timeout,
        idle_timeout: bounds.idle_timeout,
        origins,
        mcp_servers,
        rules,
        endpoint_var_ignored,
        engines,
        config_path: loaded.place().map(|place| place.path.clone()),
    })
}

#[cfg(test)]
mod tests;
