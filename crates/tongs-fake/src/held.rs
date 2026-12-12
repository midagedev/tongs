//! The sequence the server holds: the last prompt it read and as much of its answer as it has sent.

use std::mem;
use std::sync::Arc;
use std::vec;

use crate::answer::{Answer, Piece};
use crate::config::Config;
use crate::units::{Prompt, Tokens, Unit};

/// The counts of one request: its prompt, and the part of it the server held already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Measured {
    /// The whole prompt, as the server processed it.
    pub(crate) prompt: Tokens,
    /// The leading part of it the server did not read again.
    pub(crate) cached: Tokens,
}

/// How far a delivered frame takes the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Progress {
    /// The frame says nothing of the answer: the role chunk, a usage chunk, an error.
    Nothing,
    /// The frame carries one more delta of the answer.
    Delta,
    /// The frame ends the answer: its finish chunk, or a whole non-stream body.
    Finished,
}

/// The answer the held sequence ends in, as far as the server sent it. One value says how far, and each state holds
/// what exists in it: a stream that has not begun has all its deltas to send, one that has begun holds the deltas it
/// sent and those still to send, and a finished answer is the whole answer.
#[derive(Debug)]
enum Sent {
    /// No delta went out and the finish did not. `pieces` are the deltas its stream sends, in order.
    Unsent {
        answer: Arc<Answer>,
        pieces: vec::IntoIter<Piece>,
    },
    /// At least one delta went out and the finish did not: a client that leaves now has `said`. `unsent` are the
    /// deltas not sent yet, none once the stream ended without its finish (cut, stalled or in error).
    Streaming {
        answer: Arc<Answer>,
        said: Vec<Piece>,
        unsent: vec::IntoIter<Piece>,
    },
    /// The finish went out (a stream's finish chunk, or a whole non-stream body): the whole answer is held, whatever
    /// deltas went before it.
    Finished { answer: Arc<Answer> },
}

impl Sent {
    /// `answer`, none of it sent, whose stream sends `pieces`.
    fn unsent(answer: Arc<Answer>, pieces: Vec<Piece>) -> Self {
        Self::Unsent {
            answer,
            pieces: pieces.into_iter(),
        }
    }

    /// The answer's unit, or `None` when nothing of it was sent (a finished answer is a unit even when empty).
    fn unit(&self) -> Option<Unit> {
        match self {
            Self::Unsent { .. } => None,
            Self::Streaming { said, .. } => Some(Answer::said(said).unit()),
            Self::Finished { answer } => Some(answer.unit()),
        }
    }

    /// The state after one frame that `progress` places in the answer. `Finished` is the end: a frame after it leaves
    /// the whole answer held. A delta the answer has no piece for (its stream sends one frame for each piece, so none
    /// does) takes nothing from it.
    fn after(self, progress: Progress) -> Self {
        match (self, progress) {
            (sent, Progress::Nothing) => sent,
            (Self::Unsent { answer, mut pieces }, Progress::Delta) => match pieces.next() {
                Some(first) => Self::Streaming {
                    answer,
                    said: vec![first],
                    unsent: pieces,
                },
                None => Self::Unsent { answer, pieces },
            },
            (
                Self::Streaming {
                    answer,
                    mut said,
                    mut unsent,
                },
                Progress::Delta,
            ) => {
                said.extend(unsent.next());
                Self::Streaming {
                    answer,
                    said,
                    unsent,
                }
            }
            (finished @ Self::Finished { .. }, Progress::Delta) => finished,
            (
                Self::Unsent { answer, .. }
                | Self::Streaming { answer, .. }
                | Self::Finished { answer },
                Progress::Finished,
            ) => Self::Finished { answer },
        }
    }
}

/// What the server holds.
#[derive(Debug, Default)]
enum Slot {
    /// Nothing, and no prompt was ever read: a server that has just started.
    #[default]
    Cold,
    /// Nothing: [`Held::displace`] dropped the sequence, as another client's request would take the slot. That request
    /// was read, so this server is not one that has just started.
    Empty,
    /// A request's prompt and its answer, as far as it was sent.
    Holding { prompt: Vec<Unit>, answer: Sent },
}

