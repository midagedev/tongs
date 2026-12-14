//! Journal format v1: one entry as one line of JSON, written in a fixed key order and read strictly.
//!
//! Reading takes the line's top-level fields as raw JSON slices first, so `v` is checked before anything else is
//! read: a line from a newer format is [`FormatError::UnknownVersion`], whatever its other fields are. Then `kind`,
//! the common fields, and the kind's fields, each of which must be one the kind declares. Raw slices keep the bytes of
//! a header's tool specs and settings exactly as written.

use std::borrow::Cow;
use std::fmt;

use serde::de::value::MapDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use super::{Entry, EntryBody, Kind, NoteKind, Origin, RESERVED_KINDS};
use crate::ids::EntryId;
use crate::units::UnixMillis;

/// The journal format this build writes and reads: the `v` of every line.
pub const FORMAT_VERSION: u64 = 1;

/// A journal line this build cannot read as an entry, or an entry it cannot write. Each names the line (counted from
/// 1) so a person can find it with `sed -n`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    /// Not a JSON object, a missing or ill-typed common field, or a kind field of the wrong shape.
    #[error(
        "malformed: line {line} is not a journal entry: {detail} — the journal is damaged; restore it from a copy"
    )]
    Malformed {
        /// The line, counted from 1.
        line: u64,
        /// What the reader found wrong.
        detail: String,
    },
    /// `v` is a format this build does not read.
    #[error(
        "unknown_version: line {line} is journal format v{version}; this build reads v1 — upgrade tongs"
    )]
    UnknownVersion {
        /// The line, counted from 1.
        line: u64,
        /// The line's `v`.
        version: u64,
    },
    /// `kind` is not a kind of format v1.
    #[error(
        "unknown_kind: line {line} has kind `{kind}`, which journal format v1 does not have — upgrade tongs"
    )]
    UnknownKind {
        /// The line, counted from 1.
        line: u64,
        /// The line's `kind`, as written.
        kind: String,
    },
    /// `kind` is one design §3.1 names for a later milestone (`job`, `item`, `cache`).
    #[error(
        "reserved_kind: line {line} has kind `{kind}`, which a later tongs writes — upgrade tongs"
    )]
    ReservedKind {
        /// The line, counted from 1.
        line: u64,
        /// The line's `kind`.
        kind: String,
    },
    /// A top-level field the line's kind does not declare.
    #[error(
        "unknown_field: line {line} ({kind}) has field `{field}`, which this build does not read — upgrade tongs"
    )]
    UnknownField {
        /// The line, counted from 1.
        line: u64,
        /// The line's kind.
        kind: Kind,
        /// The field's name.
        field: String,
    },
    /// The entry did not serialise; every type in it serialises, so this names a defect.
    #[error(
        "unencodable: entry {id} did not serialise: {detail} — this is a tongs defect; report it"
    )]
    Unencodable {
        /// The entry.
        id: EntryId,
        /// What the serialiser said.
        detail: String,
    },
    /// The entry breaks a rule the reader holds, so the line it would be written as is one this build refuses to read:
    /// nothing is written.
    #[error(
        "unwritable: entry {id} breaks a rule of the format: {rule} — build the entry as the format says; nothing was written"
    )]
    Unwritable {
        /// The entry.
        id: EntryId,
        /// The rule, as the reader words it.
        rule: &'static str,
    },
}

/// Reusable top-level field buffer shared across lines while replaying a journal.
pub(crate) struct FieldBuf<'a>(Vec<(Cow<'a, str>, &'a RawValue)>);

impl FieldBuf<'_> {
    /// An empty buffer with room for a typical entry's top-level fields.
    pub(crate) fn new() -> Self {
        Self(Vec::with_capacity(16))
    }
}

