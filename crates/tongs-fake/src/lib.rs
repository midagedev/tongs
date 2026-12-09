//! An in-process OpenAI-compatible server for tongs tests (design §15.1): scripted replies, a real prefix model so a test
//! of the harness's prefix discipline is not circular, and a record of every request with the bytes and the instants
//! that the overhead budget needs. It runs on `127.0.0.1` at a port the system picks. The default suite runs on it: no
//! engine, no network. It depends on nothing of tongs-core: it is the instrument the harness is checked against.
//!
//! # A test in five steps
//!
//! 1. **Pick a profile** ([`Profile`]) and override what the test is about: [`FakeServer::builder`], then
//!    [`reuse`](FakeBuilder::reuse), [`counts`](FakeBuilder::counts), [`echo`](FakeBuilder::echo).
//! 2. **Script the replies**, one per chat request ([`FakeBuilder::replies`]): [`Reply::text`], an [`Answer`] with
//!    reasoning or calls, [`Reply::cut`], [`Reply::stall`], [`Reply::stream_error`], an HTTP [`Reply::Error`].
//! 3. **Start** it and point the client at [`FakeServer::url`].
//! 4. **Run the client.** [`FakeServer::displace`] drops the held sequence between two of its requests, as another
//!    client would.
//! 5. **Read the record** ([`FakeServer::requests`]) and the counts the client was told.
//!
//! ```
//! # async fn demo() -> Result<(), tongs_fake::FakeError> {
//! use tongs_fake::{Answer, CountsMode, FakeServer, Profile, Reply, ReuseModel, Tokens};
//!
//! let server = FakeServer::builder(Profile::Slot)
//!     .reuse(ReuseModel::LiveAppend { slack: Tokens::new(1) })
//!     .counts(CountsMode::UsageAndTimings)
//!     .replies([
//!         Reply::Answer(Answer::text("It is blue.").with_reasoning("The sky scatters blue light.")),
//!         Reply::stall("A second answer that nobody reads to the end"),
//!     ])
//!     .start()
//!     .await?;
//! let endpoint = server.url(); // the client under test posts to {endpoint}/v1/chat/completions
//! // ... run the client, then read what the server saw and what it counted:
//! assert!(server.requests().is_empty(), "nothing has been sent to {endpoint} yet");
//! server.shutdown().await
//! # }
//! ```
//!
//! [`FakeServer::start`] is the shorthand for a [`Profile::Slot`] server with a script and nothing else.
//!
//! # The prefix model
//!
//! A request is rendered into **units**: a header unit when it carries `tools` or `chat_template_kwargs` (what a chat
//! template writes before the first message), then one unit per message. A unit is the canonical render of its JSON:
//! compact, object keys sorted at every depth, so key order and whitespace never change a prefix and content always
//! does. A unit costs one token per four bytes of its render, rounded up ([`Tokens`]).
//!
//! The server holds **one sequence**: the units of the last prompt it read, and the unit of its answer as far as it was
//! sent. The answer's unit is the assistant message a client sends back for it (design §3.4: `content`, `null` for
//! calls with no text; `reasoning_content` when there is any; `tool_calls` with `id`, `type`, `function`), so a client
//! that echoes the answer as received matches it. A request is counted against that sequence only:
//!
//! - `prompt_tokens` is the cost of its units, as the server processed them;
//! - the **shared** tokens are the cost of the leading units it has in common with the held sequence; the answer's last
//!   [`Echo::short_by`] tokens do not count when the whole answer is shared;
//! - `cached_tokens` is what the [`ReuseModel`] makes of the shared tokens (the formulas of design §4.3, step 3, are on
//!   its variants): an exact repeat of the last prompt follows the model's formula, so a `LiveAppend` slot reuses the
//!   prompt less its slack;
//! - the request's prompt, with its answer still to come, replaces the held sequence. A request the fake answers with
//!   an HTTP error ([`Reply::Error`]) or refuses (a bad body, another route) changes nothing.
//!
//! The answer joins the held sequence **as the server sends it**, frame by frame. A client that cancels or drops a
//! stream leaves the prompt and the deltas sent so far; [`Reply::stall`] makes that point exact: it sends its pieces
//! and then goes silent until the client leaves. Without it a server sends a whole short stream at once, and "close
//! after three events" still leaves everything held. [`FakeServer::displace`] empties the sequence.
//!
//! With [`PastReasoning::Dropped`] an assistant message before the request's last user message renders without its
//! reasoning, in the prompt that is counted and in the sequence that is held; the answer in progress keeps its own.
//! A new user turn therefore re-reads from the first reasoning message of the earlier run, and a tool loop within one
//! run does not.
//!
//! # What an answer reports
//!
//! [`CountsMode`] says which counts reach the client: `usage` (`prompt_tokens`, `completion_tokens`,
//! `prompt_tokens_details.cached_tokens`; in a stream only when the request set `stream_options.include_usage`),
//! `timings` (`prompt_n`, `cache_n`, `predicted_n`: the prompt is `prompt_n + cache_n`; in the last chunk of a stream),
//! both, or neither. `completion_tokens` is the cost of the answer's unit, so the next prompt is the last one plus the
//! answer plus what is new. The record ([`RecordedRequest`]) holds what the fake counted, reported or not.
//!
//! # The record
//!
//! Each request is recorded: method, path, body, status, the counts, the **answer's bytes** as handed to the
//! connection, and two instants on the real clock ([`std::time::Instant`], so a paused tokio clock does not freeze
//! them): `first_byte_at`, taken before the body is read or parsed, and `answer_last_byte_at`, taken at the answer's last
//! frame. [`RecordedRequest::gap_since`] is the time between one answer's end and the next request's start, which is a
//! client's own time when the fake's work (parsing, counting) falls outside it, as it does here.
//!
//! # Not modelled yet
//!
//! A slow first token and malformed tool calls (M2a); `timings.cache_refused` and the cache routes (M3), which is
//! also where [`Profile::Bloomery`] will differ from [`Profile::Slot`]. Connection errors, including the deliberate
//! drop of a cut reply, are not reported by the server.

#![forbid(unsafe_code)]

mod answer;
mod body;
mod config;
mod delivery;
mod error;
mod held;
mod record;
mod request;
mod reuse;
mod script;
mod server;
mod state;
mod units;
mod wire;

pub use answer::{Answer, ToolCallReply};
pub use config::{CountsMode, Echo, PastReasoning, Profile};
pub use error::FakeError;
pub use hyper::StatusCode;
pub use record::RecordedRequest;
pub use reuse::{Grid, ReuseModel};
pub use script::{ErrorCode, ErrorObject, Reply};
pub use server::{FakeBuilder, FakeServer};
pub use units::Tokens;
