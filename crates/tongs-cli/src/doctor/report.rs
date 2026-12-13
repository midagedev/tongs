//! What `tongs doctor` prints from what a run found: the header, one row a check, the lines of what tongs will do about
//! each gap, and the one closing line; or the same facts as one JSON object. Pure: no network, no clock, no file.
//!
//! A row is `✓` (passed, with its numbers), `✗` (failed, with its named reason) or `–` (the server declares nothing, or
//! the check was not tried and why). The text is at most [`WIDTH`] columns; a server's own words (a build, a failure's
//! message) are written out so that none reaches the terminal as a control.

use std::path::Path;

use serde_json::{Value, json};
use tongs_core::engine::EngineId;
use tongs_core::engine::openai::Declaration;
use tongs_core::facts::ReuseModel;
use tongs_core::facts::ThinkingBudget;
use tongs_core::probe::{
    BudgetAsked, CachedSeen, Check, CountSource, Failure, Findings, GranularResult, Parallel,
    ReuseSeen, Skipped, SpeedSeen, ToolsSeen, UsageSeen,
};
use tongs_core::run::PROBED_READ_MARGIN;
use tongs_core::units::Tokens;
use tongs_core::wire::ReasoningBudget;

use crate::effort::{Budgets, DEFAULT_LEVEL, asked_budget_words};
use crate::exit::Exit;
use crate::failure::of_probe;
use crate::printed::inert;

/// The columns a line of the report fits in.
// PIN(2026-12-12): the width of a terminal that has not been resized: the report is read in the window the command was
// typed in.
pub(crate) const WIDTH: usize = 80;

/// The columns a row's mark and label take before its text.
const LABEL: usize = 10;

/// What tongs does with a reuse rule it could not read; [`PASS_REUSE_SPEC`] is the way out where the server documents one.
const NO_FLOOR: &str = "judge no request against a floor, so verdicts stay no_floor";

/// The way out of [`NO_FLOOR`], said after it: the person's word for the rule, where the server's documentation names one.
const PASS_REUSE_SPEC: &str = "pass --reuse SPEC if the server's documentation names a rule";

/// What `--hosted-cache` is to a short prompt that cached nothing: the next step, since a probe's short prompts cannot
/// reach a hosted cache's minimum and the flag's longer pairs can.
const HOSTED_PROBE_STEP: &str =
    "run `tongs doctor --hosted-cache` to measure the rule from longer prompts";

/// The fewest prompt tokens a hosted API's cache is documented to need before it holds anything (a
/// `Granular` reuse rule counts 0 below its `min`). A probe's prompts are a few hundred tokens,
/// so a server that reused nothing of them says nothing of a session's prompts, which are longer.
// PIN(2026-12-13): design value [u], not measured here: design §4.3, "a hosted API documents
// 1,024 and 128", as `tongs-fake`'s hosted profile pins it.
const HOSTED_CACHE_MINIMUM: u64 = 1024;

/// What the `budget` row says where the engine's entry names an `effort_field` that is no thinking budget
/// ([`EntryBudget::OtherEffortField`]): tongs sends that for the effort and no `reasoning_budget`, whatever the server
/// declares of one.
const BUDGET_NOT_USED: &str = "not used: the engine's entry sets a non-budget effort_field, so tongs sends no thinking budget";

