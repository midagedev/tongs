//! The tongs agent harness as a library: the part a desktop app links.
//!
//! `tongs-core` holds the journal and its tree, the wire function, the engine contract and its adapters, outcomes,
//! the cache policy, the loop, tools, approval and the work folder, compaction, jobs and events (design §11.1). It has
//! no global state and reads no environment variable (R18): a host passes a configuration, an engine, tools, an
//! approver, a store, a clock and an id seat.
//!
//! # A map for the reader
//!
//! The data model, from a line on disk to the bytes a request sends:
//!
//! - [`entry`]: an [`entry::Entry`] is one line of a session's journal (format v1), with its kind and class.
//! - [`ids`], [`clock`], [`units`]: entry and session ids and the seats that make them; the clock seat; counts as
//!   types.
//! - [`store`]: where journals live ([`store::Store`]: [`store::DirStore`], [`store::MemStore`]); how far a write
//!   gets ([`store::Durability`]) and what a dropped one leaves.
//! - [`image`]: an image as the harness holds it: its format and size read from its own bytes and checked against
//!   bounds ([`image::CheckedImage`]), its hash (the name of its blob file) and the bytes a request sends.
//! - [`tree`]: the journal replayed: entries by id, heads as entries, the path to any head, branch points, and the
//!   view a UI shows (nodes with labels and token counts, heads, the resume card).
//! - [`journal`]: a session's journal opened under its lock: append with the design's sync points, and the repair
//!   that runs at open and after a dropped write (a torn last line cut; a started call with no result
//!   `interrupted`, any other `not_run`).
//! - [`projection`]: a path to the ordered wire messages it sends ([`projection::Projection`]), kept incrementally:
//!   each message rendered once, the prefix chain hashed only over new messages.
//! - [`wire`], [`digest`]: the bytes of a message, a header and a request body, and the prefix digest over exactly
//!   those bytes.
//! - [`engine`], [`outcome`], [`facts`]: what serves a request; what an answer, its counts, its floor and its verdict
//!   are; the facts per engine that back a floor.
//!
//! The run, on top of the data model:
//!
//! - [`run`]: [`run::Harness`] makes and opens sessions; a [`run::Session`] runs a prompt to its end, journaling each
//!   answer with its verdict, cancelled by token or by dropping its future.
//! - [`events`]: the one event stream every surface renders.
//! - [`fidelity`]: `DuoDiscover` (`arXiv:2610.17184`) yardstick fidelity testing (noise floor, restricted Kendall's tau,
//!   permutation tests, drift invalidation, Student-t LCB candidate selection, JSONL ledger).
//! - [`mcp`]: an MCP server's tools as [`tools::Tool`]s, over stdio, frozen at connect.
//!
//! The other modules name the subjects later milestones fill (design §16).

#![forbid(unsafe_code)]

use std::future::Future;
use std::pin::Pin;

pub mod approval;
pub mod cache;
pub mod clock;
pub mod compaction;
pub mod digest;
pub mod engine;
pub mod entry;
pub mod events;
pub mod facts;
pub mod fidelity;
mod hex;
pub mod ids;
pub mod image;
pub mod inbox;
pub mod jobs;
pub mod journal;
pub mod mcp;
pub mod memory;
pub mod outbox;
pub mod outcome;
pub mod probe;
pub mod projection;
pub mod run;
pub mod sight;
pub mod skills;
pub mod sort;
pub mod speed;
pub mod store;
pub mod todo;
pub mod tools;
pub mod tree;
pub mod units;
pub mod wire;
pub mod workfolder;

/// A boxed future that is `Send`, the return type of every trait method a host holds as `dyn` (design §4.1; tongs
/// defines its own rather than depend on `futures`).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