/// Writes the fixed common prefix (`v`, `id`, `parent`, `at`, `kind`) and merges the JSON object `entry.body`
/// serializes into, without `#[serde(flatten)]`'s `FlatMapSerializer` monomorphizations.
fn write_entry_json(entry: &Entry, out: &mut Vec<u8>) -> Result<(), serde_json::Error> {
    out.extend_from_slice(br#"{"v":"#);
    serde_json::to_writer(&mut *out, &FORMAT_VERSION)?;
    out.extend_from_slice(br#","id":"#);
    serde_json::to_writer(&mut *out, &entry.id)?;
    out.extend_from_slice(br#","parent":"#);
    serde_json::to_writer(&mut *out, &entry.parent)?;
    out.extend_from_slice(br#","at":"#);
    serde_json::to_writer(&mut *out, &entry.at)?;
    out.extend_from_slice(br#","kind":"#);
    serde_json::to_writer(&mut *out, &entry.kind())?;
    let body_start = out.len();
    serde_json::to_writer(&mut *out, &entry.body)?;
    match out.get(body_start..) {
        Some(b"{}") => {
            out.truncate(body_start);
            out.push(b'}');
        }
        Some([b'{', ..]) => {
            if let Some(first) = out.get_mut(body_start) {
                *first = b',';
            }
        }
        _ => {
            return Err(serde::ser::Error::custom(
                "entry body did not serialize as a JSON object",
            ));
        }
    }
    Ok(())
}

impl Entry {
    /// Appends the entry's journal line, with its newline, to `out`.
    ///
    /// # Errors
    ///
    /// [`FormatError::Unwritable`] for an entry that breaks a rule the reader holds (`entry_rule`), the one check both
    /// sides make, so no line is written that [`Entry::from_line`] refuses; [`FormatError::Unencodable`] if
    /// serialisation fails, which no value of these types does.
    pub fn write_line(&self, out: &mut Vec<u8>) -> Result<(), FormatError> {
        entry_rule(self.parent, &self.body)
            .map_err(|rule| FormatError::Unwritable { id: self.id, rule })?;
        let start = out.len();
        if let Err(error) = write_entry_json(self, out) {
            out.truncate(start);
            return Err(FormatError::Unencodable {
                id: self.id,
                detail: error.to_string(),
            });
        }
        out.push(b'\n');
        Ok(())
    }

    /// Reads one journal line, without its newline. `line` is its number, counted from 1, for the error.
    ///
    /// # Errors
    ///
    /// [`FormatError::UnknownVersion`] when `v` is not 1 (checked first); [`FormatError::ReservedKind`] or
    /// [`FormatError::UnknownKind`] for a kind this build does not read; [`FormatError::UnknownField`] for a
    /// top-level field the kind does not declare; [`FormatError::Malformed`] for anything else that is not an entry.
    pub fn from_line(text: &[u8], line: u64) -> Result<Self, FormatError> {
        let mut buf = FieldBuf::new();
        Self::from_line_in(text, line, &mut buf)
    }

    /// Reads one journal line reusing `buf`'s allocation across lines.
    pub(crate) fn from_line_in<'a>(
        text: &'a [u8],
        line: u64,
        buf: &mut FieldBuf<'a>,
    ) -> Result<Self, FormatError> {
        let malformed = |detail: String| FormatError::Malformed { line, detail };
        let mut fields =
            TopFields::read_into(text, &mut buf.0).map_err(|error| malformed(error.to_string()))?;

        let version: u64 = fields.take("v", line)?;
        if version != FORMAT_VERSION {
            return Err(FormatError::UnknownVersion { line, version });
        }
        let kind_name: Key<'a> = fields.take("kind", line)?;
        if RESERVED_KINDS.contains(&kind_name.0.as_ref()) {
            return Err(FormatError::ReservedKind {
                line,
                kind: kind_name.0.into_owned(),
            });
        }
        let Some(kind) = Kind::parse(kind_name.0.as_ref()) else {
            return Err(FormatError::UnknownKind {
                line,
                kind: kind_name.0.into_owned(),
            });
        };
        let id = fields.take("id", line)?;
        let parent: Option<EntryId> = fields.take("parent", line)?;
        let at: UnixMillis = fields.take("at", line)?;

        let declared = declared_fields(kind);
        if let Some((field, _)) = fields
            .0
            .iter()
            .find(|(name, _)| !declared.contains(&name.as_ref()))
        {
            return Err(FormatError::UnknownField {
                line,
                kind,
                field: field.as_ref().to_owned(),
            });
        }
        let body = fields
            .body(kind)
            .map_err(|error| malformed(format!("in its {kind} fields: {error}")))?;
        entry_rule(parent, &body).map_err(|rule| malformed(rule.to_owned()))?;
        Ok(Self {
            id,
            parent,
            at,
            body,
        })
    }
}

/// The rules an entry keeps whatever the line says, which the writer and the reader both call so that neither can accept
/// what the other refuses, each written once: an image belongs to an attachment entry, and a folder is recorded on a
/// session's first header only (the entry with no parent). The texts are the reader's, as it has always worded them.
fn entry_rule(parent: Option<EntryId>, body: &EntryBody) -> Result<(), &'static str> {
    match body {
        EntryBody::User(user) if user.image.is_some() && user.origin != Origin::Attachment => Err(
            "in its user fields: an image belongs to an attachment entry, and this one is not one",
        ),
        EntryBody::Header(header) if parent.is_some() && !header.folder.is_unrecorded() => {
            Err("in its header fields: a folder is recorded on a session's first header only")
        }
        EntryBody::Note(note) if (note.note == NoteKind::Message) != note.mail.is_some() => {
            Err("in its note fields: a message note holds its mail, and no other note does")
        }
        EntryBody::User(_)
        | EntryBody::Header(_)
        | EntryBody::Assistant(_)
        | EntryBody::Tool(_)
        | EntryBody::Command(_)
        | EntryBody::Cut(_)
        | EntryBody::Note(_)
        | EntryBody::Hook(_)
        | EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Empty(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Policy(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_) => Ok(()),
    }
}

/// The field names each kind's type declares, pinned to every kind's derived `Deserialize` by the test suite.
const fn declared_fields(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Header => &[
            "system", "tools", "settings", "wire", "why", "folder", "added",
        ],
        Kind::User => &["text", "origin", "image"],
        Kind::Assistant => &["answer", "request", "usage", "speed", "verdict", "model"],
        Kind::Tool => &["call", "result", "images", "check"],
        Kind::Command => &["command", "ended", "output"],
        Kind::Cut => &["partial", "answer", "calls"],
        Kind::Note => &["note", "text", "mail"],
        Kind::Hook => &["event", "hook", "origin", "tool", "stop_return", "text"],
        Kind::Partial => &["request", "answer", "ended"],
        Kind::Refused => &["request", "answer", "error"],
        Kind::Empty => &[
            "answer", "request", "usage", "speed", "verdict", "reask", "model",
        ],
        Kind::Head => &["name", "to"],
        Kind::Started => &["entry", "call"],
        Kind::Fact => &["engine", "capability", "value", "source"],
        Kind::Policy | Kind::Inbox => &["event"],
        Kind::Engine => &["name", "engine"],
        Kind::Todo => &["edit", "items"],
        Kind::HookEffect => &["effect"],
    }
}

/// A JSON string key that borrows from the input slice when it contains no escapes, avoiding a heap allocation per key.
struct Key<'de>(Cow<'de, str>);

impl<'de> Deserialize<'de> for Key<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = Key<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON string")
            }

            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                v: &'de str,
            ) -> Result<Self::Value, E> {
                Ok(Key(Cow::Borrowed(v)))
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Key(Cow::Owned(v.to_owned())))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(Key(Cow::Owned(v)))
            }
        }
        deserializer.deserialize_str(KeyVisitor)
    }
}

