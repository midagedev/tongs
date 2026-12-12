//! An in-process OpenAI-compatible server for tongs tests (design §15.1): scripted replies, a real prefix model so a test
//! of the harness's prefix discipline is not circular, and a record of every request with the bytes and the instants
//! that the overhead budget needs. It runs on `127.0.0.1` at a port the system picks. The default suite runs on it: no
//! engine, no network. It depends on nothing of tongs-core: it is the instrument the harness is checked against.
//!
//! # A test in five steps
//!
//! 1. **Pick a profile** ([`Profile`]) and override what the test is about: [`FakeServer::builder`], then
//!    [`reuse`](FakeBuilder::reuse), [`counts`](FakeBuilder::counts), [`echo`](FakeBuilder::echo), and
//!    [`models_route`](FakeBuilder::models_route) for a hosted API that has no model list.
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
//! # Profiles: two captured servers and two documented ones
//!
//! A profile is a server the fake imitates: how it writes an answer (its **dialect**), what it reuses of the last prompt,
//! and which counts it reports. Two are checked against real servers: `tests/shapes` holds what bloomery 0.4.6 and
//! `llama-server` (llama.cpp `b13129`) answered to the same requests, and `tests/fake/shapes.rs` replays those requests on
//! the fake and compares structurally (keys, kinds, event order, the protocol's constants, and the relations of the cache
//! counts), naming every difference it accepts. Marks: **\[m\]** measured in a capture, **\[r\]** read from bloomery's source
//! at the capture's commit, **\[u\]** unverified, the fake's choice.
//!
//! | | [`Profile::Slot`] (`llama-server`) | [`Profile::Bloomery`] | [`Profile::Plain`], [`Profile::Hosted`] |
//! |---|---|---|---|
//! | reuse | live append, an exact repeat re-reads 4 tokens \[m\] | live append, re-reads 1 \[m\] | none, [`ReuseModel::Granular`] from 1,024 in steps of 128 \[u\] |
//! | an answer sent back is cached | 1 token short \[m\] | whole \[m\] | whole \[u\] |
//! | `content` of a non-stream answer of calls only | `""` \[m\] | `""` \[m\] | `null` \[u\] |
//! | `content` of the stream's role chunk | `null` \[m\] | `null` \[m\] | `""` \[u\] |
//! | first arguments of a streamed call | in the header delta \[m\] | a delta of their own \[m\] | a delta of their own \[u\] |
//! | error object | `{code, message, type}`, `code` the status \[m\] | the same, and `param` for a field at fault \[m\] | with `param`, `null` if none \[u\] |
//! | `timings` keys | nine \[m\] | twelve \[m\] | the three counts \[u\] |
//! | `GET /health` | `{"status":"ok"}` \[m\] | with `slots_idle` and `slots_processing` \[m\] | none \[u\] |
//! | `system_fingerprint` | yes \[m\] | no \[m\] | no \[u\] |
//!
//! # Requests the fake refuses
//!
//! A body that is not JSON, a `messages` that is missing, not a list or empty, a message that is not an object, has no
//! string `role` or has a `content` that is no string, array or null, `tools` that is not a list, a `stream` or
//! `stream_options` of the wrong type: a 400 in the captured shape (`type` `invalid_request_error`, `code` 400, `param`
//! as the dialect writes it), holding nothing and using no reply. The first two are captured \[m\]; the type checks are
//! bloomery's \[r\]. The OpenAI-wire profiles also refuse a tool spec that is not `{"type": "function", "function":
//! {"name": ...}}`, tool-call `arguments` that are not a string, and a `tool` message that answers no call \[u\]; the
//! captured servers do not refuse these, so their profiles do not. An empty `tools` list is no tools \[u\]. The fake does
//! not refuse an unknown `model` (neither captured server does) and serves any.
//!
//! # Images
//!
//! An `image_url` part with a `data:image/<subtype>;base64,<data>` URL is read in a `user` message (and, on
//! [`Profile::Slot`], in a message of any role: `llama-server`'s parser reads every image part it finds \[r\]); in another
//! role on [`Profile::Bloomery`] it is a 400 with bloomery's words, `an image part in a <role> message: only user messages
//! carry images` \[r\], and the OpenAI-wire profiles say the same \[u\]. The data is decoded by the fake's own base64
//! decoder, which shares nothing with the client's encoder and refuses text an encoder would not write (no padding, a
//! stray character, bits past the end that are not zero). [`Reply::EchoImages`] answers with the length and SHA-256 of
//! each image as decoded, and the record ([`RecordedRequest::images`]) holds the bytes.
//!
//! An image costs a fixed 64 tokens whatever its size \[u\]: the unit of its message is the canonical render with the
//! image's URL emptied, plus 64 for each image, and the render the server holds carries the SHA-256 of the image's bytes,
//! so two prompts share a message exactly when their images are the same bytes.
//!
//! [`FakeBuilder::images`] with [`ImageInput::Refused`] makes a server with no image input: a request with an image part is
//! an error in the words and the status of the server the profile imitates: `llama-server` started without an `--mmproj`
//! answers HTTP 500, `type` `server_error`, `code` 500 and no `param` (`image input is not supported - hint: if this is
//! unexpected, you may need to provide the mmproj` \[m: llama-server 1.1.0, build 12774, 2026-12-11\]); a bloomery seat that
//! reads text only answers 400, `invalid_request_error`, `param` `messages` (`image input is not supported: this server
//! reads text only` \[r\]). The OpenAI wire
//! has no captured words, so [`Profile::Plain`] and [`Profile::Hosted`] refuse to start as one ([`FakeError::NoRefusalWords`]).
//!
//! # The prefix model
//!
//! A request is rendered into **units**: a header unit when it carries `tools` or `chat_template_kwargs` (what a chat
//! template writes before the first message), then one unit per message. A unit is the canonical render of its JSON:
//! compact, object keys sorted at every depth, so key order and whitespace never change a prefix and content always
//! does. A unit costs one token per four bytes of its render, rounded up ([`Tokens`]).
//!
//! The server holds **one sequence**: the units of the last prompt it read, and the unit of its answer as far as it was
//! sent. The answer's unit is the assistant message a client sends back for it (`content`; `reasoning_content` when there
//! is any; `tool_calls` with `id`, `type`, `function`), so a client that echoes the answer as received matches it. A unit
//! reads a `null` or missing `content` as `""` \[u: a chat template renders the two alike\], so the answer is held whether a
//! client sends back the `""` both captured servers write or the `null` design §3.4 tells it to write. A request is
//! counted against that sequence only:
//!
//! - `prompt_tokens` is the cost of its units, as the server processed them;
//! - the **shared** tokens are the cost of the first units it has in common with the held sequence; the answer's last
//!   [`Echo::short_by`] tokens do not count when the whole answer is shared;
//! - `cached_tokens` is what the [`ReuseModel`] makes of the shared tokens (the formulas of design §4.3, step 3, are on
//!   its variants): an exact repeat of the last prompt follows the model's formula, so a `LiveAppend` slot reuses the
//!   prompt less its slack, and every model reads at least 1 token again (a `LiveAppend` slack of 0 is refused at start);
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
//! `timings` (`prompt_n`, `cache_n`, `predicted_n`, and the keys the profile's dialect adds: the prompt is
//! `prompt_n + cache_n`; in the last chunk of a stream), both, or neither. The milliseconds and rates in `timings` are zero (the fake does no work) unless a test scripts them with [`Spoken`]. `completion_tokens` is the cost of the answer's unit, so the next prompt is the last one plus the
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
//! `deltas_sent` counts the deltas of the answer's stream that were handed to the connection, and `client_left_at` stamps
//! the moment the connection dropped the answer's body before it ended. "Sent" means handed to hyper, which writes a short
//! answer whole before a client can leave, so a client leaving mid-stream leaves exactly the deltas it was sent only
//! for [`Reply::stall`], which stays open; for [`Reply::Answer`] the whole answer was held, and `client_left_at` stays
//! `None`. A test that cancels a stream uses a stall and asserts `deltas_sent`.
//!
//! # A port nobody listens on
//!
//! [`DeadPort`] is a loopback port that refuses connections for as long as the test holds it, for a test of a client
//! that meets a dead endpoint. It is the local port of a connection the value keeps to a listener of its own, so no other
//! test's server can take the port between the pick and the connect, which a port picked by binding a listener and
//! dropping it cannot promise, and a connect to it is reset at once on Linux and on macOS (a socket that is only bound
//! is answered with silence on macOS, and the connect waits for its timeout).
//!
//! # Not modelled yet
//!
//! - **M2a** (design §15.1): a slow first token and malformed tool calls.
//! - **M3**, bloomery's cache: `timings.cache_refused`, and the cache routes, which a later round models from the files in
//!   `tests/shapes`: `bloomery/50` to `57` (`GET /cache`, `POST /cache/fork`, a chat that names a fork, a refused fork,
//!   an unknown name) and `bloomery/60` to `70` (save, files, clear, load, a chat after a load, delete), and
//!   `bloomery-inkling2/50` to `70` (the same routes on a seat with no prompt cache: 501 `cache_unsupported`).
//! - `timings.constrained` (bloomery's constrained-decoding statistics of a tool call), `GET /slots`, and the whole of `GET /props`:
//!   [`FakeBuilder::props`] serves the keys a client reads (the model's name and facts, `modalities`) in the captured shape,
//!   not the captured document, and only on the two captured profiles.
//! - What the replay of `tests/shapes` names as differences, besides the above: a prompt that diverges inside its first
//!   message (bloomery shares the common token prefix, 13 tokens there; `llama-server` on that hybrid model none; the fake
//!   shares whole units), a request with `tools` re-reading 38 tokens of an exact repeat on bloomery, an answer of calls
//!   cached one token short on bloomery, and the Inkling 2 Mini template's cache counts. Real tokenizers' counts are not
//!   copied: the fake costs a unit at one token per four bytes.
//! - A `Content-Length` of a refused request, `Connection: close` on a refusal, and CORS headers are the transport's and
//!   are not modelled. Connection errors, including the deliberate drop of a cut reply, are not reported by the server.

#![forbid(unsafe_code)]

mod answer;
mod api_error;
mod body;
pub mod browser;
mod config;
mod dead_port;
mod delivery;
mod dialect;
mod error;
mod held;
mod http_date;
mod image;
mod read_routes;
mod record;
mod request;
mod reuse;
mod script;
mod server;
mod state;
mod units;
mod wire;

pub use answer::{Answer, Finish, ToolCallReply};
pub use config::{
    Caps, CountsMode, Declares, Echo, ImageInput, ModelsRoute, PastReasoning, Profile, PropsRoute,
    Spoken,
};
pub use dead_port::DeadPort;
pub use error::FakeError;
pub use hyper::StatusCode;
pub use image::SeenImage;
pub use record::RecordedRequest;
pub use reuse::{Grid, ReuseModel};
pub use script::{ErrorCode, ErrorObject, Reply, RetryAfter};
pub use server::{FakeBuilder, FakeServer};
pub use units::Tokens;
