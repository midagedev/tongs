//! The line for each class of address, and that the setting hides it.

use tongs_core::engine::openai::Endpoint;
use tongs_tui::{Show, ShowKey};

use super::{row, text};

fn endpoint(given: &str) -> Endpoint {
    Endpoint::parse(given).expect(given)
}

#[test]
fn an_engine_on_this_machine_gets_no_line() {
    for given in [
        "http://localhost:8080",
        "http://127.0.0.1:8080",
        "http://[::1]:8080",
        "http://0.0.0.0:8080",
        "http://app.localhost",
    ] {
        assert_eq!(
            text(&endpoint(given)),
            None,
            "{given}: nothing leaves the machine"
        );
    }
}

#[test]
fn a_private_network_address_is_named_as_another_machine_on_a_private_network_and_not_as_a_hosted_service()
 {
    for given in [
        "http://10.0.3.7:8080",
        "http://10.0.0.5",
        "http://172.16.4.4:9",
        "http://100.100.1.2:8000",
        "http://[fd12::3]:8080",
    ] {
        let line = text(&endpoint(given)).expect(given);
        let host = endpoint(given).authority().to_owned();
        assert!(
            line.starts_with(&format!(
                "the engine is {host}, another machine on a private network: it receives the whole conversation, the project file and every file the model reads."
            )),
            "{given}: the line names the host and what it receives: {line}"
        );
        assert!(
            !line.contains("hosted"),
            "{given}: a private address is not called a hosted service: {line}"
        );
    }
}

#[test]
fn any_other_address_or_name_is_named_for_what_is_known_and_no_more() {
    for given in [
        "https://api.example.com/v1",
        "http://8.8.8.8:80",
        "http://gpubox:8080",
        "http://printer.local",
    ] {
        let line = text(&endpoint(given)).expect(given);
        let host = endpoint(given).authority().to_owned();
        assert!(
            line.starts_with(&format!("the engine is {host}, which is not this machine (tongs cannot tell from its name whether it is on your network or a hosted service): it receives the whole conversation, the project file and every file the model reads.")),
            "{given}: the line says it is not this machine and that the name does not tell more: {line}"
        );
        assert!(
            line.ends_with("`tongs config set show.endpoint false` hides this line"),
            "{given}: the line says how to hide it: {line}"
        );
    }
}

#[test]
fn the_line_names_the_port_and_no_credential_or_path() {
    let line = text(&endpoint("https://api.example.com:8443/private/path")).expect("a line");
    assert!(
        line.contains("api.example.com:8443") && !line.contains("private/path"),
        "the host and port, not the path: {line}"
    );
}

#[test]
fn show_endpoint_false_hides_the_line_for_every_class() {
    let hidden = Show::default()
        .set(ShowKey::Endpoint, "false")
        .expect("a row takes false");
    for given in [
        "http://10.0.3.7:8080",
        "https://api.example.com",
        "http://localhost:8080",
    ] {
        assert_eq!(
            row(&endpoint(given), hidden),
            None,
            "{given}: hidden by the setting"
        );
    }
    assert_eq!(
        row(&endpoint("https://api.example.com"), Show::default()),
        text(&endpoint("https://api.example.com")),
        "the default shows the line"
    );
    assert_eq!(
        row(&endpoint("http://127.0.0.1:1"), Show::default()),
        None,
        "and shows none for an engine on this machine"
    );
}
