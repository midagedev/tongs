//! How a profile writes what it sends: the places where the servers it imitates differ, as one table.
//!
//! The facts come from `tests/shapes` (two real servers answered the same requests, byte for byte) where a capture
//! holds them, and are marked `[u]` where one does not. The wire code never matches on a profile: it asks the dialect.

use crate::config::Profile;

/// The family of servers a profile writes like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// OpenAI's own wire, which hosted endpoints follow [u: documented, not captured]. `Plain` and `Hosted` write it.
    OpenAi,
    /// `llama-server`, as captured in `tests/shapes/llama`.
    Llama,
    /// bloomery 0.4.6, as captured in `tests/shapes/bloomery`.
    Bloomery,
}

/// A JSON string field that a server writes as `null` or as an empty string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Emptiness {
    /// `null`.
    Null,
    /// `""`.
    EmptyString,
}

/// How the first delta of a streamed tool call carries the arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FirstCallDelta {
    /// The header delta (`index`, `id`, `type`, `function.name`) has `"arguments": ""`; the pieces follow.
    EmptyArguments,
    /// The header delta carries the first piece of the arguments.
    FirstPiece,
}

/// The keys of `timings` in an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimingsKeys {
    /// The three counts only: `prompt_n`, `predicted_n`, `cache_n`.
    Counts,
    /// `llama-server`'s nine.
    Llama,
    /// bloomery's twelve: llama's nine plus `n_ctx`, `n_past` and `cache_ms`.
    Bloomery,
}

/// Whether an error object names the request field at fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParamField {
    /// `param` is always there, `null` when no field is at fault (OpenAI's shape).
    Always,
    /// `param` is there only when a field is at fault (bloomery's).
    WhenNamed,
    /// There is no `param` (llama-server's).
    Never,
}

/// What a `GET /health` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Health {
    /// No such route.
    Absent,
    /// `{"status":"ok"}`.
    Status,
    /// `{"status":"ok","slots_idle":1,"slots_processing":0}`.
    StatusAndSlots,
}

/// Which messages may carry an image part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageRoles {
    /// A message of any role.
    Any,
    /// A `user` message only.
    UserOnly,
}

/// The context window the fake's model list and `timings` report: both captures ran one slot of this many positions.
// PIN(2026-12-09): `tests/shapes/*/meta.txt` (`n_ctx 16384`); the fake has no model, so this is only a stated window.
pub(crate) const N_CTX: usize = 16384;

/// The `system_fingerprint` of a `llama-server` answer: a build string there, the fake's name here.
pub(crate) const FINGERPRINT: &str = "tongs-fake";

