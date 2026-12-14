use super::error::Unavailable;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Engine {
    Landlock { abi: u32 },
    Seatbelt,
}

impl Engine {
    #[must_use]
    pub fn words(&self) -> String {
        match self {
            Self::Landlock { abi } => format!("landlock ABI {abi}"),
            Self::Seatbelt => "seatbelt".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe(Result<Engine, Unavailable>);

impl Probe {
    #[must_use]
    pub const fn ready(engine: Engine) -> Self {
        Self(Ok(engine))
    }

    #[must_use]
    pub const fn unavailable(why: Unavailable) -> Self {
        Self(Err(why))
    }

    pub const fn answer(&self) -> &Result<Engine, Unavailable> {
        &self.0
    }

    #[must_use]
    pub fn detect() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self(super::linux::detect())
        }
        #[cfg(target_os = "macos")]
        {
            Self(super::macos::detect())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Self(Err(Unavailable::NoEngine {
                os: std::env::consts::OS,
            }))
        }
    }
}
