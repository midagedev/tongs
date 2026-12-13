//! Hysteresis observation masking (`NeurIPS` DL4C 2025, *The Complexity Trap*; Nov 2026, *Context Has a Price*).
//!
//! Long coding sessions fill the context window primarily with stale, bulky tool outputs (`read`, `grep`, `list`,
//! `shell`). Replacing old tool outputs with compact locators reclaims context without extra model calls or summary
//! drift, but mutating the prefix on every turn destroys KV prefix caching.
//!
//! This module implements **hysteresis batch masking** as a pure function over a journal path:
//!
//! 1. While `current_prompt < policy.high_watermark`, return [`MaskDecision::BelowWatermark`] and touch nothing so the
//!    KV prefix stays byte-identical.
//! 2. Once `current_prompt >= policy.high_watermark`, scan the active (post-compaction) path, preserve the most recent
//!    `policy.keep_recent` tool outputs verbatim, preserve all errors/rejections/cancellations and short outputs, and
//!    select oldest-first bulky [`ToolResult::Output`] entries not already in `already_masked` until estimated token
//!    savings bring the prompt down to `policy.low_watermark` (or all eligible entries are masked).
//! 3. Freeze that masked set until the prompt grows back to `policy.high_watermark`, yielding near-100% prefix reuse
//!    across the `[low_watermark, high_watermark)` hysteresis band.
//!
//! Nothing in this module alters the wire format or mutates the journal; callers decide when and how to project or
//! record masked views.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::Value;

use crate::engine::{CallId, ToolName};
use crate::entry::{Entry, EntryBody, ToolEntry, ToolResult, Why};
use crate::ids::EntryId;
use crate::units::{Bytes, Tokens};

/// Default number of most recent tool results preserved verbatim so the model retains its immediate working set.
// PIN(2026-12-14): design value [u], aligned with observation-masking windows in Lindenbauer et al. (NeurIPS DL4C 2025).
pub const DEFAULT_KEEP_RECENT: usize = 6;

/// Default minimum byte length of a [`ToolResult::Output`] before it is eligible for masking: shorter outputs (error
/// summaries, edit confirmations, small listings) cost fewer tokens than the risk of re-reading them.
// PIN(2026-12-14): design value [u], ~256 tokens at 4 bytes/token.
pub const DEFAULT_MIN_OUTPUT_BYTES: Bytes = Bytes::new(1_024);

/// Default conservative bytes-per-token divisor for estimating reclaimed tokens without a server tokenizer.
// PIN(2026-12-14): design value [u], matches `tongs-fake` (design §15.1, 4 bytes per token).
pub const DEFAULT_BYTES_PER_TOKEN: u64 = 4;

/// Default high-watermark percentage of a context window at which a masking batch triggers (before LLM compaction at
/// 75%).
// PIN(2026-12-14): design value [u], triggers one batch at 60% of the window so masking precedes the 75% compaction line.
pub const DEFAULT_HIGH_PERCENT: u64 = 60;

/// Default low-watermark percentage of a context window targeted by a masking batch, creating a 20%-of-window
/// prefix-stable hysteresis band `[40%, 60%)`.
// PIN(2026-12-14): design value [u], 20 percentage points below [`DEFAULT_HIGH_PERCENT`].
pub const DEFAULT_LOW_PERCENT: u64 = 40;

/// Smallest context window for which [`MaskPolicy::for_window`] builds a default hysteresis band.
// PIN(2026-12-14): design value [u], below 4,096 tokens the hysteresis band is too narrow to amortize one prefix break.
pub const MIN_DEFAULT_WINDOW: Tokens = Tokens::new(4_096);

/// Maximum characters included from a call argument locator (`path`, `pattern`, or `command`) inside a placeholder.
// PIN(2026-12-14): design value [d]; fits one 80-column terminal line so placeholders stay concise.
const MAX_LOCATOR_CHARS: usize = 80;

