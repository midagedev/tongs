use crate::engine::{Answer, ModelName};
use crate::units::Tokens;
use crate::wire::{
    BudgetField, ChatRequest, ExtraFields, Reasoning, ReasoningBudget, ReasoningRule,
    RequestFields, Temperature, ToolSpecs, UserPart, WireError, WireHeader, WireMessage,
    WireVersion,
};

pub(super) const TOOL_NAME: &str = "get_weather";

pub(super) const TOOL_ARGUMENT: &str = "city";

const TOOLS: &str = r#"[{"type":"function","function":{"name":"get_weather","description":"The current weather in a city.","parameters":{"type":"object","properties":{"city":{"type":"string","description":"The city's name."}},"required":["city"]}}}]"#;

const PARAGRAPH: &str = "The lighthouse stood at the end of a long stone pier. Every evening the keeper climbed its \
hundred and twelve steps, trimmed the wick, wound the clockwork that turned the lens, and wrote the weather in a ledger \
that went back forty years. Ships passed far out, small and slow, and the keeper knew most of them by the sound of their \
horns. In winter the spray reached the lowest windows; in summer the pier was warm enough to sit on, and the gulls \
argued over the keeper's lunch. Nobody visited except the supply boat, which came on the first of each month with \
oil, bread, tinned fish, and any letters that had found their way to the coast. The keeper read the letters twice, \
answered some, and kept them all in a drawer under the lamp. When the fog came in thick, the horn on the roof was \
sounded every two minutes until morning, and the keeper slept in his chair with one hand on the cord.";

const ASK_SUMMARY: &str = "In one short sentence, what is the text above about?";
const ASK_FOLLOW_UP: &str = "Now say it again in five words or fewer.";
const ASK_ONE_CITY: &str = "What is the weather in Paris right now?";
const ASK_TWO_CITIES: &str =
    "What is the weather in Paris and in Rome right now? Ask for both at once.";
const TOOL_SYSTEM: &str =
    "You answer weather questions by calling the get_weather tool immediately, with no other text.";

// PIN(2026-12-12): short enough that the question ends in about a second on any engine that streams, long enough for a
// sentence.
pub(super) const PLAIN_ANSWER: Tokens = Tokens::new(32);

// RE-PIN(2026-12-13): was 512 (raised from 128 on 2026-12-12). Against Strata 0.2.30 serving Qwen3.6-35B-A3B at 46.7
// tokens a second (`docs/records/2026-12-13-strata.md`, item 4), one run returned two calls within 512 tokens and the
// next was cut by 512 tokens while reasoning (`cut_by_limit`, exit 79). 2048 is 4 times 512 and 2 times the default
// `low` thinking budget (1024), while still fitting inside `BOUND` (60 s) at 46.7 tokens a second (2048 / 46.7 ≈ 44 s
// [derived]). It is a ceiling, so a model that stops after its call pays only for what it writes; one that still fills
// it ends as `cut_by_limit`, never as a failed tool call.
pub(super) const TOOL_ANSWER: Tokens = Tokens::new(2048);

// PIN(2026-12-13, issue #27): design value [u], not measured across every tokenizer. A 4k declared window leaves
// 3696 > 2048 (unclamped); a 2k window clamps `max_tokens` to 1648 instead of sending 2048 and getting a 400 from a
// strict server.
pub(super) const TOOL_PROMPT_RESERVE: Tokens = Tokens::new(400);

const MIN_TOOL_ANSWER: Tokens = Tokens::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolBudget {
    Full,
    Clamped(Tokens),
}

impl ToolBudget {
    pub(super) fn for_window(window: Option<Tokens>) -> Self {
        let Some(window) = window else {
            return Self::Full;
        };
        let fit = Tokens::new(
            window
                .get()
                .saturating_sub(TOOL_PROMPT_RESERVE.get())
                .max(MIN_TOOL_ANSWER.get()),
        );
        if fit < TOOL_ANSWER {
            Self::Clamped(fit)
        } else {
            Self::Full
        }
    }

