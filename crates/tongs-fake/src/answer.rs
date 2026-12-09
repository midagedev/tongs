//! What a scripted model says: reasoning, text and calls, and the message a client sends back for it.

use serde_json::{Map, Value, json};

use crate::dialect::{Emptiness, FirstCallDelta};
use crate::units::{Tokens, Unit};

/// Characters of reasoning, text or an argument string sent in one stream event.
// PIN(2026-12-09): design value; small enough that a short reply spans several events, so a cut lands mid-answer.
const PIECE_CHARS: usize = 8;

/// One tool call the model "made", exactly as a server returns it: the arguments are a string and stay one (R24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallReply {
    /// The call id the client answers with in its `tool` message.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The arguments as the server returns them: a JSON text the client must not rewrite.
    pub arguments: String,
}

impl ToolCallReply {
    /// A call with this id, tool name and argument text.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }
}

/// Why an answer ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Finish {
    /// The model stopped: `stop`, or `tool_calls` when the answer holds calls.
    #[default]
    Natural,
    /// A token limit cut the model off: `length`, with whatever text or calls were whole by then (bloomery answers 200
    /// and `length` for a limit that falls inside a call).
    Length,
}

/// What a scripted model says in one answer: reasoning, then text, then tool calls.
///
/// A plain string is a text answer (`Answer::from("hello")`), and the `with_*` methods add the rest. Streamed, the
/// answer goes out in pieces of eight characters: reasoning pieces first, then text pieces, then each call as a header
/// event and argument pieces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    reasoning: String,
    content: String,
    calls: Vec<ToolCallReply>,
    finish: Finish,
}

impl Answer {
    /// An answer of this text and nothing else.
    #[must_use]
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            ..Self::default()
        }
    }

    /// An answer of one tool call and no text.
    #[must_use]
    pub fn tool_call(call: ToolCallReply) -> Self {
        Self::default().with_call(call)
    }

    /// This answer with `reasoning` before its text: what a thinking model streams as `reasoning_content`.
    #[must_use]
    pub fn with_reasoning(mut self, reasoning: impl Into<String>) -> Self {
        self.reasoning = reasoning.into();
        self
    }

    /// This answer with one more call, after those it has.
    #[must_use]
    pub fn with_call(mut self, call: ToolCallReply) -> Self {
        self.calls.push(call);
        self
    }

    /// This answer ending as `finish` says: [`Finish::Length`] for an answer a token limit cut.
    #[must_use]
    pub fn with_finish(mut self, finish: Finish) -> Self {
        self.finish = finish;
        self
    }
}

impl From<&str> for Answer {
    fn from(content: &str) -> Self {
        Self::text(content)
    }
}

/// One delta of a streamed answer, in the order the stream sends them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    Reasoning(String),
    Text(String),
    /// The header of call number `index`: its id and name, and the first piece of its arguments where the dialect puts
    /// it in the header (otherwise empty).
    CallStart {
        index: usize,
        id: String,
        name: String,
        arguments: String,
    },
    /// A piece of the arguments of call number `index`.
    CallArgs {
        index: usize,
        piece: String,
    },
}

/// `text` in pieces of [`PIECE_CHARS`] characters, split on character boundaries.
fn pieces_of(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(PIECE_CHARS)
        .map(|piece| piece.iter().collect())
        .collect()
}

impl Answer {
    /// The answer as the deltas a stream sends. The one owner of their order: the wire and the held sequence both
    /// read it. `header` says where the first piece of a call's arguments goes.
    pub(crate) fn pieces(&self, header: FirstCallDelta) -> Vec<Piece> {
        let mut pieces: Vec<Piece> = pieces_of(&self.reasoning)
            .into_iter()
            .map(Piece::Reasoning)
            .collect();
        pieces.extend(pieces_of(&self.content).into_iter().map(Piece::Text));
        for (index, call) in self.calls.iter().enumerate() {
            let mut arguments = pieces_of(&call.arguments).into_iter();
            let first = match header {
                FirstCallDelta::EmptyArguments => String::new(),
                FirstCallDelta::FirstPiece => arguments.next().unwrap_or_default(),
            };
            pieces.push(Piece::CallStart {
                index,
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: first,
            });
            pieces.extend(arguments.map(|piece| Piece::CallArgs { index, piece }));
        }
        pieces
    }

