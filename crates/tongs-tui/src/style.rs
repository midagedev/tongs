//! Colours, attributes, subtle surface tints, and curated palettes for dark and light terminals.
//!
//! Body text is always the terminal's own foreground on its own background. High-signal regions (code blocks, diff
//! lines and changed words, selected rows, compact badges) may carry a subtle adaptive [`Tint`] background at
//! [`Depth::TrueColor`] when surfaces are enabled (`show.surfaces = true`); every other colour depth (`Ansi256`,
//! `Ansi16`, `NoColor`) and `show.surfaces = false` resolve every tint to [`Color::Default`], leaving the terminal's
//! own background untouched.
//!
//! # The curated palettes
//!
//! Five curated [`Scheme`]s, each with both [`Theme::Dark`] and [`Theme::Light`] variants:
//!
//! - **Forge** (default): tongs's signature ember (orange) and cool steel (blue) counterweight, warm ash secondary text,
//!   and the blacksmith's seven-step heat scale.
//! - **Tokyo Night**: crisp indigo, sky cyan, violet, green, and amber accents.
//! - **Catppuccin**: Mocha (dark) and Latte (light) soft pastel hues.
//! - **Rosé Pine**: muted rose, gold, foam, and iris tones (Rosé Pine and Dawn).
//! - **Mono**: distraction-free grayscale accents with semantic green, amber, and red preserved for safety signals.
//!
//! Every text and syntax role in every scheme is checked by `text_roles_meet_contrast` to meet WCAG 2 contrast of at
//! least 4.5:1 against black, `#171717`, `#1E1E1E`, and `#282C34` (dark) or white, `#FDF6E3`, and `#EEEEEE` (light) in
//! both 24-bit and 256-colour depths, and against every surface [`Tint`] on which it is drawn.

use serde::{Deserialize, Serialize};

/// A foreground or background colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    /// The terminal's own foreground or background.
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

/// A foreground colour, an optional background colour, and text attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    /// The foreground.
    pub fg: Color,
    /// The background (`Color::Default` leaves the terminal's own background untouched).
    pub bg: Color,
    /// The attributes.
    pub attrs: Attrs,
}

impl Style {
    /// The terminal's default look.
    pub const DEFAULT: Style = Style {
        fg: Color::Default,
        bg: Color::Default,
        attrs: Attrs::NONE,
    };

    /// This style with a foreground.
    #[must_use]
    pub const fn fg(self, fg: Color) -> Style {
        Style {
            fg,
            bg: self.bg,
            attrs: self.attrs,
        }
    }

    /// This style with a background.
    #[must_use]
    pub const fn bg(self, bg: Color) -> Style {
        Style {
            fg: self.fg,
            bg,
            attrs: self.attrs,
        }
    }

    /// This style with an added attribute.
    #[must_use]
    pub const fn add(self, attrs: Attrs) -> Style {
        Style {
            fg: self.fg,
            bg: self.bg,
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

impl Theme {
    /// The word this theme is written with.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }
}

/// A curated colour scheme; each scheme has both [`Theme::Dark`] and [`Theme::Light`] variants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scheme {
    /// Tongs's signature ember and steel palette (the default).
    #[default]
    Forge,
    /// Tokyo Night (Storm / Day).
    TokyoNight,
    /// Catppuccin (Mocha / Latte).
    Catppuccin,
    /// Rosé Pine (Main / Dawn).
    RosePine,
    /// Minimal monochrome accents with semantic status colours.
    Mono,
}

impl Scheme {
    /// Every built-in scheme, in the order `/theme` lists them.
    pub const ALL: [Scheme; 5] = [
        Scheme::Forge,
        Scheme::TokyoNight,
        Scheme::Catppuccin,
        Scheme::RosePine,
        Scheme::Mono,
    ];

    /// The canonical word typed after `/theme` or `--theme`.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Scheme::Forge => "forge",
            Scheme::TokyoNight => "tokyo-night",
            Scheme::Catppuccin => "catppuccin",
            Scheme::RosePine => "rose-pine",
            Scheme::Mono => "mono",
        }
    }

    /// A short description for `/theme`.
    #[must_use]
    pub const fn about(self) -> &'static str {
        match self {
            Scheme::Forge => "warm ember & cool steel (default)",
            Scheme::TokyoNight => "crisp indigo, cyan & violet",
            Scheme::Catppuccin => "pastel mocha / latte",
            Scheme::RosePine => "muted rose, gold & foam",
            Scheme::Mono => "focused monochrome with semantic status",
        }
    }

    /// Parses a scheme name (case-sensitive canonical word).
    #[must_use]
    pub fn parse(word: &str) -> Option<Scheme> {
        match word {
            "forge" => Some(Scheme::Forge),
            "tokyo-night" => Some(Scheme::TokyoNight),
            "catppuccin" => Some(Scheme::Catppuccin),
            "rose-pine" => Some(Scheme::RosePine),
            "mono" => Some(Scheme::Mono),
            _ => None,
        }
    }
}

/// Parses a `--theme` or config `theme` setting into its [`Theme`] and [`Scheme`].
///
/// Accepts `dark`, `light`, any [`Scheme::word`] (defaulting to [`Theme::Dark`]), `<scheme>-dark`,
/// `<scheme>-light`, and the common aliases `tokyo-day`, `catppuccin-mocha`, `catppuccin-latte`, and
/// `rose-pine-dawn`.
#[must_use]
pub fn parse_theme(word: &str) -> Option<(Theme, Scheme)> {
    match word {
        "dark" | "forge" | "forge-dark" => Some((Theme::Dark, Scheme::Forge)),
        "light" | "forge-light" => Some((Theme::Light, Scheme::Forge)),
        "tokyo-night" | "tokyo-night-dark" => Some((Theme::Dark, Scheme::TokyoNight)),
        "tokyo-night-light" | "tokyo-day" => Some((Theme::Light, Scheme::TokyoNight)),
        "catppuccin" | "catppuccin-dark" | "catppuccin-mocha" => {
            Some((Theme::Dark, Scheme::Catppuccin))
        }
        "catppuccin-light" | "catppuccin-latte" => Some((Theme::Light, Scheme::Catppuccin)),
        "rose-pine" | "rose-pine-dark" => Some((Theme::Dark, Scheme::RosePine)),
        "rose-pine-light" | "rose-pine-dawn" => Some((Theme::Light, Scheme::RosePine)),
        "mono" | "mono-dark" => Some((Theme::Dark, Scheme::Mono)),
        "mono-light" => Some((Theme::Light, Scheme::Mono)),
        _ => None,
    }
}

