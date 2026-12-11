//! The fake server driven by a raw HTTP/1.1 client on a socket, so the bytes a real client would see are the bytes the
//! tests read. One test crate, ten subjects: the wire (`chat`), the prefix model (`reuse`), the scripted failures
//! (`failures`), the record (`record`), the shapes the captured servers answer in (`shapes`), the requests the fake
//! refuses (`validation`), the port nobody listens on (`dead_port`), image parts (`images`), `GET /props` (`props`) and
//! `GET /v1/models` (`models`).
#![cfg(test)]

mod chat;
mod dead_port;
mod failures;
mod images;
mod models;
mod props;
mod record;
mod reuse;
mod shapes;
mod support;
mod validation;