/// Configuration for hysteresis observation masking.
///
/// Invariants enforced by [`MaskPolicy::new`]:
/// - `low_watermark < high_watermark` (non-empty prefix-stable hysteresis band);
/// - `bytes_per_token >= 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaskPolicy {
    /// Prompt token count at or above which a masking batch triggers.
    high_watermark: Tokens,
    /// Prompt token count targeted by a batch before stopping so the prefix stays frozen afterward.
    low_watermark: Tokens,
    /// Number of most recent `tool` entries on the active path that are always kept verbatim.
    keep_recent: usize,
    /// Minimum byte length of a `ToolResult::Output` body to be eligible for masking.
    min_output_bytes: Bytes,
    /// Conservative bytes-per-token divisor used to convert saved bytes into estimated saved tokens.
    bytes_per_token: u64,
}

impl MaskPolicy {
    /// Builds a masking policy if `low_watermark < high_watermark` and `bytes_per_token >= 1`, else `None`.
    #[must_use]
    pub const fn new(
        high_watermark: Tokens,
        low_watermark: Tokens,
        keep_recent: usize,
        min_output_bytes: Bytes,
        bytes_per_token: u64,
    ) -> Option<Self> {
        if low_watermark.get() >= high_watermark.get() || bytes_per_token == 0 {
            return None;
        }
        Some(Self {
            high_watermark,
            low_watermark,
            keep_recent,
            min_output_bytes,
            bytes_per_token,
        })
    }

    /// Builds the default `[40%, 60%)` hysteresis policy for a context window of `window` tokens, or `None` if
    /// `window < MIN_DEFAULT_WINDOW`.
    #[must_use]
    pub const fn for_window(window: Tokens) -> Option<Self> {
        if window.get() < MIN_DEFAULT_WINDOW.get() {
            return None;
        }
        let high = window.get() / 100 * DEFAULT_HIGH_PERCENT
            + (window.get() % 100) * DEFAULT_HIGH_PERCENT / 100;
        let low = window.get() / 100 * DEFAULT_LOW_PERCENT
            + (window.get() % 100) * DEFAULT_LOW_PERCENT / 100;
        Self::new(
            Tokens::new(high),
            Tokens::new(low),
            DEFAULT_KEEP_RECENT,
            DEFAULT_MIN_OUTPUT_BYTES,
            DEFAULT_BYTES_PER_TOKEN,
        )
    }

    /// The trigger threshold (`high_watermark`).
    #[must_use]
    pub const fn high_watermark(self) -> Tokens {
        self.high_watermark
    }

    /// The batch target threshold (`low_watermark`).
    #[must_use]
    pub const fn low_watermark(self) -> Tokens {
        self.low_watermark
    }

    /// The count of most recent tool results preserved verbatim.
    #[must_use]
    pub const fn keep_recent(self) -> usize {
        self.keep_recent
    }

    /// The minimum byte size for a tool output to be masked.
    #[must_use]
    pub const fn min_output_bytes(self) -> Bytes {
        self.min_output_bytes
    }

    /// The conservative bytes-per-token divisor.
    #[must_use]
    pub const fn bytes_per_token(self) -> u64 {
        self.bytes_per_token
    }
}

/// Whether a masking batch reclaimed enough estimated tokens to reach `low_watermark`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatermarkOutcome {
    /// Estimated prompt tokens after masking fell to or below [`MaskPolicy::low_watermark`].
    ReachedLow,
    /// Every eligible older tool output was masked, yet estimated prompt tokens remain above `low_watermark` (the
    /// caller may escalate to full LLM compaction if still near the context limit).
    ExhaustedEligible,
}

/// One tool output entry selected for masking in a batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskedEntry {
    /// Journal entry id of the masked `tool` entry.
    pub entry_id: EntryId,
    /// Call id answered by the entry.
    pub call: CallId,
    /// Name of the tool that produced the output, when its parent `assistant` call is on the active path.
    pub tool: Option<ToolName>,
    /// Original UTF-8 byte length of the tool output text.
    pub original_bytes: Bytes,
    /// Compact locator string replacing the bulky body.
    pub placeholder: String,
    /// Net bytes saved (`original_bytes - placeholder.len()`, always `> 0`).
    pub bytes_saved: Bytes,
}