/// How many colours the terminal shows, down to none: the person asked for none (`NO_COLOR`), or the terminal cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// 24-bit colour.
    TrueColor,
    /// The 256-colour table.
    Ansi256,
    /// The 16 ANSI colours.
    Ansi16,
    /// No colour at all. A role that needs a mark beyond its glyph and its words (what has to be pressed, what failed,
    /// what waits for the person, a link) gets bold or underline; no role is told apart by colour alone, so a screen
    /// reads the same as plain text, and the heat scale is one neutral style.
    NoColor,
}

/// What a piece of text means. Screens name roles, never colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Ordinary text: the terminal's default.
    Text,
    /// Secondary text (ash): reasoning, hints, labels beside numbers.
    Dim,
    /// Decoration a step below text (faint): rules, tree guides, the empty track of a bar.
    Faint,
    /// The signature colour (ember): the prompt, the active path, what the engine kept warm.
    Accent,
    /// The hottest moment and the strongest emphasis: a key to press, a full meter.
    Hot,
    /// What had to be read again, a cold engine, a price.
    Cold,
    /// A success: a tool that exited 0, an added diff line.
    Ok,
    /// A wait that needs the person.
    Warn,
    /// A refusal, a failed tool, a removed diff line.
    Error,
    /// Code and commands (steel).
    Code,
    /// A link's text.
    Link,
    /// Syntax highlight: language keywords (`fn`, `let`, `return`, `import`).
    Keyword,
    /// Syntax highlight: types, traits, structs, and classes (`String`, `Option`).
    Type,
    /// Syntax highlight: string and character literals.
    String,
    /// Syntax highlight: numeric and boolean literals.
    Number,
    /// Syntax highlight: comments (rendered italic, always meeting readable text contrast).
    Comment,
    /// Syntax highlight: function, method, and macro names.
    Function,
}

/// A subtle adaptive background surface tint for high-signal regions.
///
/// Active only at [`Depth::TrueColor`] when surfaces are enabled (`show.surfaces = true`); every other depth and
/// `show.surfaces = false` resolve every tint to [`Color::Default`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    /// Fenced code block canvas.
    Code,
    /// Added line of a diff.
    DiffAdd,
    /// Changed word or span inside an added diff line.
    DiffAddWord,
    /// Removed line of a diff.
    DiffDel,
    /// Changed word or span inside a removed diff line.
    DiffDelWord,
    /// Selected row in a popup, picker, tree, or session list.
    Selected,
    /// Compact chip or badge (language tag, paste chip, key pill).
    Badge,
}

/// A role-to-style table for one theme, colour scheme, colour depth, and surface preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    theme: Theme,
    scheme: Scheme,
    depth: Depth,
    surfaces: bool,
}

/// One colour as it is written in each depth: RGB, the nearest 256-colour entry, an ANSI-16 entry.
#[derive(Clone, Copy, Debug)]
struct Tone {
    rgb: (u8, u8, u8),
    indexed: u8,
    ansi: u8,
}

const fn tone(rgb: u32, indexed: u8, ansi: u8) -> Tone {
    Tone {
        rgb: rgb_of(rgb),
        indexed,
        ansi,
    }
}

const fn rgb_of(rgb: u32) -> (u8, u8, u8) {
    (
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
    )
}

/// The subtle `TrueColor` surface tints of one palette variant.
#[derive(Clone, Copy, Debug)]
struct Surfaces {
    code: (u8, u8, u8),
    diff_add: (u8, u8, u8),
    diff_add_word: (u8, u8, u8),
    diff_del: (u8, u8, u8),
    diff_del_word: (u8, u8, u8),
    selected: (u8, u8, u8),
    badge: (u8, u8, u8),
}

/// The tones of one theme and scheme, by role. The ANSI entry of `ash`, `faint`, and `comment` is unused: at 16
/// colours they are SGR faint.
struct Tones {
    ash: Tone,
    faint: Tone,
    ember: Tone,
    hot: Tone,
    cold: Tone,
    ok: Tone,
    warn: Tone,
    error: Tone,
    steel: Tone,
    keyword: Tone,
    ty: Tone,
    string: Tone,
    number: Tone,
    comment: Tone,
    function: Tone,
    /// The heat scale, cold iron to white heat; index 4 is the ember itself.
    heat: [Tone; HEAT_LEVELS],
    /// Adaptive `TrueColor` surface tints.
    surfaces: Surfaces,
}

/// The steps of the heat scale ([`Palette::heat`]).
pub(crate) const HEAT_LEVELS: usize = 7;
/// The step of the heat scale that is the ember (the accent at rest).
pub(crate) const EMBER_HEAT: u8 = 4;

// PIN(2026-12-09): contrast computed by `text_roles_meet_contrast` (design value: >= 4.5:1).
const FORGE_DARK: Tones = Tones {
    ash: tone(0xA3_9D_96, 247, 7),
    faint: tone(0x5E_58_53, 240, 8),
    ember: tone(0xFF_8F_40, 208, 11),
    hot: tone(0xFF_D4_93, 222, 11),
    cold: tone(0x94_A8_BF, 109, 6),
    ok: tone(0x8C_C6_6E, 113, 2),
    warn: tone(0xE9_C4_6A, 185, 3),
    error: tone(0xFF_7B_72, 203, 1),
    steel: tone(0x82_AE_DB, 110, 6),
    keyword: tone(0xFF_9B_5E, 209, 11),
    ty: tone(0xE9_C4_6A, 185, 3),
    string: tone(0x8C_C6_6E, 113, 2),
    number: tone(0xD4_A6_FF, 183, 13),
    comment: tone(0xA3_9D_96, 247, 7),
    function: tone(0x82_AE_DB, 110, 6),
    heat: [
        tone(0x5E_58_53, 240, 8),
        tone(0xA0_40_2A, 124, 1),
        tone(0xC2_41_2A, 160, 1),
        tone(0xE8_62_2C, 166, 3),
        tone(0xFF_8F_40, 208, 11),
        tone(0xFF_C4_6B, 215, 11),
        tone(0xFF_EB_C8, 230, 15),
    ],
    surfaces: Surfaces {
        code: rgb_of(0x16_18_1D),
        diff_add: rgb_of(0x13_24_19),
        diff_add_word: rgb_of(0x1C_36_24),
        diff_del: rgb_of(0x2A_15_18),
        diff_del_word: rgb_of(0x42_1E_23),
        selected: rgb_of(0x22_25_2E),
        badge: rgb_of(0x21_1E_1C),
    },
};

