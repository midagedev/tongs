//! What known servers say when they take no image input: the one owner of the words `image_refused` is judged by.
//!
//! A refusal of images is the engine's own error unless the server's words say that images are the cause, on either of
//! the two statuses the servers read or measured here answer with: 400 and 500 ([`REFUSAL_STATUSES`]). The phrases below
//! are the words of servers whose text was read from their source; each names where it comes from and what status it
//! was answered with. A server not listed keeps its own error class and text (`RunError::EngineWithImages` adds one hint,
//! on a 400 only), and a server that rewords its message falls to that too: the misses are the safe direction, since the
//! person still reads the server's words.
//!
//! The fake server (`tongs-fake`) says the first two of these (`Dialect::blind_refusal`), with these statuses, and
//! `tests/vision.rs` runs a request that carries an image through each of them, so a change to either side is a red test.

/// One server's words for "this server takes no images".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoImageWords {
    /// The server, as its project names it.
    pub server: &'static str,
    /// The HTTP status the server answers the words with.
    pub status: u16,
    /// The words, a whole message as the server sends it; a message that contains them is this server's refusal.
    pub phrase: &'static str,
    /// Where the words and the status are from.
    pub source: &'static str,
}

/// The servers whose words are known.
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

/// The statuses a server's refusal of images is judged on: bloomery's 400 and llama-server's 500. A refusal in a known
/// server's words on either is [`crate::run::RunError::ImageRefused`]; the words are what decide, so a server that moves
/// the same words to the other status is still known.
// PIN(2026-12-11): the two statuses of [`NO_IMAGE_WORDS`]; see there for what was measured on which build.
pub const REFUSAL_STATUSES: [u16; 2] = [400, 500];

/// Whether `message` is a known server's refusal of image input.
#[must_use]
pub fn says_no_images(message: &str) -> bool {
    NO_IMAGE_WORDS
        .iter()
        .any(|words| message.contains(words.phrase))
}

/// Whether an error with HTTP `status` and `message` is a known server's refusal of image input: its words, on a status
/// such a refusal comes with.
#[must_use]
pub fn refuses_images(status: u16, message: &str) -> bool {
    REFUSAL_STATUSES.contains(&status) && says_no_images(message)
}

#[cfg(test)]
mod tests;
