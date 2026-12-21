use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::num::{NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};

use tongs_core::skills::SkillName;
use tongs_core::tools::{CheckTable, Rules, Sandbox, SandboxChoice, StopChecks};
use tongs_core::wire::{BudgetField, ExtraFields, ReasoningEffort, ReasoningRule};
use tongs_tui::{Notify, Show, ShowKey};

use super::ask_budget::AskBudget;
use super::cache_release::CacheRelease;
use super::error::Error;
use super::file::{
    CompactAt, Engine, File, HooksConfig, McpServer, Name, TrustedProjectHook, normalize_sha256,
};
use super::history::History;
use super::keyboard_probe::KeyboardProbe;
use super::load::{FOLDER_FILE, FolderFile, FolderRead, Loaded};
use super::memory::Memory;
use super::overview::Overview;
use super::path::Place;
use super::skills::Skills;
use super::todo::{TodoListing, TodoNudge};
use crate::adddir::{self, AddDir};
use crate::app::Env;
use crate::args::HooksUse;
use crate::effort::{Budgets, Effort, EffortField};
use crate::failure::Failure;
use crate::language::Language;
use crate::printed::inert;
use crate::system;

pub(crate) const ENDPOINT_VAR: &str = "TONGS_ENDPOINT";

pub(crate) const REDUCED_MOTION_VAR: &str = "TONGS_REDUCED_MOTION";

pub(crate) const ASK_BUDGET_VAR: &str = "TONGS_ASK_BUDGET";

pub(crate) const KEYBOARD_PROBE_VAR: &str = "TONGS_KEYBOARD_PROBE";

const ON_WORDS: [&str; 4] = ["1", "true", "on", "yes"];

const OFF_WORDS: [&str; 4] = ["0", "false", "off", "no"];

pub(crate) const MOTION_WORDS: &str =
    "1, true, on or yes for on; 0, false, off or no for off; empty for not given";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wish {
    NotGiven,
    On,
    Off,
}

