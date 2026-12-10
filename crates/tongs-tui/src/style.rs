//! Colours, attributes and the palette: what a role looks like on a dark or a light terminal.
//!
//! There is no background colour anywhere in this module, by construction: a [`Style`] holds a foreground and
//! attributes only, so no screen can paint a background (design §11.4). Body text is the terminal's own foreground.
//!
//! # The forge palette
//!
//! One signature hue and one counterweight. **Ember** (orange) is tongs itself: the prompt mark, the active path, what
//! the engine kept warm. **Steel** (a cool blue) is code, and **cold** (a greyer steel) is what had to be read again.
//! Everything secondary is **ash**, a warm grey; rules and tree guides are **faint**, a decoration a step below text.
//! Green, red and amber keep their usual meanings and nothing else.
//!
//! Motion uses the blacksmith's **heat scale**: cold iron, dull red, cherry, orange, ember, yellow, white heat
//! ([`Palette::heat`]). The ember spinner breathes along it, a header word heats into place, the reuse meter fills with
//! a white-hot edge. Heat is colour only: the glyphs of a screen never depend on the palette.
//!
//! At [`Depth::TrueColor`] every role is RGB, chosen so that each text role has a contrast of at least 4.5:1 against
//! black, `#171717`, `#1E1E1E` and `#282C34` (dark) and against white, `#FDF6E3` and `#EEEEEE` (light); the 256-colour
//! fallbacks are checked against the same backgrounds with the standard table. The test `text_roles_meet_contrast`
//! computes it. At [`Depth::Ansi16`] the terminal's theme owns the colours, so secondary text is SGR faint and the
//! rest are ANSI entries the theme already adapts.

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
}

/// A role-to-style table for one theme and one colour depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    theme: Theme,
    depth: Depth,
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
        rgb: (
            ((rgb >> 16) & 0xff) as u8,
            ((rgb >> 8) & 0xff) as u8,
            (rgb & 0xff) as u8,
        ),
        indexed,
        ansi,
    }
}

/// The tones of one theme, by role. The ANSI entry of `ash` and `faint` is unused: at 16 colours they are SGR faint.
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
    /// The heat scale, cold iron to white heat; index 4 is the ember itself.
    heat: [Tone; HEAT_LEVELS],
}

/// The steps of the heat scale ([`Palette::heat`]).
pub(crate) const HEAT_LEVELS: usize = 7;
/// The step of the heat scale that is the ember (the accent at rest).
pub(crate) const EMBER_HEAT: u8 = 4;

// PIN(2026-12-09): contrast computed by `text_roles_meet_contrast` (design value: >= 4.5:1, spec tongs19).
const DARK: Tones = Tones {
    ash: tone(0xA3_9D_96, 247, 7),
    faint: tone(0x5E_58_53, 240, 8),
    ember: tone(0xFF_8F_40, 208, 11),
    hot: tone(0xFF_D4_93, 222, 11),
    cold: tone(0x94_A8_BF, 109, 6),
    ok: tone(0x8C_C6_6E, 113, 2),
    warn: tone(0xE9_C4_6A, 185, 3),
    error: tone(0xFF_7B_72, 203, 1),
    steel: tone(0x82_AE_DB, 110, 6),
    heat: [
        tone(0x5E_58_53, 240, 8),
        tone(0xA0_40_2A, 124, 1),
        tone(0xC2_41_2A, 160, 1),
        tone(0xE8_62_2C, 166, 3),
        tone(0xFF_8F_40, 208, 11),
        tone(0xFF_C4_6B, 215, 11),
        tone(0xFF_EB_C8, 230, 15),
    ],
};

