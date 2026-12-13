//! The state's side of the two aids to the composer: the `@` file mention ([`crate::mention`]) and the search through the
//! prompt history (Ctrl-R, [`crate::composer`]). Both are read off the composer after every message that can change it;
//! neither adds a phase the mode does not know: they are a function of the composer's text, its caret and who has the
//! keys.

use std::mem;

use super::{Mode, State};
use crate::composer::Began;
use crate::event::FileListing;
use crate::mention::{
    Arrival, Ask, FileList, Fresh, Landed, Mention, Row, Step, Word, popup_rows, written,
};
use crate::msg::{Effect, Key, KeyCode};
use crate::text::Line;

impl State {
    /// Whether the composer is the one taking keys and is not showing a search: the only time a mention is open.
    fn mention_allowed(&self) -> bool {
        !self.holds_keys() && !self.lent.is_out() && !self.composer.is_searching()
    }

    /// The mention follows the composer: the word at the caret opens, narrows, closes or moves it, and a mention that is
    /// new asks the host for the files ([`Effect::ListFiles`]) unless a walk is already out.
    pub(super) fn follow_mention(&mut self) -> Vec<Effect> {
        let now = if self.mention_allowed() {
            Word::at(self.composer.text(), self.composer.caret_byte())
        } else {
            None
        };
        let (mention, fresh) = mem::take(&mut self.mention).follow(now, &self.files);
        self.mention = mention;
        match fresh {
            Fresh::No => Vec::new(),
            Fresh::Yes => {
                let (files, ask) = mem::take(&mut self.files).asked();
                self.files = files;
                match ask {
                    Ask::Walk => vec![Effect::ListFiles],
                    Ask::Waiting => Vec::new(),
                }
            }
        }
    }

    /// The host's walk ended. A list equal to the one shown changes nothing; another list makes the matches again, with
    /// the pick kept on the path it was on when that path is still among them ([`Mention::relisted`]).
    pub(super) fn files_arrived(&mut self, arrival: Arrival) {
        let (files, landed) = mem::take(&mut self.files).arrived(arrival);
        self.files = files;
        match landed {
            Landed::Stray | Landed::Same => {}
            Landed::Changed => self.mention = mem::take(&mut self.mention).relisted(&self.files),
        }
    }

    /// What the mention would write into the composer if Tab came now, and from where: `None` when no match is picked or
    /// the word already is what would be written.
    fn mention_inserts(&self) -> Option<(usize, String)> {
        let Mention::Open { word, picked, hits } = &self.mention else {
            return None;
        };
        let path = hits.get(*picked)?;
        let text = written(path);
        (text != word.typed()).then(|| (word.start(), text.into_owned()))
    }

    /// A key the open mention takes, or `None` when it is the composer's.
    ///
    /// - Tab writes the picked path where the word was, when there is one to write (else it is what it was). Enter is
    ///   never taken: it sends what the composer shows, whatever the row offers.
    /// - Ctrl-N and Ctrl-P move the pick.
    /// - Esc closes the row, leaving the text, while no turn runs; a turn that runs keeps Esc as its stop.
    pub(super) fn mention_key(&mut self, key: Key) -> Option<Vec<Effect>> {
        let Mention::Open { hits, .. } = &self.mention else {
            return None;
        };
        let multi = hits.len() > 1 && !self.composer.text().contains('\n');
        let ctrl = key.mods.ctrl && !key.mods.alt && !key.mods.shift;
        let plain = !key.mods.ctrl && !key.mods.alt && !key.mods.shift;
        if plain_tab(key) {
            let (start, text) = self.mention_inserts()?;
            let caret = self.composer.caret_byte();
            self.composer.replace(start, caret, &text);
            Some(Vec::new())
        } else if (ctrl && key.code == KeyCode::Char('n'))
            || (plain && key.code == KeyCode::Down && multi)
        {
            Some(self.mention_step(Step::Next))
        } else if (ctrl && key.code == KeyCode::Char('p'))
            || (plain && key.code == KeyCode::Up && multi)
        {
            Some(self.mention_step(Step::Previous))
        } else if key.code == KeyCode::Esc
            && !key.mods.ctrl
            && matches!(self.mode, Mode::Idle { .. })
        {
            self.mention = mem::take(&mut self.mention).dismissed();
            Some(Vec::new())
        } else {
            None
        }
    }

