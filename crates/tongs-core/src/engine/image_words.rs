#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoImageWords {
    pub server: &'static str,
    pub status: u16,
    pub phrase: &'static str,
    pub source: &'static str,
}

// PIN(2026-12-11): two servers, the two the fake's dialects model: each phrase is a whole message read from the
// server's source, so a message that merely mentions an image (a server's own limit, another server's error) is not
// taken for a refusal of images. A server added here comes with the file its words are in and the status it answers with.
//
// llama-server answers HTTP 500, not 400. Measured 2026-12-11 on llama-server 1.1.0 (build 12774, commit 171527522) started
// on a text-only model with no `--mmproj`, by sending it an `image_url` part:
// `{"error":{"code":500,"message":"image input is not supported - hint: if this is unexpected, you may need to provide the
// mmproj","type":"server_error"}}`. The words match the binary and the source byte for byte. bloomery answers the same
// request with 400 (`invalid_request_error`, `crates/serve/src/api.rs`; read, not measured here).
pub const NO_IMAGE_WORDS: [NoImageWords; 2] = [
    NoImageWords {
        server: "llama-server (llama.cpp)",
        status: 500,
        phrase: "image input is not supported - hint: if this is unexpected, you may need to provide the mmproj",
        source: "llama.cpp's own source, `server-common.cpp` line 1502 (master, read 2026-12-11): the message of the `std::runtime_error` thrown for an `image_url` part when no multimodal projector is loaded, which the server's `ex_wrapper` answers as 500 `server_error`; answered so by llama-server 1.1.0 build 12774 (commit 171527522), measured 2026-12-11",
    },
    NoImageWords {
        server: "bloomery serve",
        status: 400,
        phrase: "image input is not supported: this server reads text only",
        source: "bloomery's crates/serve/src/api.rs, the message of a request with an image part to a seat that reads text only, answered 400",
    },
];

// PIN(2026-12-11): the two statuses of [`NO_IMAGE_WORDS`]; see there for what was measured on which build.
pub const REFUSAL_STATUSES: [u16; 2] = [400, 500];

#[must_use]
pub fn says_no_images(message: &str) -> bool {
    NO_IMAGE_WORDS
        .iter()
        .any(|words| message.contains(words.phrase))
}

#[must_use]
pub fn refuses_images(status: u16, message: &str) -> bool {
    REFUSAL_STATUSES.contains(&status) && says_no_images(message)
}

#[cfg(test)]
mod tests;
