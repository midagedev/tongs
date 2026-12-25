use crate::digest::PrefixDigest;
use crate::facts::{EngineFacts, PastReasoning};
use crate::ids::EntryId;
use crate::outcome::{Chain, Prior, Reused, Verdict};
use crate::units::{Bytes, Tokens, one_decimal};
use crate::wire::{
    ExtraField, ReasoningBudget, ReasoningEffort, ReasoningRule, RequestFields, Temperature,
    Thinking, ToolChoice,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemRole {
    System,
    User,
    Assistant,
    Tool,
}

impl ItemRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemMark {
    pub digest: PrefixDigest,
    pub bytes: Bytes,
    pub role: ItemRole,
    pub has_reasoning: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FieldsShape {
    pub(crate) model: PrefixDigest,
    pub(crate) reasoning_effort: Option<ReasoningEffort>,
    pub(crate) thinking: Option<Thinking>,
    pub(crate) reasoning_budget: Option<ReasoningBudget>,
    pub(crate) budget_field: Option<PrefixDigest>,
    pub(crate) tool_choice: Option<PrefixDigest>,
    pub(crate) parallel_tool_calls: Option<bool>,
    pub(crate) temperature: Option<Temperature>,
    pub(crate) max_tokens: Option<Tokens>,
    pub(crate) extra: Vec<(ExtraField, PrefixDigest)>,
}

impl FieldsShape {
    #[inline(never)]
    pub(crate) fn of(fields: &RequestFields) -> Self {
        let budget_field = fields
            .reasoning_budget
            .and(fields.budget_field.as_ref())
            .filter(|field| !field.is_default())
            .map(|field| PrefixDigest::of_bytes(b"tongs-budget-field", field.as_str().as_bytes()));
        let tool_choice = fields.tool_choice.as_ref().map(tool_choice_digest);
        let extra = fields
            .extra_fields()
            .iter()
            .map(|(name, value)| (name.clone(), RequestFields::extra_value_digest(value)))
            .collect();
        Self {
            model: PrefixDigest::of_bytes(b"tongs-model", fields.model.as_str().as_bytes()),
            reasoning_effort: fields.reasoning_effort,
            thinking: fields.thinking,
            reasoning_budget: fields.reasoning_budget,
            budget_field,
            tool_choice,
            parallel_tool_calls: fields.parallel_tool_calls,
            temperature: fields.temperature,
            max_tokens: fields.max_tokens,
            extra,
        }
    }
}

fn tool_choice_digest(choice: &ToolChoice) -> PrefixDigest {
    match choice {
        ToolChoice::Auto => PrefixDigest::of_bytes(b"tongs-choice", b"auto"),
        ToolChoice::None => PrefixDigest::of_bytes(b"tongs-choice", b"none"),
        ToolChoice::Required => PrefixDigest::of_bytes(b"tongs-choice", b"required"),
        ToolChoice::Function(name) => {
            PrefixDigest::of_bytes(b"tongs-choice-fn", name.as_str().as_bytes())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SentShape {
    pub(crate) root: PrefixDigest,
    pub(crate) header_bytes: Bytes,
    pub(crate) tools: Option<PrefixDigest>,
    pub(crate) settings: Option<PrefixDigest>,
    pub(crate) reasoning_rule: ReasoningRule,
    pub(crate) last_compaction: Option<EntryId>,
    pub(crate) let_go: usize,
    pub(crate) fields: FieldsShape,
    pub(crate) items: Vec<ItemMark>,
}

impl SentShape {
    fn system_digest(&self) -> Option<PrefixDigest> {
        self.items
            .first()
            .filter(|item| item.role == ItemRole::System)
            .map(|item| item.digest)
    }

    fn bytes_of(&self, count: usize) -> Bytes {
        let total: u64 = self
            .items
            .get(..count)
            .unwrap_or_default()
            .iter()
            .map(|item| item.bytes.get())
            .sum();
        Bytes::new(total)
    }
}

impl Chain for SentShape {
    fn digest_at(&self, len: u32) -> Option<PrefixDigest> {
        match len.checked_sub(1) {
            None => Some(self.root),
            Some(at) => self.items.get(usize::try_from(at).ok()?).map(|m| m.digest),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HeaderPart {
    Model,
    Tools,
    RenderSettings,
    System,
}

impl HeaderPart {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Tools => "tools",
            Self::RenderSettings => "render_settings",
            Self::System => "system",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Tools => "tool definitions",
            Self::RenderSettings => "chat_template_kwargs",
            Self::System => "system prompt",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FieldDiff {
    ReasoningEffort,
    Thinking,
    ReasoningBudget,
    ToolChoice,
    ParallelToolCalls,
    Temperature,
    MaxTokens,
    Extra(ExtraField),
}

impl FieldDiff {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::ReasoningEffort => "reasoning_effort",
            Self::Thinking => "thinking",
            Self::ReasoningBudget => "reasoning_budget",
            Self::ToolChoice => "tool_choice",
            Self::ParallelToolCalls => "parallel_tool_calls",
            Self::Temperature => "temperature",
            Self::MaxTokens => "max_tokens",
            Self::Extra(name) => name.as_str(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LocalWhy {
    Compaction,
    ImagesLetGo,
    Branched,
    ReasoningRule,
}

impl LocalWhy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compaction => "compaction",
            Self::ImagesLetGo => "images_let_go",
            Self::Branched => "branched",
            Self::ReasoningRule => "reasoning_rule",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrefixDiff {
    HeaderChanged {
        part: HeaderPart,
    },
    TopFieldChanged {
        field: FieldDiff,
    },
    ItemDiverged {
        index: u32,
        role: ItemRole,
        matched_bytes: Bytes,
        why: Option<LocalWhy>,
    },
    Shortened {
        kept_items: u32,
        prev_items: u32,
        matched_bytes: Bytes,
        why: Option<LocalWhy>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ServerCause {
    TemplateReasoningStrip { last_assistant_index: u32 },
    CacheRefused,
    Unexplained,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheBreak {
    ClientMoved {
        diff: PrefixDiff,
    },
    ServerDropped {
        matched_items: u32,
        matched_bytes: Bytes,
        cause: ServerCause,
    },
}

impl CacheBreak {
    #[inline(never)]
    #[must_use]
    pub fn line(&self, verdict: &Verdict) -> String {
        match self {
            Self::ClientMoved { diff } => format_diff(diff),
            Self::ServerDropped {
                matched_items,
                matched_bytes,
                cause,
            } => {
                let noun = if *matched_items == 1 {
                    "message"
                } else {
                    "messages"
                };
                let mut out = format!(
                    "prefix_break: request prefix identical through {matched_items} {noun} ({}); ",
                    format_bytes(*matched_bytes)
                );
                match cause {
                    ServerCause::CacheRefused => {
                        out.push_str("server refused cache");
                        if let Verdict::Displaced { why, .. } = verdict {
                            out.push_str(" (");
                            out.push_str(why);
                            out.push(')');
                        }
                    }
                    ServerCause::TemplateReasoningStrip {
                        last_assistant_index,
                    } => {
                        out.push_str("server template drops past reasoning (last at message ");
                        out.push_str(&last_assistant_index.to_string());
                        out.push(')');
                    }
                    ServerCause::Unexplained => out.push_str("reread happened on the server"),
                }
                out
            }
        }
    }
}

const fn why_suffix(why: Option<LocalWhy>) -> &'static str {
    match why {
        Some(LocalWhy::Compaction) => " (compaction)",
        Some(LocalWhy::ImagesLetGo) => " (images let go)",
        Some(LocalWhy::Branched) => " (branched)",
        Some(LocalWhy::ReasoningRule) => " (reasoning rule)",
        None => "",
    }
}

#[inline(never)]
fn format_diff(diff: &PrefixDiff) -> String {
    match diff {
        PrefixDiff::HeaderChanged { part } => format!("prefix_break: {} changed", part.label()),
        PrefixDiff::TopFieldChanged { field } => {
            format!("prefix_break: request field {} changed", field.as_str())
        }
        PrefixDiff::ItemDiverged {
            index,
            role,
            matched_bytes,
            why,
        } => format!(
            "prefix_break: message {index} ({}) changed after {}{}",
            role.as_str(),
            format_bytes(*matched_bytes),
            why_suffix(*why)
        ),
        PrefixDiff::Shortened {
            kept_items,
            prev_items,
            matched_bytes,
            why,
        } => format!(
            "prefix_break: message list shortened from {prev_items} to {kept_items} ({}){}",
            format_bytes(*matched_bytes),
            why_suffix(*why)
        ),
    }
}

fn format_bytes(bytes: Bytes) -> String {
    let n = u128::from(bytes.get());
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{} KiB", one_decimal((n * 10) / 1024))
    } else {
        format!("{} MiB", one_decimal((n * 10) / (1024 * 1024)))
    }
}

pub(crate) struct PrevSent<'a> {
    pub(crate) shape: &'a SentShape,
    pub(crate) prior: Prior,
    pub(crate) answer: Option<PrefixDigest>,
    pub(crate) branched: bool,
}

#[inline(never)]
pub(crate) fn diagnose(
    prev: Option<PrevSent<'_>>,
    curr: &SentShape,
    facts: &EngineFacts,
    verdict: &Verdict,
    reused: Reused,
    sent: &[Prior],
) -> Option<CacheBreak> {
    let prev = prev?;
    let Reused::Reported { prompt, cached } = reused else {
        return None;
    };
    match verdict {
        Verdict::Met { .. } | Verdict::NotReported => None,
        Verdict::NoFloor => diagnose_no_floor(&prev, curr, facts, prompt, cached, sent),
        Verdict::Missed { .. } | Verdict::Displaced { .. } | Verdict::Unknown { .. } => Some(
            diagnose_below(&prev, curr, facts, verdict, prompt, cached, sent),
        ),
    }
}

// WHY: engines without a reuse floor still fluctuate by one token at a turn boundary, so a top-level field flip only counts as a drop below prior_prompt - 1.
const TOP_FIELD_NO_FLOOR_SLACK: Tokens = Tokens::new(1);

fn diagnose_no_floor(
    prev: &PrevSent<'_>,
    curr: &SentShape,
    facts: &EngineFacts,
    prompt: Tokens,
    cached: Tokens,
    sent: &[Prior],
) -> Option<CacheBreak> {
    match compare(prev, curr) {
        Compared::Moved(diff) => {
            let held_all = prev
                .prior
                .prompt
                .is_some_and(|prior_prompt| cached >= prior_prompt);
            (!held_all).then_some(CacheBreak::ClientMoved { diff })
        }
        Compared::Prefix {
            matched_items: _,
            matched_bytes: _,
            field_changed: Some(field),
        } => {
            let dropped = prev.prior.prompt.is_some_and(|prior_prompt| {
                cached
                    < prior_prompt
                        .checked_sub(TOP_FIELD_NO_FLOOR_SLACK)
                        .unwrap_or_default()
            });
            dropped.then_some(CacheBreak::ClientMoved {
                diff: PrefixDiff::TopFieldChanged { field },
            })
        }
        Compared::Prefix {
            matched_items,
            matched_bytes,
            field_changed: None,
        } => {
            facts.reuse.as_ref()?;
            let prior_prompt = prev.prior.prompt?;
            if cached >= prior_prompt {
                return None;
            }
            let last_assistant_index = template_reasoning_strip(
                prev.shape,
                curr,
                matched_items,
                cached,
                prompt,
                sent,
                facts,
            )?;
            Some(CacheBreak::ServerDropped {
                matched_items: u32::try_from(matched_items).unwrap_or(u32::MAX),
                matched_bytes,
                cause: ServerCause::TemplateReasoningStrip {
                    last_assistant_index,
                },
            })
        }
    }
}

fn diagnose_below(
    prev: &PrevSent<'_>,
    curr: &SentShape,
    facts: &EngineFacts,
    verdict: &Verdict,
    prompt: Tokens,
    cached: Tokens,
    sent: &[Prior],
) -> CacheBreak {
    match compare(prev, curr) {
        Compared::Moved(diff) => CacheBreak::ClientMoved { diff },
        Compared::Prefix {
            matched_items,
            matched_bytes,
            field_changed,
        } => {
            if matches!(verdict, Verdict::Displaced { .. }) {
                return CacheBreak::ServerDropped {
                    matched_items: u32::try_from(matched_items).unwrap_or(u32::MAX),
                    matched_bytes,
                    cause: ServerCause::CacheRefused,
                };
            }
            if let Some(field) = field_changed {
                return CacheBreak::ClientMoved {
                    diff: PrefixDiff::TopFieldChanged { field },
                };
            }
            let cause = match template_reasoning_strip(
                prev.shape,
                curr,
                matched_items,
                cached,
                prompt,
                sent,
                facts,
            ) {
                Some(last_assistant_index) => ServerCause::TemplateReasoningStrip {
                    last_assistant_index,
                },
                None => ServerCause::Unexplained,
            };
            CacheBreak::ServerDropped {
                matched_items: u32::try_from(matched_items).unwrap_or(u32::MAX),
                matched_bytes,
                cause,
            }
        }
    }
}

enum Compared {
    Moved(PrefixDiff),
    Prefix {
        matched_items: usize,
        matched_bytes: Bytes,
        field_changed: Option<FieldDiff>,
    },
}

fn compare(prev: &PrevSent<'_>, curr: &SentShape) -> Compared {
    if let Some(part) = header_diff(prev.shape, curr) {
        return Compared::Moved(PrefixDiff::HeaderChanged { part });
    }
    let prev_items = &prev.shape.items;
    let curr_items = &curr.items;
    let field_changed = field_diff(&prev.shape.fields, &curr.fields);
    for (at, (before, now)) in prev_items.iter().zip(curr_items).enumerate() {
        if before.digest != now.digest {
            let open_user_append = prev.answer.is_none()
                && !prev.branched
                && curr.last_compaction == prev.shape.last_compaction
                && at.saturating_add(1) == prev_items.len()
                && before.role == ItemRole::User
                && now.role == ItemRole::User;
            if open_user_append {
                return Compared::Prefix {
                    matched_items: at,
                    matched_bytes: curr.bytes_of(at),
                    field_changed,
                };
            }
            let why = local_why(prev, curr, now.role);
            return Compared::Moved(PrefixDiff::ItemDiverged {
                index: u32::try_from(at).unwrap_or(u32::MAX),
                role: now.role,
                matched_bytes: curr.bytes_of(at),
                why,
            });
        }
    }
    if curr_items.len() < prev_items.len() {
        let kept = curr_items.len();
        return Compared::Moved(PrefixDiff::Shortened {
            kept_items: u32::try_from(kept).unwrap_or(u32::MAX),
            prev_items: u32::try_from(prev_items.len()).unwrap_or(u32::MAX),
            matched_bytes: curr.bytes_of(kept),
            why: local_why(prev, curr, ItemRole::User),
        });
    }
    let base = prev_items.len();
    let matched_items = match (prev.answer, curr_items.get(base)) {
        (Some(answer), Some(next)) if next.digest == answer => base.saturating_add(1),
        (Some(_), Some(next)) => {
            return Compared::Moved(PrefixDiff::ItemDiverged {
                index: u32::try_from(base).unwrap_or(u32::MAX),
                role: next.role,
                matched_bytes: curr.bytes_of(base),
                why: local_why(prev, curr, next.role),
            });
        }
        (Some(_), None) | (None, _) => base,
    };
    Compared::Prefix {
        matched_items,
        matched_bytes: curr.bytes_of(matched_items),
        field_changed,
    }
}

fn header_diff(prev: &SentShape, curr: &SentShape) -> Option<HeaderPart> {
    if prev.fields.model != curr.fields.model {
        return Some(HeaderPart::Model);
    }
    if prev.tools != curr.tools {
        return Some(HeaderPart::Tools);
    }
    if prev.settings != curr.settings {
        return Some(HeaderPart::RenderSettings);
    }
    if prev.system_digest() != curr.system_digest() {
        return Some(HeaderPart::System);
    }
    None
}

fn field_diff(prev: &FieldsShape, curr: &FieldsShape) -> Option<FieldDiff> {
    if prev.reasoning_effort != curr.reasoning_effort {
        return Some(FieldDiff::ReasoningEffort);
    }
    if prev.thinking != curr.thinking {
        return Some(FieldDiff::Thinking);
    }
    if prev.reasoning_budget != curr.reasoning_budget || prev.budget_field != curr.budget_field {
        return Some(FieldDiff::ReasoningBudget);
    }
    if prev.tool_choice != curr.tool_choice {
        return Some(FieldDiff::ToolChoice);
    }
    if prev.parallel_tool_calls != curr.parallel_tool_calls {
        return Some(FieldDiff::ParallelToolCalls);
    }
    if prev.temperature != curr.temperature {
        return Some(FieldDiff::Temperature);
    }
    if prev.max_tokens != curr.max_tokens {
        return Some(FieldDiff::MaxTokens);
    }
    extra_diff(&prev.extra, &curr.extra).map(FieldDiff::Extra)
}

fn extra_diff(
    prev: &[(ExtraField, PrefixDigest)],
    curr: &[(ExtraField, PrefixDigest)],
) -> Option<ExtraField> {
    let mut left = prev.iter().peekable();
    let mut right = curr.iter().peekable();
    loop {
        match (left.peek(), right.peek()) {
            (None, None) => return None,
            (Some((name, _)), None) | (None, Some((name, _))) => return Some(name.clone()),
            (Some((a, da)), Some((b, db))) => match a.cmp(b) {
                std::cmp::Ordering::Less => return Some(a.clone()),
                std::cmp::Ordering::Greater => return Some(b.clone()),
                std::cmp::Ordering::Equal => {
                    if da != db {
                        return Some(a.clone());
                    }
                    left.next();
                    right.next();
                }
            },
        }
    }
}

fn local_why(prev: &PrevSent<'_>, curr: &SentShape, role: ItemRole) -> Option<LocalWhy> {
    if prev.branched {
        return Some(LocalWhy::Branched);
    }
    if curr.last_compaction.is_some() && curr.last_compaction != prev.shape.last_compaction {
        return Some(LocalWhy::Compaction);
    }
    if curr.let_go != prev.shape.let_go {
        return Some(LocalWhy::ImagesLetGo);
    }
    if prev.shape.reasoning_rule != curr.reasoning_rule && role == ItemRole::Assistant {
        return Some(LocalWhy::ReasoningRule);
    }
    None
}

fn template_reasoning_strip(
    prev: &SentShape,
    curr: &SentShape,
    matched_items: usize,
    cached: Tokens,
    prompt: Tokens,
    sent: &[Prior],
    facts: &EngineFacts,
) -> Option<u32> {
    if facts.echo.value.past_reasoning != PastReasoning::Dropped {
        return None;
    }
    let curr_last_user = curr
        .items
        .iter()
        .rposition(|item| item.role == ItemRole::User)?;
    let prev_last_user = prev
        .items
        .iter()
        .rposition(|item| item.role == ItemRole::User);
    let start = match prev_last_user {
        Some(prev_u) if curr_last_user <= prev_u => return None,
        Some(prev_u) => prev_u.saturating_add(1),
        None => 0,
    };
    let search_end = matched_items.min(curr_last_user);
    let offset = curr
        .items
        .get(start..search_end)?
        .iter()
        .rposition(|item| item.role == ItemRole::Assistant && item.has_reasoning)?;
    let last_reasoning = start.saturating_add(offset);
    let cutoff = tokens_before_item(curr, last_reasoning, prompt, sent);
    (cached <= cutoff).then(|| u32::try_from(last_reasoning).unwrap_or(u32::MAX))
}

fn tokens_before_item(curr: &SentShape, at: usize, prompt: Tokens, sent: &[Prior]) -> Tokens {
    if let Ok(len) = u32::try_from(at)
        && let Some(expected) = curr.digest_at(len)
        && let Some(exact) = sent
            .iter()
            .rev()
            .find(|prior| prior.messages == len && prior.digest == expected)
            .and_then(|prior| prior.prompt)
    {
        return exact;
    }
    let header = curr.header_bytes.get();
    let total_bytes: u64 = curr
        .items
        .iter()
        .fold(header, |sum, item| sum.saturating_add(item.bytes.get()));
    if total_bytes == 0 {
        return Tokens::new(0);
    }
    let before_bytes: u64 = curr
        .items
        .get(..at)
        .unwrap_or_default()
        .iter()
        .fold(header, |sum, item| sum.saturating_add(item.bytes.get()));
    let est = u128::from(prompt.get())
        .saturating_mul(u128::from(before_bytes))
        .div_ceil(u128::from(total_bytes));
    Tokens::new(u64::try_from(est).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ModelName;
    use crate::facts::{Echo, Fact, PositiveTokens, ReuseModel, Tenancy};
    use crate::wire::WireVersion;

    fn d(n: u8) -> PrefixDigest {
        PrefixDigest::from_bytes([n; 32])
    }

    fn item(n: u8, bytes: u64, role: ItemRole, has_reasoning: bool) -> ItemMark {
        ItemMark {
            digest: d(n),
            bytes: Bytes::new(bytes),
            role,
            has_reasoning,
        }
    }

    fn base_shape(items: Vec<ItemMark>) -> SentShape {
        SentShape {
            root: PrefixDigest::root(WireVersion::V1, b""),
            header_bytes: Bytes::new(0),
            tools: None,
            settings: None,
            reasoning_rule: ReasoningRule::Send,
            last_compaction: None,
            let_go: 0,
            fields: FieldsShape::of(&RequestFields::model(ModelName::new("m"))),
            items,
        }
    }

    fn exclusive_facts(past_reasoning: PastReasoning) -> EngineFacts {
        EngineFacts {
            reuse: Some(Fact::configured(ReuseModel::LiveAppend {
                slack: PositiveTokens::new(Tokens::new(1)).unwrap(),
            })),
            echo: Fact::configured(Echo {
                short_by: Tokens::new(0),
                past_reasoning,
            }),
            tenancy: Fact::configured(Tenancy::Exclusive),
            prefill: None,
            budget: None,
        }
    }

    fn prior_of(shape: &SentShape, prompt: u64) -> Prior {
        let len = u32::try_from(shape.items.len()).unwrap();
        Prior {
            digest: shape.digest_at(len).unwrap(),
            messages: len,
            prompt: Some(Tokens::new(prompt)),
            reasoning_after_user: false,
            users: 1,
        }
    }

    #[test]
    fn item_mark_stays_48_bytes() {
        assert_eq!(
            std::mem::size_of::<ItemMark>(),
            48,
            "ItemMark stays packed at 48 bytes per message"
        );
    }

    #[test]
    fn met_and_first_turn_emit_nothing() {
        let shape = base_shape(vec![item(1, 40, ItemRole::User, false)]);
        let facts = exclusive_facts(PastReasoning::Rendered);
        let reused = Reused::Reported {
            prompt: Tokens::new(10),
            cached: Tokens::new(10),
        };
        assert_eq!(
            diagnose(None, &shape, &facts, &Verdict::NoFloor, reused, &[]),
            None,
            "first turn has no previous request to compare against"
        );
        let prev = PrevSent {
            shape: &shape,
            prior: prior_of(&shape, 10),
            answer: None,
            branched: false,
        };
        let met = Verdict::Met {
            floor: Tokens::new(9),
            cached: Tokens::new(10),
        };
        assert_eq!(
            diagnose(Some(prev), &shape, &facts, &met, reused, &[]),
            None,
            "a met turn emits no break"
        );
    }

    #[test]
    fn template_reasoning_strip_requires_fact_new_user_boundary_and_cutoff() {
        let s1 = base_shape(vec![
            item(1, 80, ItemRole::System, false),
            item(2, 80, ItemRole::User, false),
        ]);
        let tool_loop_prev = base_shape(vec![
            item(1, 80, ItemRole::System, false),
            item(2, 80, ItemRole::User, false),
            item(3, 400, ItemRole::Assistant, true),
            item(4, 400, ItemRole::Tool, false),
        ]);
        let next_user = base_shape(vec![
            item(1, 80, ItemRole::System, false),
            item(2, 80, ItemRole::User, false),
            item(3, 400, ItemRole::Assistant, true),
            item(4, 400, ItemRole::Tool, false),
            item(5, 80, ItemRole::Assistant, false),
            item(6, 80, ItemRole::User, false),
        ]);
        let p1 = prior_of(&s1, 40);
        let p2 = prior_of(&tool_loop_prev, 240);
        let sent = [p1, p2];
        let prev = || PrevSent {
            shape: &tool_loop_prev,
            prior: p2,
            answer: Some(d(5)),
            branched: false,
        };
        let missed = |cached: u64| Verdict::Missed {
            floor: Tokens::new(240),
            cached: Tokens::new(cached),
        };
        let reused = |cached: u64| Reused::Reported {
            prompt: Tokens::new(280),
            cached: Tokens::new(cached),
        };
        assert_eq!(
            diagnose(
                Some(prev()),
                &next_user,
                &exclusive_facts(PastReasoning::Dropped),
                &missed(32),
                reused(32),
                &sent,
            ),
            Some(CacheBreak::ServerDropped {
                matched_items: 5,
                matched_bytes: Bytes::new(80 + 80 + 400 + 400 + 80),
                cause: ServerCause::TemplateReasoningStrip {
                    last_assistant_index: 2,
                },
            }),
            "with PastReasoning::Dropped, reasoning newly behind last_user, and cached <= cutoff (40), names message 2"
        );
        assert_eq!(
            diagnose(
                Some(prev()),
                &next_user,
                &exclusive_facts(PastReasoning::Dropped),
                &missed(150),
                reused(150),
                &sent,
            ),
            Some(CacheBreak::ServerDropped {
                matched_items: 5,
                matched_bytes: Bytes::new(80 + 80 + 400 + 400 + 80),
                cause: ServerCause::Unexplained,
            }),
            "when cached (150) falls past the reasoning turn cutoff (40), stays Unexplained"
        );
        assert_eq!(
            diagnose(
                Some(prev()),
                &next_user,
                &exclusive_facts(PastReasoning::Rendered),
                &missed(32),
                reused(32),
                &sent,
            ),
            Some(CacheBreak::ServerDropped {
                matched_items: 5,
                matched_bytes: Bytes::new(80 + 80 + 400 + 400 + 80),
                cause: ServerCause::Unexplained,
            }),
            "without the PastReasoning::Dropped fact, stays Unexplained even at low cached count"
        );
        let turn_after_strip = base_shape(vec![
            item(1, 80, ItemRole::System, false),
            item(2, 80, ItemRole::User, false),
            item(3, 400, ItemRole::Assistant, true),
            item(4, 400, ItemRole::Tool, false),
            item(5, 80, ItemRole::Assistant, false),
            item(6, 80, ItemRole::User, false),
            item(7, 80, ItemRole::Assistant, false),
            item(8, 80, ItemRole::User, false),
        ]);
        let prev_already_stripped = PrevSent {
            shape: &next_user,
            prior: prior_of(&next_user, 280),
            answer: Some(d(7)),
            branched: false,
        };
        assert_eq!(
            diagnose(
                Some(prev_already_stripped),
                &turn_after_strip,
                &exclusive_facts(PastReasoning::Dropped),
                &missed(0),
                reused(0),
                &sent,
            ),
            Some(CacheBreak::ServerDropped {
                matched_items: 7,
                matched_bytes: Bytes::new(80 + 80 + 400 + 400 + 80 + 80 + 80),
                cause: ServerCause::Unexplained,
            }),
            "a later turn with no new reasoning assistant since prev's last user must not blame an older already-stripped message"
        );
    }

    #[test]
    fn tokens_before_item_fallback_excludes_reasoning_item_and_includes_header_bytes() {
        let fallback_shape = SentShape {
            header_bytes: Bytes::new(400),
            items: vec![
                item(1, 100, ItemRole::System, false),
                item(2, 100, ItemRole::User, false),
                item(3, 4_000, ItemRole::Assistant, true),
                item(4, 400, ItemRole::User, false),
            ],
            ..base_shape(Vec::new())
        };
        assert_eq!(
            tokens_before_item(&fallback_shape, 2, Tokens::new(500), &[]),
            Tokens::new(60),
            "fallback excludes the reasoning item itself and includes header_bytes: (400+200)/(400+4600)*500 = 60"
        );
    }

    #[test]
    fn item_divergence_and_displaced_beat_top_field_change() {
        let low = RequestFields::model(ModelName::new("m")).reasoning(crate::wire::Reasoning {
            budget: Some(ReasoningBudget::Tokens(4096)),
            ..crate::wire::Reasoning::default()
        });
        let lifted = RequestFields::model(ModelName::new("m")).reasoning(crate::wire::Reasoning {
            budget: Some(ReasoningBudget::Unbounded),
            ..crate::wire::Reasoning::default()
        });
        let prev_shape = SentShape {
            fields: FieldsShape::of(&low),
            ..base_shape(vec![
                item(1, 80, ItemRole::System, false),
                item(2, 40, ItemRole::User, false),
            ])
        };
        let compacted_shape = SentShape {
            fields: FieldsShape::of(&lifted),
            last_compaction: Some(EntryId::from_bytes([9; 16])),
            ..base_shape(vec![
                item(1, 80, ItemRole::System, false),
                item(9, 120, ItemRole::User, false),
            ])
        };
        let prev = PrevSent {
            shape: &prev_shape,
            prior: Prior {
                prompt: None,
                ..prior_of(&prev_shape, 30)
            },
            answer: Some(d(3)),
            branched: false,
        };
        assert_eq!(
            diagnose(
                Some(prev),
                &compacted_shape,
                &exclusive_facts(PastReasoning::Rendered),
                &Verdict::NoFloor,
                Reused::Reported {
                    prompt: Tokens::new(50),
                    cached: Tokens::new(20),
                },
                &[],
            ),
            Some(CacheBreak::ClientMoved {
                diff: PrefixDiff::ItemDiverged {
                    index: 1,
                    role: ItemRole::User,
                    matched_bytes: Bytes::new(80),
                    why: Some(LocalWhy::Compaction),
                },
            }),
            "compaction item divergence must not be masked by a concurrent top-field change"
        );
        let extended_lifted = SentShape {
            fields: FieldsShape::of(&lifted),
            ..base_shape(vec![
                item(1, 80, ItemRole::System, false),
                item(2, 40, ItemRole::User, false),
                item(3, 40, ItemRole::Assistant, false),
                item(4, 40, ItemRole::User, false),
            ])
        };
        let displaced = Verdict::Displaced {
            floor: Tokens::new(30),
            cached: Tokens::new(0),
            why: "slot busy".to_owned(),
        };
        assert_eq!(
            diagnose(
                Some(PrevSent {
                    shape: &prev_shape,
                    prior: prior_of(&prev_shape, 30),
                    answer: Some(d(3)),
                    branched: false,
                }),
                &extended_lifted,
                &exclusive_facts(PastReasoning::Rendered),
                &displaced,
                Reused::Reported {
                    prompt: Tokens::new(50),
                    cached: Tokens::new(0),
                },
                &[],
            ),
            Some(CacheBreak::ServerDropped {
                matched_items: 3,
                matched_bytes: Bytes::new(160),
                cause: ServerCause::CacheRefused,
            }),
            "explicit server cache_refused beats a top-field change when header and items match"
        );
    }

    #[test]
    fn extending_an_open_user_message_after_an_empty_answer_is_not_a_prefix_break() {
        let prev_shape = base_shape(vec![
            item(1, 80, ItemRole::System, false),
            item(2, 40, ItemRole::User, false),
        ]);
        let reask_shape = base_shape(vec![
            item(1, 80, ItemRole::System, false),
            item(8, 120, ItemRole::User, false),
        ]);
        assert_eq!(
            diagnose(
                Some(PrevSent {
                    shape: &prev_shape,
                    prior: prior_of(&prev_shape, 30),
                    answer: None,
                    branched: false,
                }),
                &reask_shape,
                &EngineFacts::default(),
                &Verdict::NoFloor,
                Reused::Reported {
                    prompt: Tokens::new(50),
                    cached: Tokens::new(20),
                },
                &[],
            ),
            None,
            "extending an open trailing user message after an empty answer is not a prefix break"
        );
    }

    #[test]
    fn cache_refused_uses_verdict_text_only_when_printed() {
        let prev_shape = base_shape(vec![item(1, 64, ItemRole::User, false)]);
        let curr_shape = base_shape(vec![
            item(1, 64, ItemRole::User, false),
            item(2, 32, ItemRole::Assistant, false),
            item(3, 64, ItemRole::User, false),
        ]);
        let prev = PrevSent {
            shape: &prev_shape,
            prior: prior_of(&prev_shape, 16),
            answer: Some(d(2)),
            branched: false,
        };
        let verdict = Verdict::Displaced {
            floor: Tokens::new(15),
            cached: Tokens::new(0),
            why: "slot busy".to_owned(),
        };
        let brk = diagnose(
            Some(prev),
            &curr_shape,
            &exclusive_facts(PastReasoning::Rendered),
            &verdict,
            Reused::Reported {
                prompt: Tokens::new(40),
                cached: Tokens::new(0),
            },
            &[],
        )
        .unwrap();
        assert_eq!(
            brk,
            CacheBreak::ServerDropped {
                matched_items: 2,
                matched_bytes: Bytes::new(96),
                cause: ServerCause::CacheRefused,
            },
            "diagnosis carries typed CacheRefused with no string copy"
        );
        assert_eq!(
            brk.line(&verdict),
            "prefix_break: request prefix identical through 2 messages (96 B); server refused cache (slot busy)",
            "printed line reads the refusal text from the verdict"
        );
    }

    #[test]
    fn extra_field_diff_names_the_typed_extra_key() {
        let prev_fields = RequestFields::model(ModelName::new("m"))
            .with_extra(ExtraField::new("seed").unwrap(), serde_json::json!(1))
            .unwrap();
        let curr_fields = RequestFields::model(ModelName::new("m"))
            .with_extra(ExtraField::new("seed").unwrap(), serde_json::json!(2))
            .unwrap();
        let prev_shape = SentShape {
            fields: FieldsShape::of(&prev_fields),
            ..base_shape(vec![item(1, 40, ItemRole::User, false)])
        };
        let curr_shape = SentShape {
            fields: FieldsShape::of(&curr_fields),
            ..base_shape(vec![item(1, 40, ItemRole::User, false)])
        };
        let prev = PrevSent {
            shape: &prev_shape,
            prior: prior_of(&prev_shape, 10),
            answer: None,
            branched: false,
        };
        let verdict = Verdict::Missed {
            floor: Tokens::new(9),
            cached: Tokens::new(0),
        };
        let brk = diagnose(
            Some(prev),
            &curr_shape,
            &exclusive_facts(PastReasoning::Rendered),
            &verdict,
            Reused::Reported {
                prompt: Tokens::new(10),
                cached: Tokens::new(0),
            },
            &[],
        )
        .unwrap();
        assert_eq!(
            brk,
            CacheBreak::ClientMoved {
                diff: PrefixDiff::TopFieldChanged {
                    field: FieldDiff::Extra(ExtraField::new("seed").unwrap()),
                },
            },
            "extra field diff carries the validated ExtraField key"
        );
        assert_eq!(
            brk.line(&verdict),
            "prefix_break: request field seed changed",
            "printed line names the extra field key"
        );
    }

    #[test]
    fn no_floor_top_field_change_respects_one_token_slack() {
        let low = RequestFields::model(ModelName::new("m")).reasoning(crate::wire::Reasoning {
            effort: Some(ReasoningEffort::Low),
            ..crate::wire::Reasoning::default()
        });
        let high = RequestFields::model(ModelName::new("m")).reasoning(crate::wire::Reasoning {
            effort: Some(ReasoningEffort::High),
            ..crate::wire::Reasoning::default()
        });
        let prev_shape = SentShape {
            fields: FieldsShape::of(&low),
            ..base_shape(vec![
                item(1, 80, ItemRole::System, false),
                item(2, 40, ItemRole::User, false),
            ])
        };
        let curr_shape = SentShape {
            fields: FieldsShape::of(&high),
            ..base_shape(vec![
                item(1, 80, ItemRole::System, false),
                item(2, 40, ItemRole::User, false),
                item(3, 40, ItemRole::Assistant, false),
                item(4, 40, ItemRole::User, false),
            ])
        };
        let prev = || PrevSent {
            shape: &prev_shape,
            prior: prior_of(&prev_shape, 100),
            answer: Some(d(3)),
            branched: false,
        };
        let facts = EngineFacts::default();
        assert_eq!(
            diagnose(
                Some(prev()),
                &curr_shape,
                &facts,
                &Verdict::NoFloor,
                Reused::Reported {
                    prompt: Tokens::new(140),
                    cached: Tokens::new(99),
                },
                &[],
            ),
            None,
            "cached == prior_prompt - TOP_FIELD_NO_FLOOR_SLACK stays silent on NoFloor"
        );
        assert_eq!(
            diagnose(
                Some(prev()),
                &curr_shape,
                &facts,
                &Verdict::NoFloor,
                Reused::Reported {
                    prompt: Tokens::new(140),
                    cached: Tokens::new(98),
                },
                &[],
            ),
            Some(CacheBreak::ClientMoved {
                diff: PrefixDiff::TopFieldChanged {
                    field: FieldDiff::ReasoningEffort,
                },
            }),
            "cached below prior_prompt - TOP_FIELD_NO_FLOOR_SLACK reports TopFieldChanged"
        );
    }
}
