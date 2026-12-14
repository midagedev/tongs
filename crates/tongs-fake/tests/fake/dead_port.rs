use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpListener, TcpStream};

use socket2::{Domain, SockAddr, Socket, Type};
use tongs_fake::DeadPort;

use crate::support::Res;

#[test]
fn a_dead_port_refuses_a_connection_by_name() -> Res<()> {
    let dead = DeadPort::bind()?;
    let refused = TcpStream::connect(dead.addr());
    assert!(
        matches!(&refused, Err(error) if error.kind() == ErrorKind::ConnectionRefused),
        "a connect to the held port is refused, not left to time out: {refused:?}"
    );
    assert_eq!(dead.addr().ip(), Ipv4Addr::LOCALHOST, "loopback");
    assert_eq!(dead.addr().port(), dead.port());
    assert_eq!(dead.url(), format!("http://127.0.0.1:{}", dead.port()));
    Ok(())
}

#[test]
fn a_plain_bind_to_the_held_port_is_refused_on_both_systems() -> Res<()> {
    let dead = DeadPort::bind()?;
    let plain = Socket::new(Domain::IPV4, Type::STREAM, None)?;
    let taken = plain.bind(&SockAddr::from(dead.addr()));
    assert!(
        matches!(&taken, Err(error) if error.kind() == ErrorKind::AddrInUse),
        "a socket that asks for no reuse cannot bind the held port: {taken:?}"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn a_listener_that_allows_reuse_cannot_bind_the_held_port_on_linux() -> Res<()> {
    let dead = DeadPort::bind()?;
    let taken = TcpListener::bind(dead.addr());
    assert!(
        matches!(&taken, Err(error) if error.kind() == ErrorKind::AddrInUse),
        "a listener cannot bind the held port: {taken:?}"
    );
    Ok(())
}

#[test]
fn the_systems_own_pick_of_a_free_port_never_hands_the_held_one_out() -> Res<()> {
    let dead = DeadPort::bind()?;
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
