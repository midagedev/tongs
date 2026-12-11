//! The fake server driven by a raw HTTP/1.1 client on a socket, so the bytes a real client would see are the bytes the
//! tests read. One test crate, nine subjects: the wire (`chat`), the prefix model (`reuse`), the scripted failures
//! (`failures`), the record (`record`), the shapes the captured servers answer in (`shapes`), the requests the fake
//! refuses (`validation`), the port nobody listens on (`dead_port`), image parts (`images`) and `GET /props` (`props`).
#![cfg(test)]

mod chat;
mod dead_port;
mod failures;
mod images;
mod props;
mod record;
mod reuse;
mod shapes;
mod support;
mod validation;
