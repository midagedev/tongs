//! The sequence the server holds: the last prompt it read and as much of its answer as it has sent.

use std::sync::Arc;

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

/// The answer the held sequence ends in, as far as it was sent.
#[derive(Debug)]
struct Sent {
    answer: Arc<Answer>,
    /// The deltas the stream of this answer sends, in order: what `deltas` counts into.
    pieces: Arc<[Piece]>,
    deltas: usize,
    finished: bool,
}

impl Sent {
    /// The answer's unit, or `None` when nothing of it was sent (a finished answer is a unit even when empty).
    fn unit(&self) -> Option<Unit> {
        (self.deltas > 0 || self.finished).then(|| {
            if self.finished {
                self.answer.unit()
            } else {
                Answer::said(self.pieces.get(..self.deltas).unwrap_or_default()).unit()
            }
        })
    }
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
    prompt: Vec<Unit>,
    answer: Option<Sent>,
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
        let answer = self.answer.as_ref().and_then(Sent::unit);
        let held: Vec<&Unit> = self.prompt.iter().chain(answer.as_ref()).collect();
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
    /// Returns the new sequence's epoch.
    pub(crate) fn replace(
        &mut self,
        prompt: Prompt,
        answer: Arc<Answer>,
        pieces: Arc<[Piece]>,
    ) -> u64 {
        self.epoch += 1;
        self.prompt = prompt.into_units();
        self.answer = Some(Sent {
            answer,
            pieces,
            deltas: 0,
            finished: false,
        });
        self.epoch
    }

    /// Drops the sequence, as another client's request would take the slot.
    pub(crate) fn displace(&mut self) {
        self.epoch += 1;
        self.prompt.clear();
        self.answer = None;
    }

    /// Takes the answer of sequence `epoch` as far as `progress` says. A sequence that was replaced since is left
    /// alone.
    pub(crate) fn advance(&mut self, epoch: u64, progress: Progress) {
        if epoch != self.epoch {
            return;
        }
        let Some(sent) = self.answer.as_mut() else {
            return;
        };
        match progress {
            Progress::Nothing => {}
            Progress::Delta => sent.deltas += 1,
            Progress::Finished => sent.finished = true,
        }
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
    use crate::config::{Echo, PastReasoning, Profile};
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
        let request = ChatRequest::parse(body.as_bytes(), Dialect::Bloomery)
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
        let pieces: Arc<[Piece]> = answer.pieces(FirstCallDelta::EmptyArguments).into();
        held.replace(prompt, Arc::new(answer), pieces)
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
}