impl Slot {
    /// The slot after one frame of the answer it holds.
    fn after(self, progress: Progress) -> Self {
        match self {
            Self::Cold => Self::Cold,
            Self::Empty => Self::Empty,
            Self::Holding { prompt, answer } => Self::Holding {
                prompt,
                answer: answer.after(progress),
            },
        }
    }
}

/// Whether the prompt that took the slot was the first one this server read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Start {
    /// The slot had never held a prompt: a server that has just started reads this one slowly
    /// ([`Config::start_up_rate`](crate::config::Config)).
    Cold,
    /// A prompt was read before, or another client took the slot since.
    Warm,
}

/// The sequence a request took the slot with: its epoch, and whether it was the first prompt the server read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sequence {
    /// Names the sequence ([`Held::epoch`]).
    pub(crate) epoch: u64,
    /// What the slot was when the sequence took it.
    pub(crate) start: Start,
}

/// The one sequence the server holds, and which request's it is.
///
/// One sequence, not a list: a request that answers replaces what was held. The answer part grows as the server hands
/// out the answer's frames, so a client that leaves mid-stream leaves the prompt and the deltas sent so far (design
/// §15.1). `epoch` names the sequence: a stream that outlives its sequence (another request replaced it, or
/// [`Held::displace`] dropped it) no longer adds to it.
#[derive(Debug, Default)]
pub(crate) struct Held {
    epoch: u64,
    slot: Slot,
}

impl Held {
    /// The counts of `prompt` against what is held now (design §4.3, steps 2 and 3, as the engine behaves).
    pub(crate) fn measure(&self, prompt: &Prompt, config: &Config) -> Measured {
        let total = prompt.tokens();
        let Some(reuse) = config.reuse else {
            return Measured {
                prompt: total,
                cached: Tokens::new(0),
            };
        };
        let (held_prompt, answer) = match &self.slot {
            Slot::Cold | Slot::Empty => (&[][..], None),
            Slot::Holding { prompt, answer } => (prompt.as_slice(), answer.unit()),
        };
        let held: Vec<&Unit> = held_prompt.iter().chain(answer.as_ref()).collect();
        let shared = prompt
            .units()
            .iter()
            .zip(&held)
            .take_while(|(ours, theirs)| ours.same_as(theirs))
            .count();
        let shared_tokens: Tokens = prompt.units().iter().take(shared).map(Unit::tokens).sum();
        // The request holds the whole sequence when it starts with every held unit (vacuously so when none is held).
        let holds_all = shared == held.len();
        // The answer's last `short_by` tokens do not render back the way the model wrote them. The cut is held to the
        // answer's own unit, so it never reaches into the prompt before it.
        let short = match &answer {
            Some(unit) if holds_all => config.echo.short_by.min(unit.tokens()),
            Some(_) | None => Tokens::new(0),
        };
        let whole = holds_all && config.echo.short_by == Tokens::new(0);
        Measured {
            prompt: total,
            cached: reuse.cached(shared_tokens.saturating_sub(short), total, whole),
        }
    }

    /// Holds `prompt` and an answer not sent yet (`pieces` are the deltas its stream sends), in place of what was held.
    /// Returns the new sequence: its epoch, and whether the slot it took had never held a prompt.
    pub(crate) fn replace(
        &mut self,
        prompt: Prompt,
        answer: Arc<Answer>,
        pieces: Vec<Piece>,
    ) -> Sequence {
        let start = match self.slot {
            Slot::Cold => Start::Cold,
            Slot::Empty | Slot::Holding { .. } => Start::Warm,
        };
        self.epoch += 1;
        self.slot = Slot::Holding {
            prompt: prompt.into_units(),
            answer: Sent::unsent(answer, pieces),
        };
        Sequence {
            epoch: self.epoch,
            start,
        }
    }

    /// Drops the sequence, as another client's request would take the slot.
    pub(crate) fn displace(&mut self) {
        self.epoch += 1;
        self.slot = Slot::Empty;
    }

    /// Takes the answer of sequence `epoch` as far as `progress` says. A sequence that was replaced since is left
    /// alone.
    pub(crate) fn advance(&mut self, epoch: u64, progress: Progress) {
        if epoch != self.epoch {
            return;
        }
        self.slot = mem::take(&mut self.slot).after(progress);
    }

    /// The sequence the next `replace` or `displace` will follow, for a stream that starts now.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::config::{Echo, ImageInput, PastReasoning, Profile};
    use crate::dialect::{Dialect, FirstCallDelta};
    use crate::request::ChatRequest;
    use crate::reuse::ReuseModel;