// PIN(2026-12-09): as FORGE_DARK, against the light backgrounds.
const FORGE_LIGHT: Tones = Tones {
    ash: tone(0x6B_65_5F, 241, 8),
    faint: tone(0xA8_A0_98, 247, 7),
    ember: tone(0xB0_45_00, 94, 3),
    hot: tone(0x8A_2E_00, 88, 1),
    cold: tone(0x4A_65_80, 60, 4),
    ok: tone(0x35_6E_24, 22, 2),
    warn: tone(0x8A_5A_00, 58, 3),
    error: tone(0xB3_26_1E, 124, 1),
    steel: tone(0x2F_67_97, 24, 4),
    keyword: tone(0xA8_3F_00, 94, 3),
    ty: tone(0x7A_4F_00, 94, 3),
    string: tone(0x2E_6B_24, 22, 2),
    number: tone(0x6B_3F_A0, 54, 5),
    comment: tone(0x6B_65_5F, 241, 8),
    function: tone(0x25_5D_8C, 24, 4),
    heat: [
        tone(0xA8_A0_98, 247, 7),
        tone(0xC4_7A_5E, 173, 3),
        tone(0xC2_5E_35, 166, 3),
        tone(0xBA_52_1A, 130, 3),
        tone(0xB0_45_00, 94, 3),
        tone(0x9C_3A_00, 94, 1),
        tone(0x8A_2E_00, 88, 1),
    ],
    surfaces: Surfaces {
        code: rgb_of(0xF3_F2_EE),
        diff_add: rgb_of(0xE8_F5_EC),
        diff_add_word: rgb_of(0xD3_EC_DA),
        diff_del: rgb_of(0xFC_E9_E7),
        diff_del_word: rgb_of(0xF8_D6_D3),
        selected: rgb_of(0xEA_EE_F4),
        badge: rgb_of(0xEC_ED_F0),
    },
};

// PIN(2026-12-13): contrast computed by `text_roles_meet_contrast` (>= 4.5:1 against base & surfaces).
const TOKYO_DARK: Tones = Tones {
    ash: tone(0x9A_A5_CE, 146, 7),
    faint: tone(0x56_5F_89, 60, 8),
    ember: tone(0x7A_A2_F7, 111, 12),
    hot: tone(0xB4_F9_F8, 159, 14),
    cold: tone(0x9A_AD_D9, 110, 6),
    ok: tone(0x9E_CE_6A, 149, 2),
    warn: tone(0xE0_AF_68, 179, 3),
    error: tone(0xFF_7A_93, 210, 1),
    steel: tone(0x7D_CF_FF, 117, 6),
    keyword: tone(0xBB_9A_F7, 141, 13),
    ty: tone(0x7D_CF_FF, 117, 6),
    string: tone(0x9E_CE_6A, 149, 2),
    number: tone(0x00FF_9E64, 215, 11),
    comment: tone(0x9A_A5_CE, 146, 7),
    function: tone(0x7A_A2_F7, 111, 12),
    heat: [
        tone(0x56_5F_89, 60, 8),
        tone(0x5B_72_B0, 61, 4),
        tone(0x64_81_CA, 68, 4),
        tone(0x6F_91_E2, 74, 12),
        tone(0x7A_A2_F7, 111, 12),
        tone(0x99_D8_FF, 117, 14),
        tone(0xDC_F5_FF, 195, 15),
    ],
    surfaces: Surfaces {
        code: rgb_of(0x16_18_24),
        diff_add: rgb_of(0x15_26_1E),
        diff_add_word: rgb_of(0x1E_36_29),
        diff_del: rgb_of(0x2B_17_20),
        diff_del_word: rgb_of(0x43_20_2F),
        selected: rgb_of(0x24_28_3B),
        badge: rgb_of(0x25_2A_3D),
    },
};

// PIN(2026-12-13): Tokyo Night Day, >= 4.5:1 against light base & surfaces.
const TOKYO_LIGHT: Tones = Tones {
    ash: tone(0x5A_60_7A, 60, 8),
    faint: tone(0x9A_A0_B8, 146, 7),
    ember: tone(0x26_55_B8, 25, 4),
    hot: tone(0x17_38_85, 18, 4),
    cold: tone(0x42_5B_7C, 60, 4),
    ok: tone(0x34_69_28, 22, 2),
    warn: tone(0x8A_59_08, 94, 3),
    error: tone(0xB5_20_3D, 125, 1),
    steel: tone(0x0E_66_8C, 24, 6),
    keyword: tone(0x6A_39_B8, 54, 5),
    ty: tone(0x0E_66_8C, 24, 6),
    string: tone(0x34_69_28, 22, 2),
    number: tone(0x9E_4A_0B, 94, 3),
    comment: tone(0x5A_60_7A, 60, 8),
    function: tone(0x26_55_B8, 25, 4),
    heat: [
        tone(0x9A_A0_B8, 146, 7),
        tone(0x7B_86_B0, 103, 4),
        tone(0x5E_73_B5, 61, 4),
        tone(0x41_63_BA, 61, 4),
        tone(0x26_55_B8, 25, 4),
        tone(0x1E_45_9E, 19, 4),
        tone(0x17_38_85, 18, 4),
    ],
    surfaces: Surfaces {
        code: rgb_of(0xF0_F2_F7),
        diff_add: rgb_of(0xE8_F5_EC),
        diff_add_word: rgb_of(0xD3_EC_DA),
        diff_del: rgb_of(0xFC_E9_EE),
        diff_del_word: rgb_of(0xF8_D5_DE),
        selected: rgb_of(0xE6_EB_F7),
        badge: rgb_of(0xEA_ED_F5),
    },
};

