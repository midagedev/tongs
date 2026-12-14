use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use super::error::Error;
use super::file::File;
use super::path::{self, Place};
use crate::app::Env;
use crate::state_dir::Os;

pub(crate) const STARTER: &str = r#"{
  "default": "local",
  "engines": {
    "local": {
      "endpoint": "http://127.0.0.1:8080",
      // context: tokens; llama-server and bloomery-serve both report it on /props, so leave it out to read it from the server, or write it to name another.
      // "context": 16384,
      // reuse: llama-server and bloomery-serve both want live-append:1; another server wants the form its documentation says (tongs config --help lists them).
      "reuse": "live-append:1",
      // exclusive: llama-server and bloomery-serve both want true when tongs is their only client, or a request below its floor is unknown and not missed; remove it if others share the server.
      "exclusive": true
    },
    "hosted": {
      "endpoint": "https://api.example.com/v1",
      "model": "MODEL-NAME",
      "key_env": "EXAMPLE_API_KEY"
    }
  }
}
"#;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Loaded {
    pub(super) place: Option<Place>,
    pub(super) file: Option<File>,
}

impl Loaded {
    pub(crate) fn place(&self) -> Option<&Place> {
        self.place.as_ref()
    }

    pub(crate) fn found(&self) -> Option<(&Place, &File)> {
        self.place.as_ref().zip(self.file.as_ref())
    }
}

pub(crate) fn load(os: Os, flag: Option<&Path>, env: Env<'_>) -> Result<Loaded, Error> {
    // WHY: with no place to look there is no file, which is a machine without a config, not a failure; `--init`
    // and a named file are the callers that need a place, and they have one or say so.
    let Ok(place) = path::resolve(os, flag, env) else {
        return Ok(Loaded::default());
    };
    let bytes = match fs::read(&place.path) {
        Ok(bytes) => bytes,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) && !place.by_hand() =>
        {
            return Ok(Loaded {
                place: Some(place),
                file: None,
            });
        }
        Err(error) => {
            return Err(Error::Unreadable {
                path: place.path,
                named: place.named,
                error,
            });
        }
    };
    let text = std::str::from_utf8(&bytes).map_err(|error| Error::NotUtf8 {
        path: place.path.clone(),
        valid_up_to: error.valid_up_to(),
    })?;
    let file = File::parse(text, &place.path)?;
    Ok(Loaded {
        place: Some(place),
        file: Some(file),
    })
}

pub(crate) fn init(os: Os, flag: Option<&Path>, env: Env<'_>) -> Result<Place, Error> {
    let place = path::resolve(os, flag, env).map_err(Error::NoPlace)?;
    let write = |error| Error::Write {
        path: place.path.clone(),
        error,
    };
    if let Some(folder) = place
        .path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        fs::create_dir_all(folder).map_err(write)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&place.path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Error::Exists {
                    path: place.path.clone(),
                }
            } else {
                write(error)
            }
        })?;
    file.write_all(STARTER.as_bytes()).map_err(write)?;
    Ok(place)
}

#[cfg(test)]
mod tests;