/// One prefix-stable batch of stale tool outputs to mask together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskPlan {
    /// Entries selected in oldest-first path order (always non-empty).
    pub masked: Vec<MaskedEntry>,
    /// Sum of `bytes_saved` across [`MaskPlan::masked`].
    pub total_bytes_saved: Bytes,
    /// Conservative estimate of tokens reclaimed (`total_bytes_saved / bytes_per_token`).
    pub estimated_tokens_saved: Tokens,
    /// Whether this batch reached `low_watermark` or exhausted all eligible tool outputs.
    pub outcome: WatermarkOutcome,
}

/// Pure decision returned by [`plan`] (R40).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MaskDecision {
    /// `current_prompt < policy.high_watermark`: do not mutate the prefix so KV cache reuse stays intact.
    BelowWatermark,
    /// `current_prompt >= policy.high_watermark`, but no eligible bulky tool outputs exist outside `keep_recent` and
    /// `already_masked`.
    NothingEligible,
    /// Mask these stale outputs together in one prefix-stable batch.
    Batch(MaskPlan),
}

/// Metadata extracted from the `assistant` call that originated a `tool` entry.
struct CallMeta<'a> {
    tool: &'a ToolName,
    locator: Option<String>,
}

/// Plans one hysteresis masking batch over `path` given the server's reported `current_prompt` and the set of entry ids
/// already masked in earlier batches.
///
/// Only entries in the active projection window (from the last compaction header's `tail_start` onward, or the full
/// path if uncompacted) are considered. Non-output tool results (`Error`, `Rejected`, `Cancelled`, `NotRun`,
/// `Interrupted`), the most recent `policy.keep_recent` tool entries, already-masked entries, and outputs shorter than
/// `policy.min_output_bytes` are never masked.
#[must_use]
pub fn plan(
    path: &[Arc<Entry>],
    current_prompt: Tokens,
    already_masked: &BTreeSet<EntryId>,
    policy: MaskPolicy,
) -> MaskDecision {
    if current_prompt < policy.high_watermark {
        return MaskDecision::BelowWatermark;
    }

    let active = active_slice(path);
    let calls = collect_calls(active);
    let tool_entries: Vec<&Entry> = active
        .iter()
        .map(Arc::as_ref)
        .filter(|entry| matches!(entry.body, EntryBody::Tool(_)))
        .collect();

    let eligible_count = tool_entries.len().saturating_sub(policy.keep_recent);
    if eligible_count == 0 {
        return MaskDecision::NothingEligible;
    }

    let target_reclaim = current_prompt
        .get()
        .saturating_sub(policy.low_watermark.get());
    let mut masked = Vec::new();
    let mut total_bytes_saved = Bytes::new(0);

    for entry in tool_entries.iter().take(eligible_count) {
        if already_masked.contains(&entry.id) {
            continue;
        }
        let EntryBody::Tool(ToolEntry { call, result }) = &entry.body else {
            continue;
        };
        let ToolResult::Output { text, exit, .. } = result else {
            continue;
        };
        let original_bytes = Bytes::of_len(text.len());
        if original_bytes < policy.min_output_bytes {
            continue;
        }

        let meta = calls.get(call.as_str());
        let tool_name = meta.map(|m| m.tool.as_str());
        let locator = meta.and_then(|m| m.locator.as_deref());
        let placeholder = render_placeholder(tool_name, locator, *exit, text);
        let placeholder_bytes = Bytes::of_len(placeholder.len());
        let Some(bytes_saved) = original_bytes
            .checked_sub(placeholder_bytes)
            .filter(|n| n.get() > 0)
        else {
            continue;
        };

        total_bytes_saved = total_bytes_saved
            .checked_add(bytes_saved)
            .unwrap_or(Bytes::new(u64::MAX));
        masked.push(MaskedEntry {
            entry_id: entry.id,
            call: call.clone(),
            tool: meta.map(|m| m.tool.clone()),
            original_bytes,
            placeholder,
            bytes_saved,
        });

        let tokens_saved = bytes_to_tokens(total_bytes_saved, policy.bytes_per_token);
        if tokens_saved >= target_reclaim {
            return MaskDecision::Batch(MaskPlan {
                masked,
                total_bytes_saved,
                estimated_tokens_saved: Tokens::new(tokens_saved),
                outcome: WatermarkOutcome::ReachedLow,
            });
        }
    }

    if masked.is_empty() {
        return MaskDecision::NothingEligible;
    }

    let estimated_tokens_saved =
        Tokens::new(bytes_to_tokens(total_bytes_saved, policy.bytes_per_token));
    let outcome = if estimated_tokens_saved.get() >= target_reclaim {
        WatermarkOutcome::ReachedLow
    } else {
        WatermarkOutcome::ExhaustedEligible
    };
    MaskDecision::Batch(MaskPlan {
        masked,
        total_bytes_saved,
        estimated_tokens_saved,
        outcome,
    })
}

