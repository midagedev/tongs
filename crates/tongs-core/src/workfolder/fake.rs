use std::collections::BTreeMap;
use std::io;

use super::lexical::Lexical;
use super::walk::{Kind, Probe, ProbeError};

#[derive(Clone, Copy)]
pub(super) enum Entry {
    Dir,
    File,
    Link(&'static str),
}

pub(super) struct Fake {
    entries: BTreeMap<String, Entry>,
    fold: bool,
}

impl Fake {
    pub(super) fn sensitive(entries: &[(&str, Entry)]) -> Self {
        Self::with(entries, false)
    }

    pub(super) fn insensitive(entries: &[(&str, Entry)]) -> Self {
        Self::with(entries, true)
    }

    fn with(entries: &[(&str, Entry)], fold: bool) -> Self {
        let key = |path: &str| {
            if fold {
                path.to_lowercase()
            } else {
                path.to_owned()
            }
        };
        Self {
            entries: entries
                .iter()
                .map(|(path, entry)| (key(path), *entry))
                .collect(),
            fold,
        }
    }

    fn key(&self, at: &Lexical) -> String {
        let text = at.render();
        if self.fold { text.to_lowercase() } else { text }
    }
}

impl Probe for Fake {
    fn kind(&self, at: &Lexical) -> Result<Kind, ProbeError> {
        Ok(match self.entries.get(&self.key(at)) {
            None => Kind::Missing,
            Some(Entry::Dir) => Kind::Dir,
            Some(Entry::File) => Kind::File,
            Some(Entry::Link(_)) => Kind::Link,
        })
    }

    fn read_link(&self, at: &Lexical) -> Result<String, ProbeError> {
        match self.entries.get(&self.key(at)) {
            Some(Entry::Link(target)) => Ok((*target).to_owned()),
            _ => Err(ProbeError {
                kind: io::ErrorKind::InvalidInput,
                at: at.render(),
            }),
        }
    }

    fn canonical(&self, at: &Lexical) -> Result<Lexical, ProbeError> {
        Ok(at.clone())
    }
}
