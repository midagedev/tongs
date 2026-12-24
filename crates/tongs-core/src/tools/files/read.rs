use std::io::Read as _;

use memchr::{memchr, memchr_iter};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::{Content, builtin_name, prefix_within, read_content, read_opened};
use crate::image::{
    CheckedImage, HEAD_BYTES, ImageError, ImageHead, ImageLimits, ImageMedia, LabeledImage,
    SizeText,
};
use crate::sight::Sight;
use crate::tools::cx::{FileLimits, ToolCx};
use crate::tools::error::ToolError;
use crate::tools::output::ToolOutput;
use crate::tools::plan::{Effect, Plan};
use crate::tools::registry::Tool;
use crate::tools::seam::{BoxFuture, Bytes};
use crate::tools::spec::ToolSpec;
use crate::tools::support::{Stop, blocking, io_error, parse_args, push_fmt, regular};
use crate::workfolder::WorkPath;

const DESCRIPTION: &str = "Read a text file, or a range of its lines. Lines count from 1. A long file is cut and the result says which lines were not shown; call read again with start_line to continue. An image file (png, jpeg) is shown when the engine takes images; otherwise the result says why.";

const SCHEMA: &str = r#"{"type":"object","properties":{"path":{"type":"string","description":"The file to read."},"start_line":{"type":"integer","description":"The first line to read, counting from 1. Default 1."},"end_line":{"type":"integer","description":"The last line to read. Default: the last line of the file."}},"required":["path"],"additionalProperties":false}"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
}

pub struct ReadTool {
    spec: ToolSpec,
}

impl ReadTool {
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(builtin_name("read")?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }
}

impl Tool for ReadTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        let path = cx.work().resolve_for_read(&args.path)?;
        let effect = if path.is_outside() {
            Effect::ReadOutside(path)
        } else {
            Effect::Read(path)
        };
        Ok(Plan::new(self.spec.name().clone(), arguments, vec![effect]))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(plan.tool(), plan.arguments())?;
            let [Effect::Read(planned) | Effect::ReadOutside(planned)] = plan.effects() else {
                return Err(plan.foreign());
            };
            let work = cx.work().clone();
            let planned = planned.clone();
            let limits = cx.files().clone();
            let sight = cx.sight();
            blocking(cancel, move |stop| {
                let path = work.recheck(&planned)?;
                match open(&path, limits.file_bytes, sight, stop)? {
                    Found::Whole(Content::Text(text)) => {
                        render(&path, &text, args.start_line, args.end_line, &limits)
                            .map(ToolOutput::new)
                    }
                    Found::Whole(Content::Binary(bytes)) => show_image(&path, bytes, sight),
                    Found::Head(image) => Err(cannot_see(&path, &image, sight)),
                }
            })
            .await
        })
    }
}

enum Found {
    Whole(Content),
    Head(ImageHead),
}

fn open(path: &WorkPath, limit: Bytes, sight: Sight, stop: &Stop) -> Result<Found, ToolError> {
    let (file, len) = regular(
        path.open_file()
            .map_err(|error| io_error("read", path, &error))?,
        path,
    )?;
    let size = Bytes::new(len);
    let bounds = sight.sees().map(|_| ImageLimits::default());
    let over_read_limit = size > limit;
    let over_image_bound = bounds
        .as_ref()
        .is_some_and(|bounds| size > bounds.max_bytes);
    if over_read_limit || over_image_bound {
        stop.check()?;
        let head = head_of(file).map_err(|error| io_error("read", path, &error))?;
        let image = match ImageHead::read(&head, size) {
            Ok(image) => image,
            Err(ImageError::UnsupportedFormat { .. })
                if !over_read_limit || starts_as_text(&head) =>
            {
                None
            }
            Err(error) => return Err(image_refusal(path, error)),
        };
        let too_large = || ToolError::FileTooLarge {
            path: path.shown().to_owned(),
            bytes: size,
            limit,
        };
        match (image, bounds) {
            (Some(image), Some(bounds)) => {
                return Err(image
                    .refusal(&bounds)
                    .map_or_else(too_large, |error| image_refusal(path, error)));
            }
            (Some(image), None) => return Ok(Found::Head(image)),
            (None, _) if over_read_limit => return Err(too_large()),
            (None, _) => return read_content(path, limit, stop).map(Found::Whole),
        }
    }
    read_opened(file, len, path, limit, stop).map(Found::Whole)
}

fn starts_as_text(head: &[u8]) -> bool {
    memchr(0, head).is_none()
        && match std::str::from_utf8(head) {
            Ok(_) => true,
            Err(error) => error.error_len().is_none(),
        }
}

fn head_of(source: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    source.take(HEAD_BYTES.get()).read_to_end(&mut head)?;
    Ok(head)
}

fn image_refusal(path: &WorkPath, error: ImageError) -> ToolError {
    match error {
        ImageError::NotAnImage => ToolError::NotText {
            path: path.shown().to_owned(),
        },
        other @ (ImageError::UnsupportedFormat { .. }
        | ImageError::TooLarge { .. }
        | ImageError::HeaderDamaged { .. }
        | ImageError::NotWhole { .. }) => ToolError::Image {
            path: path.shown().to_owned(),
            error: other,
        },
    }
}

