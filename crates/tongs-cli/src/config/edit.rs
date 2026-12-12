//! `tongs config get|set|unset`: reads or changes one key of the config file without touching anything else in it.
//!
//! The file is JSON with whole-line `//` comments, and a person's own comments, order and spacing are theirs. So a change
//! is a splice, not a rewrite: the text is scanned for the object and the member the key names (a comment line is never
//! part of the scan, so a commented-out `// "memory": "off"` is no member), and only the bytes of that member's value are
//! replaced, or one member is added before the object's closing brace, or one member is removed with its comma and its
//! line. Everything else stays byte for byte, a byte order mark and the file's line ends included.
//!
//! Nothing is written that the typed parser would refuse: the spliced text is read again by [`File::parse`], and the file
//! is replaced by a rename of a finished temporary file in the same folder, so a failure at any step leaves the old file.
//! What cannot be done safely is refused by name: a key that holds several values (`engines`, `mcpServers`,
//! `permissions`), a file whose top level is not one object, a `show` that is not an object, a file that is a symbolic
//! link (a rename would replace the link, not the file it points to).

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use tongs_tui::ShowKey;

use super::error::{EditRefused, Error};
use super::file::File;
use super::keys::{Kind, kind_of, path_of};
use super::path::Place;
use super::resolve::show_key;

/// What a change does to the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    /// Write this JSON text as the key's value.
    Set(String),
    /// Remove the key from the file.
    Unset,
}

/// The JSON text `value` is written as for the key `path` (a path of [`KEYS`](super::keys::KEYS), as [`path_of`] gives
/// it): what is typed is a JSON boolean or whole number as it is, a list of words for `show.speed` an array, and anything
/// else a string.
///
/// # Errors
///
/// [`EditRefused::Value`] for `null`, an array or an object typed as the value of a key that is not `show.speed`.
pub(crate) fn literal(path: &str, value: &str) -> Result<String, Error> {
    let refused = |why: &'static str| {
        Error::EditRefused(EditRefused::Value {
            key: path.to_owned(),
            why,
        })
    };
    if path == show_key(ShowKey::Speed) && !matches!(value, "all" | "off") {
        // `all` and `off` are words; anything else is a list of parts, however many, typed with commas.
        let words: Vec<&str> = value.split(',').map(str::trim).collect();
        return serde_json::to_string(&words).map_err(|_| refused("is not a list of words"));
    }
    match serde_json::from_str::<serde_json::Value>(value) {
        Ok(serde_json::Value::Bool(flag)) => Ok(flag.to_string()),
        Ok(serde_json::Value::Number(number)) if number.is_u64() || number.is_i64() => {
            Ok(number.to_string())
        }
        Ok(serde_json::Value::Number(_)) => Err(refused("is not a whole number")),
        Ok(serde_json::Value::String(text)) => {
            serde_json::to_string(&text).map_err(|_| refused("is not text"))
        }
        Ok(serde_json::Value::Null) => {
            Err(refused("is null: `tongs config unset KEY` removes a key"))
        }
        Ok(serde_json::Value::Array(_) | serde_json::Value::Object(_)) => Err(refused(
            "is a list or an object: a key takes one word (`show.speed` takes words separated by commas)",
        )),
        Err(_) => serde_json::to_string(value).map_err(|_| refused("is not text")),
    }
}

/// `text` changed by `op` at the key `path` (dotted, one level deep at most), as the typed parser reads it for the file at
/// `place`; `text` is `None` for a file that is not there yet.
///
/// # Errors
///
/// [`Error::EditRefused`] for what cannot be spliced safely or that leaves nothing to remove; whatever [`File::parse`]
/// refuses of the text before the change (that file is not touched) or after it (nothing is written).
pub(crate) fn changed(
    text: Option<&str>,
    path: &str,
    op: &Op,
    place: &Path,
    key: &str,
) -> Result<String, Error> {
    let Some(text) = text else {
        return match op {
            Op::Set(literal) => Ok(fresh(path, literal, place, key)?),
            Op::Unset => Err(Error::EditRefused(EditRefused::NotSet {
                key: key.to_owned(),
                path: place.to_path_buf(),
                absent: true,
            })),
        };
    };
    File::parse(text, place)?;
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mask = masked(text);
    let open =
        first_open(&mask).ok_or_else(|| unsafe_shape(place, "its top level is not one object"))?;
    let parts: Vec<&str> = path.split('.').collect();
    let unit = unit_of(text, &mask, open);
    let spliced = Splicer {
        text,
        mask: &mask,
        eol,
        unit: &unit,
        place,
        key,
    }
    .edit(open, 0, &parts, op)?;
    File::parse(&spliced, place).map_err(|error| {
        Error::EditRefused(EditRefused::Result {
            key: key.to_owned(),
            error: error.to_string(),
        })
    })?;
    Ok(spliced)
}

