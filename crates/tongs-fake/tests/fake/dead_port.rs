//! `DeadPort`: a port that refuses every connection and that nothing else can take while it is held.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpListener, TcpStream};

use tongs_fake::DeadPort;

use crate::support::Res;

#[test]
fn a_dead_port_refuses_a_connection_by_name() -> Res<()> {
    let dead = DeadPort::bind()?;
    let refused = TcpStream::connect(dead.addr());
    assert!(
        matches!(&refused, Err(error) if error.kind() == ErrorKind::ConnectionRefused),
        "a connect to a bound socket that never listens is refused: {refused:?}"
    );
    assert_eq!(dead.addr().ip(), Ipv4Addr::LOCALHOST, "loopback");
    assert_eq!(dead.addr().port(), dead.port());
    assert_eq!(dead.url(), format!("http://127.0.0.1:{}", dead.port()));
    Ok(())
}

#[test]
fn nothing_else_takes_the_port_while_it_is_held() -> Res<()> {
    let dead = DeadPort::bind()?;
    let taken = TcpListener::bind(dead.addr());
    assert!(
        matches!(&taken, Err(error) if error.kind() == ErrorKind::AddrInUse),
        "a listener cannot bind the held port: {taken:?}"
    );
    // The system's own pick of a free port never hands the held one out, however many tests ask at once.
    let mut others = Vec::new();
    for _ in 0..64 {
        let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        assert_ne!(
            other.local_addr()?.port(),
            dead.port(),
            "a picked port is free"
        );
        others.push(other);
    }
    let second = DeadPort::bind()?;
    assert_ne!(second.port(), dead.port(), "two held ports differ");
    Ok(())
}
