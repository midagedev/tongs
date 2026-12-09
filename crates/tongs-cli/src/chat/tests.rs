//! What the chat's tests share: core events built as the core builds them, sessions with real journals, and a terminal
//! emulator to read frames.

pub(crate) mod fixtures;
pub(crate) mod journals;
pub(crate) mod screen;

#[test]
fn the_header_names_the_host_when_the_server_declares_no_backend() {
    use super::served_by;
    assert_eq!(served_by("bloomery", "http://127.0.0.1:8080"), "bloomery");
    assert_eq!(
        served_by("unknown", "https://api.example.com/api/v4"),
        "api.example.com",
        "a hosted API has no /props: its host says who serves"
    );
    assert_eq!(served_by("unknown", "http://127.0.0.1:8080"), "127.0.0.1");
}