    type Res<T> = Result<T, Box<dyn std::error::Error>>;

    fn t(count: usize) -> Tokens {
        Tokens::new(count)
    }

    fn prompt(messages: &[(&str, &str)]) -> Res<Prompt> {
        let messages: Vec<_> = messages
            .iter()
            .map(|(role, content)| json!({"role": role, "content": content}))
            .collect();
        let body = json!({"messages": messages}).to_string();
        let request = ChatRequest::parse(body.as_bytes(), Dialect::Bloomery, ImageInput::Read)
            .map_err(|error| format!("{error:?}"))?;
        Ok(Prompt::of(&request, PastReasoning::Rendered))
    }

    fn config(reuse: ReuseModel, short_by: usize) -> Config {
        let mut config = Config::of(Profile::Slot);
        config.reuse = Some(reuse);
        config.echo = Echo {
            short_by: t(short_by),
            past_reasoning: PastReasoning::Rendered,
        };
        config
    }

    fn slot() -> ReuseModel {
        ReuseModel::LiveAppend { slack: t(1) }
    }

    /// `held.replace` for a text answer, with the deltas its stream sends.
    fn replace(held: &mut Held, prompt: Prompt, text: &str) -> u64 {
        let answer = Answer::text(text);
        let pieces = answer.pieces(FirstCallDelta::EmptyArguments);
        held.replace(prompt, Arc::new(answer), pieces).epoch
    }

    #[test]
    fn only_the_first_prompt_a_server_reads_starts_it_cold() -> Res<()> {
        let mut held = Held::default();
        let take = |held: &mut Held| {
            let answer = Answer::text("a");
            let pieces = answer.pieces(FirstCallDelta::EmptyArguments);
            prompt(&[("user", "hi")]).map(|prompt| held.replace(prompt, Arc::new(answer), pieces))
        };
        assert_eq!(take(&mut held)?.start, Start::Cold, "nothing was ever read");
        assert_eq!(take(&mut held)?.start, Start::Warm, "a prompt is held");
        held.displace();
        assert_eq!(
            take(&mut held)?.start,
            Start::Warm,
            "another client's request took the slot: the server was not just started"
        );
        let mut displaced_first = Held::default();
        displaced_first.displace();
        assert_eq!(
            take(&mut displaced_first)?.start,
            Start::Warm,
            "a displaced slot is a warm one even when nothing of ours was held"
        );
        Ok(())
    }

    #[test]
    fn nothing_held_caches_nothing() -> Res<()> {
        let held = Held::default();
        let measured = held.measure(&prompt(&[("user", "hi")])?, &config(slot(), 0));
        assert_eq!(
            measured,
            Measured {
                prompt: t(8),
                cached: t(0)
            },
            "a fresh server holds nothing: all 8 tokens of the message are read"
        );
        Ok(())
    }

    #[test]
    fn a_stream_that_outlives_its_sequence_adds_nothing_to_the_next() -> Res<()> {
        let mut held = Held::default();
        let stale = replace(&mut held, prompt(&[("user", "hi")])?, "abcdefgh");
        held.advance(stale, Progress::Delta);
        let fresh = replace(&mut held, prompt(&[("user", "hi")])?, "abcdefgh");
        assert_ne!(stale, fresh, "a replacement is a new sequence");
        // The first request's stream is still being delivered: its frames must not reach the second's answer.
        held.advance(stale, Progress::Delta);
        held.advance(stale, Progress::Finished);
        let extension = prompt(&[("user", "hi"), ("assistant", "abcdefgh"), ("user", "more")])?;
        assert_eq!(
            held.measure(&extension, &config(slot(), 0)).cached,
            t(8),
            "nothing of the answer was sent to the current sequence: only the prompt's 8 tokens are held"
        );
        held.advance(fresh, Progress::Delta);
        assert_eq!(
            held.measure(&extension, &config(slot(), 0)).cached,
            t(8 + 11),
            "a frame of the current sequence adds its delta: the 8 prompt tokens and the 41-byte answer unit"
        );
        Ok(())
    }

