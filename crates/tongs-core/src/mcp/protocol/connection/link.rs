//! The connection's two state machines, each one enum moved only by its named transitions, with no I/O: [`Link`], the
//! connection's life, and [`CallState`], one call's life in the link's table.

use std::collections::BTreeMap;
use std::mem;

use serde_json::value::RawValue;
use tokio::sync::oneshot;

use super::ServerState;
use crate::mcp::error::McpError;
use crate::mcp::rpc::{GiveUp, Method, Notice, RequestId, RpcError, Withdrawal};

/// The outcome the connection hands a waiting call.
#[derive(Debug)]
pub(super) enum Settled {
    /// The result, as its JSON text.
    Answered(Box<RawValue>),
    /// A JSON-RPC error.
    Refused(RpcError),
    /// The connection died first, with its reason.
    Orphaned(McpError),
}

/// Where a call's outcome goes.
pub(super) type Waiter = oneshot::Sender<Settled>;

/// What closing the link left: how many orphaned calls nobody waited for, and the reason the link died with.
#[derive(Debug)]
pub(super) struct Closed {
    pub(super) late: u64,
    pub(super) reason: McpError,
}

/// Whether an outcome reached a caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Delivery {
    /// The caller had it.
    Delivered,
    /// Nobody waited any more: a late reply, counted and dropped.
    Late,
}

/// One call's life in the connection's table.
pub(super) enum CallState {
    /// Registered, its line not yet handed to the writer: the server has not seen it.
    Unsent { method: Method, waiter: Waiter },
    /// Its line is queued or written: the server may be working on it.
    Sent { method: Method, waiter: Waiter },
    /// Given up after it was sent: a reply that still comes is late. MCP asks a server not to answer a cancelled
    /// request, so the entry usually stays until the connection ends. It is one request id and a tag, and the table
    /// gains one only when this session gives up a call it made: it cannot grow faster than the session calls, so
    /// it has no bound of its own (`docs/mcp.md`, "Abandoned calls").
    Abandoned,
}

impl CallState {
    /// The line went to the writer.
    fn sent(self) -> Self {
        match self {
            Self::Unsent { method, waiter } => Self::Sent { method, waiter },
            sent @ Self::Sent { .. } => sent,
            Self::Abandoned => Self::Abandoned,
        }
    }

    /// The caller gave up: what stays in the table (nothing for a call the server never saw) and the notice the
    /// server gets.
    fn give_up(self, id: RequestId, why: GiveUp) -> (Option<Self>, Option<Notice>) {
        match self {
            Self::Unsent { .. } => (None, None),
            Self::Sent { method, .. } => {
                let notice = match method.withdrawal() {
                    Withdrawal::Notify => Some(Notice::Cancelled { id, why }),
                    Withdrawal::Silent => None,
                };
                (Some(Self::Abandoned), notice)
            }
            Self::Abandoned => (Some(Self::Abandoned), None),
        }
    }

    /// The call's outcome arrived; the call leaves the table.
    fn settle(self, settled: Settled) -> Delivery {
        match self {
            Self::Unsent { waiter, .. } | Self::Sent { waiter, .. } => match waiter.send(settled) {
                Ok(()) => Delivery::Delivered,
                Err(_) => Delivery::Late,
            },
            Self::Abandoned => Delivery::Late,
        }
    }
}

/// The connection's life.
pub(super) enum Link {
    /// Requests are taken; `calls` holds every call in flight.
    Open {
        calls: BTreeMap<RequestId, CallState>,
    },
    /// Dead to callers (shut down, or its input broke); the process may still be winding down.
    Closing { reason: McpError },
    /// Dead to callers, and the process has exited while something it started holds its output open. The reader is
    /// still reading, and a shutdown's first step is over: the second ends what is left of the group.
    Exited { reason: McpError },
    /// The reader has ended: the server's output closed or broke the protocol.
    Gone { reason: McpError },
}

