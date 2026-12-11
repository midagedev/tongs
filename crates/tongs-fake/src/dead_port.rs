//! [`DeadPort`]: a loopback port that refuses every connection, and stays refusing for as long as the test holds it.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};

use socket2::{Domain, SockAddr, Socket, Type};

/// A loopback port nobody listens on, by construction.
///
/// The port is a TCP socket bound to `127.0.0.1` and never put to `listen`, kept open until this value is dropped. A
/// connect to it is refused, and nothing else can take the port while the socket lives: not another test's
/// `bind("127.0.0.1:0")`, which the system answers with a free port, and not the source port of another test's outgoing
/// connection. A port picked by binding a listener and dropping it is free again the moment it is dropped, and in a
/// process that runs many tests at once another test's server may take it before the client under test connects: that
/// test then reaches a server instead of a refusal.
///
/// Keep the value in a named binding for the whole of the test (`let dead = DeadPort::bind()?;`); `let _ = ...` drops
/// it at once.
#[derive(Debug)]
pub struct DeadPort {
    /// The bound, not listening socket; kept for its lifetime only.
    _held: Socket,
    /// The port the system gave it.
    port: u16,
}

impl DeadPort {
    /// Binds a socket to `127.0.0.1:0` and keeps it, not listening.
    ///
    /// # Errors
    ///
    /// The operating system's error when it cannot make or bind the socket, or when it reports an address that is not
    /// an IPv4 one.
    pub fn bind() -> io::Result<Self> {
        let held = Socket::new(Domain::IPV4, Type::STREAM, None)?;
        held.bind(&SockAddr::from(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))))?;
        let port = held
            .local_addr()?
            .as_socket()
            .map(|address| address.port())
            .ok_or_else(|| io::Error::other("a bound IPv4 socket reported no IPv4 address"))?;
        Ok(Self { _held: held, port })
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
