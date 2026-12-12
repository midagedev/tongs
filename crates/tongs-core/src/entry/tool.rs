//! The `tool` entry (design §3.1): the result of one call, the images the tool returned with it, and the check of the
//! file it wrote.
//!
//! The images of a result are a top-level field of the line, `images`, beside `call` and `result`, and not a field of
//! the result: the reader refuses a top-level field it does not know by name (`unknown_field … — upgrade tongs`,
//! `line.rs`), while a field inside a kind's body would read as a damaged journal. In memory they belong to the one
//! result that can hold them, [`ToolResult::Output`], so an error, a rejection or a cancellation with images cannot be
//! built. The two shapes meet here: [`ToolEntry`] writes the images of its output after its result and reads them back
//! into it. The record of the check that followed a `write` or an `edit` ([`CheckRecord`]) is the line's `check` field,
//! on the same terms.

use serde::de::Error as _;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ErrorName;
use crate::engine::CallId;
use crate::image::ToolImage;
use crate::tools::CheckRecord;

/// A `tool` entry: the result for one call. Every call on a path has exactly one, after it and before the next user
/// or assistant entry (design §3.3, guarantee 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolEntry {
    /// The call this answers, as the server named it.
    pub call: CallId,
    /// What became of the call.
    pub result: ToolResult,
}

/// What became of one call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolResult {
    /// It ran and returned.
    Output {
        /// What the model reads.
        text: String,
        /// The exit status, for a tool that has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit: Option<i32>,
        /// The images the tool returned, in order, each with the label the model reads before it. Never part of the
        /// result's own JSON: the entry writes them as its top-level `images` ([`ToolEntry`]).
        #[serde(skip)]
        images: Vec<ToolImage>,
        /// The check that followed the write the call made, when one ran. Never part of the result's own JSON: the entry
        /// writes it as its top-level `check` ([`ToolEntry`]).
        #[serde(skip)]
        check: Option<CheckRecord>,
    },
    /// It failed with a named error (`unknown_tool`, `bad_arguments`, `outside_work_folder`, …).
    Error {
        /// The error's name.
        name: ErrorName,
        /// What went wrong, for the model.
        message: String,
    },
    /// The approval hook refused it.
    Rejected {
        /// The reason given, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    /// The run's token fired while it ran or before it started.
    Cancelled,
    /// It never ran: a later call of a stopped turn, or a call with no `started` mark found by a repair.
    NotRun,
    /// A repair found its `started` mark and no result: it started, and its effect is unknown.
    Interrupted,
}

impl ToolResult {
    /// An output of `text` with no exit status and no image.
    #[must_use]
    pub fn output(text: impl Into<String>) -> Self {
        Self::Output {
            text: text.into(),
            exit: None,
            images: Vec::new(),
            check: None,
        }
    }

    /// The record of the check that followed the call's write: one for an output of a call that wrote a file the check
    /// reads, none for every other result.
    #[must_use]
    pub fn check(&self) -> Option<&CheckRecord> {
        match self {
            Self::Output { check, .. } => check.as_ref(),
            Self::Error { .. }
            | Self::Rejected { .. }
            | Self::Cancelled
            | Self::NotRun
            | Self::Interrupted => None,
        }
    }

    /// The images the result holds: those of an output, none for every other result.
    #[must_use]
    pub fn images(&self) -> &[ToolImage] {
        match self {
            Self::Output { images, .. } => images,
            Self::Error { .. }
            | Self::Rejected { .. }
            | Self::Cancelled
            | Self::NotRun
            | Self::Interrupted => &[],
        }
    }

    /// This result with `images` as the images of its output.
    fn with_images(self, images: Vec<ToolImage>) -> Result<Self, String> {
        match self {
            Self::Output {
                text, exit, check, ..
            } => Ok(Self::Output {
                text,
                exit,
                images,
                check,
            }),
            Self::Error { .. }
            | Self::Rejected { .. }
            | Self::Cancelled
            | Self::NotRun
            | Self::Interrupted => Err(
                "a `tool` entry's images belong to an output result, and this result is not one"
                    .to_owned(),
            ),
        }
    }

    /// This result with `check` as the check of its output.
    fn with_check(self, check: CheckRecord) -> Result<Self, String> {
        match self {
            Self::Output {
                text, exit, images, ..
            } => Ok(Self::Output {
                text,
                exit,
                images,
                check: Some(check),
            }),
            Self::Error { .. }
            | Self::Rejected { .. }
            | Self::Cancelled
            | Self::NotRun
            | Self::Interrupted => Err(
                "a `tool` entry's check belongs to an output result, and this result is not one"
                    .to_owned(),
            ),
        }
    }
}

/// The fields a `tool` line declares: its two, and the images and the check only an output has. Every name the reader accepts is
/// listed here, which is where the reader's list of declared fields comes from.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolLine {
    /// The call.
    call: CallId,
    /// The result, without its images.
    result: ToolResult,
    /// The images of an output; absent for a result with none, never an empty list.
    #[serde(default)]
    images: Option<Vec<ToolImage>>,
    /// The check of the file an output's call wrote; absent when none ran.
    #[serde(default)]
    check: Option<CheckRecord>,
}

impl<'de> Deserialize<'de> for ToolEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let ToolLine {
            call,
            result,
            images,
            check,
        } = ToolLine::deserialize(deserializer)?;
        let result = match images {
            None => result,
            Some(images) if images.is_empty() => {
                return Err(D::Error::custom(
                    "`images` is an empty list; a result with no image has no `images` field",
                ));
            }
            Some(images) => result.with_images(images).map_err(D::Error::custom)?,
        };
        let result = match check {
            None => result,
            Some(check) => result.with_check(check).map_err(D::Error::custom)?,
        };
        Ok(Self { call, result })
    }
}

/// The fields are in the line's order (R23): `call`, `result`, then `images` when the output has some, then `check` when a
/// check ran.
impl Serialize for ToolEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self { call, result } = self;
        let images = result.images();
        let check = result.check();
        let written = 2 + usize::from(!images.is_empty()) + usize::from(check.is_some());
        let mut out = serializer.serialize_struct("ToolEntry", written)?;
        out.serialize_field("call", call)?;
        out.serialize_field("result", result)?;
        if images.is_empty() {
            out.skip_field("images")?;
        } else {
            out.serialize_field("images", images)?;
        }
        match check {
            Some(check) => out.serialize_field("check", check)?,
            None => out.skip_field("check")?,
        }
        out.end()
    }
}
