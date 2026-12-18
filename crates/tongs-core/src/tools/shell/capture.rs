use std::borrow::Cow;
use std::collections::VecDeque;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Captured {
    pub head: String,
    pub tail: String,
    pub total_bytes: u64,
    pub dropped_bytes: u64,
    pub invalid_utf8: bool,
}

#[derive(Debug)]
pub(crate) struct Capture {
    head: Vec<u8>,
    head_cap: usize,
    tail: VecDeque<u8>,
    tail_cap: usize,
    total: u64,
}

impl Capture {
    pub(crate) fn new(cap: usize) -> Self {
        let head_cap = cap.div_ceil(2);
        Self {
            head: Vec::new(),
            head_cap,
            tail: VecDeque::new(),
            tail_cap: cap - head_cap,
            total: 0,
        }
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) -> Option<Vec<u8>> {
        let before = self.total;
        self.total = self
            .total
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let cap = u64::try_from(self.head_cap + self.tail_cap).unwrap_or(u64::MAX);
        let first_cut = (before <= cap && self.total > cap).then(|| {
            let mut held = self.head.clone();
            held.extend(self.tail.iter());
            held
        });
        let room = self.head_cap.saturating_sub(self.head.len());
        let (for_head, rest) = bytes.split_at(room.min(bytes.len()));
        self.head.extend_from_slice(for_head);
        self.tail.extend(rest);
        let excess = self.tail.len().saturating_sub(self.tail_cap);
        self.tail.drain(..excess);
        first_cut
    }

    pub(crate) fn finish(self) -> Captured {
        let kept = self.head.len() + self.tail.len();
        let truncated = u64::try_from(kept).is_ok_and(|kept| kept < self.total);
        let tail: Vec<u8> = self.tail.into_iter().collect();
        if !truncated {
            let mut whole = self.head;
            whole.extend_from_slice(&tail);
            let text = String::from_utf8_lossy(&whole);
            return Captured {
                invalid_utf8: matches!(text, Cow::Owned(_)),
                head: text.into_owned(),
                tail: String::new(),
                total_bytes: self.total,
                dropped_bytes: 0,
            };
        }
        let head_bytes = self.head.get(..complete_end(&self.head)).unwrap_or(&[]);
        let tail_bytes = tail.get(complete_start(&tail)..).unwrap_or(&[]);
        let head = String::from_utf8_lossy(head_bytes);
        let tail = String::from_utf8_lossy(tail_bytes);
        let invalid_utf8 = matches!(head, Cow::Owned(_)) || matches!(tail, Cow::Owned(_));
        let shown = u64::try_from(head_bytes.len() + tail_bytes.len()).unwrap_or(u64::MAX);
        Captured {
            head: head.into_owned(),
            tail: tail.into_owned(),
            total_bytes: self.total,
            dropped_bytes: self.total.saturating_sub(shown),
            invalid_utf8,
        }
    }
}

fn complete_end(bytes: &[u8]) -> usize {
    let len = bytes.len();
    for back in 1..=3.min(len) {
        let Some(&byte) = len.checked_sub(back).and_then(|at| bytes.get(at)) else {
            break;
        };
        if byte & 0b1100_0000 == 0b1000_0000 {
            continue;
        }
        let needs = match byte {
            0xF0.. => 4,
            0xE0.. => 3,
            0xC0.. => 2,
            _ => 1,
        };
        return if needs > back { len - back } else { len };
    }
    len
}

fn complete_start(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .take(3)
        .take_while(|byte| *byte & 0b1100_0000 == 0b1000_0000)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn captured(cap: usize, chunks: &[&[u8]]) -> Captured {
        let mut capture = Capture::new(cap);
        for chunk in chunks {
            drop(capture.push(chunk));
        }
        capture.finish()
    }

    #[test]
    fn output_under_the_cap_is_kept_whole() {
        let result = captured(100, &[b"hello ", b"world\n"]);
        assert_eq!(result.head, "hello world\n", "everything fits in the head");
        assert_eq!(
            (result.dropped_bytes, result.total_bytes),
            (0, 12),
            "nothing dropped, 12 bytes seen"
        );
        assert!(
            result.tail.is_empty() && !result.invalid_utf8,
            "no tail, nothing invalid"
        );
    }

    #[test]
    fn output_that_spills_past_the_head_but_fits_the_cap_is_still_whole() {
        let data: Vec<u8> = (0..90_u8).map(|n| b'a' + n % 26).collect();
        let result = captured(100, &[&data]);
        assert_eq!(
            result.head.as_bytes(),
            data.as_slice(),
            "all 90 bytes are in the head, in order"
        );
        assert!(
            result.tail.is_empty() && result.dropped_bytes == 0,
            "no tail and nothing dropped: {result:?}"
        );
    }

    #[test]
    fn over_the_cap_the_head_and_the_tail_stay_and_the_middle_is_counted() {
        let result = captured(10, &[b"0123456789", b"abcdefghij", b"KLMNOPQRST"]);
        assert_eq!(result.head, "01234", "the first half of the cap");
        assert_eq!(result.tail, "PQRST", "the last half of the cap");
        assert_eq!(result.total_bytes, 30, "all bytes are counted");
        assert_eq!(result.dropped_bytes, 20, "30 seen, 10 kept");
    }

    #[test]
    fn the_push_that_first_cuts_hands_back_every_byte_before_it_and_no_other_push_does() {
        let mut capture = Capture::new(10);
        assert_eq!(
            capture.push(b"0123"),
            None,
            "under the cap nothing is handed back"
        );
        assert_eq!(
            capture.push(b"456789"),
            None,
            "at the cap nothing is cut yet"
        );
        assert_eq!(
            capture.push(b"ab").as_deref(),
            Some(b"0123456789".as_slice()),
            "the first push past the cap hands back all that came before it"
        );
        assert_eq!(capture.push(b"cd"), None, "a later push hands back nothing");
    }

    #[test]
    fn chunk_boundaries_do_not_change_the_result() {
        let data: Vec<u8> = (0..200_u8).map(|n| b'a' + n % 26).collect();
        let whole = captured(40, &[&data]);
        let pieces: Vec<&[u8]> = data.chunks(7).collect();
        assert_eq!(
            whole,
            captured(40, &pieces),
            "the same bytes in any chunks give the same capture"
        );
    }

    #[test]
    fn a_cut_inside_a_character_is_not_called_invalid() {
        let text = "ééééé".as_bytes();
        let result = captured(5, &[text]);
        assert!(
            !result.invalid_utf8,
            "cuts inside a character are given to the dropped count: {result:?}"
        );
        assert!(
            result.head.chars().all(|c| c == 'é') && result.tail.chars().all(|c| c == 'é'),
            "only whole characters are shown"
        );
        assert_eq!(
            result.dropped_bytes
                + u64::try_from(result.head.len() + result.tail.len()).unwrap_or(0),
            10,
            "shown plus dropped is the total"
        );
    }

    #[test]
    fn bytes_that_are_not_utf8_are_replaced_and_flagged() {
        let result = captured(100, &[b"ok \xff\xfe done"]);
        assert!(result.invalid_utf8, "an invalid byte is flagged");
        assert_eq!(
            result.head, "ok \u{fffd}\u{fffd} done",
            "each invalid byte becomes U+FFFD"
        );
    }
}