/// Renders the compact locator placeholder replacing a masked tool output.
#[must_use]
pub fn render_placeholder(
    tool: Option<&str>,
    locator: Option<&str>,
    exit: Option<i32>,
    original_text: &str,
) -> String {
    let lines = original_text.lines().count();
    let bytes = original_text.len();
    let head = match (tool, locator, exit) {
        (Some(name), Some(loc), Some(code)) => format!("{name} `{loc}` (exit {code})"),
        (Some(name), Some(loc), None) => format!("{name} `{loc}`"),
        (Some(name), None, Some(code)) => format!("{name} (exit {code})"),
        (Some(name), None, None) => name.to_owned(),
        (None, Some(loc), Some(code)) => format!("tool `{loc}` (exit {code})"),
        (None, Some(loc), None) => format!("tool `{loc}`"),
        (None, None, Some(code)) => format!("tool output (exit {code})"),
        (None, None, None) => "tool output".to_owned(),
    };
    let hint = match tool {
        Some("read") => "; re-read if needed",
        Some("grep" | "list" | "shell" | "find") => "; re-run if needed",
        _ => "",
    };
    format!("[masked: {head} — {lines} lines, {bytes} bytes{hint}]")
}

/// Returns the active slice of `path` that the projection currently sends: from the last compaction header's
/// `tail_start` onward, or the entire path if no compaction header is present.
fn active_slice(path: &[Arc<Entry>]) -> &[Arc<Entry>] {
    let tail_start = path.iter().rev().find_map(|entry| match &entry.body {
        EntryBody::Header(header) => match &header.why {
            Why::Compaction(compaction) => Some(compaction.tail_start),
            Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
        },
        EntryBody::User(_)
        | EntryBody::Assistant(_)
        | EntryBody::Tool(_)
        | EntryBody::Command(_)
        | EntryBody::Cut(_)
        | EntryBody::Note(_)
        | EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Policy(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_) => None,
    });
    let Some(tail_start) = tail_start else {
        return path;
    };
    match path.iter().position(|entry| entry.id == tail_start) {
        Some(index) => path.get(index..).unwrap_or(path),
        None => path,
    }
}

/// Maps `CallId` string slices to their originating tool name and concise argument locator across `active`.
fn collect_calls(active: &[Arc<Entry>]) -> BTreeMap<&str, CallMeta<'_>> {
    let mut map = BTreeMap::new();
    for entry in active {
        if let EntryBody::Assistant(assistant) = &entry.body {
            for call in &assistant.answer.calls {
                let locator = extract_locator(call.name.as_str(), &call.arguments);
                map.insert(
                    call.id.as_str(),
                    CallMeta {
                        tool: &call.name,
                        locator,
                    },
                );
            }
        }
    }
    map
}

