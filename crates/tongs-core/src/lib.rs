//! The tongs agent harness as a library: the part a desktop app links.
//!
//! `tongs-core` holds the journal and its tree, the wire function, the engine contract and its adapters, outcomes,
//! the cache policy, the loop, tools, approval and the work folder, compaction, jobs and events (design §11.1). It has
//! no global state and reads no environment variable (R18): a host passes a configuration, an engine, tools, an
//! approver, a store and a clock.
//!
//! Each module below is a stub that names the subject it will own; the milestones in `docs/design.md` §16 fill them.
//! Every module will return its own error enum (R3).

#![forbid(unsafe_code)]

pub mod approval;
pub mod cache;
pub mod compaction;
pub mod engine;
pub mod events;
pub mod jobs;
pub mod journal;
pub mod outcome;
pub mod run;
pub mod tools;
pub mod tree;
pub mod wire;
pub mod workfolder;