impl Link {
    /// Takes call `id` into the table, or refuses it with the reason the connection died.
    pub(super) fn register(
        &mut self,
        id: RequestId,
        method: Method,
        waiter: Waiter,
    ) -> Result<(), McpError> {
        match self {
            Self::Open { calls } => {
                calls.insert(id, CallState::Unsent { method, waiter });
                Ok(())
            }
            Self::Closing { reason } | Self::Exited { reason } | Self::Gone { reason } => {
                Err(reason.clone())
            }
        }
    }

    /// Call `id`'s line went to the writer.
    pub(super) fn sent(&mut self, id: RequestId) {
        match self {
            Self::Open { calls } => {
                if let Some(call) = calls.remove(&id) {
                    calls.insert(id, call.sent());
                }
            }
            // The call was orphaned with the connection.
            Self::Closing { .. } | Self::Exited { .. } | Self::Gone { .. } => {}
        }
    }

    /// The caller of `id` gave up: the notice the server gets, if any.
    pub(super) fn give_up(&mut self, id: RequestId, why: GiveUp) -> Option<Notice> {
        match self {
            Self::Open { calls } => {
                let (kept, notice) = calls.remove(&id)?.give_up(id, why);
                if let Some(kept) = kept {
                    calls.insert(id, kept);
                }
                notice
            }
            Self::Closing { .. } | Self::Exited { .. } | Self::Gone { .. } => None,
        }
    }

    /// The server answered `id`. A reply to an id not in the table was never sent or was answered already: a
    /// protocol error.
    pub(super) fn reply(&mut self, id: RequestId, settled: Settled) -> Result<Delivery, String> {
        match self {
            Self::Open { calls } => match calls.remove(&id) {
                Some(call) => Ok(call.settle(settled)),
                None => Err(format!(
                    "answered request id {id}, which tongs never sent or had answered"
                )),
            },
            // Every call was orphaned when the connection died.
            Self::Closing { .. } | Self::Exited { .. } | Self::Gone { .. } => Ok(Delivery::Late),
        }
    }

    /// Dead to callers with `reason`, unless it died already (the first reason stays).
    pub(super) fn close(&mut self, reason: McpError) -> Closed {
        match self {
            Self::Open { calls } => {
                let late = orphan(mem::take(calls), &reason);
                *self = Self::Closing {
                    reason: reason.clone(),
                };
                Closed { late, reason }
            }
            Self::Closing { reason: first }
            | Self::Exited { reason: first }
            | Self::Gone { reason: first } => Closed {
                late: 0,
                reason: first.clone(),
            },
        }
    }

    /// The reader has ended with `reason`, which stays only if the connection was open. Returns how many orphaned
    /// calls nobody waited for.
    pub(super) fn gone(&mut self, reason: McpError) -> u64 {
        match self {
            Self::Open { calls } => {
                let late = orphan(mem::take(calls), &reason);
                *self = Self::Gone { reason };
                late
            }
            Self::Closing { reason: first } | Self::Exited { reason: first } => {
                let reason = first.clone();
                *self = Self::Gone { reason };
                0
            }
            Self::Gone { .. } => 0,
        }
    }

    /// The process exited while the link was closing and its output stayed open: a shutdown's first step is over from
    /// here, though the reader goes on reading to the end of that output. The reason is the one already there.
    pub(super) fn exited(&mut self) {
        match self {
            // The reader asks only once it saw the link close, and never again after this.
            Self::Open { .. } | Self::Exited { .. } | Self::Gone { .. } => {}
            Self::Closing { reason } => {
                *self = Self::Exited {
                    reason: reason.clone(),
                }
            }
        }
    }

    pub(super) fn state(&self) -> ServerState {
        match self {
            Self::Open { .. } => ServerState::Live,
            Self::Closing { reason } | Self::Exited { reason } | Self::Gone { reason } => {
                ServerState::Dead(reason.clone())
            }
        }
    }

    /// Whether the reader has ended: the link is `Gone`.
    pub(super) fn is_gone(&self) -> bool {
        matches!(self, Self::Gone { .. })
    }

    /// Whether the link stopped taking requests: it is closing, exited or gone.
    pub(super) fn is_closed(&self) -> bool {
        !matches!(self, Self::Open { .. })
    }

