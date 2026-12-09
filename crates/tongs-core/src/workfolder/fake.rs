//! An in-memory file system for the pure resolver's tests: a map from a rendered path to what is there.

use std::collections::BTreeMap;
use std::io;

use super::lexical::Lexical;
use super::walk::{Kind, Probe, ProbeError};

/// What a name is in the fake.
#[derive(Clone, Copy)]
pub(super) enum Entry {
    Dir,
    File,
    Link(&'static str),
}

/// A fake volume: rendered path to entry, compared without letter case when `fold` is set.
pub(super) struct Fake {
    entries: BTreeMap<String, Entry>,
    fold: bool,
}

impl Fake {
    /// A case-sensitive volume holding `entries`.
    pub(super) fn sensitive(entries: &[(&str, Entry)]) -> Self {
        Self::with(entries, false)
    }

    /// A volume that ignores letter case (Windows, macOS) holding `entries`.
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