// PIN(2026-12-09): as DARK, against the light backgrounds.
const LIGHT: Tones = Tones {
    ash: tone(0x6B_65_5F, 241, 8),
    faint: tone(0xA8_A0_98, 247, 7),
    ember: tone(0xB0_45_00, 94, 3),
    hot: tone(0x8A_2E_00, 88, 1),
    cold: tone(0x4A_65_80, 60, 4),
    ok: tone(0x35_6E_24, 22, 2),
    warn: tone(0x8A_5A_00, 58, 3),
    error: tone(0xB3_26_1E, 124, 1),
    steel: tone(0x2F_67_97, 24, 4),
    heat: [
        tone(0xA8_A0_98, 247, 7),
        tone(0xC4_7A_5E, 173, 3),
        tone(0xC2_5E_35, 166, 3),
        tone(0xBA_52_1A, 130, 3),
        tone(0xB0_45_00, 94, 3),
        tone(0x9C_3A_00, 94, 1),
        tone(0x8A_2E_00, 88, 1),
    ],
};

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

    const fn tones(self) -> &'static Tones {
        match self.theme {
            Theme::Dark => &DARK,
            Theme::Light => &LIGHT,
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
    /// person has to act on or has to notice (the prompt, a key to press, a wait for the person, a failure) and
    /// underline for a link. The rest is told apart by its glyph and its words, which every screen already carries.
    const fn marked(role: Role) -> Style {
        match role {
            Role::Text | Role::Dim | Role::Faint | Role::Cold | Role::Ok | Role::Code => {
                Style::DEFAULT
            }
            Role::Accent | Role::Hot | Role::Warn | Role::Error => Style::DEFAULT.bold(),
            Role::Link => Style::DEFAULT.underline(),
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
        }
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

    /// The roles a person reads as text, by name, with their tone.
    fn text_tones(tones: &Tones) -> [(&'static str, Tone); 8] {
        [
            ("ash", tones.ash),
            ("ember", tones.ember),
            ("hot", tones.hot),
            ("cold", tones.cold),
            ("ok", tones.ok),
            ("warn", tones.warn),
            ("error", tones.error),
            ("steel", tones.steel),
        ]
    }

    type Backgrounds = &'static [(&'static str, (u8, u8, u8))];

    fn themes() -> [(&'static str, &'static Tones, Backgrounds); 2] {
        [
            ("dark", &DARK, &DARK_BACKGROUNDS),
            ("light", &LIGHT, &LIGHT_BACKGROUNDS),
        ]
    }

    #[test]
    fn text_roles_meet_contrast() {
        for (theme, tones, backgrounds) in themes() {
            for (role, tone) in text_tones(tones) {
                for (name, bg) in backgrounds {
                    let rgb = contrast(tone.rgb, *bg);
                    assert!(
                        rgb >= 4.5,
                        "{theme} {role} RGB {:?} on {name}: {rgb:.2} is under 4.5:1",
                        tone.rgb
                    );
                    let table = contrast(xterm(tone.indexed), *bg);
                    assert!(
                        table >= 4.5,
                        "{theme} {role} 256-colour {} on {name}: {table:.2} is under 4.5:1",
                        tone.indexed
                    );
                }
            }
        }
    }

    #[test]
    fn decoration_stays_below_text_and_visible() {
        for (theme, tones, backgrounds) in themes() {
            for (name, bg) in backgrounds {
                let faint = contrast(tones.faint.rgb, *bg);
                let ash = contrast(tones.ash.rgb, *bg);
                assert!(
                    (1.8..ash).contains(&faint),
                    "{theme} on {name}: faint ({faint:.2}) must be visible and quieter than ash ({ash:.2})"
                );
            }
        }
    }

    #[test]
    fn the_heat_scale_rests_on_the_ember_and_climbs() {
        for (theme, tones, backgrounds) in themes() {
            assert_eq!(
                tones.heat[usize::from(EMBER_HEAT)].rgb,
                tones.ember.rgb,
                "{theme}: the scale's ember step is the accent, so a heated thing settles exactly on it"
            );
            assert_eq!(
                tones.heat[0].rgb, tones.faint.rgb,
                "{theme}: cold iron is the faint tone"
            );
            let (_, bg) = backgrounds[0];
            let rising: Vec<f64> = tones.heat.iter().map(|t| contrast(t.rgb, bg)).collect();
            assert!(
                rising.windows(2).all(|pair| pair[1] > pair[0]),
                "{theme}: each step of heat stands out more than the last: {rising:?}"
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
        for (theme, tones, backgrounds) in themes() {
            println!("{theme}");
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
