use crate::config::Profile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    OpenAi,
    Llama,
    Bloomery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Emptiness {
    Null,
    EmptyString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FirstCallDelta {
    EmptyArguments,
    FirstPiece,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimingsKeys {
    Counts,
    Llama,
    Bloomery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParamField {
    Always,
    WhenNamed,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Health {
    Absent,
    Status,
    StatusAndSlots,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageRoles {
    Any,
    UserOnly,
}

// PIN(2026-12-09): `tests/shapes/*/meta.txt` (`n_ctx 16384`); the fake has no model, so this is only a stated window.
pub(crate) const N_CTX: usize = 16384;

pub(crate) const FINGERPRINT: &str = "tongs-fake";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlindRefusal {
    InvalidRequest(&'static str),
    ServerError(&'static str),
}

impl Dialect {
    pub(crate) fn of(profile: Profile) -> Self {
        match profile {
            Profile::Plain | Profile::Hosted => Self::OpenAi,
            Profile::Slot => Self::Llama,
            Profile::Bloomery => Self::Bloomery,
        }
    }

    pub(crate) fn role_chunk_content(self) -> Emptiness {
        match self {
            Self::Llama | Self::Bloomery => Emptiness::Null,
            Self::OpenAi => Emptiness::EmptyString,
        }
    }

    pub(crate) fn call_only_content(self) -> Emptiness {
        match self {
            Self::Llama | Self::Bloomery => Emptiness::EmptyString,
            Self::OpenAi => Emptiness::Null,
        }
    }

    pub(crate) fn first_call_delta(self) -> FirstCallDelta {
        match self {
            Self::Llama => FirstCallDelta::FirstPiece,
            Self::Bloomery | Self::OpenAi => FirstCallDelta::EmptyArguments,
        }
    }

    pub(crate) fn image_roles(self) -> ImageRoles {
        match self {
            Self::Llama => ImageRoles::Any,
            Self::Bloomery | Self::OpenAi => ImageRoles::UserOnly,
        }
    }

    pub(crate) fn role_refusal(role: &str) -> String {
        format!("an image part in a {role} message: only user messages carry images")
    }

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

    pub(crate) fn json_content_type(self) -> &'static str {
        match self {
            Self::Llama | Self::Bloomery => "application/json; charset=utf-8",
            Self::OpenAi => "application/json",
        }
    }

    pub(crate) fn stream_cache_control(self) -> Option<&'static str> {
        match self {
            Self::Llama => None,
            Self::Bloomery | Self::OpenAi => Some("no-cache"),
        }
    }

    pub(crate) fn fingerprint(self) -> Option<&'static str> {
        match self {
            Self::Llama => Some(FINGERPRINT),
            Self::Bloomery | Self::OpenAi => None,
        }
    }

    pub(crate) fn timings_keys(self) -> TimingsKeys {
        match self {
            Self::Llama => TimingsKeys::Llama,
            Self::Bloomery => TimingsKeys::Bloomery,
            Self::OpenAi => TimingsKeys::Counts,
        }
    }

    pub(crate) fn param_field(self) -> ParamField {
        match self {
            Self::Llama => ParamField::Never,
            Self::Bloomery => ParamField::WhenNamed,
            Self::OpenAi => ParamField::Always,
        }
    }

    pub(crate) fn health(self) -> Health {
        match self {
            Self::Llama => Health::Status,
            Self::Bloomery => Health::StatusAndSlots,
            Self::OpenAi => Health::Absent,
        }
    }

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