    /// A stream the client leaves after one delta of two leaves the prompt and the first delta: a 12-character answer
    /// is sent as `abcdefgh` and `ijkl`.
    #[test]
    fn an_answer_sent_in_part_is_held_as_far_as_it_was_sent() -> Res<()> {
        let mut held = Held::default();
        let epoch = replace(&mut held, prompt(&[("user", "hi")])?, "abcdefghijkl");
        held.advance(epoch, Progress::Delta);
        let extension = prompt(&[("user", "hi"), ("assistant", "abcdefgh"), ("user", "more")])?;
        // {"content":"abcdefgh","role":"assistant"} is 41 bytes: 11 tokens.
        assert_eq!(
            held.measure(&extension, &config(slot(), 0)).cached,
            t(8 + 11),
            "the prompt and the delta sent are held; the delta not sent is not"
        );
        let whole = prompt(&[
            ("user", "hi"),
            ("assistant", "abcdefghijkl"),
            ("user", "more"),
        ])?;
        assert_eq!(
            held.measure(&whole, &config(slot(), 0)).cached,
            t(8),
            "an echo of the whole answer shares only the prompt: the server never sent the rest"
        );
        Ok(())
    }

    #[test]
    fn displace_empties_the_sequence_and_ends_the_streams_still_running() -> Res<()> {
        let mut held = Held::default();
        let epoch = replace(&mut held, prompt(&[("user", "hi")])?, "a");
        held.displace();
        held.advance(epoch, Progress::Finished);
        assert_eq!(
            held.measure(&prompt(&[("user", "hi")])?, &config(slot(), 0))
                .cached,
            t(0),
            "a displaced sequence holds nothing, and a late frame of the stream it ended does not bring it back"
        );
        assert_ne!(held.epoch(), epoch, "displacing starts a new epoch");
        Ok(())
    }

    /// RE-PIN(2026-12-09): the repeat of a held prompt used to read 8 of 8 on `Whole`. Every request re-reads its last
    /// token (design §4.3 step 1), so the repeat reads 7 of 8; the first fake let `Whole` skip that rule.
    #[test]
    fn an_unsent_answer_is_no_unit_and_a_finished_empty_one_is_a_unit() -> Res<()> {
        let mut held = Held::default();
        let epoch = replace(&mut held, prompt(&[("user", "hi")])?, "");
        let repeat = prompt(&[("user", "hi")])?;
        let whole = config(ReuseModel::Whole, 0);
        assert_eq!(
            held.measure(&repeat, &whole).cached,
            t(7),
            "only the prompt is held, and the repeat holds all of it, less the token every request re-reads"
        );
        held.advance(epoch, Progress::Nothing);
        assert_eq!(
            held.measure(&repeat, &whole).cached,
            t(7),
            "a frame that says nothing of the answer adds nothing to it"
        );
        held.advance(epoch, Progress::Finished);
        assert_eq!(
            held.measure(&repeat, &whole).cached,
            t(0),
            "the finished empty answer is held too, and the repeat lacks it"
        );
        Ok(())
    }

    #[test]
    fn short_by_is_held_to_the_answer_and_needs_a_shared_answer() -> Res<()> {
        let mut held = Held::default();
        let epoch = replace(&mut held, prompt(&[("user", "hi")])?, "a");
        held.advance(epoch, Progress::Finished);
        let extension = prompt(&[("user", "hi"), ("assistant", "a"), ("user", "more")])?;
        // The answer unit {"content":"a","role":"assistant"} is 34 bytes: 9 tokens.
        assert_eq!(
            held.measure(&extension, &config(slot(), 3)).cached,
            t(8 + 9 - 3),
            "a short echo takes tokens off the shared answer"
        );
        assert_eq!(
            held.measure(&extension, &config(slot(), 99)).cached,
            t(8),
            "and never more than the answer's own: the prompt stays whole"
        );
        assert_eq!(
            held.measure(&prompt(&[("user", "hi")])?, &config(slot(), 3))
                .cached,
            t(7),
            "a repeat does not share the answer, so the short echo costs it nothing"
        );
        Ok(())
    }

