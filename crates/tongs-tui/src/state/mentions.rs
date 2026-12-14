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
    fn mention_allowed(&self) -> bool {
        !self.holds_keys() && !self.lent.is_out() && !self.composer.is_searching()
    }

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

    pub(super) fn files_arrived(&mut self, arrival: Arrival) {
        let (files, landed) = mem::take(&mut self.files).arrived(arrival);
        self.files = files;
        match landed {
            Landed::Stray | Landed::Same => {}
            Landed::Changed => self.mention = mem::take(&mut self.mention).relisted(&self.files),
        }
    }

    fn mention_inserts(&self) -> Option<(usize, String)> {
        let Mention::Open { word, picked, hits } = &self.mention else {
            return None;
        };
        let path = hits.get(*picked)?;
        let text = written(path);
        (text != word.typed()).then(|| (word.start(), text.into_owned()))
    }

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

    pub(crate) fn mention_row(&self) -> Option<Row<'_>> {
        match &self.mention {
            Mention::Open { word, picked, hits } => Some(Row::of(&self.files, word, *picked, hits)),
            Mention::Shut | Mention::Dismissed(_) => None,
        }
    }

    pub(crate) fn mention_popup_count(&self) -> usize {
        if self.files.list().is_none() {
            return 0;
        }
        match &self.mention {
            Mention::Open { hits, .. } => hits.len(),
            Mention::Shut | Mention::Dismissed(_) => 0,
        }
    }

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

    pub(super) fn files_listed(&mut self, listing: FileListing) {
        self.files_arrived(Arrival::Listed(FileList::vetted(listing)));
    }

    pub(super) fn history_read(&mut self, entries: Vec<String>) {
        self.composer.preload(entries);
        self.earlier = self.earlier.read();
    }

    pub(super) fn begin_search(&mut self) -> Vec<Effect> {
        match self.composer.begin_search() {
            Began::Searching => Vec::new(),
            Began::NothingToSearch if self.earlier.is_reading() => {
                self.earlier = self.earlier.asked();
                Vec::new()
            }
            Began::NothingToSearch => vec![Effect::Bell],
        }
    }

    pub(crate) fn earlier_awaited(&self) -> bool {
        self.earlier.is_awaited()
    }

    pub(super) fn search_key(&mut self, key: Key) -> Vec<Effect> {
        self.composer.search_key(key);
        Vec::new()
    }
}

fn plain_tab(key: Key) -> bool {
    key.code == KeyCode::Tab && !key.mods.ctrl && !key.mods.alt && !key.mods.shift
}
