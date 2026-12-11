use super::*;

#[test]
fn each_known_servers_whole_message_is_its_refusal_and_every_phrase_has_a_source() {
    for words in NO_IMAGE_WORDS {
        assert!(says_no_images(words.phrase), "{}", words.server);
        assert!(
            says_no_images(&format!("  {}\n", words.phrase)),
            "{}: a message around the words is the same message",
            words.server
        );
        assert!(!words.source.is_empty(), "{}: no source", words.server);
        assert!(
            !words.phrase.contains('\n') && words.phrase == words.phrase.trim(),
            "{}: the phrase is one line, as the server sends it",
            words.server
        );
    }
}

#[test]
fn another_servers_400_is_not_taken_for_a_refusal_of_images() {
    for message in [
        "maximum context length is 4096 tokens",
        "image input is mentioned here, but this is the context limit",
        "At most 5 image(s) may be provided in one request.",
        "context too long",
        "",
    ] {
        assert!(!says_no_images(message), "{message:?}");
    }
}

#[test]
fn a_refusal_is_the_words_on_the_status_their_server_answers_with_and_on_no_other_error_status() {
    for words in NO_IMAGE_WORDS {
        assert!(
            REFUSAL_STATUSES.contains(&words.status),
            "{}: the status of its row is one the refusal is judged on",
            words.server
        );
        assert!(
            refuses_images(words.status, words.phrase),
            "{}: its words on its own status",
            words.server
        );
    }
    let llama = NO_IMAGE_WORDS[0];
    let bloomery = NO_IMAGE_WORDS[1];
    assert_eq!(
        (llama.status, bloomery.status),
        (500, 400),
        "llama-server answers 500 [m: build 12774, 2026-12-11] and bloomery 400 [r]"
    );
    assert!(
        refuses_images(400, llama.phrase) && refuses_images(500, bloomery.phrase),
        "the words decide: a server that moves them to the other status is still known"
    );
    for status in [401, 404, 429, 502, 503] {
        assert!(
            !refuses_images(status, llama.phrase),
            "status {status} is no refusal of images, whatever the words"
        );
    }
    assert!(
        !refuses_images(500, "internal error: the model crashed"),
        "a 500 of other words is the server's failure, not a refusal of images"
    );
}

#[test]
fn the_llama_row_cites_llamas_own_source_and_not_bloomerys() {
    let llama = NO_IMAGE_WORDS[0];
    assert!(
        llama.source.contains("server-common.cpp") && !llama.source.contains("NO_IMAGE_INPUT"),
        "the words are llama.cpp's, from its own file: {}",
        llama.source
    );
}
