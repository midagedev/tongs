//! The requests `tongs doctor` sends: small, made here and nowhere else, never a session's. Each is built from the wire's own
//! pieces, so the bytes are the ones a session's request would carry for the same messages.

use crate::engine::{Answer, ModelName};
use crate::units::Tokens;
use crate::wire::{
    BudgetField, ChatRequest, ReasoningBudget, ReasoningRule, RequestFields, Temperature,
    ToolSpecs, UserPart, WireError, WireHeader, WireMessage, WireVersion,
};

/// The one tool the tool question offers.
pub(super) const TOOL_NAME: &str = "get_weather";

/// The argument that tool takes.
pub(super) const TOOL_ARGUMENT: &str = "city";

/// The tool as `tools` carries it.
const TOOLS: &str = r#"[{"type":"function","function":{"name":"get_weather","description":"The current weather in a city.","parameters":{"type":"object","properties":{"city":{"type":"string","description":"The city's name."}},"required":["city"]}}}]"#;

/// The text the plain question carries: long enough that the server reads well over [`super::RATE_FLOOR`] tokens of it
/// whatever its tokenizer, and plain English so every tokenizer reads it alike.
const PARAGRAPH: &str = "The lighthouse stood at the end of a long stone pier. Every evening the keeper climbed its \
hundred and twelve steps, trimmed the wick, wound the clockwork that turned the lens, and wrote the weather in a ledger \
that went back forty years. Ships passed far out, small and slow, and the keeper knew most of them by the sound of their \
horns. In winter the spray reached the lowest windows; in summer the pier was warm enough to sit on, and the gulls \
argued over the keeper's lunch. Nobody visited except the supply boat, which came on the first of each month with \
oil, bread, tinned fish, and any letters that had found their way to the coast. The keeper read the letters twice, \
answered some, and kept them all in a drawer under the lamp. When the fog came in thick, the horn on the roof was \
sounded every two minutes until morning, and the keeper slept in his chair with one hand on the cord.";

/// What each question says.
const ASK_SUMMARY: &str = "In one short sentence, what is the text above about?";
const ASK_FOLLOW_UP: &str = "Now say it again in five words or fewer.";
const ASK_ONE_CITY: &str = "What is the weather in Paris right now?";
const ASK_TWO_CITIES: &str =
    "What is the weather in Paris and in Rome right now? Ask for both at once.";
const TOOL_SYSTEM: &str =
    "You answer weather questions by calling the get_weather tool immediately, with no other text.";

/// The answer tokens a plain question may take.
// PIN(2026-12-12): short enough that the question ends in about a second on any engine that streams, long enough for a
// sentence.
pub(super) const PLAIN_ANSWER: Tokens = Tokens::new(32);

/// The answer tokens the tool question may take.
// RE-PIN(2026-12-13): was 512 (raised from 128 on 2026-12-12). Against Strata 0.2.30 serving Qwen3.6-35B-A3B at 46.7
// tokens a second (`docs/records/2026-12-13-strata.md`, item 4), one run returned two calls within 512 tokens and the
// next was cut by 512 tokens while reasoning (`cut_by_limit`, exit 79). 2048 is 4 times 512 and 2 times the default
// `low` thinking budget (1024), while still fitting inside `BOUND` (60 s) at 46.7 tokens a second (2048 / 46.7 ≈ 44 s
// [derived]). It is a ceiling, so a model that stops after its call pays only for what it writes; one that still fills
// it ends as `cut_by_limit`, never as a failed tool call.
pub(super) const TOOL_ANSWER: Tokens = Tokens::new(2048);

/// The prompt-and-margin reserve subtracted from a small declared window when clamping [`TOOL_ANSWER`]: the tool
/// question's prompt (system line, weather question, `get_weather` schema, and chat-template framing) is roughly 300
/// tokens, and 100 more leave room for verbose templates.
// PIN(2026-12-13, issue #27): design value [u], not measured across every tokenizer. A 4k declared window leaves
// 3696 > 2048 (unclamped); a 2k window clamps `max_tokens` to 1648 instead of sending 2048 and getting a 400 from a
// strict server.
pub(super) const TOOL_PROMPT_RESERVE: Tokens = Tokens::new(400);

