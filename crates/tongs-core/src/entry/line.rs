use std::borrow::Cow;
use std::fmt;

use serde::de::value::MapDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use super::{Entry, EntryBody, Kind, NoteKind, Origin, RESERVED_KINDS};
use crate::ids::EntryId;
use crate::units::UnixMillis;

pub const FORMAT_VERSION: u64 = 1;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    #[error(
        "malformed: line {line} is not a journal entry: {detail} — the journal is damaged; restore it from a copy"
    )]
    Malformed { line: u64, detail: String },
    #[error(
        "unknown_version: line {line} is journal format v{version}; this build reads v1 — upgrade tongs"
    )]
    UnknownVersion { line: u64, version: u64 },
    #[error(
        "unknown_kind: line {line} has kind `{kind}`, which journal format v1 does not have — upgrade tongs"
    )]
    UnknownKind { line: u64, kind: String },
    #[error(
        "reserved_kind: line {line} has kind `{kind}`, which a later tongs writes — upgrade tongs"
    )]
    ReservedKind { line: u64, kind: String },
    #[error(
        "unknown_field: line {line} ({kind}) has field `{field}`, which this build does not read — upgrade tongs"
    )]
    UnknownField {
        line: u64,
        kind: Kind,
        field: String,
    },
    #[error(
        "unencodable: entry {id} did not serialise: {detail} — this is a tongs defect; report it"
    )]
    Unencodable { id: EntryId, detail: String },
    #[error(
        "unwritable: entry {id} breaks a rule of the format: {rule} — build the entry as the format says; nothing was written"
    )]
    Unwritable { id: EntryId, rule: &'static str },
}

pub(crate) struct FieldBuf<'a>(Vec<(Cow<'a, str>, &'a RawValue)>);

impl FieldBuf<'_> {
    pub(crate) fn new() -> Self {
        Self(Vec::with_capacity(16))
    }
}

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

    pub fn from_line(text: &[u8], line: u64) -> Result<Self, FormatError> {
        let mut buf = FieldBuf::new();
        Self::from_line_in(text, line, &mut buf)
    }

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

struct TopFields<'buf, 'a>(&'buf mut Vec<(Cow<'a, str>, &'a RawValue)>);

impl<'buf, 'a> TopFields<'buf, 'a> {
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

    #[inline(never)]
    fn read_as<T: Deserialize<'a>>(self) -> Result<T, serde_json::Error> {
        T::deserialize(MapDeserializer::<_, serde_json::Error>::new(
            self.0.drain(..),
        ))
    }
}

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

    fn fields_of<T: DeserializeOwned>() -> &'static [&'static str] {
        let mut probe = FieldProbe(&[]);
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

    struct FieldProbe(&'static [&'static str]);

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