// PIN(2026-12-13): Catppuccin Mocha, >= 4.5:1 against dark base & surfaces.
const CATPPUCCIN_DARK: Tones = Tones {
    ash: tone(0xA6_AD_C8, 146, 7),
    faint: tone(0x58_5B_70, 60, 8),
    ember: tone(0xCB_A6_F7, 183, 13),
    hot: tone(0xF5_E0_DC, 224, 15),
    cold: tone(0x94_E2_D5, 116, 6),
    ok: tone(0xA6_E3_A1, 151, 2),
    warn: tone(0xF9_E2_AF, 223, 3),
    error: tone(0xF3_8B_A8, 211, 1),
    steel: tone(0x89_DC_EB, 117, 6),
    keyword: tone(0xCB_A6_F7, 183, 13),
    ty: tone(0xF9_E2_AF, 223, 3),
    string: tone(0xA6_E3_A1, 151, 2),
    number: tone(0xFA_B3_87, 216, 11),
    comment: tone(0xA6_AD_C8, 146, 7),
    function: tone(0x89_B4_FA, 111, 12),
    heat: [
        tone(0x58_5B_70, 60, 8),
        tone(0x78_68_96, 97, 5),
        tone(0x95_7A_BA, 139, 5),
        tone(0xB0_90_D9, 140, 13),
        tone(0xCB_A6_F7, 183, 13),
        tone(0xE2_C6_F8, 183, 13),
        tone(0xF5_E0_DC, 224, 15),
    ],
    surfaces: Surfaces {
        code: rgb_of(0x18_18_25),
        diff_add: rgb_of(0x16_25_1D),
        diff_add_word: rgb_of(0x21_38_2B),
        diff_del: rgb_of(0x2B_17_22),
        diff_del_word: rgb_of(0x45_21_33),
        selected: rgb_of(0x26_26_38),
        badge: rgb_of(0x28_29_3B),
    },
};

// PIN(2026-12-13): Catppuccin Latte, >= 4.5:1 against light base & surfaces.
const CATPPUCCIN_LIGHT: Tones = Tones {
    ash: tone(0x5C_5F_77, 60, 8),
    faint: tone(0x9C_A0_B0, 146, 7),
    ember: tone(0x72_2E_B5, 54, 5),
    hot: tone(0x4E_1A_82, 54, 5),
    cold: tone(0x12_67_70, 23, 6),
    ok: tone(0x2A_6B_24, 22, 2),
    warn: tone(0x96_52_00, 94, 3),
    error: tone(0xB3_1B_3B, 125, 1),
    steel: tone(0x1E_54_B5, 25, 4),
    keyword: tone(0x72_2E_B5, 54, 5),
    ty: tone(0x8F_57_00, 94, 3),
    string: tone(0x2A_6B_24, 22, 2),
    number: tone(0xA6_44_0A, 94, 3),
    comment: tone(0x5C_5F_77, 60, 8),
    function: tone(0x1E_54_B5, 25, 4),
    heat: [
        tone(0x9C_A0_B0, 146, 7),
        tone(0x98_82_B8, 139, 5),
        tone(0x8D_66_BA, 97, 5),
        tone(0x80_4A_B8, 97, 5),
        tone(0x72_2E_B5, 97, 5),
        tone(0x5F_22_9B, 55, 5),
        tone(0x4E_1A_82, 54, 5),
    ],
    surfaces: Surfaces {
        code: rgb_of(0xF1_F2_F7),
        diff_add: rgb_of(0xE8_F5_EC),
        diff_add_word: rgb_of(0xD3_EC_DA),
        diff_del: rgb_of(0xFC_E9_EE),
        diff_del_word: rgb_of(0xF8_D5_DE),
        selected: rgb_of(0xEC_E8_F7),
        badge: rgb_of(0xED_EC_F4),
    },
};

// PIN(2026-12-13): Rosé Pine, >= 4.5:1 against dark base & surfaces.
const ROSE_PINE_DARK: Tones = Tones {
    ash: tone(0xA4_9E_BD, 146, 7),
    faint: tone(0x5A_55_70, 60, 8),
    ember: tone(0xEB_BC_BA, 217, 13),
    hot: tone(0xFA_DF_B8, 223, 15),
    cold: tone(0xC4_A7_E7, 183, 5),
    ok: tone(0x9C_CF_D8, 116, 6),
    warn: tone(0xF6_C1_77, 222, 3),
    error: tone(0xF2_7D_9C, 210, 1),
    steel: tone(0x9C_CF_D8, 116, 6),
    keyword: tone(0xC4_A7_E7, 183, 5),
    ty: tone(0xF6_C1_77, 222, 3),
    string: tone(0xEB_BC_BA, 217, 13),
    number: tone(0xF6_C1_77, 222, 11),
    comment: tone(0xA4_9E_BD, 146, 7),
    function: tone(0x9C_CF_D8, 116, 6),
    heat: [
        tone(0x5A_55_70, 60, 8),
        tone(0x88_64_73, 95, 5),
        tone(0xAC_7E_85, 138, 1),
        tone(0xCE_9D_9F, 181, 13),
        tone(0xEB_BC_BA, 217, 13),
        tone(0xF4_D0_B8, 223, 11),
        tone(0xFA_DF_B8, 223, 15),
    ],
    surfaces: Surfaces {
        code: rgb_of(0x19_17_24),
        diff_add: rgb_of(0x16_25_27),
        diff_add_word: rgb_of(0x21_37_3A),
        diff_del: rgb_of(0x2C_18_22),
        diff_del_word: rgb_of(0x46_23_34),
        selected: rgb_of(0x26_23_3A),
        badge: rgb_of(0x29_26_3D),
    },
};

// PIN(2026-12-13): Rosé Pine Dawn, >= 4.5:1 against light base & surfaces.
const ROSE_PINE_LIGHT: Tones = Tones {
    ash: tone(0x63_5D_78, 60, 8),
    faint: tone(0x9D_96_AE, 146, 7),
    ember: tone(0x9E_36_4D, 125, 1),
    hot: tone(0x70_1E_33, 89, 1),
    cold: tone(0x6B_4A_91, 54, 5),
    ok: tone(0x24_66_7D, 24, 6),
    warn: tone(0x8F_58_0A, 94, 3),
    error: tone(0xB4_28_50, 125, 1),
    steel: tone(0x24_66_7D, 24, 6),
    keyword: tone(0x6B_4A_91, 54, 5),
    ty: tone(0x8F_58_0A, 94, 3),
    string: tone(0x9E_36_4D, 125, 1),
    number: tone(0x8F_58_0A, 94, 3),
    comment: tone(0x63_5D_78, 60, 8),
    function: tone(0x24_66_7D, 24, 6),
    heat: [
        tone(0x9D_96_AE, 146, 7),
        tone(0xAE_7D_8B, 138, 1),
        tone(0xAE_63_74, 132, 1),
        tone(0xA8_4C_60, 131, 1),
        tone(0x9E_36_4D, 125, 1),
        tone(0x87_2A_40, 89, 1),
        tone(0x70_1E_33, 89, 1),
    ],
    surfaces: Surfaces {
        code: rgb_of(0xF5_F0_EC),
        diff_add: rgb_of(0xE8_F3_F4),
        diff_add_word: rgb_of(0xD2_E8_EA),
        diff_del: rgb_of(0xFC_EA_EE),
        diff_del_word: rgb_of(0xF8_D6_DE),
        selected: rgb_of(0xF1_EA_EE),
        badge: rgb_of(0xF0_EB_ED),
    },
};

