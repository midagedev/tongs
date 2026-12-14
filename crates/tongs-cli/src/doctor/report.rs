use std::path::Path;

use serde_json::{Value, json};
use tongs_core::engine::openai::{Declaration, Loaded};
use tongs_core::engine::{CountRefusal, Counted, EngineId};
use tongs_core::facts::ReuseModel;
use tongs_core::facts::ThinkingBudget;
use tongs_core::probe::{
    BudgetAsked, CachedSeen, Check, CountSource, Failure, Findings, GranularResult, Parallel,
    ReuseSeen, Skipped, SpeedSeen, ToolsSeen, UsageSeen,
};
use tongs_core::run::{COUNT_MARGIN, PROBED_READ_MARGIN};
use tongs_core::units::Tokens;
use tongs_core::wire::ReasoningBudget;

use crate::effort::{Budgets, DEFAULT_LEVEL, asked_budget_words};
use crate::exit::Exit;
use crate::failure::of_probe;
use crate::printed::inert;

// PIN(2026-12-12): the width of a terminal that has not been resized: the report is read in the window the command was
// typed in.
pub(crate) const WIDTH: usize = 80;

const LABEL: usize = 10;

const NO_FLOOR: &str = "judge no request against a floor, so verdicts stay no_floor";

const PASS_REUSE_SPEC: &str = "pass --reuse SPEC if the server's documentation names a rule";

const HOSTED_PROBE_STEP: &str =
    "run `tongs doctor --hosted-cache` to measure the rule from longer prompts";

// PIN(2026-12-13): design value [u], not measured here: design §4.3, "a hosted API documents
// 1,024 and 128", as `tongs-fake`'s hosted profile pins it.
const HOSTED_CACHE_MINIMUM: u64 = 1024;

const BUDGET_NOT_USED: &str = "not used: the engine's entry sets a non-budget effort_field, so tongs sends no thinking budget";

#[derive(Clone, Copy, Debug)]
pub(crate) struct Seen<'a> {
    pub(crate) id: &'a EngineId,
    pub(crate) declared: Option<&'a Declaration>,
    pub(crate) loaded_window: Option<Loaded>,
    pub(crate) configured_window: Option<Tokens>,
    pub(crate) count: Option<&'a Counted>,
    pub(crate) count_path: &'a str,
    pub(crate) found: &'a Findings,
    pub(crate) budget: Option<BudgetAsked>,
    pub(crate) budget_field: &'a str,
    pub(crate) budget_tokens: ReasoningBudget,
    pub(crate) entry_budget: EntryBudget,
    pub(crate) hosted_cache: Option<&'a GranularResult>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryBudget {
    Allowed,
    OtherEffortField,
}

const WINDOW_ROUTES: &str = "none of /props, /api/ps and /api/v1/models named it";

