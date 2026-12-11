//! [`DeadPort`]: a loopback port that refuses every connection, and stays refusing for as long as the test holds it.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};

/// A loopback port nobody listens on, by construction, on Linux and on macOS.
///
/// The port is the local port of an established connection that this value makes to a listener of its own, and keeps
/// open until it is dropped. Two facts of the kernels make that a refusing port:
///
/// - **It is taken.** The system never hands the port out while the connection lives: not for another test's
///   `bind("127.0.0.1:0")`, and not as the source port of another test's outgoing connection. A port picked by binding
///   a listener and dropping it is free again the moment it is dropped, and in a process that runs many tests at once
///   another test's server may take it before the client under test connects: that test then reaches a server instead
///   of a refusal.
/// - **Nothing answers on it, and the system says so at once.** A connect to the port finds no listener and no
///   connection of its own 4-tuple, so the system sends a reset: the client sees `ConnectionRefused`.
///
/// A socket that is only bound, never put to `listen`, is *not* that on macOS. Linux's `tcp_v4_rcv`
/// (`net/ipv4/tcp_ipv4.c`) finds no socket for the segment, since a socket that is only bound is in neither the
/// established nor the listening table, and resets it. XNU's `tcp_input` (`bsd/netinet/tcp_input.c`) resets only a
/// segment that finds no protocol control block (`closed port`); a bound socket is one, in state `TCPS_CLOSED`, and a
/// segment that finds it is dropped without an answer (`goto drop`). The connect then waits for its own timeout: 75 s
/// and `Operation timed out` (os error 60) on a macOS runner.
///
/// Measured on macOS 27.2.1 with a Python socket probe (the same system calls, not this type): a connect to a port held
/// this way fails with `ECONNREFUSED` in 0.0 s, and 300,000 binds of port 0 returned every other free ephemeral port 17
/// to 19 times and the held port, and the anchor's, never. XNU's `in_pcbbind` (`bsd/netinet/in_pcb.c`) says why: for
/// port 0 it sets `wild`, so that `SO_REUSEADDR` does not apply ("we always use an unused port"), and
/// `in_pcblookup_local` then counts every socket on a port, a connected one too.
///
/// One difference remains, and it is the system's: a bind to this exact address that sets `SO_REUSEADDR` (std's
/// `TcpListener::bind` does) fails on Linux with `AddrInUse` (`inet_bind_conflict`, `net/ipv4/inet_connection_sock.c`)
/// and succeeds on macOS, where such a bind leaves `wild` unset and `in_pcblookup_local` finds only unconnected sockets.
/// Only a test that binds an address it did not get from the system could meet it, and none does.
///
/// Keep the value in a named binding for the whole of the test (`let dead = DeadPort::bind()?;`); `let _ = ...` drops
/// it at once.
#[derive(Debug)]
pub struct DeadPort {
    /// The listener the holding connection was made to. It is the first field, so it is dropped first: it answers
    /// nothing, and closing it with the connection still unaccepted resets that connection, which then ends without a
    /// close of its own.
    _anchor: TcpListener,
    /// The client end of the connection to `_anchor`; its local port is the dead port, taken while this lives.
    _held: TcpStream,
    /// The port the system gave the client end.
    port: u16,
}

impl DeadPort {
    /// Opens a listener on `127.0.0.1:0`, connects to it, and keeps both: the connection's local port is the one.
    ///
    /// The connect completes in the kernel, with no `accept`: the listener's queue holds the connection.
    ///
    /// # Errors
    ///
    /// The operating system's error when it cannot bind, connect or name the sockets.
    pub fn bind() -> io::Result<Self> {
        let anchor = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let held = TcpStream::connect(anchor.local_addr()?)?;
        let port = held.local_addr()?.port();
        Ok(Self {
            _anchor: anchor,
            _held: held,
            port,
        })
    }

    /// The port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The address a client connects to: `127.0.0.1` and the port.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.port))
    }

    /// The `http://` URL of the address, the shape [`FakeServer::url`](crate::FakeServer::url) has.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr())
    }
}
