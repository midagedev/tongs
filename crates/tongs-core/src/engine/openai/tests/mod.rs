//! The client against live sockets: the fake server for what an engine sends, and a raw server for what only a socket
//! can show (a client that leaves, a split inside an event, a header, a reused connection).

mod fake;
mod raw;
mod support;
mod wire;
