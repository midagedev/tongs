//! The fake server driven by a raw HTTP/1.1 client on a socket, so the bytes a real client would see are the bytes the
//! tests read. One test crate, four subjects: the wire (`chat`), the prefix model (`reuse`), the scripted failures
//! (`failures`) and the record (`record`).
#![cfg(test)]

mod chat;
mod failures;
mod record;
mod reuse;
mod support;
