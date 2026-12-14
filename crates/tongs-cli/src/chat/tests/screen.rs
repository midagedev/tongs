use std::num::NonZeroU16;

pub(crate) struct Screen {
    parser: vt100::Parser,
    cols: u16,
    rows: u16,
}

fn nonzero(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

impl Screen {
    pub(crate) fn new(cols: u16, rows: u16) -> Self {
        Self {
            parser: vt100::Parser::new(nonzero(rows), nonzero(cols), 5000),
            cols,
            rows,
        }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub(crate) fn lines(&mut self) -> Vec<String> {
        let back = self.parser.screen().scrollback_len();
        let mut lines = Vec::new();
        for up in (1..=back).rev() {
            self.parser.screen_mut().set_scrollback(up);
            let row = self
                .parser
                .screen()
                .rows(0, self.cols)
                .next()
                .unwrap_or_default();
            lines.push(row.trim_end().to_owned());
        }
        self.parser.screen_mut().set_scrollback(0);
        lines.extend(
            self.parser
                .screen()
                .rows(0, self.cols)
                .take(usize::from(self.rows))
                .map(|row| row.trim_end().to_owned()),
        );
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    pub(crate) fn text(&mut self) -> String {
        self.lines().join("\n")
    }
}
