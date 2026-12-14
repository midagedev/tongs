use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};

#[derive(Debug)]
pub struct DeadPort {
    _anchor: TcpListener,
    _held: TcpStream,
    port: u16,
}

impl DeadPort {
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

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.port))
    }

    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr())
    }
}