/// Extracts a concise single-line locator (`path`, `pattern`, or `command`) from a call's JSON arguments.
fn extract_locator(tool: &str, arguments: &str) -> Option<String> {
    // R4: model-emitted historical tool arguments may be malformed JSON; omit the optional locator hint rather than
    // blocking masking of the bulky output.
    let parsed: Value = serde_json::from_str(arguments).ok()?;
    let preferred_keys: &[&str] = match tool {
        "shell" => &["command", "cmd"],
        "grep" => &["path", "pattern"],
        _ => &["path", "file", "command", "pattern"],
    };
    for key in preferred_keys {
        if let Some(raw) = parsed.get(*key).and_then(Value::as_str) {
            let clean = compact_locator(raw);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

/// Collapses internal whitespace/newlines and truncates safely on a UTF-8 character boundary.
fn compact_locator(raw: &str) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let prefix: String = chars.by_ref().take(MAX_LOCATOR_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

/// Converts saved bytes into estimated tokens conservatively (integer floor).
const fn bytes_to_tokens(bytes: Bytes, bytes_per_token: u64) -> u64 {
    bytes.get() / bytes_per_token
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;
    use crate::digest::PrefixDigest;
    use crate::engine::{Answer, Call, EngineId, ModelName};
    use crate::entry::{
        AssistantEntry, Compaction, ErrorName, Folder, HeaderEntry, Origin, Sent, UserEntry,
    };
    use crate::outcome::{Reused, Usage, Verdict};
    use crate::units::UnixMillis;
    use crate::wire::{RequestFields, WireProfile, WireVersion};

    fn entry_id(n: u64) -> EntryId {
        EntryId::from_bytes(u128::from(n).to_be_bytes())
    }

    fn header_entry(id: u64, why: Why) -> Arc<Entry> {
        Arc::new(Entry {
            id: entry_id(id),
            parent: None,
            at: UnixMillis::new(id),
            body: EntryBody::Header(HeaderEntry {
                system: String::new(),
                tools: None,
                settings: None,
                wire: WireProfile::default(),
                why,
                folder: Folder::Unrecorded,
            }),
        })
    }

    fn user_entry(id: u64, parent: u64, text: &str) -> Arc<Entry> {
        Arc::new(Entry {
            id: entry_id(id),
            parent: Some(entry_id(parent)),
            at: UnixMillis::new(id),
            body: EntryBody::User(UserEntry {
                text: text.to_owned(),
                origin: Origin::Typed,
                image: None,
            }),
        })
    }

    fn assistant_call(id: u64, parent: u64, call_id: &str, tool: &str, args: &str) -> Arc<Entry> {
        Arc::new(Entry {
            id: entry_id(id),
            parent: Some(entry_id(parent)),
            at: UnixMillis::new(id),
            body: EntryBody::Assistant(AssistantEntry {
                answer: Answer {
                    text: String::new(),
                    reasoning: String::new(),
                    calls: vec![Call {
                        id: CallId::new(call_id),
                        name: ToolName::new(tool),
                        arguments: args.to_owned(),
                    }],
                    finish: None,
                },
                request: Sent {
                    engine: EngineId {
                        backend: "test".to_owned(),
                        served_model: ModelName::new("m"),
                        fingerprint: "fp".to_owned(),
                    },
                    digest: PrefixDigest::root(WireVersion::CURRENT, b"{}"),
                    messages: 1,
                    fields: RequestFields::model(ModelName::new("m")),
                },
                usage: Usage {
                    reused: Reused::NotReported,
                    completion: None,
                },
                speed: None,
                verdict: Verdict::NoFloor,
                model: None,
            }),
        })
    }

    fn tool_output(
        id: u64,
        parent: u64,
        call_id: &str,
        text: String,
        exit: Option<i32>,
    ) -> Arc<Entry> {
        Arc::new(Entry {
            id: entry_id(id),
            parent: Some(entry_id(parent)),
            at: UnixMillis::new(id),
            body: EntryBody::Tool(ToolEntry {
                call: CallId::new(call_id),
                result: ToolResult::Output {
                    text,
                    exit,
                    images: Vec::new(),
                    check: None,
                },
            }),
        })
    }

    fn tool_error(id: u64, parent: u64, call_id: &str, msg: &str) -> Arc<Entry> {
        Arc::new(Entry {
            id: entry_id(id),
            parent: Some(entry_id(parent)),
            at: UnixMillis::new(id),
            body: EntryBody::Tool(ToolEntry {
                call: CallId::new(call_id),
                result: ToolResult::Error {
                    name: ErrorName::new("tool_failed").expect("valid error name"),
                    message: msg.to_owned(),
                },
            }),
        })
    }

    fn bulky(lines: usize) -> String {
        let mut out = String::new();
        for idx in 0..lines {
            writeln!(
                out,
                "line {idx:04}: payload content for testing observation masking"
            )
            .expect("writing to String never fails");
        }
        out
    }

    #[test]
    fn policy_enforces_hysteresis_band_and_window_defaults() {
        assert!(
            MaskPolicy::new(Tokens::new(1000), Tokens::new(1000), 4, Bytes::new(512), 4).is_none(),
            "equal high and low watermarks have no hysteresis band and are rejected"
        );
        assert!(
            MaskPolicy::new(Tokens::new(1000), Tokens::new(1200), 4, Bytes::new(512), 4).is_none(),
            "low above high watermark is rejected"
        );
        assert!(
            MaskPolicy::new(Tokens::new(1000), Tokens::new(500), 4, Bytes::new(512), 0).is_none(),
            "zero bytes_per_token is rejected"
        );
        assert!(
            MaskPolicy::for_window(Tokens::new(2048)).is_none(),
            "windows below MIN_DEFAULT_WINDOW do not enable default hysteresis masking"
        );
        let policy = MaskPolicy::for_window(Tokens::new(100_000)).expect("100k window valid");
        assert_eq!(
            (policy.high_watermark(), policy.low_watermark()),
            (Tokens::new(60_000), Tokens::new(40_000)),
            "100k window creates [40k, 60k) hysteresis band"
        );
    }

    #[test]
    fn plan_stays_silent_below_high_watermark_and_batches_down_to_low_watermark() {
        let mut path = vec![header_entry(1, Why::Start), user_entry(2, 1, "inspect")];
        // Build 5 bulky tool rounds (~4,000 bytes / ~1,000 tokens each).
        let mut prev = 2_u64;
        for round in 0_u64..5 {
            let call_id = format!("c{round}");
            let a_id = 10 + round * 2;
            let t_id = a_id + 1;
            path.push(assistant_call(
                a_id,
                prev,
                &call_id,
                "read",
                &format!(r#"{{"path":"src/file_{round}.rs"}}"#),
            ));
            path.push(tool_output(t_id, a_id, &call_id, bulky(70), None));
            prev = t_id;
        }

        // High = 5000, Low = 3200 (need to reclaim >= 1800 tokens), keep_recent = 2 (rounds 3, 4 kept).
        let policy = MaskPolicy::new(
            Tokens::new(5_000),
            Tokens::new(3_200),
            2,
            DEFAULT_MIN_OUTPUT_BYTES,
            4,
        )
        .expect("valid policy");
        let empty = BTreeSet::new();

        // Below high watermark -> untouched, preserving KV prefix cache.
        assert_eq!(
            plan(&path, Tokens::new(4_999), &empty, policy),
            MaskDecision::BelowWatermark,
            "prompt below high_watermark leaves prefix byte-identical"
        );

        // Cross high watermark -> masks oldest rounds (0 and 1, ~2000 tokens) and stops at ReachedLow,
        // leaving round 2 untouched until the next hysteresis trigger, and keeping rounds 3 & 4 intact.
        let MaskDecision::Batch(batch) = plan(&path, Tokens::new(5_000), &empty, policy) else {
            panic!("expected Batch when crossing high_watermark");
        };
        assert_eq!(
            batch.outcome,
            WatermarkOutcome::ReachedLow,
            "batch stops as soon as estimated savings cross low_watermark"
        );
        assert_eq!(
            batch.masked.len(),
            2,
            "two oldest bulky outputs (~1000 tokens each) suffice to reclaim 1800 tokens"
        );
        assert_eq!(
            batch.masked.first().map(|m| m.entry_id),
            Some(entry_id(11)),
            "first masked entry is the oldest tool result"
        );
        let first_placeholder = &batch.masked.first().expect("first masked").placeholder;
        assert!(
            first_placeholder.contains("read `src/file_0.rs`")
                && first_placeholder.contains("70 lines")
                && first_placeholder.contains("re-read if needed"),
            "placeholder carries tool name, path locator, line count, and re-read hint: {first_placeholder}"
        );

        // Passing the already-masked ids into a subsequent trigger skips them and masks round 2 only,
        // preserving rounds 3 and 4 inside keep_recent=2.
        let already: BTreeSet<EntryId> = batch.masked.iter().map(|m| m.entry_id).collect();
        let MaskDecision::Batch(second) = plan(&path, Tokens::new(5_000), &already, policy) else {
            panic!("expected second Batch for round 2");
        };
        assert_eq!(
            second.masked.len(),
            1,
            "only round 2 remains eligible outside keep_recent=2"
        );
        assert_eq!(
            second.masked.first().map(|m| m.entry_id),
            Some(entry_id(15)),
            "round 2 entry id is selected next"
        );
        assert_eq!(
            second.outcome,
            WatermarkOutcome::ExhaustedEligible,
            "reclaiming round 2 alone did not reach low_watermark, signalling caller to consider compaction"
        );
    }

    #[test]
    fn plan_preserves_errors_short_outputs_and_ignores_pre_compaction_entries() {
        let mut path = vec![
            header_entry(1, Why::Start),
            user_entry(2, 1, "old turn"),
            assistant_call(3, 2, "c_old", "read", r#"{"path":"old.rs"}"#),
            tool_output(4, 3, "c_old", bulky(80), None),
            // Compaction header keeping tail starting at entry 6.
            header_entry(
                5,
                Why::Compaction(Compaction {
                    summary: "summary".to_owned(),
                    tail_start: entry_id(6),
                    instruction: "summarize".to_owned(),
                    usage: Usage {
                        reused: Reused::NotReported,
                        completion: None,
                    },
                }),
            ),
            user_entry(6, 5, "new turn"),
            assistant_call(7, 6, "c_err", "shell", r#"{"command":"cargo test"}"#),
            tool_error(8, 7, "c_err", &"E".repeat(3_000)),
            assistant_call(9, 8, "c_short", "read", r#"{"path":"tiny.rs"}"#),
            tool_output(10, 9, "c_short", "short".to_owned(), None),
            assistant_call(
                11,
                10,
                "c_shell",
                "shell",
                r#"{"command":"cargo   test\n--all"}"#,
            ),
            tool_output(12, 11, "c_shell", bulky(60), Some(0)),
            assistant_call(13, 12, "c_recent", "read", r#"{"path":"recent.rs"}"#),
            tool_output(14, 13, "c_recent", bulky(60), None),
        ];

        let policy = MaskPolicy::new(
            Tokens::new(1_000),
            Tokens::new(200),
            1,
            DEFAULT_MIN_OUTPUT_BYTES,
            4,
        )
        .expect("valid policy");
        let empty = BTreeSet::new();

        let MaskDecision::Batch(batch) = plan(&path, Tokens::new(1_200), &empty, policy) else {
            panic!("expected Batch containing only c_shell");
        };
        assert_eq!(
            batch.masked.len(),
            1,
            "pre-compaction c_old, error c_err, short c_short, and recent c_recent are all skipped"
        );
        let masked = batch.masked.first().expect("one entry");
        assert_eq!(
            masked.entry_id,
            entry_id(12),
            "only the eligible post-compaction bulky shell output is masked"
        );
        assert!(
            masked
                .placeholder
                .contains("shell `cargo test --all` (exit 0)")
                && masked.placeholder.contains("re-run if needed"),
            "shell locator collapses whitespace and includes exit status: {}",
            masked.placeholder
        );

        // If we remove the one eligible output, plan reports NothingEligible.
        path.retain(|e| e.id != entry_id(12));
        assert_eq!(
            plan(&path, Tokens::new(1_200), &empty, policy),
            MaskDecision::NothingEligible,
            "without any eligible bulky outputs outside keep_recent, NothingEligible is returned"
        );
    }
}