// PIN(2026-12-13): Focused monochrome dark, >= 4.5:1 against dark base & surfaces.
const MONO_DARK: Tones = Tones {
    ash: tone(0xA2_A2_A2, 247, 7),
    faint: tone(0x5C_5C_5C, 240, 8),
    ember: tone(0xE2_E2_E2, 254, 15),
    hot: tone(0xFF_FF_FF, 231, 15),
    cold: tone(0xB4_B4_B4, 249, 7),
    ok: tone(0x8C_C6_6E, 113, 2),
    warn: tone(0xE9_C4_6A, 185, 3),
    error: tone(0xFF_7B_72, 203, 1),
    steel: tone(0xC8_C8_C8, 251, 7),
    keyword: tone(0xEC_EC_EC, 255, 15),
    ty: tone(0xD0_D0_D0, 252, 7),
    string: tone(0xB8_B8_B8, 250, 7),
    number: tone(0xDC_DC_DC, 253, 15),
    comment: tone(0xA2_A2_A2, 247, 7),
    function: tone(0xE2_E2_E2, 254, 15),
    heat: [
        tone(0x5C_5C_5C, 240, 8),
        tone(0x7C_7C_7C, 244, 8),
        tone(0x9E_9E_9E, 247, 7),
        tone(0xC0_C0_C0, 250, 7),
        tone(0xE2_E2_E2, 254, 15),
        tone(0xF2_F2_F2, 255, 15),
        tone(0xFF_FF_FF, 231, 15),
    ],
    surfaces: Surfaces {
        code: rgb_of(0x17_17_17),
        diff_add: rgb_of(0x13_24_19),
        diff_add_word: rgb_of(0x1C_36_24),
        diff_del: rgb_of(0x2A_15_18),
        diff_del_word: rgb_of(0x42_1E_23),
        selected: rgb_of(0x25_25_25),
        badge: rgb_of(0x27_27_27),
    },
};

// PIN(2026-12-13): Focused monochrome light, >= 4.5:1 against light base & surfaces.
const MONO_LIGHT: Tones = Tones {
    ash: tone(0x62_62_62, 241, 8),
    faint: tone(0xA4_A4_A4, 247, 7),
    ember: tone(0x22_22_22, 235, 0),
    hot: tone(0x00_00_00, 16, 0),
    cold: tone(0x4F_4F_4F, 239, 8),
    ok: tone(0x35_6E_24, 22, 2),
    warn: tone(0x8A_5A_00, 58, 3),
    error: tone(0xB3_26_1E, 124, 1),
    steel: tone(0x3D_3D_3D, 237, 0),
    keyword: tone(0x1A_1A_1A, 234, 0),
    ty: tone(0x36_36_36, 236, 0),
    string: tone(0x52_52_52, 239, 8),
    number: tone(0x2B_2B_2B, 235, 0),
    comment: tone(0x62_62_62, 241, 8),
    function: tone(0x22_22_22, 235, 0),
    heat: [
        tone(0xA4_A4_A4, 247, 7),
        tone(0x86_86_86, 244, 8),
        tone(0x66_66_66, 241, 8),
        tone(0x44_44_44, 238, 8),
        tone(0x22_22_22, 235, 0),
        tone(0x11_11_11, 233, 0),
        tone(0x00_00_00, 16, 0),
    ],
    surfaces: Surfaces {
        code: rgb_of(0xF3_F3_F3),
        diff_add: rgb_of(0xE8_F5_EC),
        diff_add_word: rgb_of(0xD3_EC_DA),
        diff_del: rgb_of(0xFC_E9_E7),
        diff_del_word: rgb_of(0xF8_D6_D3),
        selected: rgb_of(0xEA_EA_EA),
        badge: rgb_of(0xEC_EC_EC),
    },
};

impl Palette {
    /// A palette for a theme at a colour depth, using the default [`Scheme::Forge`] scheme and surfaces enabled.
    #[must_use]
    pub const fn new(theme: Theme, depth: Depth) -> Palette {
        Palette {
            theme,
            scheme: Scheme::Forge,
            depth,
            surfaces: true,
        }
    }

    /// This palette with another theme (dark or light).
    #[must_use]
    pub const fn with_theme(self, theme: Theme) -> Palette {
        Palette { theme, ..self }
    }

    /// This palette with another colour scheme.
    #[must_use]
    pub const fn with_scheme(self, scheme: Scheme) -> Palette {
        Palette { scheme, ..self }
    }

    /// This palette with subtle `TrueColor` surface tints turned on or off.
    #[must_use]
    pub const fn with_surfaces(self, surfaces: bool) -> Palette {
        Palette { surfaces, ..self }
    }

    /// The theme.
    #[must_use]
    pub const fn theme(self) -> Theme {
        self.theme
    }

    /// The colour scheme.
    #[must_use]
    pub const fn scheme(self) -> Scheme {
        self.scheme
    }

    /// The colour depth.
    #[must_use]
    pub const fn depth(self) -> Depth {
        self.depth
    }

    /// Whether `TrueColor` surface tints are enabled.
    #[must_use]
    pub const fn surfaces(self) -> bool {
        self.surfaces
    }

    /// Applies a `/theme` argument to this palette: `dark` and `light` flip dark/light keeping the current scheme,
    /// a bare scheme name (`tokyo-night`, `catppuccin`, ...) switches the scheme keeping dark/light, and explicit
    /// combinations (`catppuccin-light`, `tokyo-day`, ...) set both.
    #[must_use]
    pub fn apply_name(self, word: &str) -> Option<Palette> {
        match word {
            "dark" => Some(self.with_theme(Theme::Dark)),
            "light" => Some(self.with_theme(Theme::Light)),
            other => {
                if let Some(scheme) = Scheme::parse(other) {
                    Some(self.with_scheme(scheme))
                } else {
                    let (theme, scheme) = parse_theme(other)?;
                    Some(self.with_theme(theme).with_scheme(scheme))
                }
            }
        }
    }