/// The text of a file that holds only `path` set to `literal`.
fn fresh(path: &str, literal: &str, place: &Path, key: &str) -> Result<String, Error> {
    let mut inner = literal.to_owned();
    let parts: Vec<&str> = path.split('.').collect();
    for name in parts.iter().skip(1).rev() {
        inner = format!("{{\n    \"{name}\": {inner}\n  }}");
    }
    let text = format!(
        "{{\n  \"{}\": {inner}\n}}\n",
        parts.first().copied().unwrap_or(path)
    );
    File::parse(&text, place).map_err(|error| {
        Error::EditRefused(EditRefused::Result {
            key: key.to_owned(),
            error: error.to_string(),
        })
    })?;
    Ok(text)
}

fn unsafe_shape(place: &Path, why: &'static str) -> Error {
    Error::EditRefused(EditRefused::Shape {
        path: place.to_path_buf(),
        why,
    })
}

/// `text` as bytes with each comment line (and a byte order mark) blanked, so that offsets are the text's own and a
/// comment is never read as structure.
fn masked(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\r', '\n']);
        if content.trim_start_matches([' ', '\t']).starts_with("//") {
            out.extend(std::iter::repeat_n(b' ', content.len()));
            out.extend_from_slice(line.get(content.len()..).unwrap_or("").as_bytes());
        } else {
            out.extend_from_slice(line.as_bytes());
        }
    }
    if text.starts_with('\u{feff}') {
        for byte in out.iter_mut().take(3) {
            *byte = b' ';
        }
    }
    out
}

/// The index of the `{` that opens the file's one object, when it is what the text begins with and ends with.
fn first_open(mask: &[u8]) -> Option<usize> {
    let start = skip_space(mask, 0);
    let end = mask.iter().rposition(|byte| !is_space(*byte))?;
    (mask.get(start) == Some(&b'{') && mask.get(end) == Some(&b'}')).then_some(start)
}

const fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn skip_space(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(|byte| is_space(*byte)) {
        at += 1;
    }
    at
}