/// What a run found, and who it was asked.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seen<'a> {
    /// The engine's id: the model the requests asked for and the software the connection named.
    pub(crate) id: &'a EngineId,
    /// What the server declared at `/props`; `None` when it answered no such document.
    pub(crate) declared: Option<&'a Declaration>,
    /// The window the engine's entry names (`context` in the config file), in tokens; `None` when it
    /// names none. A session uses it over whatever the server declares, and the lines say where the
    /// two differ.
    pub(crate) configured_window: Option<Tokens>,
    /// What the questions came to.
    pub(crate) found: &'a Findings,
    /// What the one request that asks whether the server refuses a thinking budget came to; `None` when it was not made:
    /// the server declares one (or names it in a word tongs does not read), `$TONGS_ASK_BUDGET` is off, or the engine's
    /// entry declares an `effort_field` that is no thinking budget, which tongs then never sends. It is not one of the
    /// questions counted in [`Findings::requests`].
    pub(crate) budget: Option<BudgetAsked>,
    /// The JSON field name used when asking for a thinking budget (`reasoning_budget` by default).
    pub(crate) budget_field: &'a str,
    /// The budget value carried by the budget probe (the engine's default `medium`, 4096 by default).
    pub(crate) budget_tokens: ReasoningBudget,
    /// Whether the engine's entry leaves a thinking budget to be sent ([`EntryBudget::Allowed`]) or names an `effort_field`
    /// that is no thinking budget ([`EntryBudget::OtherEffortField`]): its requests then carry that for their effort and no
    /// `reasoning_budget`, whatever the server declares of one, so the report says the budget is not used and asks for no
    /// entry line.
    pub(crate) entry_budget: EntryBudget,
    /// What `--hosted-cache` came to, when the flag was given and the plain questions left a hosted prompt cache's rule
    /// unread: the granular probe's result, whose requests are counted in [`Findings::requests`]. `None` when nothing was
    /// asked, and the `reuse` row and its line say what the plain questions showed.
    pub(crate) hosted_cache: Option<&'a GranularResult>,
}

/// Whether the engine's entry leaves a thinking budget to be sent, as [`Seen::budget`] and [`Seen::budget_field`] say, or
/// names an `effort_field` that is no thinking budget, which is then what its requests carry for their effort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryBudget {
    /// The entry names no `effort_field`, or names `reasoning_budget`: a thinking budget is sent, or asked about, as the
    /// rest of the report says.
    Allowed,
    /// The entry names another `effort_field` (`reasoning_effort`, `thinking`, `template_kwargs`): no thinking budget is sent
    /// whatever the server declares of one, so the `budget` row says that in place of what the server declares and of the
    /// entry line it would otherwise ask for.
    OtherEffortField,
}

/// What became of the facts the run measured.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Kept<'a> {
    /// The run measured no fact to keep.
    Nothing,
    /// There is something to keep and `--save` was not given.
    NotAsked {
        /// The reuse rule measured.
        reuse: Option<ReuseModel>,
        /// The prompt rate measured, in tokens a second.
        rate: Option<Tokens>,
        /// How the server declared it takes a thinking budget.
        budget: Option<ThinkingBudget>,
    },
    /// `--save` wrote these facts, as the engine's, in the state directory `state`.
    Written {
        /// The reuse rule written.
        reuse: Option<ReuseModel>,
        /// The prompt rate written, in tokens a second.
        rate: Option<Tokens>,
        /// How the server declared it takes a thinking budget, as written.
        budget: Option<ThinkingBudget>,
        /// The state directory.
        state: &'a Path,
    },
}

/// How a row's mark reads.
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

/// One check's row.
struct Row {
    mark: Mark,
    label: &'static str,
    text: String,
}

/// A check's row, from how it came out: `passed` writes the evidence of a pass, `none` what a server that declares
/// nothing is said to.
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

/// The `reuse` row: what the plain questions showed, or, where `--hosted-cache` ran the granular probe over them
/// ([`Seen::hosted_cache`]), what it came to: the rule measured, or the named way the rule stayed unread. The probe ran
/// only where the questions could not read a hosted cache's rule, so its word stands over theirs, and nothing falls back
/// to their row unsaid (R4).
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

/// The five rows, in the order a request settles them.
fn rows(found: &Findings, hosted_cache: Option<&GranularResult>) -> [Row; 5] {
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
    ]
}

