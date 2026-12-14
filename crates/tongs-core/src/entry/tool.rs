use serde::de::Error as _;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ErrorName;
use crate::engine::CallId;
use crate::image::ToolImage;
use crate::tools::CheckRecord;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolEntry {
    pub call: CallId,
    pub result: ToolResult,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolResult {
    Output {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit: Option<i32>,
        #[serde(skip)]
        images: Vec<ToolImage>,
        #[serde(skip)]
        check: Option<CheckRecord>,
    },
    Error {
        name: ErrorName,
        message: String,
    },
    Rejected {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    Cancelled,
    NotRun,
    Interrupted,
}

impl ToolResult {
    #[must_use]
    pub fn output(text: impl Into<String>) -> Self {
        Self::Output {
            text: text.into(),
            exit: None,
            images: Vec::new(),
            check: None,
        }
    }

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolLine {
    call: CallId,
    result: ToolResult,
    #[serde(default)]
    images: Option<Vec<ToolImage>>,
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