    const fn tones(self) -> &'static Tones {
        match (self.scheme, self.theme) {
            (Scheme::Forge, Theme::Dark) => &FORGE_DARK,
            (Scheme::Forge, Theme::Light) => &FORGE_LIGHT,
            (Scheme::TokyoNight, Theme::Dark) => &TOKYO_DARK,
            (Scheme::TokyoNight, Theme::Light) => &TOKYO_LIGHT,
            (Scheme::Catppuccin, Theme::Dark) => &CATPPUCCIN_DARK,
            (Scheme::Catppuccin, Theme::Light) => &CATPPUCCIN_LIGHT,
            (Scheme::RosePine, Theme::Dark) => &ROSE_PINE_DARK,
            (Scheme::RosePine, Theme::Light) => &ROSE_PINE_LIGHT,
            (Scheme::Mono, Theme::Dark) => &MONO_DARK,
            (Scheme::Mono, Theme::Light) => &MONO_LIGHT,
        }
    }

    const fn color(self, tone: Tone) -> Color {
        match self.depth {
            Depth::TrueColor => Color::Rgb(tone.rgb.0, tone.rgb.1, tone.rgb.2),
            Depth::Ansi256 => Color::Indexed(tone.indexed),
            Depth::Ansi16 => Color::Ansi(tone.ansi),
            Depth::NoColor => Color::Default,
        }
    }

    /// Secondary tones: their own colour where the depth allows it, SGR faint on the theme's foreground at 16 colours,
    /// and the terminal's own text where there is no colour.
    fn quiet(self, tone: Tone) -> Style {
        match self.depth {
            Depth::Ansi16 => Style::DEFAULT.dim(),
            Depth::TrueColor | Depth::Ansi256 => Style::DEFAULT.fg(self.color(tone)),
            Depth::NoColor => Style::DEFAULT,
        }
    }

    /// The style of a role where there is no colour: the terminal's own text, with bold where the role is what the
    /// person has to act on or has to notice (the prompt, a key to press, a wait for the person, a failure, keywords),
    /// italic for comments, and underline for a link. The rest is told apart by its glyph and its words, which every
    /// screen already carries.
    const fn marked(role: Role) -> Style {
        match role {
            Role::Text
            | Role::Dim
            | Role::Faint
            | Role::Cold
            | Role::Ok
            | Role::Code
            | Role::Type
            | Role::String
            | Role::Number
            | Role::Function => Style::DEFAULT,
            Role::Accent | Role::Hot | Role::Warn | Role::Error | Role::Keyword => {
                Style::DEFAULT.bold()
            }
            Role::Link => Style::DEFAULT.underline(),
            Role::Comment => Style::DEFAULT.italic(),
        }
    }

    /// The style of a role.
    #[must_use]
    pub fn style(self, role: Role) -> Style {
        if self.depth == Depth::NoColor {
            return Self::marked(role);
        }
        let tones = self.tones();
        let plain = |tone: Tone| Style::DEFAULT.fg(self.color(tone));
        match role {
            Role::Text => Style::DEFAULT,
            Role::Dim => self.quiet(tones.ash),
            Role::Faint => self.quiet(tones.faint),
            Role::Accent => plain(tones.ember),
            Role::Hot => plain(tones.hot).bold(),
            Role::Cold => plain(tones.cold),
            Role::Ok => plain(tones.ok),
            Role::Warn => plain(tones.warn),
            Role::Error => plain(tones.error).bold(),
            Role::Code => plain(tones.steel),
            Role::Link => plain(tones.steel).underline(),
            Role::Keyword => plain(tones.keyword),
            Role::Type => plain(tones.ty),
            Role::String => plain(tones.string),
            Role::Number => plain(tones.number),
            Role::Comment => self.quiet(tones.comment).italic(),
            Role::Function => plain(tones.function),
        }
    }

    /// The background colour of a surface tint: RGB at [`Depth::TrueColor`] when surfaces are enabled, and
    /// [`Color::Default`] at every other depth or when `show.surfaces = false`.
    #[must_use]
    pub const fn tint(self, tint: Tint) -> Color {
        if !self.surfaces || !matches!(self.depth, Depth::TrueColor) {
            return Color::Default;
        }
        let s = self.tones().surfaces;
        let (r, g, b) = match tint {
            Tint::Code => s.code,
            Tint::DiffAdd => s.diff_add,
            Tint::DiffAddWord => s.diff_add_word,
            Tint::DiffDel => s.diff_del,
            Tint::DiffDelWord => s.diff_del_word,
            Tint::Selected => s.selected,
            Tint::Badge => s.badge,
        };
        Color::Rgb(r, g, b)
    }

    /// A role's style placed on a subtle surface tint (falls back cleanly to foreground-only when surfaces are off or
    /// the depth is not `TrueColor`).
    #[must_use]
    pub fn on(self, role: Role, tint: Tint) -> Style {
        self.style(role).bg(self.tint(tint))
    }

    /// A default-foreground style on a subtle surface tint.
    #[must_use]
    pub const fn surface_style(self, tint: Tint) -> Style {
        Style::DEFAULT.bg(self.tint(tint))
    }

    /// A step of the heat scale: 0 is cold iron (as faint), [`EMBER_HEAT`] is the ember (as the accent), 6 is white
    /// heat. A level past the top is white heat. At 16 colours the scale has three steps: faint, the ember, bright.
    /// With no colour it is one neutral style at every level, and what moves is the glyph the caller draws.
    #[must_use]
    pub(crate) fn heat(self, level: u8) -> Style {
        let tones = self.tones();
        let top = HEAT_LEVELS - 1;
        let index = usize::from(level).min(top);
        let tone = tones.heat.get(index).copied().unwrap_or(tones.ember);
        match self.depth {
            Depth::NoColor => Style::DEFAULT,
            Depth::Ansi16 if index == 0 => Style::DEFAULT.dim(),
            Depth::Ansi16 if index < usize::from(EMBER_HEAT) => Style::DEFAULT.fg(Color::Ansi(1)),
            Depth::Ansi16 if index == usize::from(EMBER_HEAT) => self.style(Role::Accent),
            Depth::Ansi16 => Style::DEFAULT.fg(Color::Ansi(tone.ansi)).bold(),
            Depth::TrueColor | Depth::Ansi256 => Style::DEFAULT.fg(self.color(tone)),
        }
    }
}

