//! An in-process OpenAI-compatible server for tongs tests (design §15.1). It runs on `127.0.0.1` at a port the system
//! picks, answers `POST /v1/chat/completions` (streamed and not) from a script, records every request it receives, and
//! reports `usage.prompt_tokens` and `usage.prompt_tokens_details.cached_tokens` from a real prefix model, so a test of
//! the harness's prefix discipline is not circular. The default suite runs on it: no engine, no network.
//!
//! # Use
//!
//! ```
//! # async fn demo() -> Result<(), tongs_fake::FakeError> {
//! use tongs_fake::{FakeServer, Reply};
//!
//! let server = FakeServer::start([Reply::text("hello")]).await?;
//! let endpoint = server.url(); // point the client under test here: POST {endpoint}/v1/chat/completions
//! // ... run the client, then assert on what it sent and what the prefix model reported:
//! assert!(server.requests().is_empty(), "nothing has been sent to {endpoint} yet");
//! server.shutdown().await
//! # }
//! ```
//!
//! # Scripted replies
//!
//! [`FakeServer::start`] takes the replies in order, one per chat request: [`Reply::Text`], [`Reply::ToolCalls`], a
//! cut stream ([`Reply::Cut`]: the stream starts, then the connection is dropped, with no final chunk and no `[DONE]`)
//! and an HTTP error ([`Reply::Error`]). A request after the last reply is answered with a 500 whose error code is
//! `script_exhausted`, never with an invented reply. A request that is not a chat request (another path, another
//! method, a body that is not a chat request) is answered with a named 404, 405 or 400 and does not use a reply.
//!
//! # The prefix model
//!
//! The fake remembers the prompt of every request it answered without an error (a cut stream counts: the server read
//! the prompt before it was cut; a scripted error does not). A prompt is a list of units: the header unit when the
//! request carries `tools` or `chat_template_kwargs` (the render settings that a real chat template writes before the
//! first message), then one unit per message. A unit is the canonical render of its JSON: compact, object keys sorted,
//! so key order and whitespace never change a prefix and content always does. A unit costs one token per four bytes of
//! its render, rounded up ([`Tokens`]).
//!
//! For a new request, `prompt_tokens` is the sum over its units, and `cached_tokens` is the cost of its longest run of
//! leading units equal to the leading units of one earlier prompt (the longest over all earlier prompts). The count
//! is at message granularity: the tokens of an earlier answer are never cached, so a request that extends the last one
//! gets `cached_tokens` equal to the last request's `prompt_tokens`, which is exactly the floor of design §4.3 with no
//! slack. An exact repeat is fully cached; a changed header, system message or first message caches nothing.
//!
//! # What this version does not model
//!
//! Slots, a byte-budgeted host cache and eviction, a render option that drops past reasoning, the `slot`, `hosted` and
//! `bloomery` profiles, `Retry-After`, a slow first token and malformed tool calls (design §15.1) are later rounds.
//! Connection errors, including the deliberate drop of a cut reply, are not reported by the server.

#![forbid(unsafe_code)]

mod body;
mod delivery;
mod error;
mod prefix;
mod request;
mod script;
mod server;
mod wire;

pub use error::FakeError;
pub use hyper::StatusCode;
pub use prefix::Tokens;
pub use script::{Reply, ToolCallReply};
pub use server::{FakeServer, RecordedRequest};