    pub(super) const fn allowed(self) -> Tokens {
        match self {
            Self::Full => TOOL_ANSWER,
            Self::Clamped(limit) => limit,
        }
    }

    pub(super) const fn clamped(self) -> Option<Tokens> {
        match self {
            Self::Full => None,
            Self::Clamped(limit) => Some(limit),
        }
    }
}

const ASK_BUDGET: &str = "Say ok.";

pub(super) const BUDGET_ANSWER: Tokens = Tokens::new(1);

pub(super) fn budget_question(
    model: ModelName,
    budget: ReasoningBudget,
    field: Option<&BudgetField>,
    extra: &ExtraFields,
) -> Result<ChatRequest, WireError> {
    let mut fields =
        RequestFields::model_with_extras(model, extra.clone()).try_reasoning(Reasoning {
            budget: Some(budget),
            budget_field: field.cloned(),
            ..Reasoning::default()
        })?;
    fields.max_tokens = Some(BUDGET_ANSWER);
    Ok(ChatRequest::new(
        WireVersion::CURRENT,
        WireHeader::new(None, None),
        vec![WireMessage::user(&[UserPart::Text(ASK_BUDGET)])],
        fields,
    ))
}

pub(super) fn count_question(model: ModelName, extra: &ExtraFields) -> ChatRequest {
    let mut fields = RequestFields::model_with_extras(model, extra.clone());
    fields.max_tokens = Some(BUDGET_ANSWER);
    ChatRequest::new(
        WireVersion::CURRENT,
        WireHeader::new(None, None),
        vec![WireMessage::user(&[UserPart::Text(ASK_BUDGET)])],
        fields,
    )
}

#[derive(Clone, Debug)]
pub(super) struct Cases {
    model: ModelName,
    mark: u64,
    rule: ReasoningRule,
    extra: ExtraFields,
}

impl Cases {
    pub(super) fn new(model: ModelName, mark: u64, rule: ReasoningRule) -> Self {
        Self {
            model,
            mark,
            rule,
            extra: ExtraFields::new(),
        }
    }

    pub(super) fn with_extra(self, extra: &ExtraFields) -> Self {
        Self {
            extra: extra.clone(),
            ..self
        }
    }

    fn fields(&self, answer: Tokens) -> RequestFields {
        let mut fields = RequestFields::model_with_extras(self.model.clone(), self.extra.clone());
        fields.max_tokens = Some(answer);
        // WHY: 0 is a valid temperature, so this is always `Ok`; the only way it fails is a bad constant, which the
        // tests of this module read, and a request without it only asks for the server's own default.
        fields.temperature = Temperature::new(0.0).ok();
        fields
    }

    fn system(&self) -> WireMessage {
        WireMessage::system(&format!("Check {}. {PARAGRAPH}", self.mark))
    }

    fn user(text: &str) -> WireMessage {
        WireMessage::user(&[UserPart::Text(text)])
    }

    pub(super) fn base(&self) -> ChatRequest {
        ChatRequest::new(
            WireVersion::CURRENT,
            WireHeader::new(None, None),
            vec![self.system(), Self::user(ASK_SUMMARY)],
            self.fields(PLAIN_ANSWER),
        )
    }

    pub(super) fn extension(&self, answer: &Answer) -> ChatRequest {
        ChatRequest::new(
            WireVersion::CURRENT,
            WireHeader::new(None, None),
            vec![
                self.system(),
                Self::user(ASK_SUMMARY),
                WireMessage::assistant(answer, self.rule),
                Self::user(ASK_FOLLOW_UP),
            ],
            self.fields(PLAIN_ANSWER),
        )
    }

    pub(super) fn tool(&self, two: bool, budget: ToolBudget) -> Result<ChatRequest, WireError> {
        let tools = ToolSpecs::from_json(TOOLS)?;
        Ok(ChatRequest::new(
            WireVersion::CURRENT,
            WireHeader::new(Some(&tools), None),
            vec![
                WireMessage::system(TOOL_SYSTEM),
                Self::user(if two { ASK_TWO_CITIES } else { ASK_ONE_CITY }),
            ],
            self.fields(budget.allowed()),
        ))
    }
}