    /// Ctrl-N, Ctrl-P: the pick moves; the bell when the row has no match to move among.
    fn mention_step(&mut self, step: Step) -> Vec<Effect> {
        let of = match &self.mention {
            Mention::Open { hits, .. } => hits.len(),
            Mention::Shut | Mention::Dismissed(_) => 0,
        };
        if of == 0 {
            return vec![Effect::Bell];
        }
        self.mention = mem::take(&mut self.mention).stepped(step);
        Vec::new()
    }

    /// What the hint row says while a mention is open, `None` while none is.
    pub(crate) fn mention_row(&self) -> Option<Row<'_>> {
        match &self.mention {
            Mention::Open { word, picked, hits } => Some(Row::of(&self.files, word, *picked, hits)),
            Mention::Shut | Mention::Dismissed(_) => None,
        }
    }

    /// Number of matches offered by an open `@` mention popup (0 when closed, walking, failed, or empty).
    pub(crate) fn mention_popup_count(&self) -> usize {
        if self.files.list().is_none() {
            return 0;
        }
        match &self.mention {
            Mention::Open { hits, .. } => hits.len(),
            Mention::Shut | Mention::Dismissed(_) => 0,
        }
    }

    /// Renders up to `budget` rows of the inline `@` mention popup.
    pub(crate) fn mention_popup(&self, budget: usize, width: u16) -> Vec<Line> {
        match &self.mention {
            Mention::Open { word, picked, hits } => popup_rows(
                &self.files,
                word,
                *picked,
                hits,
                budget,
                width,
                self.palette,
            ),
            Mention::Shut | Mention::Dismissed(_) => Vec::new(),
        }
    }

    /// The host's walk of the work folder ended with `listing`.
    pub(super) fn files_listed(&mut self, listing: FileListing) {
        self.files_arrived(Arrival::Listed(FileList::vetted(listing)));
    }

    /// The host read the project's earlier prompts: they are the composer's oldest history. The key that found none to
    /// recall while the read was out is not applied now ([`Earlier::Awaited`]).
    pub(super) fn history_read(&mut self, entries: Vec<String>) {
        self.composer.preload(entries);
        self.earlier = self.earlier.read();
    }

    /// Ctrl-R: a search through the history opens, or the bell says there is none to search (or the row says the earlier
    /// prompts are still being read).
    pub(super) fn begin_search(&mut self) -> Vec<Effect> {
        match self.composer.begin_search() {
            Began::Searching => Vec::new(),
            // While the earlier prompts are being read the row says so; the bell is for a history that is empty.
            Began::NothingToSearch if self.earlier.is_reading() => {
                self.earlier = self.earlier.asked();
                Vec::new()
            }
            Began::NothingToSearch => vec![Effect::Bell],
        }
    }

    /// Whether the hint row says that the earlier prompts are being read (a key found nothing to recall while the read
    /// was out).
    pub(crate) fn earlier_awaited(&self) -> bool {
        self.earlier.is_awaited()
    }

    /// A key while a search is open: the search takes it ([`crate::composer::Composer::search_key`]).
    pub(super) fn search_key(&mut self, key: Key) -> Vec<Effect> {
        self.composer.search_key(key);
        Vec::new()
    }
}

/// Tab with no modifier: the one key that writes a mention's path.
fn plain_tab(key: Key) -> bool {
    key.code == KeyCode::Tab && !key.mods.ctrl && !key.mods.alt && !key.mods.shift
}