/// The row of the thinking budget: what the server declares of one at `/props`, in the one word read
/// ([`Declaration::BUDGET_PER_REQUEST`]), else what the one probe request came to (`asked`). A 2xx without a declaration
/// gives no sign the server read the field and is marked open (`–`), never passed (`✓`). Any other word is said as not
/// declared, as the server wrote it, and nothing is guessed. It is a row of its own and not one of the checks. Where the
/// engine's entry names an `effort_field` that is no thinking budget (`entry`), none is sent whatever the server says, and
/// the row says so in place of what the server declares and of the entry line it would otherwise ask for.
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

/// One piece of a line that is not split across two lines: the glue that joins it to the piece before it, and its text.
struct Atom {
    glue: &'static str,
    text: String,
}

/// The `atoms` on lines of at most [`WIDTH`] columns, the first after `first` and each later one indented by `indent`; an
/// atom longer than a line is kept whole on its own, and a line break stands in for the glue before the atom it ends.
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

/// `text` on lines of at most [`WIDTH`] columns, the first after `first` and each later one indented by `indent`; a word
/// longer than a line is kept whole on its own.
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

/// `parts` joined by ` · `, on lines of at most [`WIDTH`] columns that break between parts and never inside one, the first
/// after `first` and each later one indented by `indent`. A part that is itself longer than a line breaks between its
/// words, as [`put`] does.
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

/// `yes` or `no`, for a declared boolean.
const fn yes(declared: bool) -> &'static str {
    if declared { "yes" } else { "no" }
}

