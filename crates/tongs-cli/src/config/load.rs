use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use tongs_core::hooks::sha256_hex;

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

pub(crate) const FOLDER_FILE: &str = ".tongs/config.json";

// PIN(2026-12-16): design value; a folder's config file is a few hundred bytes, and the cap keeps a large
// unrelated file in a repository out of memory.
const FOLDER_MAX_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderFile {
    pub(crate) path: PathBuf,
    pub(crate) key: String,
    pub(crate) read: Result<FolderRead, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderRead {
    pub(crate) file: File,
    pub(crate) trusted: File,
    pub(crate) held: Vec<String>,
    pub(crate) left: Vec<String>,
    pub(crate) sha256: String,
    pub(crate) text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Loaded {
    pub(super) place: Option<Place>,
    pub(super) file: Option<File>,
    pub(super) folder: Option<FolderFile>,
}

impl Loaded {
    pub(crate) fn place(&self) -> Option<&Place> {
        self.place.as_ref()
    }

    pub(crate) fn found(&self) -> Option<(&Place, &File)> {
        self.place.as_ref().zip(self.file.as_ref())
    }

    pub(crate) fn folder(&self) -> Option<&FolderFile> {
        self.folder.as_ref()
    }

    pub(crate) fn folder_read(&self) -> Option<(&Path, &File)> {
        let folder = self.folder.as_ref()?;
        let read = folder.read.as_ref().ok()?;
        Some((&folder.path, &read.file))
    }

    pub(crate) fn in_folder(mut self, folder: Option<&Path>) -> Self {
        self.folder = folder.and_then(|folder| {
            let path = folder.join(FOLDER_FILE);
            // WHY: a config file named by hand that is the folder's own file is read once, whole, as the user's.
            if self.place.as_ref().is_some_and(|place| place.path == path) {
                return None;
            }
            // WHY: trust is recorded under the folder's canonical path, the key repository hooks use, so a folder
            // reached through a link or a relative path is the same folder.
            let key = fs::canonicalize(folder)
                .unwrap_or_else(|_| folder.to_path_buf())
                .to_string_lossy()
                .into_owned();
            read_folder(&path).map(|read| FolderFile { path, key, read })
        });
        self
    }
}

fn read_folder(path: &Path) -> Option<Result<FolderRead, String>> {
    // WHY: the file may be one a cloned repository brought: a link, a pipe or a device at this path is never
    // opened, and no more than the cap is read whatever the size said.
    let size = match fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() => {
            return Some(Err(
                "it is not a regular file (a link, a folder or a device is not read)".to_owned(),
            ));
        }
        Ok(meta) => meta.len(),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return None;
        }
        Err(error) => return Some(Err(error.to_string())),
    };
    if size > FOLDER_MAX_BYTES {
        return Some(Err(format!(
            "it is {size} bytes, over the {FOLDER_MAX_BYTES} a folder's config file may be"
        )));
    }
    let read = fs::File::open(path)
        .and_then(|file| {
            let mut bytes = Vec::new();
            file.take(FOLDER_MAX_BYTES + 1).read_to_end(&mut bytes)?;
            Ok(bytes)
        })
        .map_err(|error| error.to_string())
        .and_then(|bytes| {
            if bytes.len() as u64 > FOLDER_MAX_BYTES {
                return Err(format!(
                    "it is over the {FOLDER_MAX_BYTES} bytes a folder's config file may be"
                ));
            }
            String::from_utf8(bytes).map_err(|error| {
                format!(
                    "it is not UTF-8 from byte {}",
                    error.utf8_error().valid_up_to()
                )
            })
        })
        .and_then(|text| {
            let sha256 = sha256_hex(text.as_bytes());
            File::parse_folder(&text, path)
                .map(|parse| FolderRead {
                    file: parse.file,
                    trusted: parse.trusted,
                    held: parse.held,
                    left: parse.left,
                    sha256,
                    text: text.clone(),
                })
                .map_err(|error| error.to_string())
        });
    Some(read)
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
                folder: None,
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
        folder: None,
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
