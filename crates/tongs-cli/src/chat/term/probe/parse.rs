//! The parser of the terminal's answer to [`super::QUERY`]: finds the two answers in what standard input delivers, keeps
//! every byte that is not part of one, and drops the bytes of one that was cut.

/// What the terminal has answered so far: one of four things, in the order it answered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Heard {
    /// Neither answer: a terminal that is silent, or one that has not answered yet.
    #[default]
    Nothing,
    /// The protocol's flags (`CSI ? <flags> u`) and not yet the device answer: the terminal has the protocol.
    Flags,
    /// The device answer (`CSI ? <attributes> c`) with no flags before it: a terminal without the protocol. The question is
    /// over.
    DeviceOnly,
    /// The flags, then the device answer: a terminal with the protocol. The question is over.
    Both,
}

impl Heard {
    /// What is heard once the flags' answer comes. A flags answer after the device answer is no answer to the question,
    /// which the device answer ended: it changes nothing.
    const fn flags(self) -> Self {
        match self {
            Self::Nothing | Self::Flags => Self::Flags,
            Self::DeviceOnly => Self::DeviceOnly,
            Self::Both => Self::Both,
        }
    }

    /// What is heard once the device answer comes.
    const fn device(self) -> Self {
        match self {
            Self::Nothing | Self::DeviceOnly => Self::DeviceOnly,
            Self::Flags | Self::Both => Self::Both,
        }
    }

    /// Whether the terminal said it has the protocol: its flags came before the device answer, or before the time was up.
    pub(super) const fn speaks_protocol(self) -> bool {
        matches!(self, Self::Flags | Self::Both)
    }

    /// Whether the device answer has come, which ends the question.
    const fn is_over(self) -> bool {
        matches!(self, Self::DeviceOnly | Self::Both)
    }
}

/// What the question came to: what the terminal answered, and the bytes read that were not an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Probed {
    /// What the terminal answered.
    pub(super) heard: Heard,
    /// The bytes outside any escape sequence, and the sequences that are not answers, in the order they were read: what
    /// the person typed while the question waited. The bytes of an escape sequence the end of the wait cut are not here.
    pub(super) typeahead: Vec<u8>,
}

/// Whether [`ProbeParser::feed`] has seen the device answer, which ends the question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(super) enum ProbeStep {
    /// The question is open.
    Continue,
    /// The device answer is in.
    Done,
}

/// Incremental parser for the terminal's answer: finds `ESC [ ? <digits> u` (the flags) and `ESC [ ? <params> c` (the
/// device attributes) across chunks of any size, and keeps every other byte for [`ProbeParser::finish`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ProbeParser {
    stage: ProbeStage,
    heard: Heard,
    leftover: Vec<u8>,
}

/// Phase of an in-progress candidate escape sequence; the byte buffer exists only while matching a sequence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum ProbeStage {
    #[default]
    Ground,
    Seq {
        buf: Vec<u8>,
        kind: SeqKind,
    },
}

/// Exact position within a candidate `ESC [ ? ...` answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SeqKind {
    /// Saw `ESC`.
    Esc,
    /// Saw `ESC [`.
    Csi,
    /// Saw `ESC [ ?` with no parameter bytes yet.
    QueryEmpty,
    /// Saw `ESC [ ? <digits>` (eligible for the flags' `u` or the device answer's `c`).
    QueryFirstParam,
    /// Saw `ESC [ ? ... ; ...` (eligible only for the device answer's `c`, never the flags' `u`).
    QueryMultiParam,
}

impl ProbeParser {
    /// Reads `bytes`, the next chunk the terminal delivered.
    pub(super) fn feed(&mut self, bytes: &[u8]) -> ProbeStep {
        for &byte in bytes {
            let stage = std::mem::take(&mut self.stage);
            self.stage = match stage {
                ProbeStage::Ground => {
                    if byte == 0x1b {
                        ProbeStage::Seq {
                            buf: vec![byte],
                            kind: SeqKind::Esc,
                        }
                    } else {
                        self.leftover.push(byte);
                        ProbeStage::Ground
                    }
                }
                ProbeStage::Seq { mut buf, kind } => self.step_seq(&mut buf, kind, byte),
            };
        }
        if self.heard.is_over() {
            ProbeStep::Done
        } else {
            ProbeStep::Continue
        }
    }

    fn step_seq(&mut self, buf: &mut Vec<u8>, kind: SeqKind, byte: u8) -> ProbeStage {
        match (kind, byte) {
            (SeqKind::Esc, b'[') => {
                buf.push(byte);
                ProbeStage::Seq {
                    buf: std::mem::take(buf),
                    kind: SeqKind::Csi,
                }
            }
            (SeqKind::Csi, b'?') => {
                buf.push(byte);
                ProbeStage::Seq {
                    buf: std::mem::take(buf),
                    kind: SeqKind::QueryEmpty,
                }
            }
            (SeqKind::QueryEmpty | SeqKind::QueryFirstParam, b'0'..=b'9') => {
                buf.push(byte);
                ProbeStage::Seq {
                    buf: std::mem::take(buf),
                    kind: SeqKind::QueryFirstParam,
                }
            }
            (SeqKind::QueryMultiParam, b'0'..=b'9')
            | (SeqKind::QueryEmpty | SeqKind::QueryFirstParam | SeqKind::QueryMultiParam, b';') => {
                buf.push(byte);
                ProbeStage::Seq {
                    buf: std::mem::take(buf),
                    kind: SeqKind::QueryMultiParam,
                }
            }
            (SeqKind::QueryFirstParam, b'u') => {
                self.heard = self.heard.flags();
                ProbeStage::Ground
            }
            (SeqKind::QueryEmpty | SeqKind::QueryFirstParam | SeqKind::QueryMultiParam, b'c') => {
                self.heard = self.heard.device();
                ProbeStage::Ground
            }
            (_, 0x1b) => {
                self.leftover.append(buf);
                ProbeStage::Seq {
                    buf: vec![byte],
                    kind: SeqKind::Esc,
                }
            }
            _ => {
                self.leftover.append(buf);
                self.leftover.push(byte);
                ProbeStage::Ground
            }
        }
    }

    /// Whether the bytes read end inside a candidate answer: an `ESC` and what follows it so far, which a terminal's
    /// answer would go on with.
    pub(super) const fn mid_sequence(&self) -> bool {
        matches!(self.stage, ProbeStage::Seq { .. })
    }

    /// Ends the question: what the terminal answered and what was typed. The bytes of a candidate answer the end cut in the
    /// middle are dropped, not typed: they are the head of an answer that did not finish, and typed as text they would be
    /// `[?1;` in the composer. An `ESC` alone is dropped with them, as likely the head of an answer as a key.
    pub(super) fn finish(self) -> Probed {
        Probed {
            heard: self.heard,
            typeahead: self.leftover,
        }
    }
}