/// The header: the software and build, the model asked for, the slots and the window; then, when the server declared
/// any, what its template and sight say.
fn header(out: &mut String, seen: &Seen<'_>) {
    let declared = seen.declared.cloned().unwrap_or_default();
    let backend = (seen.id.backend != "unknown").then(|| seen.id.backend.clone());
    let name = match (declared.software.clone().or(backend), &declared.build) {
        // A build that begins with the software's name (`bloomery-serve 0.4.6` of `bloomery`) already says it.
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
    let window = declared.window.map_or_else(
        || "window not declared".to_owned(),
        |window| format!("window {}", window.get()),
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

/// The sentence that opens a line about a fact `--save` keeps: said with the condition until it is kept.
fn later(kept: &Kept<'_>, line: &str) -> String {
    match kept {
        Kept::Written { .. } => line.to_owned(),
        Kept::Nothing | Kept::NotAsked { .. } => format!("with --save, {line}"),
    }
}

/// What tongs does about the tool check.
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

/// What tongs does with the counts of the prompt.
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

/// What tongs does with the prompt rate.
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

/// What tongs does with the reuse rule. Where `--hosted-cache` ran the granular probe ([`Seen::hosted_cache`]), its word
/// stands over the plain questions': a rule measured is used as any measured rule is, and every other outcome leaves no
/// floor, said with why. A probe request that failed says its line nowhere, as a plain request that failed does.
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

/// What tongs does with a reuse rule it could not read ([`NO_FLOOR`]). `reused_nothing_of` is the
/// prompt of an exact repeat that reused nothing, where that is what failed: a prompt shorter than a
/// hosted API's cache needs ([`HOSTED_CACHE_MINIMUM`]) is said with that, since a probe's prompts are
/// a few hundred tokens and a session's are longer, and with `--hosted-cache` as the next step
/// ([`HOSTED_PROBE_STEP`]).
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

/// [`NO_FLOOR`] said with why (`why`): the reason the hosted granular probe left no rule, between the sentence and
/// [`PASS_REUSE_SPEC`].
fn no_floor_for(why: &str) -> String {
    format!("{NO_FLOOR}: {why}; {PASS_REUSE_SPEC}")
}

/// What tongs does with the window and the slots. Where the engine's entry names a window
/// (`configured`), it is the one a session uses: over a window the server declares, which is then
/// named as overridden, and in place of the advice to write one where the server declares none.
/// Only an entry that names none leaves the server's window in use, with that advice.
fn about_window(declared: Option<&Declaration>, configured: Option<Tokens>) -> Vec<String> {
    let window = declared.and_then(|declared| declared.window);
    let slots = declared.and_then(|declared| declared.slots);
    let mut lines = Vec::new();
    match (window, configured) {
        (Some(server), Some(configured)) if configured != server => lines.push(format!(
            "use the configured window of {} from the engine's entry for the context meter and compaction (overriding {} declared by the server)",
            configured.get(),
            server.get()
        )),
        (Some(window), None | Some(_)) => lines.push(format!(
            "use the window of {} the server declares for the context meter and compaction, unless `context` in the engine's entry names another",
            window.get()
        )),
        (None, Some(configured)) => lines.push(format!(
            "use the configured window of {} from the engine's entry for the context meter and compaction",
            configured.get()
        )),
        (None, None) => lines.push("name no window: write `context` in the engine's entry to show how full the context is and to compact by itself".to_owned()),
    }
    if let (Some(window), Some(slots)) = (window, slots)
        && slots > 1
    {
        lines.push(format!(
            "with {slots} slots, {} is one slot's window or the whole server's: llama-server and bloomery-serve declare a slot's; if this server declares the whole, write `context` as one slot's share",
            window.get()
        ));
    }
    lines
}

/// What tongs does with a thinking budget: where the server declared that it takes one, or the one probe did not
/// refuse the field, ask for one by level, and by default, where the entry says nothing of how. It does so at every start,
/// since a start reads the declaration, or asks once and keeps the answer, itself: `--save` is not what turns it on. `None`
/// where the server says nothing and nothing was asked, and where the entry names an `effort_field` that is no thinking
/// budget ([`EntryBudget::OtherEffortField`]), whatever the server says.
fn about_budget(seen: &Seen<'_>) -> Option<String> {
    // The entry's own field is what the requests carry for their effort: no thinking budget is asked for, whatever the
    // server declares of one, so there is no line about one.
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

/// The lines after `tongs will:`, one a fact or gap.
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
    lines.extend(about_window(seen.declared, seen.configured_window));
    lines.extend(about_budget(seen));
    lines
}

/// What the measured facts are called in a line that says what was or would be kept.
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

/// The thinking-budget fact as a line that says what was or would be kept calls it.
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

/// Every fact a line says would be kept, the declared one after the measured.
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

/// The sources of what was written: the measured facts are probed, the budget is declared when the server declared it and
/// probed when one request that carried it showed it (`declared`).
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

/// The last line: what was kept, or how to keep it; `declared` says the budget was declared by the server and not shown by one
/// request.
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

/// The report as it is printed: header, rows, what tongs will do, and the closing line.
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
    for row in rows(seen.found, seen.hosted_cache)
        .into_iter()
        .chain([budget])
    {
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

/// How a run ends: `0` when the engine can run a tool session, else the exit of what stopped it.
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
        // The answer was cut by its limit, as `tongs run`'s is when it ends at the length limit: not a model that never
        // calls a tool, which is what `Unavailable` says.
        Check::NotChecked(
            Skipped::CutByLimit { .. } | Skipped::CutNoRule { .. } | Skipped::HeldNothing,
        ) => Exit::Incomplete,
        Check::NotChecked(Skipped::PlainRequestFailed | Skipped::CountsNotReported)
        | Check::NotDeclared => Exit::Unavailable,
    }
}

/// A check as a JSON object: its status, and what the status carries.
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

/// The server's declarations as a JSON object; every key is `null` where the server did not say it.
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

/// What the one probe request came to, as a JSON object; `null` when it was not made.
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

/// The facts that were or would be kept, as a JSON object.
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

/// What `--hosted-cache` came to, as the `reuse` check's object, in the shape of [`check_json`]'s: the rule measured,
/// with the samples that proved it and the requests it cost, or the named way the rule stayed unread.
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

/// The report as one JSON object on one line, with the same facts as the text: the server's declarations, each check, the
/// lines of what tongs will do, and what was kept.
pub(crate) fn json(seen: &Seen<'_>, kept: &Kept<'_>) -> String {
    let found = seen.found;
    let object = json!({
        "connected": true,
        "model": seen.id.served_model.as_str(),
        "declared": declared_json(seen),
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