/// A line's top-level fields as raw JSON slices of the line, borrowing keys where unescaped.
struct TopFields<'buf, 'a>(&'buf mut Vec<(Cow<'a, str>, &'a RawValue)>);

impl<'buf, 'a> TopFields<'buf, 'a> {
    /// Reads `text` as one JSON object with no repeated key and nothing after it into `buf`.
    fn read_into(
        text: &'a [u8],
        buf: &'buf mut Vec<(Cow<'a, str>, &'a RawValue)>,
    ) -> Result<Self, serde_json::Error> {
        buf.clear();
        let mut reader = serde_json::Deserializer::from_slice(text);
        reader.deserialize_map(FieldsVisitor(buf))?;
        reader.end()?;
        Ok(Self(buf))
    }

    /// Removes the common field `name` and reads it as `T`.
    fn take<T: Deserialize<'a>>(&mut self, name: &str, line: u64) -> Result<T, FormatError> {
        let Some(at) = self.0.iter().position(|(field, _)| field.as_ref() == name) else {
            return Err(FormatError::Malformed {
                line,
                detail: format!("it has no `{name}`"),
            });
        };
        let (_, raw) = self.0.swap_remove(at);
        T::deserialize(raw).map_err(|error| FormatError::Malformed {
            line,
            detail: format!("its `{name}` is not right: {error}"),
        })
    }

    /// Reads the remaining fields as the body of `kind`.
    fn body(self, kind: Kind) -> Result<EntryBody, serde_json::Error> {
        Ok(match kind {
            Kind::Header => EntryBody::Header(self.read_as()?),
            Kind::User => EntryBody::User(self.read_as()?),
            Kind::Assistant => EntryBody::Assistant(self.read_as()?),
            Kind::Tool => EntryBody::Tool(self.read_as()?),
            Kind::Command => EntryBody::Command(self.read_as()?),
            Kind::Cut => EntryBody::Cut(self.read_as()?),
            Kind::Note => EntryBody::Note(self.read_as()?),
            Kind::Hook => EntryBody::Hook(self.read_as()?),
            Kind::Partial => EntryBody::Partial(self.read_as()?),
            Kind::Refused => EntryBody::Refused(self.read_as()?),
            Kind::Empty => EntryBody::Empty(self.read_as()?),
            Kind::Head => EntryBody::Head(self.read_as()?),
            Kind::Started => EntryBody::Started(self.read_as()?),
            Kind::Fact => EntryBody::Fact(self.read_as()?),
            Kind::Policy => EntryBody::Policy(self.read_as()?),
            Kind::Engine => EntryBody::Engine(self.read_as()?),
            Kind::Inbox => EntryBody::Inbox(self.read_as()?),
            Kind::Todo => EntryBody::Todo(self.read_as()?),
            Kind::HookEffect => EntryBody::HookEffect(self.read_as()?),
        })
    }

    /// Reads the fields as one `T`, each value from its raw slice.
    #[inline(never)]
    fn read_as<T: Deserialize<'a>>(self) -> Result<T, serde_json::Error> {
        T::deserialize(MapDeserializer::<_, serde_json::Error>::new(
            self.0.drain(..),
        ))
    }
}

