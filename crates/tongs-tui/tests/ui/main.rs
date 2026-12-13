//! One integration-test crate for the whole UI, so shared helpers are compiled once and an unused one is a warning.
#![cfg(test)]

mod anchor;
mod images;
mod presenter;
mod replay;
mod scenes;
mod short;
mod snapshots;
mod support;