/// The index after the string that starts at `at` (a quote).
fn string_end(bytes: &[u8], at: usize) -> Option<usize> {
    let mut i = at + 1;
    while let Some(byte) = bytes.get(i) {
        match byte {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// The index after the value that starts at `at`.
fn value_end(bytes: &[u8], at: usize) -> Option<usize> {
    match bytes.get(at)? {
        b'"' => string_end(bytes, at),
        b'{' | b'[' => {
            let mut depth = 0_usize;
            let mut i = at;
            while let Some(byte) = bytes.get(i) {
                match byte {
                    b'"' => {
                        i = string_end(bytes, i)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            None
        }
        _ => {
            let mut i = at;
            while bytes
                .get(i)
                .is_some_and(|byte| !is_space(*byte) && !matches!(byte, b',' | b'}' | b']'))
            {
                i += 1;
            }
            Some(i)
        }
    }
}

/// One member of an object, as offsets into the text.
struct Member {
    name: String,
    /// The key's opening quote.
    start: usize,
    /// The value's first byte, and the byte after its last.
    value: (usize, usize),
}

/// An object the text holds: the `{`, the `}`, and each member.
struct Object {
    open: usize,
    close: usize,
    members: Vec<Member>,
}

fn scan(text: &str, bytes: &[u8], open: usize) -> Option<Object> {
    let mut i = open + 1;
    let mut members = Vec::new();
    loop {
        i = skip_space(bytes, i);
        match bytes.get(i)? {
            b'}' => {
                return Some(Object {
                    open,
                    close: i,
                    members,
                });
            }
            b',' => i += 1,
            b'"' => {
                let end = string_end(bytes, i)?;
                let name = serde_json::from_str::<String>(text.get(i..end)?).ok()?;
                let colon = skip_space(bytes, end);
                if bytes.get(colon) != Some(&b':') {
                    return None;
                }
                let first = skip_space(bytes, colon + 1);
                let last = value_end(bytes, first)?;
                members.push(Member {
                    name,
                    start: i,
                    value: (first, last),
                });
                i = last;
            }
            _ => return None,
        }
    }
}

/// The start of the line that holds `at`.
fn line_start(bytes: &[u8], at: usize) -> usize {
    bytes
        .get(..at)
        .and_then(|head| head.iter().rposition(|byte| *byte == b'\n'))
        .map_or(0, |newline| newline + 1)
}

/// The indentation one level of the file uses: the leading white space of its first member's line, or two spaces.
fn unit_of(text: &str, mask: &[u8], open: usize) -> String {
    let Some(first) = scan(text, mask, open).and_then(|object| object.members.into_iter().next())
    else {
        return "  ".to_owned();
    };
    let start = line_start(mask, first.start);
    match text.get(start..first.start) {
        Some(lead) if !lead.is_empty() && lead.chars().all(|c| c == ' ' || c == '\t') => {
            lead.to_owned()
        }
        _ => "  ".to_owned(),
    }
}

/// What the splice needs to know about the text it changes.
struct Splicer<'a> {
    text: &'a str,
    mask: &'a [u8],
    eol: &'a str,
    unit: &'a str,
    place: &'a Path,
    key: &'a str,
}

impl Splicer<'_> {
    /// The text with `op` done at `path` inside the object that opens at `open`, `depth` objects deep.
    fn edit(&self, open: usize, depth: usize, path: &[&str], op: &Op) -> Result<String, Error> {
        let object = scan(self.text, self.mask, open).ok_or_else(|| {
            unsafe_shape(self.place, "it could not be read as objects and members")
        })?;
        let Some((head, rest)) = path.split_first() else {
            return Err(unsafe_shape(self.place, "no key was named"));
        };
        let at = object
            .members
            .iter()
            .position(|member| member.name == *head);
        match (at, rest.is_empty(), op) {
            (Some(index), true, Op::Set(literal)) => {
                let member = self.member(&object, index)?;
                Ok(self.spliced(member.value.0, member.value.1, literal))
            }
            (Some(index), true, Op::Unset) => self.remove(&object, index),
            (Some(index), false, _) => {
                let member = self.member(&object, index)?;
                if self.mask.get(member.value.0) != Some(&b'{') {
                    return Err(unsafe_shape(
                        self.place,
                        "the table its key lies in is not an object there",
                    ));
                }
                self.edit(member.value.0, depth + 1, rest, op)
            }
            (None, true, Op::Set(literal)) => Ok(self.insert(&object, depth, head, literal)),
            (None, false, Op::Set(literal)) => {
                let mut inner = literal.clone();
                for (level, name) in rest.iter().enumerate().rev() {
                    let indent = self.unit.repeat(depth + 2 + level);
                    let close = self.unit.repeat(depth + 1 + level);
                    inner = format!(
                        "{{{eol}{indent}\"{name}\": {inner}{eol}{close}}}",
                        eol = self.eol
                    );
                }
                Ok(self.insert(&object, depth, head, &inner))
            }
            (None, _, Op::Unset) => Err(Error::EditRefused(EditRefused::NotSet {
                key: self.key.to_owned(),
                path: self.place.to_path_buf(),
                absent: false,
            })),
        }
    }

    fn member<'o>(&self, object: &'o Object, index: usize) -> Result<&'o Member, Error> {
        object
            .members
            .get(index)
            .ok_or_else(|| unsafe_shape(self.place, "a member could not be found again"))
    }

    fn spliced(&self, from: usize, to: usize, with: &str) -> String {
        format!(
            "{}{with}{}",
            self.text.get(..from).unwrap_or_default(),
            self.text.get(to..).unwrap_or_default()
        )
    }

    /// A member `"name": literal` added to the object, after its last member.
    fn insert(&self, object: &Object, depth: usize, name: &str, literal: &str) -> String {
        let quoted = serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""));
        let member = format!("{quoted}: {literal}");
        let indent = self.unit.repeat(depth + 1);
        match object.members.last() {
            None if object.close == object.open + 1 => {
                let close = self.unit.repeat(depth);
                format!(
                    "{}{eol}{indent}{member}{eol}{close}{}",
                    self.text.get(..=object.open).unwrap_or_default(),
                    self.text.get(object.close..).unwrap_or_default(),
                    eol = self.eol
                )
            }
            None => format!(
                "{}{eol}{indent}{member}{}",
                self.text.get(..=object.open).unwrap_or_default(),
                self.text.get(object.open + 1..).unwrap_or_default(),
                eol = self.eol
            ),
            Some(last) => {
                let start = line_start(self.mask, last.start);
                let lead = self.text.get(start..last.start).unwrap_or_default();
                let separator = if lead.chars().all(|c| c == ' ' || c == '\t') {
                    format!("{}{lead}", self.eol)
                } else {
                    " ".to_owned()
                };
                self.spliced(last.value.1, last.value.1, &format!(",{separator}{member}"))
            }
        }
    }

    /// The text without the member `index` of the object, its comma and, when it stands alone on its line, the line.
    fn remove(&self, object: &Object, index: usize) -> Result<String, Error> {
        let member = self.member(object, index)?;
        let start = line_start(self.mask, member.start);
        let alone_before = self
            .text
            .get(start..member.start)
            .is_some_and(|lead| lead.chars().all(|c| c == ' ' || c == '\t'));
        let mut after = skip_blank(self.mask, member.value.1);
        let has_comma = self.mask.get(after) == Some(&b',');
        if has_comma {
            after = skip_blank(self.mask, after + 1);
        }
        let line_end = if self.mask.get(after) == Some(&b'\n') {
            Some(after + 1)
        } else if self.mask.get(after) == Some(&b'\r') && self.mask.get(after + 1) == Some(&b'\n') {
            Some(after + 2)
        } else {
            None
        };
        // The comma that ends the member before this one, which a last member takes with it.
        let previous_comma = match index.checked_sub(1) {
            Some(before) if !has_comma => {
                let previous = self.member(object, before)?;
                let at = skip_blank(self.mask, previous.value.1);
                (self.mask.get(at) == Some(&b',')).then_some(at)
            }
            Some(_) | None => None,
        };
        let text = match (alone_before.then_some(line_end).flatten(), previous_comma) {
            (Some(end), None) => self.spliced(start, end, ""),
            (Some(end), Some(comma)) => {
                // The later cut first, so the earlier offset stays where it is.
                let cut = self.spliced(start, end, "");
                Self::without(&cut, comma, comma + 1)
            }
            (None, Some(comma)) => self.spliced(comma, member.value.1, ""),
            (None, None) if has_comma => self.spliced(member.start, after, ""),
            (None, None) => self.spliced(member.start, member.value.1, ""),
        };
        Ok(text)
    }

    fn without(text: &str, from: usize, to: usize) -> String {
        format!(
            "{}{}",
            text.get(..from).unwrap_or_default(),
            text.get(to..).unwrap_or_default()
        )
    }
}

