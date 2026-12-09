//! What a scripted model says: reasoning, text and calls, and the message a client sends back for it.

use serde_json::{Map, Value, json};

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

    /// This answer with `content` as the text before its calls.
    #[must_use]
    pub fn with_text(mut self, content: impl Into<String>) -> Self {
        self.content = content.into();
        self
    }

    /// This answer with one more call, after those it has.
    #[must_use]
    pub fn with_call(mut self, call: ToolCallReply) -> Self {
        self.calls.push(call);
        self
    }
}

impl From<&str> for Answer {
    fn from(content: &str) -> Self {
        Self::text(content)
    }
}

impl From<String> for Answer {
    fn from(content: String) -> Self {
        Self::text(content)
    }
}

/// One delta of a streamed answer, in the order the stream sends them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    Reasoning(String),
    Text(String),
    /// The header of call number `index`: its id and name, with no arguments yet.
    CallStart {
        index: usize,
        id: String,
        name: String,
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
    /// read it.
    pub(crate) fn pieces(&self) -> Vec<Piece> {
        let mut pieces: Vec<Piece> = pieces_of(&self.reasoning)
            .into_iter()
            .map(Piece::Reasoning)
            .collect();
        pieces.extend(pieces_of(&self.content).into_iter().map(Piece::Text));
        for (index, call) in self.calls.iter().enumerate() {
            pieces.push(Piece::CallStart {
                index,
                id: call.id.clone(),
                name: call.name.clone(),
            });
            pieces.extend(
                pieces_of(&call.arguments)
                    .into_iter()
                    .map(|piece| Piece::CallArgs { index, piece }),
            );
        }
        pieces
    }

    /// What the first `sent` deltas of this answer say: the answer a client holds when a stream stops there.
    pub(crate) fn first(&self, sent: usize) -> Self {
        let mut said = Self::default();
        for piece in self.pieces().into_iter().take(sent) {
            match piece {
                Piece::Reasoning(piece) => said.reasoning.push_str(&piece),
                Piece::Text(piece) => said.content.push_str(&piece),
                Piece::CallStart { id, name, .. } => said.calls.push(ToolCallReply {
                    id,
                    name,
                    arguments: String::new(),
                }),
                Piece::CallArgs { index, piece } => {
                    // `pieces` opens a call before its arguments, so the call is always there.
                    if let Some(call) = said.calls.get_mut(index) {
                        call.arguments.push_str(&piece);
                    }
                }
            }
        }
        said
    }

    /// The reasoning, as sent.
    pub(crate) fn reasoning(&self) -> &str {
        &self.reasoning
    }

    /// The text, as sent.
    pub(crate) fn content(&self) -> &str {
        &self.content
    }

    /// The calls, as sent.
    pub(crate) fn calls(&self) -> &[ToolCallReply] {
        &self.calls
    }

    /// `tool_calls` when the answer holds calls, else `stop`.
    pub(crate) fn finish_reason(&self) -> &'static str {
        if self.calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        }
    }

    /// The assistant message a client sends back for this answer (design §3.4): `content` is `null` for calls with no
    /// text, `reasoning_content` is there only when it is not empty, and each call has its `id`, `type` and
    /// `function`.
    fn message(&self) -> Value {
        let mut message = Map::new();
        message.insert("role".to_owned(), json!("assistant"));
        let content = if self.content.is_empty() && !self.calls.is_empty() {
            Value::Null
        } else {
            json!(self.content)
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

    /// The unit this answer is in the next prompt.
    pub(crate) fn unit(&self) -> Unit {
        Unit::of(&self.message())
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
            answer.pieces(),
            vec![
                Piece::Reasoning("think".to_owned()),
                Piece::Text("01234567".to_owned()),
                Piece::Text("89".to_owned()),
                Piece::CallStart {
                    index: 0,
                    id: "c1".to_owned(),
                    name: "read".to_owned()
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
            "reasoning, text pieces of eight characters, a call header, its argument pieces"
        );
    }

    #[test]
    fn the_first_pieces_say_what_a_stream_stopped_at_has_said() {
        let answer = Answer::text("0123456789").with_call(call("{\"path\":\"a\"}"));
        assert_eq!(answer.first(0), Answer::default(), "no delta, nothing said");
        assert_eq!(
            answer.first(1),
            Answer::text("01234567"),
            "one delta is eight characters"
        );
        let after_header = answer.first(3);
        assert_eq!(
            after_header,
            Answer::text("0123456789").with_call(call("")),
            "a call is there from its header, with no arguments yet"
        );
        assert_eq!(
            answer.first(99),
            answer,
            "all the deltas say the whole answer, and more is no more"
        );
    }

    #[test]
    fn the_unit_is_the_message_a_client_sends_back() {
        let text = Answer::text("hi").with_reasoning("why");
        assert_eq!(
            text.unit().tokens(),
            Tokens::of_render(r#"{"content":"hi","reasoning_content":"why","role":"assistant"}"#),
            "text and reasoning render as content and reasoning_content"
        );
        let calls = Answer::tool_call(call("{}"));
        assert_eq!(
            calls.unit().tokens(),
            Tokens::of_render(
                r#"{"content":null,"role":"assistant","tool_calls":[{"function":{"arguments":"{}","name":"read"},"id":"c1","type":"function"}]}"#
            ),
            "a call with no text has a null content"
        );
        let empty = Answer::default();
        assert_eq!(
            empty.unit().tokens(),
            Tokens::of_render(r#"{"content":"","role":"assistant"}"#),
            "an empty answer with no calls has an empty content, not null"
        );
    }

    #[test]
    fn a_call_only_answer_finishes_with_tool_calls() {
        assert_eq!(Answer::text("x").finish_reason(), "stop", "text stops");
        assert_eq!(
            Answer::tool_call(call("{}")).finish_reason(),
            "tool_calls",
            "calls finish with tool_calls"
        );
    }
}
