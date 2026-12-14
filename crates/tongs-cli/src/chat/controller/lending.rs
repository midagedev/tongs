#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lending {
    Ours,
    Lent(Told),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Told {
    Nothing,
    Passed,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Written(Vec<u8>);

impl Written {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Lending {
    pub(super) fn write(self, bytes: Vec<u8>) -> Option<Written> {
        match self {
            Lending::Ours => Some(Written(bytes)),
            Lending::Lent(_) => None,
        }
    }

    pub(super) const fn is_lent(self) -> bool {
        match self {
            Lending::Ours => false,
            Lending::Lent(_) => true,
        }
    }
}
