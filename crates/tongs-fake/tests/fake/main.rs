//! The fake server driven by a raw HTTP/1.1 client on a socket, so the bytes a real client would see are the bytes the
//! tests read. One test crate, six subjects: the wire (`chat`), the prefix model (`reuse`), the scripted failures
//! (`failures`), the record (`record`), the shapes the captured servers answer in (`shapes`) and the requests the fake
//! refuses (`validation`).
#![cfg(test)]

mod chat;
mod failures;
mod record;
mod reuse;
mod shapes;
mod support;
mod validation;