impl Wish {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Var {
    Endpoint,
    ReducedMotion,
    AskBudget,
    KeyboardProbe,
}

impl Var {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Endpoint => ENDPOINT_VAR,
            Self::ReducedMotion => REDUCED_MOTION_VAR,
            Self::AskBudget => ASK_BUDGET_VAR,
            Self::KeyboardProbe => KEYBOARD_PROBE_VAR,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Flags<'a> {
    pub(crate) engine: Option<&'a str>,
    pub(crate) endpoint: Option<&'a str>,
    pub(crate) model: Option<&'a str>,
    pub(crate) reuse: Option<&'a str>,
    pub(crate) exclusive: bool,
    pub(crate) key_env: Option<&'a str>,
    pub(crate) system: Option<&'a system::Source>,
    pub(crate) language: Option<&'a Language>,
    pub(crate) theme: Option<&'a str>,
    pub(crate) reduced_motion: bool,
    pub(crate) sandbox: Option<&'a str>,
    pub(crate) shell_env: &'a [String],
    pub(crate) no_memory: bool,
    pub(crate) skills: Option<Skills>,
    pub(crate) hooks: HooksUse,
    pub(crate) max_turns: Option<NonZeroU32>,
    pub(crate) timeout: Option<NonZeroU64>,
    pub(crate) idle_timeout: Option<NonZeroU64>,
    pub(crate) effort: Option<Effort>,
    pub(crate) add_dirs: &'a [AddDir],
    pub(crate) freeze: &'a [String],
    pub(crate) folder: Option<&'a Path>,
    pub(crate) trust_folder: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Flag,
    Env(Var),
    File(Box<Located>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Located {
    pub(crate) path: PathBuf,
    pub(crate) key: String,
}

impl Located {
    pub(crate) fn shown(&self) -> String {
        // WHY: a file named `.tongs/config.json` is a folder's file wherever it was named from, and its keys are
        // shown apart from the user's file's.
        if self.path.ends_with(FOLDER_FILE) {
            format!("{FOLDER_FILE}:{}", self.key)
        } else {
            self.key.clone()
        }
    }
}

impl Origin {
    pub(crate) fn file(path: &Path, key: String) -> Self {
        Self::File(Box::new(Located {
            path: path.to_path_buf(),
            key,
        }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Given<T> {
    pub(crate) value: T,
    pub(crate) origin: Origin,
}

impl<T> Given<T> {
    fn of(value: Option<T>, origin: impl FnOnce() -> Origin) -> Option<Self> {
        value.map(|value| Self {
            value,
            origin: origin(),
        })
    }
}

pub(crate) const fn show_key(choice: ShowKey) -> &'static str {
    choice.path()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Origins(BTreeMap<&'static str, Origin>);

impl Origins {
    pub(crate) fn of(&self, key: &str) -> Option<&Origin> {
        self.0.get(key)
    }

    fn set(&mut self, key: &'static str, origin: Origin) {
        self.0.entry(key).or_insert(origin);
    }

    fn of_flags(flags: &Flags<'_>) -> Self {
        let mut origins = Self::default();
        for (key, on) in [
            ("model", flags.model.is_some()),
            ("exclusive", flags.exclusive),
            ("memory", flags.no_memory),
            ("skills", flags.skills.is_some()),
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

    fn of_env(mut self, asking: Option<AskBudget>, probing: Option<KeyboardProbe>) -> Self {
        if asking.is_some() {
            self.set("ask_budget", Origin::Env(Var::AskBudget));
        }
        if probing.is_some() {
            self.set("keyboard_probe", Origin::Env(Var::KeyboardProbe));
        }
        self
    }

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
            ("hooks", !matches!(file.hooks, HooksConfig::Absent)),
            ("ask_budget", file.ask_budget.is_some()),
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

    fn of_engine(&mut self, name: &Name, listed: &Engine, path: &Path) {
        for (key, set) in [
            ("model", listed.model.is_some()),
            ("exclusive", listed.exclusive),
            ("context", listed.context.is_some()),
            ("compact_at", listed.compact_at.is_some()),
            ("reasoning", listed.reasoning.is_some()),
            ("vision", listed.vision.is_some()),
            ("cache_release", listed.cache_release.is_some()),
        ] {
            if set {
                self.set(key, Origin::file(path, format!("engines.{name}.{key}")));
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Setting {
    pub(crate) value: String,
    pub(crate) origin: Origin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SystemSetting {
    pub(crate) value: system::Source,
    pub(crate) origin: Origin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LanguageSetting {
    pub(crate) value: Language,
    pub(crate) origin: Origin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Switch {
    on: bool,
    origin: Origin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    Flag,
    Default,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chosen {
    pub(crate) name: Name,
    pub(crate) pick: Pick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Address {
    Flag,
    Env(Var),
    Engine {
        name: String,
        pick: Pick,
        file: PathBuf,
    },
}

struct Bounds {
    max_turns: Option<Given<NonZeroU32>>,
    timeout: Option<Given<NonZeroU64>>,
    idle_timeout: Option<Given<NonZeroU64>>,
}

impl Bounds {
    fn of(flags: &Flags<'_>, loaded: &Loaded) -> Self {
        let files = || {
            loaded
                .folder_read()
                .into_iter()
                .chain(loaded.found().map(|(place, file)| (&*place.path, file)))
        };
        // WHY: a bound of the user's own file is a ceiling: a folder's file tightens it and never raises it.
        let file = |key: &str, of: fn(&File) -> Option<NonZeroU64>| {
            files()
                .filter_map(|(path, file)| {
                    Given::of(of(file), || Origin::file(path, key.to_owned()))
                })
                .min_by_key(|given| given.value)
        };
        Self {
            max_turns: Given::of(flags.max_turns, || Origin::Flag).or_else(|| {
                files()
                    .filter_map(|(path, file)| {
                        Given::of(file.max_turns, || {
                            Origin::file(path, "max_turns".to_owned())
                        })
                    })
                    .min_by_key(|given| given.value)
            }),
            timeout: Given::of(flags.timeout, || Origin::Flag)
                .or_else(|| file("timeout", |file| file.timeout)),
            idle_timeout: Given::of(flags.idle_timeout, || Origin::Flag)
                .or_else(|| file("idle_timeout", |file| file.idle_timeout)),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub(crate) engine: Option<Chosen>,
    pub(crate) endpoint: Option<Setting>,
    pub(crate) model: Option<String>,
    pub(crate) reuse: Option<Setting>,
    pub(crate) exclusive: bool,
    pub(crate) key_env: Option<Setting>,
    pub(crate) system: Option<SystemSetting>,
    pub(crate) language: Option<LanguageSetting>,
    pub(crate) theme: Option<Setting>,
    pub(crate) sandbox: Option<Setting>,
    pub(crate) shell_env: Vec<String>,
    pub(crate) checks: CheckTable,
    pub(crate) stop_checks: StopChecks,
    pub(crate) hooks: HooksConfig,
    pub(crate) trusted_project_hooks: BTreeMap<String, TrustedProjectHook>,
    pub(crate) trusted_folder_configs: BTreeMap<String, TrustedProjectHook>,
    pub(crate) config_place: Option<Place>,
    pub(crate) reduced_motion: bool,
    pub(crate) reduced_motion_origin: Option<Origin>,
    pub(crate) notify: Notify,
    pub(crate) context: Option<u64>,
    pub(crate) compact_at: CompactAt,
    pub(crate) reasoning: ReasoningRule,
    pub(crate) vision: Option<bool>,
    pub(crate) cache_release: CacheRelease,
    pub(crate) effort: Option<(Effort, Origin)>,
    pub(crate) effort_field: Option<EffortField>,
    pub(crate) effort_levels: Vec<ReasoningEffort>,
    pub(crate) effort_budgets: Budgets,
    pub(crate) budget_field: Option<BudgetField>,
    pub(crate) extra_body: ExtraFields,
    pub(crate) add_dirs: Vec<AddDir>,
    pub(crate) frozen: Vec<String>,
    pub(crate) keyboard_probe: KeyboardProbe,
    pub(crate) history: History,
    pub(crate) memory: Memory,
    pub(crate) skills: Skills,
    pub(crate) overview: Overview,
    pub(crate) todo: TodoListing,
    pub(crate) todo_nudge: TodoNudge,
    pub(crate) ask_budget: AskBudget,
    pub(crate) show: Show,
    pub(crate) max_turns: Option<Given<NonZeroU32>>,
    pub(crate) timeout: Option<Given<NonZeroU64>>,
    pub(crate) idle_timeout: Option<Given<NonZeroU64>>,
    pub(crate) origins: Origins,
    pub(crate) mcp_servers: Vec<McpServer>,
    pub(crate) rules: Rules,
    pub(crate) skills_off: Vec<SkillName>,
    pub(crate) endpoint_var_ignored: bool,
    pub(crate) engines: Vec<String>,
    pub(crate) config_path: Option<PathBuf>,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) folder_file: Option<FolderNote>,
}

// PIN(2026-12-16): design value; a row names the first keys of a file somebody else wrote and counts the rest, so
// no file makes a row of any size.
const NAMED_KEYS: usize = 8;
const NAMED_KEY_CHARS: usize = 40;

pub(crate) fn named(keys: &[String]) -> String {
    let mut names: Vec<String> = keys
        .iter()
        .take(NAMED_KEYS)
        .map(|key| {
            if key.chars().count() > NAMED_KEY_CHARS {
                let cut: String = key.chars().take(NAMED_KEY_CHARS).collect();
                format!("{cut}…")
            } else {
                key.clone()
            }
        })
        .collect();
    if keys.len() > NAMED_KEYS {
        names.push(format!("and {} more", keys.len() - NAMED_KEYS));
    }
    names.join(", ")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderNote {
    pub(crate) path: PathBuf,
    pub(crate) state: Result<Vec<String>, String>,
    pub(crate) held: Vec<String>,
    pub(crate) trust: FolderTrust,
    pub(crate) clashed: Vec<String>,
    pub(crate) thaws: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FolderTrust {
    Nothing,
    ByFlag,
    Trusted,
    Waiting { sha256: String, changed: bool },
    Declined { sha256: String },
}

impl FolderTrust {
    const fn applies(&self) -> bool {
        matches!(self, Self::ByFlag | Self::Trusted)
    }

    fn of(
        read: &FolderRead,
        key: &str,
        flag: Option<&str>,
        stored: &BTreeMap<String, TrustedProjectHook>,
    ) -> Self {
        if read.held.is_empty() {
            return Self::Nothing;
        }
        if flag.and_then(normalize_sha256).as_deref() == Some(read.sha256.as_str()) {
            return Self::ByFlag;
        }
        let sha256 = read.sha256.clone();
        match stored.get(key) {
            Some(entry) if entry.sha256 == read.sha256 && entry.trusted => Self::Trusted,
            Some(entry) if entry.sha256 == read.sha256 => Self::Declined { sha256 },
            Some(_) => Self::Waiting {
                sha256,
                changed: true,
            },
            None => Self::Waiting {
                sha256,
                changed: false,
            },
        }
    }

    pub(crate) fn words(&self) -> String {
        match self {
            Self::Nothing => "-".to_owned(),
            Self::ByFlag => "trusted by --trust-folder-config".to_owned(),
            Self::Trusted => "trusted".to_owned(),
            Self::Waiting {
                sha256,
                changed: false,
            } => format!("not trusted (sha256 {sha256})"),
            Self::Waiting {
                sha256,
                changed: true,
            } => format!("changed since it was trusted (sha256 {sha256})"),
            Self::Declined { sha256 } => format!("declined (sha256 {sha256})"),
        }
    }
}

impl FolderNote {
    fn of(file: &FolderFile) -> Self {
        Self {
            path: file.path.clone(),
            state: file
                .read
                .as_ref()
                .map(|read| read.left.clone())
                .map_err(Clone::clone),
            held: file
                .read
                .as_ref()
                .map(|read| read.held.clone())
                .unwrap_or_default(),
            trust: FolderTrust::Nothing,
            clashed: Vec::new(),
            thaws: Vec::new(),
        }
    }

    fn rows(&self) -> Vec<String> {
        let path = self.path.display();
        let left = match &self.state {
            Err(why) => {
                return vec![inert(&format!("config: {path} was not read — {why}")).into_owned()];
            }
            Ok(left) => left,
        };
        let mut rows = Vec::new();
        if !left.is_empty() {
            rows.push(format!(
                "config: {path} — not applied: {} (a folder's file does not set them; `tongs config --help` lists the keys it does)",
                named(left)
            ));
        }
        let held = named(&self.held);
        match &self.trust {
            FolderTrust::Waiting { sha256, changed } => rows.push(format!(
                "config: {path} holds {held}, not applied: {} — `tongs config trust` in this folder trusts it, or --trust-folder-config={sha256} for one run",
                if *changed {
                    "it changed since you trusted it"
                } else {
                    "it is not trusted"
                }
            )),
            FolderTrust::Declined { .. } => rows.push(format!(
                "config: {path} holds {held}, not applied: you declined it (`tongs config trust` in this folder trusts it)"
            )),
            FolderTrust::Nothing | FolderTrust::ByFlag | FolderTrust::Trusted => {}
        }
        if !self.thaws.is_empty() {
            rows.push(format!(
                "config: {path} — not applied: permissions.frozen {} (a folder's file freezes paths and never thaws one)",
                named(&self.thaws)
            ));
        }
        if !self.clashed.is_empty() {
            rows.push(format!(
                "config: {path} — not applied: {} (your file has one by that name)",
                named(&self.clashed)
            ));
        }
        rows.into_iter()
            .map(|row| inert(&row).into_owned())
            .collect()
    }
}

fn with_folder(mut got: Resolved, loaded: &Loaded, flags: &Flags<'_>) -> Resolved {
    let Some(folder) = loaded.folder() else {
        return got;
    };
    let mut note = FolderNote::of(folder);
    if let Ok(read) = &folder.read {
        got.rules = got.rules.joined(&read.file.rules);
        // WHY: a folder's file freezes and never thaws: a `!` glob would carve a path out of a freeze of yours,
        // since the last match wins, so it is named and left out, and the folder's globs go first.
        let (thaws, freezes): (Vec<&String>, Vec<&String>) = read
            .file
            .frozen
            .iter()
            .partition(|glob| glob.starts_with('!'));
        note.thaws = thaws.into_iter().cloned().collect();
        got.frozen = freezes
            .into_iter()
            .cloned()
            .chain(std::mem::take(&mut got.frozen))
            .collect();
        note.trust = FolderTrust::of(
            read,
            &folder.key,
            flags.trust_folder,
            &got.trusted_folder_configs,
        );
        if note.trust.applies() {
            note.clashed = trusted_into(&mut got, &read.trusted, &folder.path);
        }
    }
    got.folder_file = Some(note);
    got
}

fn trusted_into(got: &mut Resolved, folder: &File, path: &Path) -> Vec<String> {
    got.checks = std::mem::take(&mut got.checks).overridden_by(&folder.checks);
    let (stop_checks, clashed) = got.stop_checks.joined(&folder.stop_checks);
    got.stop_checks = stop_checks;
    let mut clashed: Vec<String> = clashed
        .into_iter()
        .map(|name| format!("stop_checks.{name}"))
        .collect();
    for server in &folder.mcp_servers {
        if got.mcp_servers.iter().any(|kept| kept.name == server.name) {
            clashed.push(format!("mcpServers.{}", server.name));
        } else {
            got.mcp_servers.push(server.clone());
        }
    }
    got.rules = got.rules.joined(&folder.rules);
    got.add_dirs = adddir::merged(&got.add_dirs, &folder.add_dirs);
    got.shell_env = names_merged(&got.shell_env, &folder.shell_env);
    let by_hand = got
        .sandbox
        .as_ref()
        .is_some_and(|setting| !matches!(setting.origin, Origin::File(_)));
    if let Some(level) = folder.sandbox.filter(|_| !by_hand) {
        got.sandbox = Some(Setting {
            value: level.word().to_owned(),
            origin: Origin::file(path, "sandbox".to_owned()),
        });
    }
    clashed
}

impl Resolved {
    pub(crate) fn folder_rows(&self) -> Vec<String> {
        self.folder_file
            .as_ref()
            .map(FolderNote::rows)
            .unwrap_or_default()
    }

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

    pub(crate) fn system_source(&self) -> system::Source {
        self.system
            .as_ref()
            .map_or(system::Source::Default, |setting| setting.value.clone())
    }

    pub(crate) fn language(&self) -> Option<&Language> {
        self.language.as_ref().map(|setting| &setting.value)
    }

    pub(crate) fn budget_field_name(&self) -> &str {
        BudgetField::name_or_default(self.budget_field.as_ref())
    }
}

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

    fn of_folder(file: &File, path: &Path) -> Self {
        Self::of_top(None, file.language.as_ref(), None, None, false, path)
    }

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
            reduced_motion: reduced_motion.then(|| Switch {
                on: true,
                origin: Origin::file(path, "reduced_motion".to_owned()),
            }),
            ..Self::default()
        }
    }
}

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

fn reduced_motion_unless_flagged(flags: &Flags<'_>, env: Env<'_>) -> Result<Option<bool>, Error> {
    if flags.reduced_motion {
        Ok(None)
    } else {
        reduced_motion_var(env)
    }
}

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

fn ask_budget_of(loaded: &Loaded, asking: Option<AskBudget>) -> AskBudget {
    asking
        .or_else(|| loaded.found().and_then(|(_, file)| file.ask_budget))
        .unwrap_or_default()
}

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

fn keyboard_probe_of(loaded: &Loaded, probing: Option<KeyboardProbe>) -> KeyboardProbe {
    probing
        .or_else(|| loaded.found().and_then(|(_, file)| file.keyboard_probe))
        .unwrap_or_default()
}

struct SettingVars {
    asking: Option<AskBudget>,
    probing: Option<KeyboardProbe>,
}

impl SettingVars {
    fn read(env: Env<'_>) -> Result<Self, Error> {
        Ok(Self {
            asking: ask_budget_var(env)?,
            probing: keyboard_probe_var(env)?,
        })
    }
}

fn endpoint_var(env: Env<'_>) -> Option<OsString> {
    env(ENDPOINT_VAR).filter(|value| !value.is_empty())
}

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

fn names_merged(file: &[String], flags: &[String]) -> Vec<String> {
    let mut all: Vec<String> = Vec::with_capacity(file.len() + flags.len());
    for name in file.iter().chain(flags) {
        if !all.contains(name) {
            all.push(name.clone());
        }
    }
    all
}

fn engine_effort(chosen: &Chosen, listed: &Engine, place: &Path) -> Option<(Effort, Origin)> {
    listed.effort.map(|level| {
        let key = format!("engines.{}.effort", chosen.name.as_str());
        (level, Origin::file(place, key))
    })
}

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

fn effort_below_flags(
    loaded: &Loaded,
    of_engine: Option<(Effort, Origin)>,
    field: Option<EffortField>,
    levels: &[ReasoningEffort],
) -> Option<(Effort, Origin)> {
    loaded
        .folder_read()
        .and_then(|(path, file)| file_effort(file, path, field, levels))
        .or(of_engine)
        .or_else(|| {
            loaded
                .found()
                .and_then(|(place, file)| file_effort(file, &place.path, field, levels))
        })
}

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

fn folder_first<T>(loaded: &Loaded, of: impl Fn(&File) -> Option<T>) -> Option<T> {
    loaded
        .folder_read()
        .and_then(|(_, file)| of(file))
        .or_else(|| loaded.found().and_then(|(_, file)| of(file)))
}

fn frozen_merged(loaded: &Loaded, flags: &Flags<'_>) -> Vec<String> {
    let mut frozen: Vec<String> = loaded
        .found()
        .map(|(_, file)| file.frozen.clone())
        .unwrap_or_default();
    frozen.extend_from_slice(flags.freeze);
    frozen
}

fn overview_of(loaded: &Loaded) -> Overview {
    folder_first(loaded, |file| file.overview).unwrap_or_default()
}

fn todo_of(loaded: &Loaded) -> TodoListing {
    folder_first(loaded, |file| file.todo).unwrap_or_default()
}

fn todo_nudge_of(loaded: &Loaded) -> TodoNudge {
    folder_first(loaded, |file| file.todo_nudge).unwrap_or_default()
}

fn skills_off_of(loaded: &Loaded) -> Vec<SkillName> {
    let mut off: Vec<SkillName> = Vec::new();
    let files = loaded
        .folder_read()
        .into_iter()
        .map(|(_, file)| file)
        .chain(loaded.found().map(|(_, file)| file));
    for name in files.flat_map(|file| &file.skills_off) {
        if !off.contains(name) {
            off.push(name.clone());
        }
    }
    off
}

fn stop_checks_of(loaded: &Loaded) -> StopChecks {
    loaded
        .found()
        .map_or_else(StopChecks::default, |(_, file)| file.stop_checks.clone())
}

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

fn skills_of(loaded: &Loaded, flags: &Flags<'_>) -> Skills {
    flags
        .skills
        .or_else(|| loaded.found().and_then(|(_, file)| file.skills))
        .unwrap_or_default()
}

fn hooks_of(loaded: &Loaded, flags: &Flags<'_>) -> HooksConfig {
    if flags.hooks.is_off() {
        return HooksConfig::Off;
    }
    loaded
        .found()
        .map_or(HooksConfig::Absent, |(_, file)| file.hooks.clone())
}

fn extra_body_of(loaded: &Loaded, engine: Option<&Chosen>) -> ExtraFields {
    engine
        .zip(loaded.found())
        .and_then(|(chosen, (_, file))| file.engines.get(&chosen.name))
        .map(|entry| entry.extra_body.clone())
        .unwrap_or_default()
}

fn cache_release_of(loaded: &Loaded, engine: Option<&Chosen>) -> CacheRelease {
    engine
        .zip(loaded.found())
        .and_then(|(chosen, (_, file))| file.engines.get(&chosen.name)?.cache_release)
        .unwrap_or_default()
}

fn trusted_folder_configs_of(loaded: &Loaded) -> BTreeMap<String, TrustedProjectHook> {
    loaded.found().map_or_else(BTreeMap::new, |(_, file)| {
        file.trusted_folder_configs.clone()
    })
}

fn trusted_project_hooks_of(loaded: &Loaded) -> BTreeMap<String, TrustedProjectHook> {
    loaded.found().map_or_else(BTreeMap::new, |(_, file)| {
        file.trusted_project_hooks.clone()
    })
}

fn endpoint_from_env(flags: &Flags<'_>, env: Env<'_>) -> Result<(Option<String>, bool), Error> {
    let named = flags.engine.is_some();
    let exported = endpoint_var(env);
    let ignored = named && exported.is_some();
    let from_env = match exported {
        Some(value) if !named && flags.endpoint.is_none() => {
            Some(value.into_string().map_err(|_| Error::EndpointNotUnicode)?)
        }
        Some(_) | None => None,
    };
    Ok((from_env, ignored))
}

pub(crate) fn resolve(loaded: &Loaded, flags: &Flags<'_>, env: Env<'_>) -> Result<Resolved, Error> {
    let mut got = resolve_user(loaded, flags, env)?;
    got.trusted_folder_configs = trusted_folder_configs_of(loaded);
    got.extra_body = extra_body_of(loaded, got.engine.as_ref());
    got.cache_release = cache_release_of(loaded, got.engine.as_ref());
    Ok(with_folder(got, loaded, flags))
}

fn resolve_user(loaded: &Loaded, flags: &Flags<'_>, env: Env<'_>) -> Result<Resolved, Error> {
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
    let effort = flags.effort.map(|level| (level, Origin::Flag));
    let mut effort_levels = Vec::new();
    let mut effort_field = None;
    let mut effort_budgets = Budgets::standard();
    let mut budget_field = None;
    let mut history = History::default();
    let mut show = Show::default();
    let mut origins = Origins::of_flags(flags).of_env(vars.asking, vars.probing);
    let bounds = Bounds::of(flags, loaded);
    let mut engine_effort_given = None;
    if let Some((path, file)) = loaded.folder_read() {
        origins.of_file(file, path);
        layer = layer.over(Layer::of_folder(file, path));
    }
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
            engine_effort_given = engine_effort(&picked, listed, &place.path);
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
        mcp_servers.clone_from(&file.mcp_servers);
        rules.clone_from(&file.rules);
        engines = file.engines.keys().map(ToString::to_string).collect();
    }
    let effective_field =
        effort_field.or_else(|| budget_field.as_ref().map(|_| EffortField::ReasoningBudget));
    let below = || effort_below_flags(loaded, engine_effort_given, effective_field, &effort_levels);
    let effort = effort.or_else(below);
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
        ask_budget: ask_budget_of(loaded, vars.asking),
        show,
        max_turns: bounds.max_turns,
        timeout: bounds.timeout,
        idle_timeout: bounds.idle_timeout,
        origins,
        mcp_servers,
        rules,
        skills_off: skills_off_of(loaded),
        endpoint_var_ignored,
        engines,
        config_path: loaded.place().map(|place| place.path.clone()),
        folder: flags.folder.map(Path::to_path_buf),
        ..Resolved::default()
    })
}

#[cfg(test)]
mod tests;