/// The heat of a breathing thing at an instant: one breath is `period` ticks, from `low` up to `high` and back.
pub(crate) fn breath(tick: u64, period: u64, low: u8, high: u8) -> u8 {
    let period = period.max(2);
    let phase = tick % period;
    let half = period / 2;
    let up = if phase <= half { phase } else { period - phase };
    let span = u64::from(high.saturating_sub(low));
    let level = u64::from(low) + span * up / half.max(1);
    u8::try_from(level).unwrap_or(high)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linear(channel: u8) -> f64 {
        let c = f64::from(channel) / 255.0;
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance((r, g, b): (u8, u8, u8)) -> f64 {
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    /// WCAG 2 contrast ratio.
    fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        let (hi, lo) = if la.total_cmp(&lb).is_ge() {
            (la, lb)
        } else {
            (lb, la)
        };
        (hi + 0.05) / (lo + 0.05)
    }

    /// The standard xterm 256-colour table, entries 16 and up.
    fn xterm(index: u8) -> (u8, u8, u8) {
        const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
        if index >= 232 {
            let grey = 8 + 10 * (index - 232);
            return (grey, grey, grey);
        }
        let i = usize::from(index - 16);
        (LEVELS[i / 36], LEVELS[(i / 6) % 6], LEVELS[i % 6])
    }

    const DARK_BACKGROUNDS: [(&str, (u8, u8, u8)); 4] = [
        ("black", (0, 0, 0)),
        ("#171717", (0x17, 0x17, 0x17)),
        ("#1E1E1E", (0x1e, 0x1e, 0x1e)),
        ("#282C34", (0x28, 0x2c, 0x34)),
    ];
    const LIGHT_BACKGROUNDS: [(&str, (u8, u8, u8)); 3] = [
        ("white", (255, 255, 255)),
        ("#FDF6E3", (0xfd, 0xf6, 0xe3)),
        ("#EEEEEE", (0xee, 0xee, 0xee)),
    ];

    /// Every role a person reads as text (ordinary + syntax), by name, with its tone.
    fn text_tones(tones: &Tones) -> [(&'static str, Tone); 14] {
        [
            ("ash", tones.ash),
            ("ember", tones.ember),
            ("hot", tones.hot),
            ("cold", tones.cold),
            ("ok", tones.ok),
            ("warn", tones.warn),
            ("error", tones.error),
            ("steel", tones.steel),
            ("keyword", tones.keyword),
            ("type", tones.ty),
            ("string", tones.string),
            ("number", tones.number),
            ("comment", tones.comment),
            ("function", tones.function),
        ]
    }

    type Backgrounds = &'static [(&'static str, (u8, u8, u8))];

    fn all_variants() -> Vec<(String, &'static Tones, Backgrounds)> {
        let mut out = Vec::new();
        for scheme in Scheme::ALL {
            for (theme, bgs) in [
                (Theme::Dark, &DARK_BACKGROUNDS[..]),
                (Theme::Light, &LIGHT_BACKGROUNDS[..]),
            ] {
                let tones = Palette::new(theme, Depth::TrueColor)
                    .with_scheme(scheme)
                    .tones();
                out.push((format!("{}-{}", scheme.word(), theme.word()), tones, bgs));
            }
        }
        out
    }

    #[test]
    fn text_roles_meet_contrast() {
        for (variant, tones, backgrounds) in all_variants() {
            for (role, tone) in text_tones(tones) {
                for (name, bg) in backgrounds {
                    let rgb = contrast(tone.rgb, *bg);
                    assert!(
                        rgb >= 4.5,
                        "{variant} {role} RGB {:?} on {name}: {rgb:.2} is under 4.5:1",
                        tone.rgb
                    );
                    let table = contrast(xterm(tone.indexed), *bg);
                    assert!(
                        table >= 4.5,
                        "{variant} {role} 256-colour {} on {name}: {table:.2} is under 4.5:1",
                        tone.indexed
                    );
                }
            }
        }
    }

    #[test]
    fn surface_tints_keep_all_text_and_syntax_readable() {
        for (variant, tones, _) in all_variants() {
            let s = tones.surfaces;
            let code_roles = [
                ("ash", tones.ash),
                ("steel", tones.steel),
                ("keyword", tones.keyword),
                ("type", tones.ty),
                ("string", tones.string),
                ("number", tones.number),
                ("comment", tones.comment),
                ("function", tones.function),
            ];
            for (role, tone) in code_roles {
                let ratio = contrast(tone.rgb, s.code);
                assert!(
                    ratio >= 4.5,
                    "{variant} {role} on Tint::Code {:?}: {ratio:.2} < 4.5",
                    s.code
                );
            }
            for (name, fg, bg) in [
                ("ok on DiffAdd", tones.ok.rgb, s.diff_add),
                ("ok on DiffAddWord", tones.ok.rgb, s.diff_add_word),
                ("error on DiffDel", tones.error.rgb, s.diff_del),
                ("error on DiffDelWord", tones.error.rgb, s.diff_del_word),
                ("ember on Selected", tones.ember.rgb, s.selected),
                ("ash on Selected", tones.ash.rgb, s.selected),
                ("ember on Badge", tones.ember.rgb, s.badge),
                ("ash on Badge", tones.ash.rgb, s.badge),
                ("steel on Badge", tones.steel.rgb, s.badge),
            ] {
                let ratio = contrast(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{variant} {name} ({fg:?} on {bg:?}): {ratio:.2} < 4.5"
                );
            }
        }
    }

    #[test]
    fn surface_tints_only_paint_at_truecolour_when_enabled() {
        let all_tints = [
            Tint::Code,
            Tint::DiffAdd,
            Tint::DiffAddWord,
            Tint::DiffDel,
            Tint::DiffDelWord,
            Tint::Selected,
            Tint::Badge,
        ];
        for scheme in Scheme::ALL {
            for theme in [Theme::Dark, Theme::Light] {
                let enabled = Palette::new(theme, Depth::TrueColor).with_scheme(scheme);
                for tint in all_tints {
                    assert!(
                        matches!(enabled.tint(tint), Color::Rgb(..)),
                        "{scheme:?} {theme:?} {tint:?} must paint an RGB tint when TrueColor + surfaces=true"
                    );
                }
                let disabled = enabled.with_surfaces(false);
                for tint in all_tints {
                    assert_eq!(
                        disabled.tint(tint),
                        Color::Default,
                        "{scheme:?} {theme:?} {tint:?} must be transparent when surfaces=false"
                    );
                }
                for depth in [Depth::Ansi256, Depth::Ansi16, Depth::NoColor] {
                    let degraded = Palette::new(theme, depth).with_scheme(scheme);
                    for tint in all_tints {
                        assert_eq!(
                            degraded.tint(tint),
                            Color::Default,
                            "{scheme:?} {theme:?} {depth:?} {tint:?} must be transparent outside TrueColor"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn decoration_stays_below_text_and_visible() {
        for (variant, tones, backgrounds) in all_variants() {
            for (name, bg) in backgrounds {
                let faint = contrast(tones.faint.rgb, *bg);
                let ash = contrast(tones.ash.rgb, *bg);
                assert!(
                    (1.8..ash).contains(&faint),
                    "{variant} on {name}: faint ({faint:.2}) must be visible and quieter than ash ({ash:.2})"
                );
            }
        }
    }

    #[test]
    fn the_heat_scale_rests_on_the_ember_and_climbs() {
        for (variant, tones, backgrounds) in all_variants() {
            assert_eq!(
                tones.heat[usize::from(EMBER_HEAT)].rgb,
                tones.ember.rgb,
                "{variant}: the scale's ember step is the accent, so a heated thing settles exactly on it"
            );
            assert_eq!(
                tones.heat[0].rgb, tones.faint.rgb,
                "{variant}: cold iron is the faint tone"
            );
            let (_, bg) = backgrounds[0];
            let rising: Vec<f64> = tones.heat.iter().map(|t| contrast(t.rgb, bg)).collect();
            assert!(
                rising.windows(2).all(|pair| pair[1] > pair[0]),
                "{variant}: each step of heat stands out more than the last: {rising:?}"
            );
        }
        let palette = Palette::new(Theme::Dark, Depth::TrueColor);
        assert_eq!(
            palette.heat(EMBER_HEAT),
            palette.style(Role::Accent),
            "the ember step is the accent's style"
        );
        assert_eq!(
            palette.heat(200),
            palette.heat(6),
            "past the top is white heat"
        );
    }

    #[test]
    fn without_colour_a_role_is_bold_or_underlined_where_it_has_to_be_noticed_and_plain_otherwise()
    {
        let table = [
            (Role::Text, Style::DEFAULT),
            (Role::Dim, Style::DEFAULT),
            (Role::Faint, Style::DEFAULT),
            (Role::Accent, Style::DEFAULT.bold()),
            (Role::Hot, Style::DEFAULT.bold()),
            (Role::Cold, Style::DEFAULT),
            (Role::Ok, Style::DEFAULT),
            (Role::Warn, Style::DEFAULT.bold()),
            (Role::Error, Style::DEFAULT.bold()),
            (Role::Code, Style::DEFAULT),
            (Role::Link, Style::DEFAULT.underline()),
            (Role::Keyword, Style::DEFAULT.bold()),
            (Role::Type, Style::DEFAULT),
            (Role::String, Style::DEFAULT),
            (Role::Number, Style::DEFAULT),
            (Role::Comment, Style::DEFAULT.italic()),
            (Role::Function, Style::DEFAULT),
        ];
        for theme in [Theme::Dark, Theme::Light] {
            let palette = Palette::new(theme, Depth::NoColor);
            for (role, expected) in table {
                assert_eq!(
                    palette.style(role),
                    expected,
                    "{theme:?} {role:?}: no colour, and the mark the table gives it"
                );
            }
            let neutral = palette.heat(0);
            assert_eq!(
                neutral,
                Style::DEFAULT,
                "{theme:?}: the heat scale is neutral"
            );
            for level in 0..=u8::try_from(HEAT_LEVELS).unwrap_or(u8::MAX) {
                assert_eq!(
                    palette.heat(level),
                    neutral,
                    "{theme:?}: heat {level} is the same one style; the glyph is what changes"
                );
            }
        }
    }

    #[test]
    fn parse_theme_and_apply_name_handle_all_schemes_and_modes() {
        assert_eq!(parse_theme("dark"), Some((Theme::Dark, Scheme::Forge)));
        assert_eq!(parse_theme("light"), Some((Theme::Light, Scheme::Forge)));
        assert_eq!(
            parse_theme("tokyo-night"),
            Some((Theme::Dark, Scheme::TokyoNight))
        );
        assert_eq!(
            parse_theme("tokyo-day"),
            Some((Theme::Light, Scheme::TokyoNight))
        );
        assert_eq!(
            parse_theme("catppuccin-latte"),
            Some((Theme::Light, Scheme::Catppuccin))
        );
        assert_eq!(
            parse_theme("rose-pine-dawn"),
            Some((Theme::Light, Scheme::RosePine))
        );
        assert_eq!(
            parse_theme("mono-light"),
            Some((Theme::Light, Scheme::Mono))
        );
        assert_eq!(parse_theme("pink"), None);

        let base = Palette::new(Theme::Light, Depth::TrueColor);
        let switched = base.apply_name("tokyo-night").expect("scheme keeps light");
        assert_eq!(switched.theme(), Theme::Light);
        assert_eq!(switched.scheme(), Scheme::TokyoNight);
        let dark = switched.apply_name("dark").expect("dark keeps scheme");
        assert_eq!(dark.theme(), Theme::Dark);
        assert_eq!(dark.scheme(), Scheme::TokyoNight);
    }

    #[test]
    fn a_breath_rises_and_falls() {
        let levels: Vec<u8> = (0..8).map(|tick| breath(tick, 8, 2, 6)).collect();
        assert_eq!(
            levels,
            [2, 3, 4, 5, 6, 5, 4, 3],
            "low to high in half a breath and back"
        );
    }

    /// The palette table for the report: `cargo test -p tongs-tui palette_table -- --ignored --nocapture`.
    #[test]
    #[ignore = "prints the contrast table; run by hand"]
    fn palette_table() {
        for (variant, tones, backgrounds) in all_variants() {
            println!("{variant}");
            for (role, tone) in text_tones(tones)
                .into_iter()
                .chain([("faint", tones.faint)])
            {
                let (r, g, b) = tone.rgb;
                let worst = backgrounds
                    .iter()
                    .map(|(name, bg)| (contrast(tone.rgb, *bg), *name))
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .unwrap();
                let worst256 = backgrounds
                    .iter()
                    .map(|(_, bg)| contrast(xterm(tone.indexed), *bg))
                    .min_by(f64::total_cmp)
                    .unwrap();
                println!(
                    "| {role} | #{r:02X}{g:02X}{b:02X} | {:.2} ({}) | {} | {worst256:.2} | {} |",
                    worst.0, worst.1, tone.indexed, tone.ansi
                );
            }
        }
    }
}
