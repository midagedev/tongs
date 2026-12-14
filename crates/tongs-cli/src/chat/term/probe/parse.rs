#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Heard {
    #[default]
    Nothing,
    Flags,
    DeviceOnly,
    Both,
}

impl Heard {
    const fn flags(self) -> Self {
        match self {
            Self::Nothing | Self::Flags => Self::Flags,
            Self::DeviceOnly => Self::DeviceOnly,
            Self::Both => Self::Both,
        }
    }

    const fn device(self) -> Self {
        match self {
            Self::Nothing | Self::DeviceOnly => Self::DeviceOnly,
            Self::Flags | Self::Both => Self::Both,
        }
    }

    pub(super) const fn speaks_protocol(self) -> bool {
        matches!(self, Self::Flags | Self::Both)
    }

    const fn is_over(self) -> bool {
        matches!(self, Self::DeviceOnly | Self::Both)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Probed {
    pub(super) heard: Heard,
    pub(super) typeahead: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(super) enum ProbeStep {
    Continue,
    Done,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ProbeParser {
    stage: ProbeStage,
    heard: Heard,
    leftover: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum ProbeStage {
    #[default]
    Ground,
    Seq {
        buf: Vec<u8>,
        kind: SeqKind,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SeqKind {
    Esc,
    Csi,
    QueryEmpty,
    QueryFirstParam,
    QueryMultiParam,
}

impl ProbeParser {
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

    pub(super) const fn mid_sequence(&self) -> bool {
        matches!(self.stage, ProbeStage::Seq { .. })
    }

    pub(super) fn finish(self) -> Probed {
        Probed {
            heard: self.heard,
            typeahead: self.leftover,
        }
    }
}
