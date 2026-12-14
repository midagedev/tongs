use tongs_tui::{Line, Style};

use crate::printed::inert;

// PIN(2026-12-12): the width of a terminal that has not been resized: the report is read in the window the command was
// typed in.
pub(crate) const WIDTH: usize = 80;

const WIDTH_U16: u16 = 80;

pub(crate) struct Row {
    pub(crate) label: String,
    pub(crate) value: String,
}

impl Row {
    pub(crate) fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Table {
    pub(crate) rows: Vec<Row>,
    pub(crate) notes: Vec<String>,
}

impl Table {
    pub(crate) fn row(&mut self, label: impl Into<String>, value: impl Into<String>) {
        self.rows.push(Row::new(label, value));
    }

    pub(crate) fn note(&mut self, count: usize, what: &str) {
        if count > 0 {
            self.notes.push(format!("{count} {what}"));
        }
    }
}

pub(crate) enum Body {
    Table(Table),
    Trouble(String),
}

pub(crate) struct Section {
    pub(crate) heading: Option<String>,
    pub(crate) body: Body,
}

impl Section {
    pub(crate) fn tabled(heading: impl Into<String>, body: Result<Table, String>) -> Self {
        Self {
            heading: Some(heading.into()),
            body: match body {
                Ok(table) => Body::Table(table),
                Err(trouble) => Body::Trouble(trouble),
            },
        }
    }

    pub(crate) const fn plain(heading: Option<String>, table: Table) -> Self {
        Self {
            heading,
            body: Body::Table(table),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Layout {
    Cut { indent: usize, gap: usize },
    Wrap { label_width: usize },
}

struct Atom {
    glue: &'static str,
    text: String,
}

#[derive(Default)]
pub(crate) struct Sheet {
    lines: Vec<String>,
}

impl Sheet {
    pub(crate) fn cut_line(&mut self, text: &str) {
        let safe = inert(text);
        self.lines.push(
            Line::styled(&safe, Style::DEFAULT)
                .truncated(WIDTH_U16)
                .plain(),
        );
    }

    pub(crate) fn blank(&mut self) {
        self.lines.push(String::new());
    }

    pub(crate) fn wrapped(&mut self, first: &str, indent: usize, text: &str) {
        let atoms: Vec<Atom> = inert(text)
            .split_whitespace()
            .map(|word| Atom {
                glue: " ",
                text: word.to_owned(),
            })
            .collect();
        self.wrap_atoms(first, indent, &atoms);
    }

    pub(crate) fn wrapped_parts(&mut self, first: &str, indent: usize, parts: &[String]) {
        const JOIN: &str = " · ";
        let mut atoms = Vec::new();
        for part in parts {
            let part = inert(part);
            let words: Vec<&str> = part.split_whitespace().collect();
            let whole = words.join(" ");
            if whole.chars().count() + indent.max(first.chars().count()) <= WIDTH {
                atoms.push(Atom {
                    glue: JOIN,
                    text: whole,
                });
                continue;
            }
            for (n, word) in words.iter().enumerate() {
                atoms.push(Atom {
                    glue: if n == 0 { JOIN } else { " " },
                    text: (*word).to_owned(),
                });
            }
        }
        self.wrap_atoms(first, indent, &atoms);
    }

    fn wrap_atoms(&mut self, first: &str, indent: usize, atoms: &[Atom]) {
        let mut line = first.to_owned();
        let mut empty = true;
        for atom in atoms {
            let width = line.chars().count()
                + if empty { 0 } else { atom.glue.chars().count() }
                + atom.text.chars().count();
            if !empty && width > WIDTH {
                self.lines.push(line);
                line = " ".repeat(indent);
                empty = true;
            }
            if !empty {
                line.push_str(atom.glue);
            }
            line.push_str(&atom.text);
            empty = false;
        }
        self.lines.push(line);
    }

    #[inline(never)]
    pub(crate) fn section(&mut self, section: &Section, layout: Layout) {
        if let Some(heading) = &section.heading {
            match layout {
                Layout::Cut { .. } => self.cut_line(heading),
                Layout::Wrap { .. } => self.lines.push(inert(heading).into_owned()),
            }
        }
        match (&section.body, layout) {
            (Body::Trouble(trouble), Layout::Cut { indent, .. }) => {
                self.cut_line(&format!("{}{trouble}", " ".repeat(indent)));
            }
            (Body::Trouble(trouble), Layout::Wrap { label_width }) => {
                self.wrapped(&" ".repeat(label_width), label_width, trouble);
            }
            (Body::Table(table), Layout::Cut { indent, gap }) => {
                let rows: Vec<(String, &str)> = table
                    .rows
                    .iter()
                    .map(|row| (inert(&row.label).into_owned(), row.value.as_str()))
                    .collect();
                let widest = rows
                    .iter()
                    .map(|(label, _)| Line::styled(label, Style::DEFAULT).width())
                    .max()
                    .unwrap_or(0);
                let lead = " ".repeat(indent);
                let between = " ".repeat(gap);
                for (label, value) in &rows {
                    let pad = widest.saturating_sub(Line::styled(label, Style::DEFAULT).width());
                    self.cut_line(&format!(
                        "{lead}{label}{}{between}{value}",
                        " ".repeat(usize::from(pad))
                    ));
                }
                for note in &table.notes {
                    self.cut_line(&format!("{lead}{note}"));
                }
            }
            (Body::Table(table), Layout::Wrap { label_width }) => {
                for row in &table.rows {
                    let pad = label_width.saturating_sub(row.label.chars().count());
                    let first = format!("{}{}", row.label, " ".repeat(pad));
                    self.wrapped(&first, label_width, &row.value);
                }
                for note in &table.notes {
                    self.wrapped("", label_width, note);
                }
            }
        }
    }

    pub(crate) fn finish(self) -> String {
        let mut text = self.lines.join("\n");
        text.push('\n');
        text
    }
}
