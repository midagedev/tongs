//! The requests `tongs doctor` sends: small, made here and nowhere else, never a session's. Each is built from the wire's own
//! pieces, so the bytes are the ones a session's request would carry for the same messages.

use crate::engine::{Answer, ModelName};
use crate::units::Tokens;
use crate::wire::{
    ChatRequest, ReasoningBudget, ReasoningRule, RequestFields, Temperature, ToolSpecs, UserPart,
    WireError, WireHeader, WireMessage, WireVersion,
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
const TOOL_SYSTEM: &str = "You answer weather questions by calling the get_weather tool.";

/// The answer tokens a plain question may take.
// PIN(2026-12-12): short enough that the question ends in about a second on any engine that streams, long enough for a
// sentence.
pub(super) const PLAIN_ANSWER: Tokens = Tokens::new(32);

/// The answer tokens the tool question may take.
// RE-PIN(2026-12-12): was 128 on "a call is about thirty tokens", which holds for a model that does not reason: two
// calls to the tool came back in 61 generated tokens (measured, two servers). One capture of a thinking model behind a
// streaming server: at a limit of 64 the answer was 62 tokens of reasoning and the stream ended with finish `length` and
// a call of `get_weather` with arguments `""`; at 512 the same model sent a whole call, arguments `{"city":"Paris"}`, in
// 136 completion tokens, 70 of them reasoning, so the call took 66 [derived: 136 - 70] and 128 would have cut it too.
// The ask for two cities of a model that reasons was not captured: 70 + 2 x 66 = 202 [derived, taking the second call to
// cost what the first did]. 512 is the one limit seen to work: 3.8 times the one call and 2.5 times the two-call estimate
// [derived]. A model that reasons longer ends as `cut_by_limit`, never judged. The minute is held by `BOUND`, not by this
// limit: it is a ceiling, and a model that stops by itself pays only for what it writes. A server that fills it and
// writes under about 11 tokens a second [derived: 512 + 3 x 32 tokens in the 55 s the run has after its prompt reads, 5 s
// being a design value] ends the run as "bound spent" (75), as one that is stuck.
pub(super) const TOOL_ANSWER: Tokens = Tokens::new(512);

/// What the budget question says: one short user message, so that the prompt is a few tokens.
const ASK_BUDGET: &str = "Say ok.";

/// The answer tokens the budget question may take: the question is whether the field is refused, not what is answered.
pub(super) const BUDGET_ANSWER: Tokens = Tokens::new(1);

/// The question whether a server takes `reasoning_budget`: the smallest chat request there is (one short user message, no
/// tools, one answer token) carrying `budget`, built from the wire's own pieces so that the field is written as a session
/// writes it. It is streamed, as every request of the adapter is.
pub(super) fn budget_question(model: ModelName, budget: ReasoningBudget) -> ChatRequest {
    let mut fields = RequestFields::model(model);
    fields.max_tokens = Some(BUDGET_ANSWER);
    fields.reasoning_budget = Some(budget);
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
    /// turn.
    ///
    /// # Errors
    ///
    /// [`WireError`] when the tool's JSON is not a JSON array, which the tests of this module rule out.
    pub(super) fn tool(&self, two: bool) -> Result<ChatRequest, WireError> {
        let tools = ToolSpecs::from_json(TOOLS)?;
        Ok(ChatRequest::new(
            WireVersion::CURRENT,
            WireHeader::new(Some(&tools), None),
            vec![
                WireMessage::system(TOOL_SYSTEM),
                Self::user(if two { ASK_TWO_CITIES } else { ASK_ONE_CITY }),
            ],
            self.fields(TOOL_ANSWER),
        ))
    }
}