/// How a server with no image input refuses an image part: the words, and the status and error type they come with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlindRefusal {
    /// HTTP 400, `type` `invalid_request_error`, the field at fault named (`messages`): bloomery's.
    InvalidRequest(&'static str),
    /// HTTP 500, `type` `server_error`, code 500, no field: `llama-server`'s.
    ServerError(&'static str),
}

impl Dialect {
    /// The dialect of a profile's wire.
    pub(crate) fn of(profile: Profile) -> Self {
        match profile {
            Profile::Plain | Profile::Hosted => Self::OpenAi,
            Profile::Slot => Self::Llama,
            Profile::Bloomery => Self::Bloomery,
        }
    }

    /// `content` of the first chunk of a stream, which carries the role: `null` on both captured servers
    /// (`11-chat-stream-extend`), `""` on OpenAI's [u].
    pub(crate) fn role_chunk_content(self) -> Emptiness {
        match self {
            Self::Llama | Self::Bloomery => Emptiness::Null,
            Self::OpenAi => Emptiness::EmptyString,
        }
    }

    /// `content` of a non-stream answer made of calls with no text: `""` on both captured servers
    /// (`20-tool-call`), `null` on OpenAI's [u].
    pub(crate) fn call_only_content(self) -> Emptiness {
        match self {
            Self::Llama | Self::Bloomery => Emptiness::EmptyString,
            Self::OpenAi => Emptiness::Null,
        }
    }

    /// Where the first piece of a streamed call's arguments goes: in the header delta on `llama-server`, in a delta of
    /// its own on bloomery (`21-tool-call-stream`).
    pub(crate) fn first_call_delta(self) -> FirstCallDelta {
        match self {
            Self::Llama => FirstCallDelta::FirstPiece,
            Self::Bloomery | Self::OpenAi => FirstCallDelta::EmptyArguments,
        }
    }

    /// Which messages carry an image part: `llama-server` reads one in a message of any role [r: its OpenAI-compatible
    /// parser reads every `image_url` part it finds]; bloomery refuses one outside a `user` message (`crates/serve/src/media.rs`,
    /// the text is [`Dialect::role_refusal`]) [r]; OpenAI's wire documents images in user messages only [u].
    pub(crate) fn image_roles(self) -> ImageRoles {
        match self {
            Self::Llama => ImageRoles::Any,
            Self::Bloomery | Self::OpenAi => ImageRoles::UserOnly,
        }
    }

    /// What a server says of an image part in a message of `role` it does not read one in. The words are bloomery's
    /// (`crates/serve/src/media.rs`, "an image part in a {role} message: only user messages carry images") [r]; the OpenAI
    /// wire's are not captured, and the fake says the same there [u].
    pub(crate) fn role_refusal(role: &str) -> String {
        format!("an image part in a {role} message: only user messages carry images")
    }

    /// What a server with no image input answers to an image part, as the two local servers word it: `llama-server`'s
    /// when it was started without an `--mmproj`, bloomery's on a seat that reads text only. `None` for the OpenAI wire,
    /// which has no such answer captured.
    ///
    /// The statuses differ, and the difference is measured: `llama-server` answers HTTP 500 with `type` `server_error`
    /// [m: llama-server 1.1.0, build 12774, commit 171527522, 2026-12-11; its source throws a `std::runtime_error`, which
    /// its handler wrapper answers as 500], bloomery answers 400 `invalid_request_error` [r: `crates/serve/src/api.rs`].
    pub(crate) fn blind_refusal(self) -> Option<BlindRefusal> {
        match self {
            Self::Llama => Some(BlindRefusal::ServerError(
                "image input is not supported - hint: if this is unexpected, you may need to provide the mmproj",
            )),
            Self::Bloomery => Some(BlindRefusal::InvalidRequest(
                "image input is not supported: this server reads text only",
            )),
            Self::OpenAi => None,
        }
    }

    /// The `Content-Type` of a JSON body: both captured servers append `; charset=utf-8`, OpenAI's wire does not [u].
    pub(crate) fn json_content_type(self) -> &'static str {
        match self {
            Self::Llama | Self::Bloomery => "application/json; charset=utf-8",
            Self::OpenAi => "application/json",
        }
    }

    /// The `Cache-Control` of a stream: bloomery sends `no-cache`, `llama-server` sends none (`tests/shapes/*/11-chat-
    /// stream-extend.headers`); OpenAI's wire has `no-cache` [u].
    pub(crate) fn stream_cache_control(self) -> Option<&'static str> {
        match self {
            Self::Llama => None,
            Self::Bloomery | Self::OpenAi => Some("no-cache"),
        }
    }

    /// The `system_fingerprint` of every answer and chunk, where the server writes one.
    pub(crate) fn fingerprint(self) -> Option<&'static str> {
        match self {
            Self::Llama => Some(FINGERPRINT),
            Self::Bloomery | Self::OpenAi => None,
        }
    }

    /// The keys of `timings`.
    pub(crate) fn timings_keys(self) -> TimingsKeys {
        match self {
            Self::Llama => TimingsKeys::Llama,
            Self::Bloomery => TimingsKeys::Bloomery,
            Self::OpenAi => TimingsKeys::Counts,
        }
    }

    /// Whether an error object carries `param`: bloomery names the field at fault (`40-bad-messages` has
    /// `"param":"messages"`, `41-bad-json` has none); `llama-server` never does.
    pub(crate) fn param_field(self) -> ParamField {
        match self {
            Self::Llama => ParamField::Never,
            Self::Bloomery => ParamField::WhenNamed,
            Self::OpenAi => ParamField::Always,
        }
    }

    /// The answer to `GET /health`.
    pub(crate) fn health(self) -> Health {
        match self {
            Self::Llama => Health::Status,
            Self::Bloomery => Health::StatusAndSlots,
            Self::OpenAi => Health::Absent,
        }
    }

    /// Whether a request is also held to OpenAI's published chat schema: tool specs of the right shape, tool-call
    /// arguments that are strings, tool results that answer a call. A hosted endpoint refuses what breaks it [u]; the
    /// captured servers' sources do not (bloomery 0.4.6 `api.rs:3612-3760` refuses only a `messages`, a message, a
    /// `content` or a `tools` of the wrong type), so their dialects accept it.
    pub(crate) fn follows_openai_schema(self) -> bool {
        matches!(self, Self::OpenAi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_profile_writes_the_dialect_of_the_server_it_imitates() {
        let table = [
            (Profile::Plain, Dialect::OpenAi),
            (Profile::Hosted, Dialect::OpenAi),
            (Profile::Slot, Dialect::Llama),
            (Profile::Bloomery, Dialect::Bloomery),
        ];
        for (profile, dialect) in table {
            assert_eq!(Dialect::of(profile), dialect, "{profile:?}");
        }
    }

    #[test]
    fn the_captured_servers_agree_where_they_agree_and_differ_where_they_differ() {
        for dialect in [Dialect::Llama, Dialect::Bloomery] {
            assert_eq!(
                dialect.role_chunk_content(),
                Emptiness::Null,
                "{dialect:?}: both captured servers open a stream with a null content"
            );
            assert_eq!(
                dialect.call_only_content(),
                Emptiness::EmptyString,
                "{dialect:?}: both captured servers answer calls with an empty content"
            );
        }
        assert_eq!(
            (
                Dialect::Llama.first_call_delta(),
                Dialect::Bloomery.first_call_delta()
            ),
            (FirstCallDelta::FirstPiece, FirstCallDelta::EmptyArguments),
            "llama-server puts the first argument piece in the header delta, bloomery does not"
        );
        assert_eq!(
            (
                Dialect::Llama.param_field(),
                Dialect::Bloomery.param_field()
            ),
            (ParamField::Never, ParamField::WhenNamed),
            "only bloomery names the field at fault"
        );
        assert_eq!(
            (Dialect::Llama.health(), Dialect::Bloomery.health()),
            (Health::Status, Health::StatusAndSlots),
            "the two /health bodies differ"
        );
    }
}