fn cannot_see(path: &WorkPath, image: &ImageHead, sight: Sight) -> ToolError {
    ToolError::CannotSee {
        path: path.shown().to_owned(),
        media: image.media(),
        width: image.width(),
        height: image.height(),
        bytes: image.bytes(),
        sight,
    }
}

fn show_image(path: &WorkPath, bytes: Vec<u8>, sight: Sight) -> Result<ToolOutput, ToolError> {
    let shown = path.shown().to_owned();
    let refused = |error: ImageError| image_refusal(path, error);
    let Some(sees) = sight.sees() else {
        let image = CheckedImage::check(bytes, &ImageLimits::none()).map_err(refused)?;
        return Err(ToolError::CannotSee {
            path: shown,
            media: image.media(),
            width: image.width(),
            height: image.height(),
            bytes: Bytes::of_len(image.bytes().len()),
            sight,
        });
    };
    let image = CheckedImage::check(bytes, &ImageLimits::default()).map_err(refused)?;
    let size = SizeText(Bytes::of_len(image.bytes().len()));
    let (media, width, height): (ImageMedia, u32, u32) =
        (image.media(), image.width(), image.height());
    let text = format!(
        "{shown}: {} image, {width}×{height}, {size}; the image follows the tool results",
        media.name()
    );
    let label = format!(
        "Image returned by read {shown}: {} {width}×{height}",
        media.name()
    );
    Ok(ToolOutput::new(text).with_images(sees, vec![LabeledImage { label, image }]))
}

fn render(
    path: &WorkPath,
    text: &str,
    start: Option<usize>,
    end: Option<usize>,
    limits: &FileLimits,
) -> Result<String, ToolError> {
    let bad = |detail: String| ToolError::BadArguments {
        tool: "read".to_owned(),
        detail,
    };
    if text.is_empty() {
        return Ok(format!("{} (empty)", path.shown()));
    }
    let first = start.unwrap_or(1);
    if first == 0 {
        return Err(bad("start_line counts from 1".to_owned()));
    }
    let mut nl_count = 0usize;
    let mut first_start = (first == 1).then_some(0usize);
    let mut last_end = None;
    for nl in memchr_iter(b'\n', text.as_bytes()) {
        nl_count += 1;
        if end == Some(nl_count) {
            last_end = Some(nl + 1);
        }
        if first == nl_count + 1 {
            first_start = Some(nl + 1);
        }
    }
    let total = nl_count + usize::from(text.as_bytes().last() != Some(&b'\n'));
    let last = end.unwrap_or(total).min(total);
    if first > total {
        return Err(bad(format!(
            "start_line {first} is past the end of the file, which has {total} lines"
        )));
    }
    if last < first {
        return Err(bad(format!("end_line {last} is before start_line {first}")));
    }
    let start_byte =
        first_start.ok_or_else(|| bad("the line range is outside the file".to_owned()))?;
    let end_byte = if last == total {
        text.len()
    } else {
        last_end.ok_or_else(|| bad("the line range is outside the file".to_owned()))?
    };
    let wanted = text
        .get(start_byte..end_byte)
        .ok_or_else(|| bad("the line range is outside the file".to_owned()))?;
    let (body, shown_lines, consumed_bytes, cut_line) = take_within(wanted, limits);
    let shown_last = first + shown_lines - 1;
    let header = if first == 1 && last == total && shown_last == last && cut_line.is_none() {
        format!("{} ({total} lines)", path.shown())
    } else {
        format!("{} (lines {first}-{shown_last} of {total})", path.shown())
    };
    let mut out = format!("{header}\n{body}");
    let rest = last - shown_last;
    if cut_line.is_some() || rest > 0 {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if let Some((shown_bytes, line_bytes)) = cut_line {
            push_fmt(
                &mut out,
                format_args!(
                    "[line {shown_last} cut: {shown_bytes} of its {line_bytes} bytes are shown]\n"
                ),
            );
        }
        if rest > 0 {
            let dropped = wanted.len().saturating_sub(consumed_bytes);
            push_fmt(
                &mut out,
                format_args!(
                    "[not shown: lines {}-{last} ({rest} lines, {dropped} bytes); call read with start_line={}]",
                    shown_last + 1,
                    shown_last + 1
                ),
            );
        } else if out.ends_with('\n') {
            out.pop();
        }
    }
    Ok(out)
}

fn take_within(
    wanted: &str,
    limits: &FileLimits,
) -> (String, usize, usize, Option<(usize, usize)>) {
    let max_bytes = usize::try_from(limits.read_bytes.get()).unwrap_or(usize::MAX);
    let mut body = String::with_capacity(wanted.len().min(max_bytes));
    let mut count = 0;
    for line in wanted.split_inclusive('\n') {
        if count >= limits.read_lines {
            break;
        }
        if body.len() + line.len() > max_bytes {
            if count == 0 {
                let shown = prefix_within(line, max_bytes);
                body.push_str(shown);
                return (body, 1, line.len(), Some((shown.len(), line.len())));
            }
            break;
        }
        body.push_str(line);
        count += 1;
    }
    let consumed = body.len();
    (body, count, consumed, None)
}

#[cfg(test)]
mod tests;