    /// Whether a shutdown's first step is over: the server is gone, or its process is and something holds its output.
    pub(super) fn is_exited_or_gone(&self) -> bool {
        !matches!(self, Self::Open { .. } | Self::Closing { .. })
    }
}

/// Hands `reason` to every call of `calls`; returns how many had nobody waiting.
fn orphan(calls: BTreeMap<RequestId, CallState>, reason: &McpError) -> u64 {
    let late = calls
        .into_values()
        .map(|call| call.settle(Settled::Orphaned(reason.clone())))
        .filter(|delivery| *delivery == Delivery::Late)
        .count();
    u64::try_from(late).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::error::ServerExit;
    use crate::mcp::name::ServerName;
    use crate::mcp::rpc::IdSource;

    fn open() -> Link {
        Link::Open {
            calls: BTreeMap::new(),
        }
    }

    fn closed() -> McpError {
        McpError::Closed {
            server: ServerName::new("s").unwrap(),
        }
    }

    fn answer() -> Settled {
        Settled::Answered(RawValue::from_string("{}".to_owned()).unwrap())
    }

    #[test]
    fn a_call_given_up_before_its_line_left_is_forgotten_without_a_notice() {
        let (mut link, id) = (open(), IdSource::new().next());
        let (waiter, _outcome) = oneshot::channel();
        link.register(id, Method::ToolsCall, waiter).unwrap();
        assert_eq!(
            link.give_up(id, GiveUp::Cancelled),
            None,
            "the server never saw it"
        );
        assert!(
            link.reply(id, answer()).is_err(),
            "a reply to it is one to an id the table does not hold"
        );
    }

    #[test]
    fn a_sent_call_given_up_is_cancelled_once_and_its_late_reply_is_counted() {
        let (mut link, id) = (open(), IdSource::new().next());
        let (waiter, _outcome) = oneshot::channel();
        link.register(id, Method::ToolsCall, waiter).unwrap();
        link.sent(id);
        assert_eq!(
            link.give_up(id, GiveUp::TimedOut),
            Some(Notice::Cancelled {
                id,
                why: GiveUp::TimedOut
            }),
            "the server is told why"
        );
        assert_eq!(
            link.give_up(id, GiveUp::Dropped),
            None,
            "a call already given up is not cancelled twice"
        );
        assert_eq!(
            link.reply(id, answer()),
            Ok(Delivery::Late),
            "its reply is late"
        );
        assert!(
            link.reply(id, answer()).is_err(),
            "a second reply to it is a protocol error"
        );
    }

    /// How many calls the table holds.
    fn held(link: &Link) -> usize {
        match link {
            Link::Open { calls } => calls.len(),
            Link::Closing { .. } | Link::Exited { .. } | Link::Gone { .. } => 0,
        }
    }

    #[test]
    fn the_table_gains_an_entry_only_for_a_call_given_up_after_it_was_sent() {
        let (mut link, ids) = (open(), IdSource::new());
        let mut abandoned = Vec::new();
        for _ in 0..3 {
            let id = ids.next();
            let (waiter, _outcome) = oneshot::channel();
            link.register(id, Method::ToolsCall, waiter).unwrap();
            link.sent(id);
            link.give_up(id, GiveUp::TimedOut);
            abandoned.push(id);
        }
        assert_eq!(
            held(&link),
            3,
            "one entry for each of the three calls this session gave up after sending them"
        );
        let unsent = ids.next();
        let (waiter, _outcome) = oneshot::channel();
        link.register(unsent, Method::ToolsCall, waiter).unwrap();
        link.give_up(unsent, GiveUp::Cancelled);
        assert_eq!(
            held(&link),
            3,
            "a call given up before its line left leaves no entry"
        );
        let answered = ids.next();
        let (waiter, mut outcome) = oneshot::channel();
        link.register(answered, Method::ToolsCall, waiter).unwrap();
        link.sent(answered);
        link.reply(answered, answer()).unwrap();
        assert!(
            outcome.try_recv().is_ok() && held(&link) == 3,
            "a call that is answered leaves the table with its answer"
        );
        assert_eq!(
            link.reply(abandoned[0], answer()),
            Ok(Delivery::Late),
            "a late reply is counted"
        );
        assert_eq!(held(&link), 2, "and takes its entry with it");
        link.close(closed());
        assert_eq!(held(&link), 0, "a connection that ends frees every entry");
    }

    #[test]
    fn initialize_is_never_cancelled() {
        let (mut link, id) = (open(), IdSource::new().next());
        let (waiter, _outcome) = oneshot::channel();
        link.register(id, Method::Initialize, waiter).unwrap();
        link.sent(id);
        assert_eq!(
            link.give_up(id, GiveUp::Cancelled),
            None,
            "MCP forbids cancelling initialize"
        );
    }

    #[test]
    fn the_first_reason_stays_and_every_call_in_flight_gets_it() {
        let (mut link, ids) = (open(), IdSource::new());
        let (kept, dropped) = (ids.next(), ids.next());
        let (waiter, mut outcome) = oneshot::channel();
        link.register(kept, Method::ToolsCall, waiter).unwrap();
        let (waiter, _) = oneshot::channel();
        link.register(dropped, Method::ToolsCall, waiter).unwrap();
        let first = link.close(closed());
        assert_eq!(
            (first.late, first.reason),
            (1, closed()),
            "the call nobody waits for is counted"
        );
        assert!(
            matches!(
                outcome.try_recv(),
                Ok(Settled::Orphaned(McpError::Closed { .. }))
            ),
            "the waiting call gets the reason"
        );
        let (waiter, _) = oneshot::channel();
        assert_eq!(
            link.register(ids.next(), Method::ToolsCall, waiter),
            Err(closed()),
            "a closed link refuses calls with its reason"
        );
        let exited = McpError::Exited {
            server: ServerName::new("s").unwrap(),
            how: ServerExit::Code(0),
            stderr: String::new(),
        };
        assert_eq!(
            link.close(exited.clone()).reason,
            closed(),
            "a second close keeps the first reason"
        );
        assert_eq!(link.gone(exited.clone()), 0);
        assert_eq!(
            link.state(),
            ServerState::Dead(closed()),
            "the exit that follows a shutdown keeps the shutdown's reason"
        );
        assert_eq!(
            link.reply(kept, answer()),
            Ok(Delivery::Late),
            "a reply after the end is late"
        );
        let mut fresh = open();
        assert_eq!(fresh.gone(exited.clone()), 0);
        assert_eq!(
            fresh.state(),
            ServerState::Dead(exited),
            "an open link that ends takes the exit's reason"
        );
    }

    #[test]
    fn a_process_that_exits_while_the_output_stays_open_ends_the_first_step_and_the_reason_stays() {
        let mut link = open();
        assert!(!link.is_closed(), "an open link takes calls");
        link.exited();
        assert!(
            matches!(link, Link::Open { .. }),
            "the reader asks only once it saw the link close: an open link is left as it is"
        );
        link.close(closed());
        assert!(
            link.is_closed() && !link.is_exited_or_gone() && !link.is_gone(),
            "a closing link is dead to callers, and the first step still waits: the process is not known to be gone"
        );
        link.exited();
        assert!(
            link.is_exited_or_gone() && !link.is_gone(),
            "the process's exit ends the first step's wait while the reader goes on reading"
        );
        assert_eq!(
            link.state(),
            ServerState::Dead(closed()),
            "a caller reads the same as while the link was closing"
        );
        let (waiter, _) = oneshot::channel();
        assert_eq!(
            link.register(IdSource::new().next(), Method::ToolsCall, waiter),
            Err(closed()),
            "and a call is refused with the shutdown's reason"
        );
        let exited = McpError::Exited {
            server: ServerName::new("s").unwrap(),
            how: ServerExit::Code(0),
            stderr: String::new(),
        };
        assert_eq!(link.gone(exited), 0, "no call is left to orphan");
        assert!(
            link.is_gone() && link.is_exited_or_gone(),
            "the reader's end follows"
        );
        assert_eq!(
            link.state(),
            ServerState::Dead(closed()),
            "and the reason is still the shutdown's"
        );
    }
}
