#![forbid(unsafe_code)]

use std::future::Future;
use std::pin::Pin;

pub mod approval;
pub mod cache;
pub mod cgroup;
pub mod clock;
pub mod compaction;
pub mod digest;
pub mod engine;
pub mod entry;
pub mod events;
pub mod facts;
mod hex;
pub mod hooks;
pub mod ids;
pub mod image;
pub mod inbox;
#[cfg(unix)]
pub mod inherit;
pub mod jobs;
pub mod journal;
pub mod mcp;
pub mod memory;
pub mod outbox;
pub mod outcome;
pub mod probe;
pub mod projection;
pub mod run;
pub mod schema;
pub mod sight;
pub mod skills;
pub mod sort;
pub mod speed;
pub mod store;
pub mod text;
pub mod todo;
pub mod tools;
pub mod tree;
pub mod units;
pub mod wire;
pub mod workfolder;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