impl Seen<'_> {
    fn verdict(&self) -> WindowVerdict {
        WindowVerdict::of(self.loaded_window, self.configured_window)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowVerdict {
    Match { loaded: Loaded },
    Smaller { loaded: Loaded, configured: Tokens },
    Larger { loaded: Loaded, configured: Tokens },
    Loaded { loaded: Loaded },
    Unknown { configured: Option<Tokens> },
}

impl WindowVerdict {
    pub(crate) fn of(loaded: Option<Loaded>, configured: Option<Tokens>) -> Self {
        match (loaded, configured) {
            (Some(loaded), Some(configured)) if configured == loaded.tokens => {
                Self::Match { loaded }
            }
            (Some(loaded), Some(configured)) if configured > loaded.tokens => {
                Self::Smaller { loaded, configured }
            }
            (Some(loaded), Some(configured)) => Self::Larger { loaded, configured },
            (Some(loaded), None) => Self::Loaded { loaded },
            (None, configured) => Self::Unknown { configured },
        }
    }

    pub(crate) const fn loaded(self) -> Option<Loaded> {
        match self {
            Self::Match { loaded }
            | Self::Smaller { loaded, .. }
            | Self::Larger { loaded, .. }
            | Self::Loaded { loaded } => Some(loaded),
            Self::Unknown { .. } => None,
        }
    }

    const fn configured(self) -> Option<Tokens> {
        match self {
            Self::Match { loaded } => Some(loaded.tokens),
            Self::Smaller { configured, .. } | Self::Larger { configured, .. } => Some(configured),
            Self::Unknown { configured } => configured,
            Self::Loaded { .. } => None,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Match { .. } => "match",
            Self::Smaller { .. } => "smaller",
            Self::Larger { .. } => "larger",
            Self::Loaded { .. } => "loaded",
            Self::Unknown { .. } => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Kept<'a> {
    Nothing,
    NotAsked {
        reuse: Option<ReuseModel>,
        rate: Option<Tokens>,
        budget: Option<ThinkingBudget>,
    },
    Written {
        reuse: Option<ReuseModel>,
        rate: Option<Tokens>,
        budget: Option<ThinkingBudget>,
        state: &'a Path,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Passed,
    Failed,
    Open,
}

impl Mark {
    const fn glyph(self) -> char {
        match self {
            Self::Passed => '✓',
            Self::Failed => '✗',
            Self::Open => '–',
        }
    }
}

struct Row {
    mark: Mark,
    label: &'static str,
    text: String,
}

fn row<E>(
    label: &'static str,
    check: &Check<E>,
    passed: impl FnOnce(&E) -> String,
    none: &str,
) -> Row {
    let (mark, text) = match check {
        Check::Passed(seen) => (Mark::Passed, passed(seen)),
        Check::Failed(failure) => (Mark::Failed, failure.to_string()),
        Check::NotDeclared => (Mark::Open, format!("not reported: {none}")),
        Check::NotChecked(Skipped::CountsNotReported) => (
            Mark::Open,
            format!("not reported: {}", Skipped::CountsNotReported),
        ),
        Check::NotChecked(skipped) => (Mark::Open, format!("not checked: {skipped}")),
    };
    Row { mark, label, text }
}

fn usage_text(seen: &UsageSeen) -> String {
    format!(
        "prompt {} · completion {}",
        seen.prompt.get(),
        seen.completion
    )
}

fn cached_text(seen: &CachedSeen) -> String {
    let from = match seen.from {
        CountSource::Usage => "usage",
        CountSource::Timings => "timings",
    };
    format!(
        "{} of {} prompt tokens counted cached, in {from}",
        seen.counts.cached.get(),
        seen.counts.prompt.get()
    )
}

fn speed_text(seen: &SpeedSeen) -> String {
    let read = format!(
        "{} tokens a second, reading {} of prompt",
        seen.rate.get(),
        seen.computed
    );
    match seen.startup {
        Some(first) => format!(
            "{read} (the first request read {} a second, which is what a server's first request after it starts reads, so it is left out)",
            first.get()
        ),
        None => read,
    }
}

fn reuse_text(seen: &ReuseSeen) -> String {
    let counts = format!(
        "{} · the repeat kept {} of {}, the extension {} of {}",
        seen.model,
        seen.repeat.cached.get(),
        seen.repeat.prompt.get(),
        seen.extended.cached.get(),
        seen.extended.prompt.get()
    );
    match seen.cut {
        Some(allowed) => format!("{counts} · the answers were cut at {allowed}, before any text"),
        None => counts,
    }
}

fn tools_text(seen: &ToolsSeen) -> String {
    let rest = match seen.parallel {
        Parallel::Seen { calls } => format!(" · {calls} calls in one turn"),
        Parallel::OneCall => " · two were asked for, one came".to_owned(),
        Parallel::NotAsked => " · parallel calls not declared, one was asked for".to_owned(),
    };
    let clamped = match seen.clamped {
        Some(limit) => format!(" · answer capped at {limit} for the declared window"),
        None => String::new(),
    };
    format!("a native call with arguments that parse{rest}{clamped}")
}

fn reuse_row(found: &Findings, hosted_cache: Option<&GranularResult>) -> Row {
    match hosted_cache {
        None => row("reuse", &found.reuse, reuse_text, "no rule can be read"),
        Some(GranularResult::Measured(seen)) => Row {
            mark: Mark::Passed,
            label: "reuse",
            text: format!(
                "{} (hosted granular probe: {} samples, {} requests)",
                seen.model,
                seen.samples.len(),
                seen.requests
            ),
        },
        Some(GranularResult::NoReuse { prompt, requests }) => Row {
            mark: Mark::Failed,
            label: "reuse",
            text: format!(
                "hosted granular probe: even the hosted-length prompt of {prompt} cached 0 tokens on its exact repeat ({requests} requests), so no rule can be read"
            ),
        },
        Some(GranularResult::NoRule { samples, requests }) => Row {
            mark: Mark::Failed,
            label: "reuse",
            text: format!(
                "hosted granular probe: the counts of {} samples fit no granular rule ({requests} requests): a live-append slot, a whole-sequence cache, or a count above its prompt",
                samples.len()
            ),
        },
        Some(GranularResult::CountsNotReported { requests }) => Row {
            mark: Mark::Open,
            label: "reuse",
            text: format!(
                "not reported: the server reports no cached tokens on the hosted granular probe's repeats ({requests} requests), so its granularity could not be measured"
            ),
        },
        Some(GranularResult::RequestFailed { error, requests }) => Row {
            mark: Mark::Failed,
            label: "reuse",
            text: format!("hosted granular probe, after {requests} requests: {error}"),
        },
        Some(GranularResult::Bound { samples, requests }) => Row {
            mark: Mark::Open,
            label: "reuse",
            text: format!(
                "not measured: the hosted granular probe stopped at its bound after {} samples and {requests} requests, with the minimum and the step not both pinned",
                samples.len()
            ),
        },
    }
}

fn window_row(verdict: WindowVerdict) -> Row {
    let read = |loaded: Loaded| {
        if loaded.route.is_declared() {
            format!(
                "{}, declared at {}, the model is not loaded",
                loaded.tokens,
                loaded.route.name()
            )
        } else {
            format!("{}, read at {}", loaded.tokens, loaded.route.name())
        }
    };
    let (mark, text) = match verdict {
        WindowVerdict::Match { loaded } => (
            Mark::Passed,
            format!("{} · the config file names the same number", read(loaded)),
        ),
        WindowVerdict::Smaller { loaded, configured } => (
            Mark::Failed,
            format!(
                "{} · smaller than the {configured} the config file names",
                read(loaded)
            ),
        ),
        WindowVerdict::Larger { loaded, configured } => (
            Mark::Passed,
            format!(
                "{} · larger than the {configured} the config file names",
                read(loaded)
            ),
        ),
        WindowVerdict::Loaded { loaded } => (
            Mark::Passed,
            format!("{} · the config file names none", read(loaded)),
        ),
        WindowVerdict::Unknown { configured } => (
            Mark::Open,
            match configured {
                Some(configured) => {
                    format!("unknown: {WINDOW_ROUTES} · the config file names {configured}")
                }
                None => format!("unknown: {WINDOW_ROUTES} · the config file names none"),
            },
        ),
    };
    Row {
        mark,
        label: "window",
        text,
    }
}

fn count_row(path: &str, count: Option<&Counted>) -> Row {
    let (mark, text) = match count {
        Some(Counted::Tokens(tokens)) => (
            Mark::Passed,
            format!("POST {path} · {tokens} for one short question"),
        ),
        Some(Counted::Refused(CountRefusal::Cancelled)) => (Mark::Open, "not asked".to_owned()),
        Some(Counted::Refused(why)) => (Mark::Open, format!("POST {path} · not available: {why}")),
        None => (Mark::Open, "not asked: nothing more was sent".to_owned()),
    };
    Row {
        mark,
        label: "count",
        text,
    }
}

fn rows(seen: &Seen<'_>, hosted_cache: Option<&GranularResult>) -> [Row; 7] {
    let found = seen.found;
    [
        row(
            "usage",
            &found.usage,
            usage_text,
            "the stream has no token counts",
        ),
        row(
            "cached",
            &found.cached,
            cached_text,
            "the server counts no cached tokens",
        ),
        row(
            "speed",
            &found.speed,
            speed_text,
            "the stream has no timings",
        ),
        reuse_row(found, hosted_cache),
        row("tools", &found.tools, tools_text, "no call was asked for"),
        window_row(seen.verdict()),
        count_row(seen.count_path, seen.count),
    ]
}

fn budget_row(
    declared: Option<&Declaration>,
    asked: Option<BudgetAsked>,
    budget_tokens: ReasoningBudget,
    budget_field: &str,
    entry: EntryBudget,
) -> Row {
    if entry == EntryBudget::OtherEffortField {
        return Row {
            mark: Mark::Open,
            label: "budget",
            text: BUDGET_NOT_USED.to_owned(),
        };
    }
    let (mark, text) = match (declared, asked) {
        (Some(declared), _) if declared.budget_per_request() => (
            Mark::Passed,
            "declared: a thinking budget in each request via reasoning_budget, -1 for no cap"
                .to_owned(),
        ),
        (
            Some(Declaration {
                reasoning_budget: Some(word),
                ..
            }),
            _,
        ) => (
            Mark::Open,
            format!(
                "not declared: /props says reasoning_budget \"{}\", which is not a word tongs reads",
                inert(word)
            ),
        ),
        (Some(_) | None, Some(BudgetAsked::Taken)) => (
            Mark::Open,
            format!(
                "unconfirmed: {} — the server answered 2xx, which gives no sign it was read (set \"budget_field\" in the entry if it reads another name)",
                asked_budget_words(budget_tokens, budget_field)
            ),
        ),
        (Some(_) | None, Some(BudgetAsked::Refused { status })) => (
            Mark::Open,
            format!(
                "refused: {} and the server refused with {status}: set \"effort_field\" or \"budget_field\" in the entry if it takes one under another name",
                asked_budget_words(budget_tokens, budget_field)
            ),
        ),
        (Some(_) | None, Some(BudgetAsked::NoAnswer(why))) => (
            Mark::Open,
            format!(
                "not settled: {} and got no settling answer ({why})",
                asked_budget_words(budget_tokens, budget_field)
            ),
        ),
        (Some(_) | None, None) => (
            Mark::Open,
            "not declared: set \"effort_field\": \"reasoning_budget\" (or \"budget_field\") in the entry"
                .to_owned(),
        ),
    };
    Row {
        mark,
        label: "budget",
        text,
    }
}

struct Atom {
    glue: &'static str,
    text: String,
}

fn wrap(out: &mut String, first: &str, indent: usize, atoms: &[Atom]) {
    let mut line = first.to_owned();
    let mut empty = true;
    for atom in atoms {
        let width = line.chars().count()
            + if empty { 0 } else { atom.glue.chars().count() }
            + atom.text.chars().count();
        if !empty && width > WIDTH {
            out.push_str(&line);
            out.push('\n');
            line = " ".repeat(indent);
            empty = true;
        }
        if !empty {
            line.push_str(atom.glue);
        }
        line.push_str(&atom.text);
        empty = false;
    }
    out.push_str(&line);
    out.push('\n');
}

fn put(out: &mut String, first: &str, indent: usize, text: &str) {
    let atoms: Vec<Atom> = inert(text)
        .split_whitespace()
        .map(|word| Atom {
            glue: " ",
            text: word.to_owned(),
        })
        .collect();
    wrap(out, first, indent, &atoms);
}

fn put_parts(out: &mut String, first: &str, indent: usize, parts: &[String]) {
    const JOIN: &str = " · ";
    let mut atoms = Vec::new();
    for part in parts {
        let part = inert(part);
        let words: Vec<&str> = part.split_whitespace().collect();
        let whole = words.join(" ");
        if whole.chars().count() + indent.max(first.chars().count()) <= WIDTH {
            atoms.push(Atom {
                glue: JOIN,
                text: whole,
            });
            continue;
        }
        for (n, word) in words.iter().enumerate() {
            atoms.push(Atom {
                glue: if n == 0 { JOIN } else { " " },
                text: (*word).to_owned(),
            });
        }
    }
    wrap(out, first, indent, &atoms);
}

const fn yes(declared: bool) -> &'static str {
    if declared { "yes" } else { "no" }
}

fn header(out: &mut String, seen: &Seen<'_>) {
    let declared = seen.declared.cloned().unwrap_or_default();
    let backend = (seen.id.backend != "unknown").then(|| seen.id.backend.clone());
    let name = match (declared.software.clone().or(backend), &declared.build) {
        (Some(name), Some(build)) if build.starts_with(&name) => build.clone(),
        (Some(name), Some(build)) => format!("{name} {build}"),
        (Some(name), None) => name,
        (None, Some(build)) => format!("server build {build}"),
        (None, None) => "server not named".to_owned(),
    };
    let slots = match declared.slots {
        Some(1) => "1 slot".to_owned(),
        Some(slots) => format!("{slots} slots"),
        None => "slots not declared".to_owned(),
    };
    let window = seen.loaded_window.map_or_else(
        || "window not declared".to_owned(),
        |loaded| format!("window {}", loaded.tokens.get()),
    );
    let parts = [
        name,
        format!("model {}", seen.id.served_model.as_str()),
        slots,
        window,
    ];
    put_parts(out, "", 2, &parts);
    if seen.declared.is_none() {
        put(
            out,
            "",
            2,
            "/props was not answered, so nothing is declared",
        );
        return;
    }
    let mut says = Vec::new();
    if let Some(tools) = declared.tools {
        says.push(format!("tools {}", yes(tools)));
    }
    if let Some(parallel) = declared.parallel_tools {
        says.push(format!("parallel calls {}", yes(parallel)));
    }
    if let Some(vision) = declared.vision {
        says.push(format!("images {}", yes(vision)));
    }
    if let Some(keeps) = declared.preserve_reasoning {
        says.push(format!("keeps reasoning {}", yes(keeps)));
    }
    if let Some(levels) = &declared.reasoning_effort_levels {
        says.push(format!("reasoning effort {}", levels.join(", ")));
    }
    if let Some(off) = &declared.thinking_off {
        says.push(format!("thinking off: {off}"));
    }
    if says.is_empty() {
        says.push("nothing of its template or its sight".to_owned());
    }
    put(out, "declares ", 2, &says.join(" · "));
}

fn later(kept: &Kept<'_>, line: &str) -> String {
    match kept {
        Kept::Written { .. } => line.to_owned(),
        Kept::Nothing | Kept::NotAsked { .. } => format!("with --save, {line}"),
    }
}

fn about_tools(check: &Check<ToolsSeen>) -> String {
    match check {
        Check::Passed(_) => "offer its tools and run the calls the model makes".to_owned(),
        Check::Failed(Failure::NoCall | Failure::CallAsText) => "show what the model writes as its answer, a call written out as text included, and run nothing; start with --no-tools to leave the tools out, or serve a model whose template calls tools".to_owned(),
        Check::Failed(Failure::BadCall { .. }) => "answer a call that does not fit with unknown_tool or bad_arguments, and end the run after several in a row; start with --no-tools to leave the tools out".to_owned(),
        Check::Failed(
            Failure::Request(_)
            | Failure::NotBuilt(_)
            | Failure::NoUsage
            | Failure::UsageIncomplete
            | Failure::NoRate
            | Failure::TooFewTokens { .. }
            | Failure::NoReuse { .. }
            | Failure::CachedAbovePrompt
            | Failure::NoRule { .. },
        ) => "not know whether the model calls tools, as the request failed; run doctor again, and start with --no-tools meanwhile".to_owned(),
        Check::NotChecked(Skipped::CutByLimit { allowed }) => format!(
            "not know whether the model calls tools: its answer was cut at the length limit ({allowed}) before it finished, so doctor could not judge it; retry with thinking capped or off on the server, or try a chat (--no-tools leaves tools out)"
        ),
        Check::NotDeclared | Check::NotChecked(_) => "not know whether the model calls tools, as that check was not made; run doctor again".to_owned(),
    }
}

fn about_counts(found: &Findings) -> Option<String> {
    if matches!(
        found.usage,
        Check::Failed(Failure::Request(_) | Failure::NotBuilt(_)) | Check::NotChecked(_)
    ) {
        return None;
    }
    Some(match (&found.usage, &found.cached) {
        (_, Check::Passed(seen)) => {
            let from = match seen.from {
                CountSource::Usage => "usage",
                CountSource::Timings => "timings",
            };
            format!(
                "show what each request kept and re-read, from the server's {from}, and judge it against a floor where a reuse rule gives one"
            )
        }
        (Check::Passed(_), _) => "write each request's verdict as not_reported and show no reuse count: the server counts no cached tokens".to_owned(),
        _ => "write each request's verdict as not_reported and show no token counts: the server sends no usage".to_owned(),
    })
}

fn about_speed(found: &Findings, kept: &Kept<'_>) -> Option<String> {
    match &found.speed {
        Check::Passed(seen) => Some(later(
            kept,
            &format!(
                "limit the wait for a first token at 30 s plus {} times the prompt's size read at {} tokens a second (a long prompt reads slower than this short one), and give a reopened session's re-read its seconds as an estimate",
                PROBED_READ_MARGIN,
                seen.rate.get()
            ),
        )),
        Check::Failed(Failure::Request(_) | Failure::NotBuilt(_)) | Check::NotChecked(_) => None,
        Check::Failed(_) | Check::NotDeclared => Some("keep no prompt rate: the wait for a first token has no limit but the transport's ceiling, and a reopened session's re-read has no seconds".to_owned()),
    }
}

fn about_reuse(
    found: &Findings,
    kept: &Kept<'_>,
    hosted_cache: Option<&GranularResult>,
) -> Option<String> {
    if let Some(granular) = hosted_cache {
        return match granular {
            GranularResult::Measured(seen) => Some(later(
                kept,
                &format!(
                    "price a session and its tree by {}, and judge each request against its {model} floor",
                    seen.model,
                    model = seen.model
                ),
            )),
            GranularResult::NoReuse { prompt, .. } => Some(no_floor_for(&format!(
                "even the hosted granular probe's prompt of {prompt} cached 0 tokens on its exact repeat"
            ))),
            GranularResult::NoRule { .. } => Some(no_floor_for(
                "the hosted granular probe's counts fit no granular rule",
            )),
            GranularResult::CountsNotReported { .. } => Some(no_floor_for(
                "the server reports no cached tokens, so the hosted granular probe's repeats showed nothing",
            )),
            GranularResult::Bound { .. } => Some(no_floor_for(
                "the hosted granular probe stopped at its bound before the rule was pinned; run doctor again",
            )),
            GranularResult::RequestFailed { .. } => None,
        };
    }
    match &found.reuse {
        Check::Passed(seen) => Some(later(
            kept,
            &format!(
                "price a session and its tree by {}, and judge each request against that rule's floor",
                seen.model
            ),
        )),
        Check::NotChecked(Skipped::CutNoRule { allowed, .. }) => Some(format!(
            "judge no request against a floor, so verdicts stay no_floor: the plain questions' answers were cut at {allowed} before any text and the counts fit no rule, which answers with text might; pass --reuse SPEC if the server's documentation names a rule"
        )),
        Check::NotChecked(Skipped::HeldNothing) => Some(
            "judge no request against a floor, so verdicts stay no_floor: the plain question was answered with nothing, so no extension was asked; run doctor again, or pass --reuse SPEC if the server's documentation names a rule"
                .to_owned(),
        ),
        Check::Failed(Failure::Request(_) | Failure::NotBuilt(_))
        | Check::NotChecked(
            Skipped::PlainRequestFailed
            | Skipped::CountsNotReported
            | Skipped::Bound
            | Skipped::CutByLimit { .. },
        ) => None,
        Check::Failed(Failure::NoReuse { prompt }) => Some(no_floor(Some(*prompt))),
        Check::Failed(
            Failure::NoUsage
            | Failure::UsageIncomplete
            | Failure::NoRate
            | Failure::TooFewTokens { .. }
            | Failure::NoCall
            | Failure::CallAsText
            | Failure::BadCall { .. }
            | Failure::CachedAbovePrompt
            | Failure::NoRule { .. },
        )
        | Check::NotDeclared => Some(no_floor(None)),
    }
}

fn no_floor(reused_nothing_of: Option<Tokens>) -> String {
    let short = reused_nothing_of.is_some_and(|prompt| prompt.get() < HOSTED_CACHE_MINIMUM);
    if short {
        format!(
            "{NO_FLOOR}; {PASS_REUSE_SPEC} (hosted APIs often require at least {HOSTED_CACHE_MINIMUM} prompt tokens before caching engages; {HOSTED_PROBE_STEP})"
        )
    } else {
        format!("{NO_FLOOR}; {PASS_REUSE_SPEC}")
    }
}

fn no_floor_for(why: &str) -> String {
    format!("{NO_FLOOR}: {why}; {PASS_REUSE_SPEC}")
}

const fn held_and_kind(loaded: Loaded) -> (&'static str, &'static str) {
    if loaded.route.is_declared() {
        ("declares", "declared")
    } else {
        ("loaded", "loaded")
    }
}

fn about_window(verdict: WindowVerdict, slots: Option<u64>) -> Vec<String> {
    let mut lines = Vec::new();
    match verdict {
        WindowVerdict::Smaller { loaded, configured } => {
            let (held, kind) = held_and_kind(loaded);
            lines.push(format!(
                "plan against the window of {} the server {held} (read at {}), not the {} the engine's entry names: the server uses the {kind} one, and a request over it is refused",
                loaded.tokens,
                loaded.route.name(),
                configured.get()
            ));
        }
        WindowVerdict::Larger { loaded, configured } => lines.push(format!(
            "use the configured window of {} from the engine's entry for the context meter and compaction (overriding {} the server {})",
            configured.get(),
            loaded.tokens.get(),
            held_and_kind(loaded).0
        )),
        WindowVerdict::Match { loaded } | WindowVerdict::Loaded { loaded } => lines.push(format!(
            "use the window of {} the server declares for the context meter and compaction, unless `context` in the engine's entry names another",
            loaded.tokens.get()
        )),
        WindowVerdict::Unknown { configured: Some(configured) } => lines.push(format!(
            "use the configured window of {} from the engine's entry for the context meter and compaction",
            configured.get()
        )),
        WindowVerdict::Unknown { configured: None } => lines.push("name no window: write `context` in the engine's entry to show how full the context is and to compact by itself".to_owned()),
    }
    if let (Some(loaded), Some(slots)) = (verdict.loaded(), slots)
        && slots > 1
    {
        lines.push(format!(
            "with {slots} slots, {} is one slot's window or the whole server's: llama-server and bloomery-serve declare a slot's; if this server declares the whole, write `context` as one slot's share",
            loaded.tokens.get()
        ));
    }
    lines
}

fn about_count(path: &str, count: Option<&Counted>) -> Option<String> {
    match count {
        Some(Counted::Tokens(_)) => Some(format!(
            "count a request at POST {path} before sending it whenever the last prompt's count is within {COUNT_MARGIN} of the compaction line, and compact first when the count is over it"
        )),
        Some(Counted::Refused(CountRefusal::Cancelled)) | None => None,
        Some(Counted::Refused(why)) => Some(format!(
            "plan by tongs's own estimate, the last prompt's count, near the compaction line: the server counts nothing ({why})"
        )),
    }
}

fn about_budget(seen: &Seen<'_>) -> Option<String> {
    if seen.entry_budget == EntryBudget::OtherEffortField {
        return None;
    }
    let declared = seen.declared.is_some_and(Declaration::budget_per_request);
    let field = seen.budget_field;
    let by_level = format!(
        "ask for a thinking budget via {field} by level ({}) with --effort, and for {} ({} tokens) when no effort is set, in a start whose engine's entry declares no `effort_field`",
        Budgets::standard().words(),
        DEFAULT_LEVEL.word(),
        Budgets::standard().of(DEFAULT_LEVEL).wire()
    );
    match (declared, seen.budget) {
        (true, _) => Some(format!(
            "{by_level}: the server's /props declares it, so no --save is needed"
        )),
        (false, Some(BudgetAsked::Taken)) => Some(format!(
            "{by_level}: a probe got 2xx, which gives no sign the server read {field} (a start asks and keeps this by itself, so no --save is needed; set `budget_field` if the server reads another name)"
        )),
        (false, Some(BudgetAsked::Refused { .. })) => Some(format!(
            "send no thinking budget unless the engine's entry names `effort_field` or `budget_field`: the server refused a probe via {field}, which a start keeps, so it does not ask again"
        )),
        (false, Some(BudgetAsked::NoAnswer(_))) => Some(format!(
            "ask again at the next start via {field}, and send no budget until then: the probe settled nothing"
        )),
        (false, None) => None,
    }
}

fn will(seen: &Seen<'_>, kept: &Kept<'_>) -> Vec<String> {
    let found = seen.found;
    let mut lines = Vec::new();
    if matches!(found.usage, Check::Failed(Failure::Request(_))) {
        lines.push("ask nothing more of this server: its first request failed, so what it can do is not known".to_owned());
        return lines;
    }
    lines.push(about_tools(&found.tools));
    lines.extend(about_counts(found));
    lines.extend(about_speed(found, kept));
    lines.extend(about_reuse(found, kept, seen.hosted_cache));
    lines.extend(about_window(
        seen.verdict(),
        seen.declared.and_then(|declared| declared.slots),
    ));
    lines.extend(about_count(seen.count_path, seen.count));
    lines.extend(about_budget(seen));
    lines
}

fn facts_words(reuse: Option<ReuseModel>, rate: Option<Tokens>) -> String {
    let mut parts = Vec::new();
    if let Some(reuse) = reuse {
        parts.push(format!("the reuse rule {reuse}"));
    }
    if let Some(rate) = rate {
        parts.push(format!("the prompt rate {} tokens a second", rate.get()));
    }
    parts.join(" and ")
}

fn budget_words(budget: ThinkingBudget, declared: bool, field: &str) -> String {
    match (budget, declared) {
        (ThinkingBudget::PerRequest, true) => {
            "the thinking budget declared for each request".to_owned()
        }
        (ThinkingBudget::PerRequest, false) => {
            format!("that a budget probe via {field} got 2xx (unconfirmed)")
        }
        (ThinkingBudget::Refused, _) => {
            format!("that the server refused a budget probe via {field}")
        }
    }
}

fn kept_words(
    reuse: Option<ReuseModel>,
    rate: Option<Tokens>,
    budget: Option<ThinkingBudget>,
    declared: bool,
    field: &str,
) -> String {
    let measured = facts_words(reuse, rate);
    match budget {
        Some(budget) if measured.is_empty() => budget_words(budget, declared, field),
        Some(budget) => format!("{measured} and {}", budget_words(budget, declared, field)),
        None => measured,
    }
}

fn saved_words(
    reuse: Option<ReuseModel>,
    rate: Option<Tokens>,
    budget: Option<ThinkingBudget>,
    declared: bool,
    field: &str,
) -> String {
    let measured = facts_words(reuse, rate);
    let source = if declared { "declared" } else { "probed" };
    match budget {
        Some(budget) if measured.is_empty() => {
            format!("source {source}: {}", budget_words(budget, declared, field))
        }
        Some(budget) if declared => format!(
            "source probed: {measured}; source declared: {}",
            budget_words(budget, declared, field)
        ),
        Some(budget) => format!(
            "source probed: {measured} and {}",
            budget_words(budget, declared, field)
        ),
        None => format!("source probed: {measured}"),
    }
}

fn closing_of(kept: &Kept<'_>, declared: bool, field: &str) -> String {
    match kept {
        Kept::Nothing => "nothing saved: no check measured a fact to keep".to_owned(),
        Kept::NotAsked {
            reuse,
            rate,
            budget,
        } => format!(
            "nothing saved: add --save to keep {} as this engine's facts",
            kept_words(*reuse, *rate, *budget, declared, field)
        ),
        Kept::Written {
            reuse,
            rate,
            budget,
            state,
        } => format!(
            "saved as this engine's facts, {}, in {}",
            saved_words(*reuse, *rate, *budget, declared, field),
            state.display()
        ),
    }
}

pub(crate) fn text(seen: &Seen<'_>, kept: &Kept<'_>) -> String {
    let mut out = String::new();
    header(&mut out, seen);
    out.push('\n');
    let budget = budget_row(
        seen.declared,
        seen.budget,
        seen.budget_tokens,
        seen.budget_field,
        seen.entry_budget,
    );
    for row in rows(seen, seen.hosted_cache).into_iter().chain([budget]) {
        let first = format!(
            "{} {:<width$}",
            row.mark.glyph(),
            row.label,
            width = LABEL - 2
        );
        put(&mut out, &first, LABEL, &row.text);
    }
    out.push_str("\ntongs will:\n");
    for line in will(seen, kept) {
        put(&mut out, "  - ", 4, &line);
    }
    out.push('\n');
    let declared = seen.declared.is_some_and(Declaration::budget_per_request);
    put(
        &mut out,
        "",
        2,
        &closing_of(kept, declared, seen.budget_field),
    );
    out
}

pub(crate) fn exit(found: &Findings) -> Exit {
    if let Check::Failed(failure) = &found.usage
        && let Some(error) = failure.request()
    {
        return of_probe(error);
    }
    match &found.tools {
        Check::Passed(_) => Exit::Ok,
        Check::Failed(failure) => failure.request().map_or(Exit::Unavailable, of_probe),
        Check::NotChecked(Skipped::Bound) => Exit::TryAgain,
        Check::NotChecked(
            Skipped::CutByLimit { .. } | Skipped::CutNoRule { .. } | Skipped::HeldNothing,
        ) => Exit::Incomplete,
        Check::NotChecked(Skipped::PlainRequestFailed | Skipped::CountsNotReported)
        | Check::NotDeclared => Exit::Unavailable,
    }
}

fn check_json<E>(check: &Check<E>, passed: impl FnOnce(&E) -> Value) -> Value {
    match check {
        Check::Passed(seen) => json!({"status": "passed", "seen": passed(seen)}),
        Check::Failed(failure) => json!({
            "status": "failed",
            "name": failure.name(),
            "detail": failure.to_string(),
        }),
        Check::NotDeclared => json!({"status": "not_declared"}),
        Check::NotChecked(skipped) => json!({
            "status": "not_checked",
            "why": skipped.name(),
            "detail": skipped.to_string(),
        }),
    }
}

fn declared_json(seen: &Seen<'_>) -> Value {
    let declared = seen.declared.cloned().unwrap_or_default();
    json!({
        "answered": seen.declared.is_some(),
        "software": declared.software,
        "build": declared.build,
        "model_alias": declared.model_alias,
        "window": declared.window.map(Tokens::get),
        "slots": declared.slots,
        "vision": declared.vision,
        "tools": declared.tools,
        "parallel_tools": declared.parallel_tools,
        "preserve_reasoning": declared.preserve_reasoning,
        "reasoning_effort_levels": declared.reasoning_effort_levels,
        "thinking_off": declared.thinking_off,
        "reasoning_budget": declared.reasoning_budget,
    })
}

fn budget_ask_json(asked: Option<BudgetAsked>, field: &str) -> Value {
    match asked {
        None => Value::Null,
        Some(BudgetAsked::Taken) => json!({"status": "unconfirmed", "field": field}),
        Some(BudgetAsked::Refused { status }) => {
            json!({"status": "refused", "http": status, "field": field})
        }
        Some(BudgetAsked::NoAnswer(why)) => {
            json!({"status": "no_answer", "detail": why.to_string(), "field": field})
        }
    }
}

fn kept_json(kept: &Kept<'_>) -> Value {
    let (state, reuse, rate, budget) = match kept {
        Kept::Nothing => ("nothing_measured", None, None, None),
        Kept::NotAsked {
            reuse,
            rate,
            budget,
        } => ("not_saved", *reuse, *rate, *budget),
        Kept::Written {
            reuse,
            rate,
            budget,
            ..
        } => ("saved", *reuse, *rate, *budget),
    };
    json!({
        "state": state,
        "reuse": reuse.map(|reuse| reuse.to_string()),
        "prompt_rate": rate.map(Tokens::get),
        "thinking_budget": budget.map(ThinkingBudget::word),
    })
}

fn hosted_json(granular: &GranularResult) -> Value {
    match granular {
        GranularResult::Measured(seen) => json!({
            "status": "passed",
            "probe": "hosted_granular",
            "model": seen.model.to_string(),
            "samples": seen.samples.len(),
            "requests": seen.requests,
        }),
        GranularResult::NoReuse { prompt, requests } => json!({
            "status": "failed",
            "probe": "hosted_granular",
            "name": "no_reuse",
            "prompt": prompt.get(),
            "requests": requests,
        }),
        GranularResult::NoRule { samples, requests } => json!({
            "status": "failed",
            "probe": "hosted_granular",
            "name": "no_rule_fits",
            "samples": samples.len(),
            "requests": requests,
        }),
        GranularResult::CountsNotReported { requests } => json!({
            "status": "not_checked",
            "probe": "hosted_granular",
            "why": "counts_not_reported",
            "requests": requests,
        }),
        GranularResult::RequestFailed { error, requests } => json!({
            "status": "failed",
            "probe": "hosted_granular",
            "name": "request_failed",
            "detail": error.to_string(),
            "requests": requests,
        }),
        GranularResult::Bound { samples, requests } => json!({
            "status": "not_checked",
            "probe": "hosted_granular",
            "why": "bound",
            "samples": samples.len(),
            "requests": requests,
        }),
    }
}

fn window_json(seen: &Seen<'_>) -> Value {
    let verdict = seen.verdict();
    json!({
        "loaded": verdict.loaded().map(|loaded| loaded.tokens.get()),
        "route": verdict.loaded().map(|loaded| loaded.route.name()),
        "declared": verdict.loaded().map(|loaded| loaded.route.is_declared()),
        "configured": verdict.configured().map(Tokens::get),
        "verdict": verdict.name(),
    })
}

fn count_json(path: &str, count: Option<&Counted>) -> Value {
    match count {
        Some(Counted::Tokens(tokens)) => {
            json!({"route": path, "status": "passed", "tokens": tokens.get()})
        }
        Some(Counted::Refused(why)) => {
            json!({"route": path, "status": "failed", "detail": why.to_string()})
        }
        None => json!({"route": path, "status": "not_asked"}),
    }
}

pub(crate) fn json(seen: &Seen<'_>, kept: &Kept<'_>) -> String {
    let found = seen.found;
    let object = json!({
        "connected": true,
        "model": seen.id.served_model.as_str(),
        "declared": declared_json(seen),
        "window": window_json(seen),
        "count": count_json(seen.count_path, seen.count),
        "requests": found.requests,
        "checks": {
            "usage": check_json(&found.usage, |seen| json!({
                "prompt": seen.prompt.get(),
                "completion": seen.completion.get(),
            })),
            "cached": check_json(&found.cached, |seen| json!({
                "prompt": seen.counts.prompt.get(),
                "cached": seen.counts.cached.get(),
                "from": match seen.from {
                    CountSource::Usage => "usage",
                    CountSource::Timings => "timings",
                },
            })),
            "speed": check_json(&found.speed, |seen| json!({
                "tokens_a_second": seen.rate.get(),
                "prompt_tokens": seen.computed.get(),
                "first_request_rate_left_out": seen.startup.map(Tokens::get),
            })),
            "reuse": match seen.hosted_cache {
                Some(granular) => hosted_json(granular),
                None => check_json(&found.reuse, |seen| json!({
                    "rule": seen.model.to_string(),
                    "first": {"prompt": seen.first.prompt.get(), "cached": seen.first.cached.get()},
                    "repeat": {"prompt": seen.repeat.prompt.get(), "cached": seen.repeat.cached.get()},
                    "extension": {"prompt": seen.extended.prompt.get(), "cached": seen.extended.cached.get()},
                    "answers_cut_at": seen.cut.map(Tokens::get),
                })),
            },
            "tools": check_json(&found.tools, |seen| json!({
                "calls": seen.calls,
                "parallel": match seen.parallel {
                    Parallel::Seen { calls } => json!({"seen": calls}),
                    Parallel::OneCall => json!("one_call"),
                    Parallel::NotAsked => json!("not_asked"),
                },
                "answer_limit_clamped": seen.clamped.map(Tokens::get),
            })),
        },
        "budget_ask": budget_ask_json(seen.budget, seen.budget_field),
        "can_run_tools": exit(found) == Exit::Ok,
        "will": will(seen, kept),
        "kept": kept_json(kept),
    });
    object.to_string()
}

#[cfg(test)]
mod tests;