    /// What `pieces` say: the answer a client holds when a stream stops after them. Its finish is the natural one: a
    /// stream that stopped early never said why it ended.
    pub(crate) fn said(pieces: &[Piece]) -> Self {
        let mut said = Self::default();
        for piece in pieces {
            match piece {
                Piece::Reasoning(piece) => said.reasoning.push_str(piece),
                Piece::Text(piece) => said.content.push_str(piece),
                Piece::CallStart {
                    id,
                    name,
                    arguments,
                    ..
                } => said.calls.push(ToolCallReply {
                    id: id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                }),
                Piece::CallArgs { index, piece } => {
                    // `pieces` opens a call before its arguments, so the call is always there.
                    if let Some(call) = said.calls.get_mut(*index) {
                        call.arguments.push_str(piece);
                    }
                }
            }
        }
        said
    }

    /// `length` when a limit cut the answer, else `tool_calls` when it holds calls, else `stop`.
    pub(crate) fn finish_reason(&self) -> &'static str {
        match (self.finish, self.calls.is_empty()) {
            (Finish::Length, _) => "length",
            (Finish::Natural, true) => "stop",
            (Finish::Natural, false) => "tool_calls",
        }
    }

    /// The assistant message of a non-stream answer, which is also what a client sends back for it (design §3.4):
    /// `reasoning_content` is there only when it is not empty, and each call has its `id`, `type` and `function`.
    /// `call_only` is what `content` is for calls with no text: the captured servers send `""` and OpenAI sends `null`
    /// [u]. The one place that writes the message: the wire embeds it and the held answer's unit is made from it.
    pub(crate) fn message(&self, call_only: Emptiness) -> Value {
        let mut message = Map::new();
        message.insert("role".to_owned(), json!("assistant"));
        let no_text = self.content.is_empty() && !self.calls.is_empty();
        let content = match call_only {
            Emptiness::Null if no_text => Value::Null,
            Emptiness::Null | Emptiness::EmptyString => json!(self.content),
        };
        message.insert("content".to_owned(), content);
        if !self.reasoning.is_empty() {
            message.insert("reasoning_content".to_owned(), json!(self.reasoning));
        }
        if !self.calls.is_empty() {
            let calls: Vec<Value> = self
                .calls
                .iter()
                .map(|call| {
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": {"name": call.name, "arguments": call.arguments},
                    })
                })
                .collect();
            message.insert("tool_calls".to_owned(), Value::Array(calls));
        }
        Value::Object(message)
    }

    /// The unit this answer is in the next prompt. A unit reads a null content as `""`, so it is the same whichever of
    /// the two a client sends back.
    pub(crate) fn unit(&self) -> Unit {
        Unit::of_message(&self.message(Emptiness::EmptyString))
    }

    /// The tokens of the answer: what its unit costs in the next prompt.
    pub(crate) fn completion_tokens(&self) -> Tokens {
        self.unit().tokens()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(arguments: &str) -> ToolCallReply {
        ToolCallReply::new("c1", "read", arguments)
    }

    #[test]
    fn pieces_come_reasoning_first_then_text_then_each_call_with_its_arguments() {
        let answer = Answer::text("0123456789")
            .with_reasoning("think")
            .with_call(call("{\"path\":\"a\"}"));
        assert_eq!(
            answer.pieces(FirstCallDelta::EmptyArguments),
            vec![
                Piece::Reasoning("think".to_owned()),
                Piece::Text("01234567".to_owned()),
                Piece::Text("89".to_owned()),
                Piece::CallStart {
                    index: 0,
                    id: "c1".to_owned(),
                    name: "read".to_owned(),
                    arguments: String::new(),
                },
                Piece::CallArgs {
                    index: 0,
                    piece: "{\"path\":".to_owned()
                },
                Piece::CallArgs {
                    index: 0,
                    piece: "\"a\"}".to_owned()
                },
            ],
            "reasoning, text pieces of eight characters, a bare call header, its argument pieces"
        );
    }

    #[test]
    fn a_dialect_that_puts_the_first_arguments_in_the_header_does_so_in_the_pieces() {
        let answer = Answer::tool_call(call("{\"path\":\"a\"}"));
        assert_eq!(
            answer.pieces(FirstCallDelta::FirstPiece),
            vec![
                Piece::CallStart {
                    index: 0,
                    id: "c1".to_owned(),
                    name: "read".to_owned(),
                    arguments: "{\"path\":".to_owned(),
                },
                Piece::CallArgs {
                    index: 0,
                    piece: "\"a\"}".to_owned()
                },
            ],
            "the header holds the first piece, so a stream cut after it has said it"
        );
        assert_eq!(
            Answer::tool_call(call("")).pieces(FirstCallDelta::FirstPiece),
            vec![Piece::CallStart {
                index: 0,
                id: "c1".to_owned(),
                name: "read".to_owned(),
                arguments: String::new(),
            }],
            "a call with no arguments has a header and nothing to move into it"
        );
    }

    #[test]
    fn the_first_pieces_say_what_a_stream_stopped_at_has_said() {
        for header in [FirstCallDelta::EmptyArguments, FirstCallDelta::FirstPiece] {
            let answer = Answer::text("0123456789").with_call(call("{\"path\":\"a\"}"));
            let pieces = answer.pieces(header);
            let said = |sent: usize| Answer::said(pieces.get(..sent).unwrap_or_default());
            assert_eq!(said(0), Answer::default(), "no delta, nothing said");
            assert_eq!(
                said(1),
                Answer::text("01234567"),
                "one delta is eight characters"
            );
            let after_header = said(3);
            let first = match header {
                FirstCallDelta::EmptyArguments => "",
                FirstCallDelta::FirstPiece => "{\"path\":",
            };
            assert_eq!(
                after_header,
                Answer::text("0123456789").with_call(call(first)),
                "{header:?}: a call is there from its header, with the arguments its header carries"
            );
            assert_eq!(
                said(pieces.len()),
                answer,
                "{header:?}: all the deltas say the whole answer"
            );
        }
    }

    #[test]
    fn the_unit_is_the_message_a_client_sends_back_and_reads_null_as_empty() {
        let text = Answer::text("hi").with_reasoning("why");
        assert_eq!(
            text.unit().tokens(),
            Tokens::of_render(r#"{"content":"hi","reasoning_content":"why","role":"assistant"}"#),
            "text and reasoning render as content and reasoning_content"
        );
        let calls = Answer::tool_call(call("{}"));
        let echoed_empty = r#"{"content":"","role":"assistant","tool_calls":[{"function":{"arguments":"{}","name":"read"},"id":"c1","type":"function"}]}"#;
        assert_eq!(
            calls.unit().tokens(),
            Tokens::of_render(echoed_empty),
            "a call with no text has the empty content both captured servers send"
        );
        let empty = Answer::default();
        assert_eq!(
            empty.unit().tokens(),
            Tokens::of_render(r#"{"content":"","role":"assistant"}"#),
            "an empty answer with no calls has an empty content"
        );
    }

    #[test]
    fn a_call_only_message_is_empty_or_null_as_the_dialect_says() {
        let calls = Answer::tool_call(call("{}"));
        assert_eq!(
            calls.message(Emptiness::EmptyString).get("content"),
            Some(&json!("")),
            "the captured servers send an empty string"
        );
        assert_eq!(
            calls.message(Emptiness::Null).get("content"),
            Some(&Value::Null),
            "OpenAI's wire sends null"
        );
        assert_eq!(
            Answer::text("x").message(Emptiness::Null).get("content"),
            Some(&json!("x")),
            "text is text in both"
        );
        assert_eq!(
            Answer::default().message(Emptiness::Null).get("content"),
            Some(&json!("")),
            "an empty answer with no calls is an empty string in both: null is for calls with no text"
        );
    }

    #[test]
    fn an_answer_finishes_as_its_shape_or_its_limit_says() {
        assert_eq!(Answer::text("x").finish_reason(), "stop", "text stops");
        assert_eq!(
            Answer::tool_call(call("{}")).finish_reason(),
            "tool_calls",
            "calls finish with tool_calls"
        );
        assert_eq!(
            Answer::text("x")
                .with_finish(Finish::Length)
                .finish_reason(),
            "length",
            "a limit ends a text answer with length"
        );
        assert_eq!(
            Answer::tool_call(call("{\"pa"))
                .with_finish(Finish::Length)
                .finish_reason(),
            "length",
            "and a call a limit cut, which bloomery answers 200 and length"
        );
    }
}
