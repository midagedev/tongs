//! The base URL and the bearer token, validated once.

use super::*;

#[test]
fn a_base_url_keeps_scheme_authority_and_path_prefix_and_drops_trailing_slashes() {
    for (given, shown) in [
        ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
        ("http://127.0.0.1:8080/", "http://127.0.0.1:8080"),
        ("https://api.example.com", "https://api.example.com"),
        (
            "https://host:8443/proxy/llm//",
            "https://host:8443/proxy/llm",
        ),
        ("HTTP://Host", "http://Host"),
    ] {
        let endpoint = Endpoint::parse(given).expect(given);
        assert_eq!(endpoint.to_string(), shown, "{given}");
    }
}

#[test]
fn a_route_is_appended_to_the_base() {
    let plain = Endpoint::parse("http://h:1").expect("url");
    assert_eq!(
        plain.route("/v1/models").expect("route").to_string(),
        "http://h:1/v1/models",
        "a bare host"
    );
    let prefixed = Endpoint::parse("https://h/api/").expect("url");
    assert_eq!(
        prefixed
            .route("/v1/chat/completions")
            .expect("route")
            .to_string(),
        "https://h/api/v1/chat/completions",
        "a path prefix comes first"
    );
}

#[test]
fn a_url_that_is_not_an_absolute_http_or_https_base_is_refused_with_the_reason() {
    for (given, why) in [
        ("127.0.0.1:8080", "it has no scheme"),
        ("localhost", "it has no scheme"),
        ("ftp://h", "only http and https are served"),
        ("ws://h", "only http and https are served"),
        ("http://h/v1?key=1", "it has a query or a fragment"),
        ("http://h/v1#top", "it has a query or a fragment"),
        ("", "it is not a URL"),
        ("http://", "it is not a URL"),
        ("/just/a/path", "it has no scheme"),
    ] {
        assert!(
            matches!(Endpoint::parse(given), Err(SetupError::Endpoint { why: found, .. }) if found == why),
            "{given:?} should be refused with {why:?}, got {:?}",
            Endpoint::parse(given)
        );
    }
}

#[test]
fn a_url_with_credentials_is_refused_and_not_repeated() {
    let error = Endpoint::parse("https://user:secret@host/v1").expect_err("credentials");
    let text = error.to_string();
    assert!(text.contains("credentials"), "{text}: it says why");
    assert!(
        !text.contains("secret") && !text.contains("user"),
        "{text}: and does not echo the credential"
    );
}

#[test]
fn a_token_must_be_one_header_safe_word_and_never_shows_itself() {
    let bearer = Bearer::new("sk-abc123").expect("a token");
    assert_eq!(
        format!("{bearer:?}"),
        "Bearer(<redacted>)",
        "Debug hides it"
    );
    let header = bearer.header();
    assert_eq!(
        header.to_str().expect("ascii"),
        "Bearer sk-abc123",
        "the header value"
    );
    assert!(
        header.is_sensitive(),
        "hyper's own debug output hides it too"
    );

    for (token, why) in [
        ("", "it is empty"),
        ("two words", "it holds whitespace or a control character"),
        ("line\nbreak", "it holds whitespace or a control character"),
        ("tab\t", "it holds whitespace or a control character"),
        ("clé", "it is not ASCII"),
    ] {
        assert_eq!(
            Bearer::new(token).expect_err(token),
            SetupError::Token { why },
            "{token:?}"
        );
    }
    let error = Bearer::new("two words").expect_err("a token");
    assert!(
        !error.to_string().contains("two words"),
        "an error does not repeat the token"
    );
}