/// The index of the first byte at or after `at` that is not a space or a tab.
fn skip_blank(bytes: &[u8], mut at: usize) -> usize {
    while matches!(bytes.get(at), Some(b' ' | b'\t')) {
        at += 1;
    }
    at
}

/// Replaces the file at `place` with `text`: written whole to a temporary file in the same folder, with the old file's
/// permissions, then renamed over it. A file that does not exist yet gets its folder made.
///
/// # Errors
///
/// [`EditRefused::Symlink`] for a link; [`Error::Write`] for anything the file system refuses; the old file stays.
pub(crate) fn write_atomic(place: &Place, text: &str) -> Result<(), Error> {
    let path = &place.path;
    let write = |error: io::Error| Error::Write {
        path: path.clone(),
        error,
    };
    let existing = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(Error::EditRefused(EditRefused::Symlink {
                path: path.clone(),
            }));
        }
        Ok(meta) => Some(meta),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(write(error)),
    };
    let folder = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .map_or_else(|| Path::new(".").to_path_buf(), Path::to_path_buf);
    fs::create_dir_all(&folder).map_err(write)?;
    let temporary = folder.join(format!(
        ".{}.tongs-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("config"),
        std::process::id()
    ));
    let made = (|| -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if let Some(meta) = &existing {
            fs::set_permissions(&temporary, meta.permissions())?;
        }
        fs::rename(&temporary, path)
    })();
    if let Err(error) = made {
        // The temporary file is ours and half made: it goes, and the error is the one that stopped the write.
        fs::remove_file(&temporary).ok();
        return Err(write(error));
    }
    Ok(())
}

/// The text of the config file at `place`, or `None` for the platform's place when nothing is there (a file a person named
/// that is not there is a mistake, as everywhere else).
///
/// # Errors
///
/// [`Error::Unreadable`] and [`Error::NotUtf8`], as [`super::load::load`] refuses them.
pub(crate) fn read_text(place: &Place) -> Result<Option<String>, Error> {
    let bytes = match fs::read(&place.path) {
        Ok(bytes) => bytes,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) && !place.by_hand() =>
        {
            return Ok(None);
        }
        Err(error) => {
            return Err(Error::Unreadable {
                path: place.path.clone(),
                named: place.named,
                error,
            });
        }
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| Error::NotUtf8 {
            path: place.path.clone(),
            valid_up_to: error.utf8_error().valid_up_to(),
        })
}

/// Whether `key` is one `get`, `set` and `unset` take, and its path in the file.
///
/// # Errors
///
/// [`EditRefused::Key`] for a key that is not one, or that holds several values.
pub(crate) fn settable_path(key: &str) -> Result<String, Error> {
    match kind_of(key) {
        Some(Kind::Shown(_) | Kind::Start | Kind::Session) => Ok(path_of(key)),
        Some(Kind::Structured) => Err(Error::EditRefused(EditRefused::Key {
            key: key.to_owned(),
            why: "holds several values: edit the config file",
        })),
        None => Err(Error::EditRefused(EditRefused::Key {
            key: key.to_owned(),
            why: "is not a key of the config file (`tongs config` lists them)",
        })),
    }
}

#[cfg(test)]
mod tests;