    /// The state a sequence of frames leads to: its name, and how many deltas the stream has sent.
    fn state_after(frames: &[Progress]) -> (&'static str, usize) {
        // A 12-character answer is sent as `abcdefgh` and `ijkl`: two deltas.
        let answer = Answer::text("abcdefghijkl");
        let pieces = answer.pieces(FirstCallDelta::EmptyArguments);
        let sent = frames
            .iter()
            .fold(Sent::unsent(Arc::new(answer), pieces), |sent, frame| {
                sent.after(*frame)
            });
        match sent {
            Sent::Unsent { .. } => ("unsent", 0),
            Sent::Streaming { said, .. } => ("streaming", said.len()),
            Sent::Finished { .. } => ("finished", 0),
        }
    }

    #[test]
    fn each_frame_leads_the_answer_to_one_named_state() {
        use Progress::{Delta, Finished, Nothing};
        let table: [(&[Progress], (&str, usize), &str); 9] = [
            (&[], ("unsent", 0), "no frame yet"),
            (
                &[Nothing, Nothing],
                ("unsent", 0),
                "a frame that says nothing of the answer leaves it unsent",
            ),
            (
                &[Delta],
                ("streaming", 1),
                "a first delta begins the stream",
            ),
            (
                &[Delta, Nothing, Delta],
                ("streaming", 2),
                "each delta takes the next piece, and a frame between them takes none",
            ),
            (
                &[Delta, Delta, Delta],
                ("streaming", 2),
                "the answer has two pieces: a third delta takes nothing, and does not lose the two sent",
            ),
            (
                &[Finished],
                ("finished", 0),
                "a whole body is a finished answer with no delta before it",
            ),
            (
                &[Delta, Finished],
                ("finished", 0),
                "the finish after some deltas holds the whole answer",
            ),
            (
                &[Finished, Delta],
                ("finished", 0),
                "a delta after the finish does not reopen the stream",
            ),
            (
                &[Finished, Nothing],
                ("finished", 0),
                "the frames after the finish (usage, [DONE]) leave it finished",
            ),
        ];
        for (frames, state, why) in table {
            assert_eq!(state_after(frames), state, "{frames:?}: {why}");
        }
    }

    /// Both deltas sent and no finish is where a cut, a stall and a stream error end: held as the whole answer says it,
    /// and still not a finished one.
    #[test]
    fn a_stream_that_sent_every_delta_but_no_finish_holds_the_answer_and_a_delta_past_it_changes_nothing()
    -> Res<()> {
        let mut held = Held::default();
        let epoch = replace(&mut held, prompt(&[("user", "hi")])?, "abcdefghijkl");
        let whole = prompt(&[
            ("user", "hi"),
            ("assistant", "abcdefghijkl"),
            ("user", "more"),
        ])?;
        // {"content":"abcdefghijkl","role":"assistant"} is 45 bytes: 12 tokens.
        for sent in 1..=4 {
            held.advance(epoch, Progress::Delta);
            let expected = if sent == 1 { t(8) } else { t(8 + 12) };
            assert_eq!(
                held.measure(&whole, &config(slot(), 0)).cached,
                expected,
                "after {sent} delta(s) of 2: one delta holds `abcdefgh` and no more, two hold the whole answer, a third and a fourth hold it still"
            );
        }
        Ok(())
    }

    #[test]
    fn a_finish_holds_the_whole_answer_whatever_went_before_it() -> Res<()> {
        let whole = prompt(&[
            ("user", "hi"),
            ("assistant", "abcdefghijkl"),
            ("user", "more"),
        ])?;
        for deltas in 0..=2 {
            let mut held = Held::default();
            let epoch = replace(&mut held, prompt(&[("user", "hi")])?, "abcdefghijkl");
            for _ in 0..deltas {
                held.advance(epoch, Progress::Delta);
            }
            held.advance(epoch, Progress::Finished);
            held.advance(epoch, Progress::Delta);
            held.advance(epoch, Progress::Nothing);
            assert_eq!(
                held.measure(&whole, &config(slot(), 0)).cached,
                t(8 + 12),
                "{deltas} delta(s), then the finish: the whole 12-token answer follows the 8-token prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn a_frame_to_an_empty_slot_leaves_it_empty() -> Res<()> {
        let mut held = Held::default();
        for progress in [Progress::Nothing, Progress::Delta, Progress::Finished] {
            held.advance(held.epoch(), progress);
        }
        assert_eq!(
            held.measure(&prompt(&[("user", "hi")])?, &config(slot(), 0))
                .cached,
            t(0),
            "a server that holds nothing holds nothing after frames of no sequence"
        );
        Ok(())
    }
}