/// The fewest answer tokens a clamped tool request asks for when a declared window is at or under
/// [`TOOL_PROMPT_RESERVE`]: `max_tokens` is always at least 1, never 0.
const MIN_TOOL_ANSWER: Tokens = Tokens::new(1);

/// The answer-token ceiling for the tool question: either the full [`TOOL_ANSWER`] or a smaller limit clamped to fit a
/// small declared window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolBudget {
    /// No declared window required clamping; the full [`TOOL_ANSWER`] ceiling is sent.
    Full,
    /// Clamped to a limit strictly below [`TOOL_ANSWER`] to fit a small declared window.
    Clamped(Tokens),
}

impl ToolBudget {
    /// The ceiling for a server declaring `window` (`None` when `/props` declared no window).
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

    /// The `max_tokens` sent on the request.
    pub(super) const fn allowed(self) -> Tokens {
        match self {
            Self::Full => TOOL_ANSWER,
            Self::Clamped(limit) => limit,
        }
    }

    /// `Some(limit)` when clamped below [`TOOL_ANSWER`], `None` otherwise.
    pub(super) const fn clamped(self) -> Option<Tokens> {
        match self {
            Self::Full => None,
            Self::Clamped(limit) => Some(limit),
        }
    }
}

/// What the budget question says: one short user message, so that the prompt is a few tokens.
const ASK_BUDGET: &str = "Say ok.";

/// The answer tokens the budget question may take: the question is whether the field is refused, not what is answered.
pub(super) const BUDGET_ANSWER: Tokens = Tokens::new(1);

/// The question whether a server refuses a thinking-budget field: the smallest chat request there is (one short user
/// message, no tools, one answer token) carrying `budget` under `field` (`"reasoning_budget"` when `None`), built from
/// the wire's own pieces so that the field is written as a session writes it. It is streamed, as every request of the
/// adapter is.
pub(super) fn budget_question(
    model: ModelName,
    budget: ReasoningBudget,
    field: Option<&BudgetField>,
) -> ChatRequest {
    let mut fields = RequestFields::model(model);
    fields.max_tokens = Some(BUDGET_ANSWER);
    fields.reasoning_budget = Some(budget);
    fields.budget_field = field.filter(|name| !name.is_default()).cloned();
    ChatRequest::new(
        WireVersion::CURRENT,
        WireHeader::new(None, None),
        vec![WireMessage::user(&[UserPart::Text(ASK_BUDGET)])],
        fields,
    )
}

/// What the questions are made from: the model asked and a mark that makes this run's prompt one no earlier run left in
/// the server's cache, so the first request reads every token of it.
#[derive(Clone, Debug)]
pub(super) struct Cases {
    model: ModelName,
    mark: u64,
    /// What a session of this engine does with the reasoning of an answer it sends back: the extension does the same.
    rule: ReasoningRule,
}

impl Cases {
    pub(super) fn new(model: ModelName, mark: u64, rule: ReasoningRule) -> Self {
        Self { model, mark, rule }
    }

    fn fields(&self, answer: Tokens) -> RequestFields {
        let mut fields = RequestFields::model(self.model.clone());
        fields.max_tokens = Some(answer);
        // R4 reason: 0 is a valid temperature, so this is always `Ok`; the only way it fails is a bad constant, which the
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

    /// The plain question: a system message of [`PARAGRAPH`] and a short question about it.
    pub(super) fn base(&self) -> ChatRequest {
        ChatRequest::new(
            WireVersion::CURRENT,
            WireHeader::new(None, None),
            vec![self.system(), Self::user(ASK_SUMMARY)],
            self.fields(PLAIN_ANSWER),
        )
    }

    /// The base and one turn more: `answer` as a session sends it back, under the engine's reasoning rule, and a short
    /// follow-up. Nothing is added to the answer and nothing is taken from it: an answer with no text (a model that spent
    /// its tokens reasoning) goes back with no text, as a session's journal would send it, so the server is shown the
    /// sequence it holds and no other.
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

    /// The tool question: one tool and a weather question, for two cities when `two` asks the model to call twice in a
    /// turn, with `budget` capping `max_tokens`.
    ///
    /// # Errors
    ///
    /// [`WireError`] when the tool's JSON is not a JSON array, which the tests of this module rule out.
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
