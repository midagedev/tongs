//! The MCP servers of this process (`docs/mcp.md`): the ones the person's config file lists, started once, their tools
//! given to the session's registry, and ended on every way out. One owner, [`Servers`], holds them: the handles, how
//! each start ended, and the tools, so no other module keeps a field beside it.
//!
//! - [`Servers::start_until`] starts every listed server at the same time and keeps each one's outcome, in the order of
//!   the names (never the order they finished in). A server that cannot start is an outcome, not an error: the caller says
//!   which, by name, and goes on with the rest. The first SIGINT while they start cancels them; a second signal ends the
//!   command.
//! - The tool list is frozen where the servers are started: [`Servers::tools`] is built once and a server that dies or
//!   announces another list later changes nothing of it (the core already ignores `list_changed`; the owner holds the one
//!   list every session of the process is made with).
//! - [`Servers::shutdown_until`] ends every running server gracefully on every way out of the chat after they started, and
//!   a signal that comes while it waits ends the wait at once; dropping the owner and every tool of it kills their process
//!   groups ([`tongs_core::mcp`]'s guard), which is what a panic and a cut shutdown rely on.
//! - A tool name two servers both register is offered once, for the server that comes first in the config file; the other
//!   is left out by name ([`Servers::start_rows`], `/mcp`), and the chat starts.
//! - [`rows`] writes the named rows a person reads (a start that failed, a tool name taken, tools a reopened session
//!   cannot call or was not made with) and the cards `/mcp` lists.

mod rows;
mod servers;
mod together;

pub(crate) use rows::{STARTING_ERASED, ending_line, starting_line};
pub(crate) use servers::{InSession, Off, Servers, SessionTools, Shutdown, Started};
