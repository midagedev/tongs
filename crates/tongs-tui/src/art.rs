//! Cell art: a drawing as rows of glyphs beside rows of inks, cell for cell, the form the design sheet gives
//! its drawings in. The opening's drawings (Gleed and the wordmark) are written this way, so each can be set against
//! the sheet row for row; Gleed's sheet is embedded in `gleed/tests.rs`.
//!
//! A row of glyphs says what each cell shows; the row of inks under the same index says how. A blank ink is a cell where
//! nothing is drawn, whatever the glyph row holds there. Every glyph a drawing uses is one cell wide in every terminal
//! (East Asian Width N or Na): the quadrant blocks `▖▗▘▝▚▞▙▛▜▟`, the right half block `▐`, the light shade `░` and the
//! heavy half lines `╸╺` (a test walks them). A cell that is filled whole is drawn as a blank glyph in reverse video,
//! because no narrow glyph fills a cell, and a cell filled on its left half as the right half block in reverse.

use crate::style::{Attrs, EMBER_HEAT, Palette, Style};

/// How one cell of a drawing is inked. The letters are the sheet's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ink {
    /// `e`: the glyph in the ember.
    Ember,
    /// `E`: the ember in reverse video: the cell is filled with the ember and the glyph is cut out of it.
    EmberCut,
    /// `f`: the glyph in the terminal's own foreground.
    Plain,
    /// `F`: the terminal's foreground in reverse video: the cell is filled and the glyph is cut out of it.
    PlainCut,
}

impl Ink {
    /// The ink a letter of an ink row names: `None` for a blank (nothing is drawn there), and for any letter that is
    /// not `e`, `E`, `f` or `F`, which no drawing holds (a test reads every row).
    pub(crate) const fn of(letter: char) -> Option<Ink> {
        match letter {
            'e' => Some(Ink::Ember),
            'E' => Some(Ink::EmberCut),
            'f' => Some(Ink::Plain),
            'F' => Some(Ink::PlainCut),
            _ => None,
        }
    }

    /// The style of the ink. A cut ink is the same colour in reverse video at every depth, so the shape reads the same
    /// with no colour at all: reverse video is an attribute, which a terminal without colour still draws.
    pub(crate) fn style(self, palette: Palette) -> Style {
        let ember = palette.heat(EMBER_HEAT);
        match self {
            Ink::Ember => ember,
            Ink::EmberCut => ember.add(Attrs::REVERSE),
            Ink::Plain => Style::DEFAULT,
            Ink::PlainCut => Style::DEFAULT.add(Attrs::REVERSE),
        }
    }
}

/// One cell of a drawing that is drawn: where it is in the drawing, and what shows there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Drawn {
    /// The row, from the top of the drawing.
    pub(crate) row: usize,
    /// The column, from its left edge.
    pub(crate) col: usize,
    /// The glyph; a blank one is a cell filled by its ink's reverse video.
    pub(crate) glyph: char,
    /// How it is inked.
    pub(crate) ink: Ink,
}

/// A drawing of `R` rows: glyph rows and the ink rows that go with them.
#[derive(Debug)]
pub(crate) struct Art<const R: usize> {
    /// What each cell shows.
    pub(crate) glyphs: [&'static str; R],
    /// How each cell is inked; a row is as long as its glyph row.
    pub(crate) inks: [&'static str; R],
}

impl<const R: usize> Art<R> {
    /// A drawing of these rows.
    pub(crate) const fn new(glyphs: [&'static str; R], inks: [&'static str; R]) -> Art<R> {
        Art { glyphs, inks }
    }

    /// The cells that are drawn, row by row and left to right.
    pub(crate) fn drawn(&self) -> Vec<Drawn> {
        let mut cells = Vec::new();
        for (row, (glyphs, inks)) in self.glyphs.iter().zip(self.inks.iter()).enumerate() {
            for (col, (glyph, letter)) in glyphs.chars().zip(inks.chars()).enumerate() {
                if let Some(ink) = Ink::of(letter) {
                    cells.push(Drawn {
                        row,
                        col,
                        glyph,
                        ink,
                    });
                }
            }
        }
        cells
    }

    /// The columns of the drawing's box: the length of its first glyph row.
    pub(crate) fn width(&self) -> usize {
        self.glyphs.first().map_or(0, |row| row.chars().count())
    }
}
