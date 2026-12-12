//! The connect's bound: the one the whole run shares, not the transport's ceiling.

use tongs_core::engine::openai::{Endpoint, OpenAiConfig};

use super::*;

#[test]
fn the_connect_waits_for_a_first_byte_as_long_as_the_run_does_and_no_longer() {
    let endpoint = Endpoint::parse("http://127.0.0.1:1").unwrap();
    let config = OpenAiConfig::new(endpoint);
    assert!(
        config.first_byte_limit() > probe::BOUND,
        "the ceiling a chat waits for a loading server is longer than the run's bound, or this test says nothing"
    );
    assert_eq!(
        bounded(config).first_byte_limit(),
        probe::BOUND,
        "a server that holds the connect for longer is named as one that did not answer, not waited for"
    );
}
