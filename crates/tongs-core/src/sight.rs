//! Sight: whether an engine takes images (the vision design §d).
//!
//! One value, [`Sight`], decided when a session starts or opens, from two inputs: the host's configuration of the
//! engine (`vision`, optional) and what the server declared of itself ([`Declared`], read from `/props`
//! `modalities.vision`). [`Sight::decide`] is the one function that reads the two, a total match over their cases, so a
//! case added to either breaks the build there. The table it implements:
//!
//! | configured | declared | sight |
//! |---|---|---|
//! | `false` | anything | [`Sight::Blind`] by the configuration |
//! | `true` or none | `false` | [`Sight::Blind`] by the server's declaration: the run it declared has no encoder, whatever the host hoped |
//! | `true` or none | `true` | [`Sight::Sees`] by the declaration |
//! | `true` | none | [`Sight::Sees`] by the configuration |
//! | none | none | [`Sight::Unknown`]: no image is sent, and the reason says how to set the key |
//!
//! A tool that returns an image needs the proof that the engine takes one: [`Sight::sees`] hands out a [`Sees`], which
//! only [`Sight::decide`] can make, and [`crate::tools::ToolOutput::with_images`] takes it. Code that would give a blind
//! engine an image does not compile.

use std::fmt;

/// The route a server declared something of itself at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// `/props`, `modalities.vision`: what `llama-server` and bloomery declare.
    Props,
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Props => "/props",
        })
    }
}

/// What a server declared of taking images, and the route it said so at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Declared {
    /// Whether the server takes images.
    pub vision: bool,
    /// The route the declaration was read from.
    pub route: Route,
}

/// Where a verdict on sight came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SightSource {
    /// The server declared it.
    Declared {
        /// The route it was declared at.
        route: Route,
    },
    /// The host's configuration says it (the CLI's `vision` key of an engine).
    Configured,
}

impl fmt::Display for SightSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Declared { route } => write!(f, "declared by {route}"),
            Self::Configured => f.write_str("configured"),
        }
    }
}

/// The proof that the engine takes images. Only [`Sight::decide`] makes one (its source field is private), so a value
/// that holds one was made by a decision that said the engine sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sees {
    /// Where the decision came from.
    source: SightSource,
}

impl Sees {
    /// Where the decision that the engine sees came from.
    #[must_use]
    pub const fn source(self) -> SightSource {
        self.source
    }
}

/// Whether the session's engine takes images, and why that is so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sight {
    /// It does.
    Sees(Sees),
    /// It does not.
    Blind(SightSource),
    /// Nothing says either way: no image is sent.
    Unknown,
}

impl Sight {
    /// The sight of an engine whose configuration says `configured` and whose server declared `declared` (the table in
    /// the module's doc).
    #[must_use]
    pub const fn decide(configured: Option<bool>, declared: Option<Declared>) -> Self {
        match (configured, declared) {
            (Some(false), _) => Self::Blind(SightSource::Configured),
            (
                Some(true) | None,
                Some(Declared {
                    vision: false,
                    route,
                }),
            ) => Self::Blind(SightSource::Declared { route }),
            (
                Some(true) | None,
                Some(Declared {
                    vision: true,
                    route,
                }),
            ) => Self::Sees(Sees {
                source: SightSource::Declared { route },
            }),
            (Some(true), None) => Self::Sees(Sees {
                source: SightSource::Configured,
            }),
            (None, None) => Self::Unknown,
        }
    }

    /// The proof that the engine sees, when it does.
    #[must_use]
    pub const fn sees(self) -> Option<Sees> {
        match self {
            Self::Sees(sees) => Some(sees),
            Self::Blind(_) | Self::Unknown => None,
        }
    }

    /// The reason, as a refusal says it in parentheses: `vision false, declared by /props`, `vision false,
    /// configured`, or what is missing when nothing says.
    #[must_use]
    pub fn why(self) -> String {
        match self {
            Self::Sees(sees) => format!("vision true, {}", sees.source),
            Self::Blind(source) => format!("vision false, {source}"),
            Self::Unknown => {
                "vision is not known: the server declares none and the config sets none".to_owned()
            }
        }
    }

    /// What to do about it, as a refusal's next step says it: for an engine that does not see, the way on without
    /// images; for one that is not known, how to say it sees.
    #[must_use]
    pub const fn next_step(self) -> &'static str {
        match self {
            Self::Sees(_) => "",
            Self::Blind(_) => {
                "ask for an engine that takes images, or work from the file's name and size"
            }
            Self::Unknown => {
                "if this engine takes images, set vision = true on it in the config file; otherwise work from the file's name and size"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROPS: Route = Route::Props;

    fn said(vision: bool) -> Declared {
        Declared {
            vision,
            route: PROPS,
        }
    }

    fn by_declaration() -> SightSource {
        SightSource::Declared { route: PROPS }
    }

    #[test]
    fn a_configuration_of_false_is_blind_whatever_the_server_declares() {
        for declared in [None, Some(said(true)), Some(said(false))] {
            assert_eq!(
                Sight::decide(Some(false), declared),
                Sight::Blind(SightSource::Configured),
                "row 1: vision = false switches images off, declared {declared:?}"
            );
        }
    }

    #[test]
    fn a_server_that_declares_no_vision_is_blind_even_when_configured_true() {
        for configured in [None, Some(true)] {
            assert_eq!(
                Sight::decide(configured, Some(said(false))),
                Sight::Blind(by_declaration()),
                "row 2: the run has no encoder, configured {configured:?}"
            );
        }
    }

    #[test]
    fn a_server_that_declares_vision_sees_unless_the_config_says_false() {
        for configured in [None, Some(true)] {
            let sight = Sight::decide(configured, Some(said(true)));
            assert_eq!(
                sight.sees().map(Sees::source),
                Some(by_declaration()),
                "row 3: declared true, configured {configured:?}"
            );
        }
    }

    #[test]
    fn a_configuration_of_true_with_no_declaration_sees_by_the_configuration() {
        let sight = Sight::decide(Some(true), None);
        assert_eq!(
            sight.sees().map(Sees::source),
            Some(SightSource::Configured),
            "row 4: an OpenAI-wire server declares nothing and the host says it takes images"
        );
    }

    #[test]
    fn neither_a_declaration_nor_a_configuration_is_unknown_and_names_the_key() {
        let sight = Sight::decide(None, None);
        assert_eq!(sight, Sight::Unknown, "row 5");
        assert!(sight.sees().is_none(), "unknown sends no image");
        assert!(
            sight.next_step().contains("vision = true"),
            "the reason says how to set the key: {}",
            sight.next_step()
        );
    }

    #[test]
    fn the_reasons_name_their_source() {
        assert_eq!(
            Sight::decide(None, Some(said(false))).why(),
            "vision false, declared by /props"
        );
        assert_eq!(
            Sight::decide(Some(false), None).why(),
            "vision false, configured"
        );
        assert_eq!(
            Sight::decide(None, Some(said(true))).why(),
            "vision true, declared by /props"
        );
    }
}
