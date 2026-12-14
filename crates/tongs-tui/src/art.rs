use crate::style::{Attrs, EMBER_HEAT, Palette, Style};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ink {
    Ember,
    EmberCut,
    Plain,
    PlainCut,
}

impl Ink {
    pub(crate) const fn of(letter: char) -> Option<Ink> {
        match letter {
            'e' => Some(Ink::Ember),
            'E' => Some(Ink::EmberCut),
            'f' => Some(Ink::Plain),
            'F' => Some(Ink::PlainCut),
            _ => None,
        }
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Drawn {
    pub(crate) row: usize,
    pub(crate) col: usize,
    pub(crate) glyph: char,
    pub(crate) ink: Ink,
}

#[derive(Debug)]
pub(crate) struct Art<const R: usize> {
    pub(crate) glyphs: [&'static str; R],
    pub(crate) inks: [&'static str; R],
}

impl<const R: usize> Art<R> {
    pub(crate) const fn new(glyphs: [&'static str; R], inks: [&'static str; R]) -> Art<R> {
        Art { glyphs, inks }
    }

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

    pub(crate) fn width(&self) -> usize {
        self.glyphs.first().map_or(0, |row| row.chars().count())
    }
}
