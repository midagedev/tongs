#![cfg(test)]
//! The run API (design §6.1–6.3, §12) driven through its public surface: `Harness`, `Session`, the event stream and
//! the journal a viewer reads, over a scripted engine (`run_api/support.rs`). Cancellation by token and by a dropped
//! future are driven state by state, and what the next call and the next open see is read back (R17).

#[path = "run_api/call_cancel.rs"]
mod call_cancel;
#[path = "run_api/call_failures.rs"]
mod call_failures;
#[path = "run_api/cancel.rs"]
mod cancel;
#[path = "run_api/carry.rs"]
mod carry;
#[path = "run_api/check.rs"]
mod check;
#[path = "run_api/checks.rs"]
mod checks;
#[path = "run_api/command.rs"]
mod command;
#[path = "run_api/compaction.rs"]
mod compaction;
#[path = "run_api/cuts.rs"]
mod cuts;
#[path = "run_api/deadline.rs"]
mod deadline;
#[path = "run_api/drop.rs"]
mod dropped;
#[path = "run_api/effort.rs"]
mod effort;
#[path = "run_api/empty.rs"]
mod empty;
#[path = "run_api/engines.rs"]
mod engines;
#[path = "run_api/events.rs"]
mod events;
#[path = "run_api/facts.rs"]
mod facts;
#[path = "run_api/floors.rs"]
mod floors;
#[path = "run_api/folder.rs"]
mod folder;
#[path = "run_api/hooks.rs"]
mod hooks;
#[path = "run_api/inbox.rs"]
mod inbox;
#[path = "run_api/m0.rs"]
mod m0;
#[path = "run_api/modes.rs"]
mod modes;
#[path = "run_api/reopen.rs"]
mod reopen;
#[path = "run_api/retry.rs"]
mod retry;
#[path = "run_api/rounds.rs"]
mod rounds;
#[path = "run_api/sight.rs"]
mod sight;
#[path = "run_api/speed.rs"]
mod speed;
#[path = "run_api/stop_check.rs"]
mod stop_check;
#[path = "run_api/support.rs"]
mod support;
#[path = "run_api/todo.rs"]
mod todo;
#[path = "run_api/tools.rs"]
mod tools;
#[path = "run_api/tree.rs"]
mod tree;
#[path = "run_api/turns.rs"]
mod turns;
