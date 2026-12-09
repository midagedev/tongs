//! Colours, attributes and the palette: what a role looks like on a dark or a light terminal.
//!
//! There is no background colour anywhere in this module, by construction: a [`Style`] holds a foreground and
//! attributes only, so no screen can paint a background (design §11.4). Foregrounds are the terminal's default colour,
//! one of the 16 ANSI colours (which a user's theme already adapts to their background) or, for the single accent, RGB
//! with a 256-colour and a 16-colour fallback chosen once by [`Depth`].

/// A foreground colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    /// The terminal's own foreground.
    #[default]
    Default,
    /// One of the 16 ANSI colours, `0..=15`.
    Ansi(u8),
    /// An entry of the 256-colour table.
    Indexed(u8),
    /// A 24-bit colour.
    Rgb(u8, u8, u8),
}

/// A set of text attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attrs(u8);

impl Attrs {
    /// No attribute.
    pub const NONE: Attrs = Attrs(0);
    /// Bold.
    pub const BOLD: Attrs = Attrs(1);
    /// Dim (faint).
    pub const DIM: Attrs = Attrs(2);
    /// Italic.
    pub const ITALIC: Attrs = Attrs(4);
    /// Underline.
    pub const UNDERLINE: Attrs = Attrs(8);
    /// Reverse video.
    pub const REVERSE: Attrs = Attrs(16);

    /// The union of two sets.
    #[must_use]
    pub const fn with(self, other: Attrs) -> Attrs {
        Attrs(self.0 | other.0)
    }

    /// Whether every attribute of `other` is in this set.
    #[must_use]
    pub const fn contains(self, other: Attrs) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether the set is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// A foreground colour and attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    /// The foreground.
    pub fg: Color,
    /// The attributes.
    pub attrs: Attrs,
}

impl Style {
    /// The terminal's default look.
    pub const DEFAULT: Style = Style {
        fg: Color::Default,
        attrs: Attrs::NONE,
    };

    /// This style with a foreground.
    #[must_use]
    pub const fn fg(self, fg: Color) -> Style {
        Style {
            fg,
            attrs: self.attrs,
        }
    }

    /// This style with an added attribute.
    #[must_use]
    pub const fn add(self, attrs: Attrs) -> Style {
        Style {
            fg: self.fg,
            attrs: self.attrs.with(attrs),
        }
    }

    /// This style, bold.
    #[must_use]
    pub const fn bold(self) -> Style {
        self.add(Attrs::BOLD)
    }

    /// This style, dim.
    #[must_use]
    pub const fn dim(self) -> Style {
        self.add(Attrs::DIM)
    }

    /// This style, italic.
    #[must_use]
    pub const fn italic(self) -> Style {
        self.add(Attrs::ITALIC)
    }

    /// This style, underlined.
    #[must_use]
    pub const fn underline(self) -> Style {
        self.add(Attrs::UNDERLINE)
    }
}

/// Whether the terminal's background is dark or light. The runtime reads it from the terminal (or a flag) and tells
/// the core once; the core never asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    /// A dark background.
    Dark,
    /// A light background.
    Light,
}

/// How many colours the terminal shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// 24-bit colour.
    TrueColor,
    /// The 256-colour table.
    Ansi256,
    /// The 16 ANSI colours.
    Ansi16,
}

/// What a piece of text means. Screens name roles, never colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Ordinary text: the terminal's default.
    Text,
    /// Secondary text: reasoning, hints, gutters, empty meter cells.
    Dim,
    /// The one accent colour (the ember): the spinner, the prompt, the active path, filled meter cells.
    Accent,
    /// The spinner's hottest moment and the strongest emphasis.
    Hot,
    /// A success: a tool that exited 0.
    Ok,
    /// A wait that needs the person, or a cost worth noticing.
    Warn,
    /// A refusal or a failed tool.
    Error,
    /// Code and commands.
    Code,
    /// A link's text.
    Link,
}

/// A role-to-style table for one theme and one colour depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    theme: Theme,
    depth: Depth,
}

/// One accent as it is written in each depth: RGB, the nearest 256-colour entry, the nearest ANSI-16 entry.
struct Accent {
    rgb: (u8, u8, u8),
    indexed: u8,
    ansi: u8,
}

impl Palette {
    /// A palette for a theme at a colour depth.
    #[must_use]
    pub const fn new(theme: Theme, depth: Depth) -> Palette {
        Palette { theme, depth }
    }

    /// The theme.
    #[must_use]
    pub const fn theme(self) -> Theme {
        self.theme
    }

    /// The colour depth.
    #[must_use]
    pub const fn depth(self) -> Depth {
        self.depth
    }

    fn accent(self, accent: &Accent) -> Color {
        match self.depth {
            Depth::TrueColor => Color::Rgb(accent.rgb.0, accent.rgb.1, accent.rgb.2),
            Depth::Ansi256 => Color::Indexed(accent.indexed),
            Depth::Ansi16 => Color::Ansi(accent.ansi),
        }
    }

    /// The style of a role.
    #[must_use]
    pub fn style(self, role: Role) -> Style {
        let dark = self.theme == Theme::Dark;
        match role {
            Role::Text => Style::DEFAULT,
            Role::Dim => Style::DEFAULT.dim(),
            Role::Accent => {
                let accent = if dark {
                    Accent {
                        rgb: (255, 159, 67),
                        indexed: 214,
                        ansi: 11,
                    }
                } else {
                    Accent {
                        rgb: (176, 86, 0),
                        indexed: 130,
                        ansi: 3,
                    }
                };
                Style::DEFAULT.fg(self.accent(&accent))
            }
            Role::Hot => {
                let accent = if dark {
                    Accent {
                        rgb: (255, 214, 140),
                        indexed: 222,
                        ansi: 11,
                    }
                } else {
                    Accent {
                        rgb: (204, 51, 0),
                        indexed: 166,
                        ansi: 1,
                    }
                };
                Style::DEFAULT.fg(self.accent(&accent)).bold()
            }
            Role::Ok => Style::DEFAULT.fg(Color::Ansi(2)),
            Role::Warn => Style::DEFAULT.fg(Color::Ansi(3)),
            Role::Error => Style::DEFAULT.fg(Color::Ansi(1)).bold(),
            Role::Code => {
                let accent = if dark {
                    Accent {
                        rgb: (126, 200, 227),
                        indexed: 117,
                        ansi: 6,
                    }
                } else {
                    Accent {
                        rgb: (0, 106, 140),
                        indexed: 31,
                        ansi: 6,
                    }
                };
                Style::DEFAULT.fg(self.accent(&accent))
            }
            Role::Link => self.style(Role::Code).underline(),
        }
    }
}