/// Collects an object's fields as raw slices and refuses a repeated key.
struct FieldsVisitor<'buf, 'de>(&'buf mut Vec<(Cow<'de, str>, &'de RawValue)>);

impl<'de> Visitor<'de> for FieldsVisitor<'_, 'de> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("one JSON object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        while let Some((Key(name), value)) = map.next_entry::<Key<'de>, &'de RawValue>()? {
            if self.0.iter().any(|(seen, _)| *seen == name) {
                return Err(serde::de::Error::custom(format_args!(
                    "the key `{name}` is repeated"
                )));
            }
            self.0.push((name, value));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;

    use super::*;
    use crate::entry::{
        AssistantEntry, CommandEntry, CutEntry, EmptyEntry, EngineEntry, FactEntry, HeadEntry,
        HeaderEntry, HookEffectEntry, HookEntry, InboxEntry, NoteEntry, PartialEntry, PolicyEntry,
        RefusedEntry, StartedEntry, TodoEntry, ToolEntry, UserEntry,
    };

    /// The field names `T`'s derived `Deserialize` declares: `T` is asked to read itself from a reader that records the
    /// list its `deserialize_struct` call names and then stops.
    fn fields_of<T: DeserializeOwned>() -> &'static [&'static str] {
        let mut probe = FieldProbe(&[]);
        // The read always stops with `ProbeStop`; only the recorded list matters.
        let _stopped = T::deserialize(&mut probe);
        probe.0
    }

    fn probed_fields(kind: Kind) -> &'static [&'static str] {
        match kind {
            Kind::Header => fields_of::<HeaderEntry>(),
            Kind::User => fields_of::<UserEntry>(),
            Kind::Assistant => fields_of::<AssistantEntry>(),
            Kind::Tool => fields_of::<ToolEntry>(),
            Kind::Command => fields_of::<CommandEntry>(),
            Kind::Cut => fields_of::<CutEntry>(),
            Kind::Note => fields_of::<NoteEntry>(),
            Kind::Hook => fields_of::<HookEntry>(),
            Kind::Partial => fields_of::<PartialEntry>(),
            Kind::Refused => fields_of::<RefusedEntry>(),
            Kind::Empty => fields_of::<EmptyEntry>(),
            Kind::Head => fields_of::<HeadEntry>(),
            Kind::Started => fields_of::<StartedEntry>(),
            Kind::Fact => fields_of::<FactEntry>(),
            Kind::Policy => fields_of::<PolicyEntry>(),
            Kind::Engine => fields_of::<EngineEntry>(),
            Kind::Inbox => fields_of::<InboxEntry>(),
            Kind::Todo => fields_of::<TodoEntry>(),
            Kind::HookEffect => fields_of::<HookEffectEntry>(),
        }
    }

    /// A reader that answers only `deserialize_struct`, recording its field list.
    struct FieldProbe(&'static [&'static str]);

    /// How a [`FieldProbe`] read always ends.
    #[derive(Debug)]
    struct ProbeStop;

    impl fmt::Display for ProbeStop {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a field probe reads no values")
        }
    }

    impl std::error::Error for ProbeStop {}

    impl serde::de::Error for ProbeStop {
        fn custom<T: fmt::Display>(_message: T) -> Self {
            Self
        }
    }

    impl<'de> Deserializer<'de> for &mut FieldProbe {
        type Error = ProbeStop;

        fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, ProbeStop> {
            Err(ProbeStop)
        }

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            fields: &'static [&'static str],
            _visitor: V,
        ) -> Result<V::Value, ProbeStop> {
            self.0 = fields;
            Err(ProbeStop)
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option unit
            unit_struct newtype_struct seq tuple tuple_struct map enum identifier ignored_any
        }
    }

    #[test]
    fn declared_fields_matches_every_kinds_derived_deserialize() {
        for kind in Kind::ALL {
            assert_eq!(
                declared_fields(kind),
                probed_fields(kind),
                "declared_fields({kind}) drifted from its derived Deserialize"
            );
        }
    }

    #[test]
    fn the_probe_reads_a_kinds_declared_fields() {
        assert_eq!(
            declared_fields(Kind::Head),
            &["name", "to"],
            "the probe returns the derive's field list, in declared order"
        );
        // RE-PIN(2026-12-12): the header declares the optional `added` after `folder` (the folders beside the work folder);
        // the probe reads the list from the reader's derive, so it moves with the field.
        assert_eq!(
            declared_fields(Kind::Header),
            &[
                "system", "tools", "settings", "wire", "why", "folder", "added"
            ],
            "optional fields are declared too, the header's folder and the folders beside it last"
        );
        assert_eq!(
            declared_fields(Kind::Tool),
            &["call", "result", "images", "check"],
            "a tool line declares its images and its check at the top level, which is how an older build names them unknown"
        );
        assert_eq!(
            declared_fields(Kind::User),
            &["text", "origin", "image"],
            "a user line declares its image at the top level too"
        );
    }
}
