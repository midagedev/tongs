//! The config file read from disk, and the starter `tongs config --init` writes. Blocking file IO, done before the
//! async runtime starts (R19).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use super::error::Error;
use super::file::File;
use super::path::{self, Place};
use crate::app::Env;
use crate::state_dir::Os;

/// What `tongs config --init` writes: one engine for a server on this machine, with the keys that give it a floor and a
/// meter and a comment line on what each wants of which server, and one for a hosted API that reads its key from a
/// variable, to show the fields. It is valid input to [`File::parse`] (a test holds it to that); a line that starts with
/// `//` is a comment there.
///
/// The `local` engine's two values are the ones both servers were measured to give a verdict of `met` with, on
/// llama-server and on bloomery-serve (`--reuse live-append:1 --exclusive`).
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

/// The config file as found: where it is, and what it holds when it is there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Loaded {
    pub(super) place: Option<Place>,
    pub(super) file: Option<File>,
}

impl Loaded {
    /// Where the file is, or would be; `None` when no place could be named.
    pub(crate) fn place(&self) -> Option<&Place> {
        self.place.as_ref()
    }

    /// The file's place and values, when it exists.
    pub(crate) fn found(&self) -> Option<(&Place, &File)> {
        self.place.as_ref().zip(self.file.as_ref())
    }
}

/// Finds and reads the config file: the one `flag` names, else `$TONGS_CONFIG`, else the platform's place. A file
/// that is not there is no config, unless a person named it.
///
/// # Errors
///
/// [`Error::Unreadable`] for a file that cannot be read, and for a file a person named that is not there;
/// [`Error::NotUtf8`]; then everything [`File::parse`] refuses.
pub(crate) fn load(os: Os, flag: Option<&Path>, env: Env<'_>) -> Result<Loaded, Error> {
    // R4 reason: with no place to look there is no file, which is a machine without a config, not a failure; `--init`
    // and a named file are the callers that need a place, and they have one or say so.
    let Ok(place) = path::resolve(os, flag, env) else {
        return Ok(Loaded::default());
    };
    let bytes = match fs::read(&place.path) {
        Ok(bytes) => bytes,
        // A parent of the platform's place that is a file (`NotADirectory`) holds no config either: a machine that
        // never had one keeps working as before.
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

/// Writes [`STARTER`] where the config file goes, making its folder, and never over a file that is there.
///
/// # Errors
///
/// [`Error::NoPlace`] when no place can be named; [`Error::Exists`] when a file is there; [`Error::Write`] when the
/// folder or the file cannot be made.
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
    // `create_new` is the check and the creation in one step, so a file made in between is not written over.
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
