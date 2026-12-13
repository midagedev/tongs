//! `read`: a file, or a range of its lines.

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

/// The `read` tool.
pub struct ReadTool {
    spec: ToolSpec,
}

impl ReadTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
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
        let path = cx.work().resolve(&args.path)?;
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Read(path)],
        ))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(plan.tool(), plan.arguments())?;
            let [Effect::Read(planned)] = plan.effects() else {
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

/// What `read` found at a path.
enum Found {
    /// The whole file, which is within every bound that applies to it.
    Whole(Content),
    /// The first bytes of an image over the read limit, for an engine that takes no images: told what the file is,
    /// whatever its size, without reading the rest.
    Head(ImageHead),
}

/// Opens `path` for `read`: judges the file by its length before it reads any of it, and reads no more than
/// [`HEAD_BYTES`] of one that is over a bound it is held to, which is the read limit for any file and the image bound too
/// for an engine that sees. A file over a bound that is a png or a jpeg by its first bytes is refused as the image it is
/// (`image_too_large`), or, for an engine that takes no images, described ([`Found::Head`]); one that is not an image, or
/// whose header the head does not hold, is as large as any other file. A format tongs does not send names a file only
/// when the text path cannot read it: within the read limit such a file is read as text if it is text (the head decides
/// nothing there), and is named by its format when it is not ([`show_image`]); over the read limit it is refused on its
/// head (`unsupported_image_format`) unless the head is text, and then it is as large as any file.
fn open(path: &WorkPath, limit: Bytes, sight: Sight, stop: &Stop) -> Result<Found, ToolError> {
    let (file, len) = regular(
        path.open_file()
            .map_err(|error| io_error("read", path, &error))?,
        path,
    )?;
    let size = Bytes::new(len);
    // Only an engine that sees is held to the image bounds: a blind one is told the size, whatever it is.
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
            // A format tongs does not send, named by the first bytes of a file: the head is evidence about the file, not
            // a verdict, and text can start as a gif does (`GIF89a format, ...`). Within the read limit the file goes to
            // the text path, which decides by its own limits; one it finds is not text is named by its format there
            // ([`show_image`]). Over the read limit the text path refuses the file whatever it holds, and the head names it
            // only when the head is not text either: a text file that is too large is `file_too_large`, whatever it
            // starts with.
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
                // Within the image bounds and over the read limit (a host's own, smaller one): the file is only large.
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

/// Whether `head`, the first bytes of a file, are the start of what `read` calls text: [`read_content`]'s rule, UTF-8 with
/// no NUL, applied to a head, which may end inside a character (the one way it differs from the rule on a whole file).
/// A second copy of that rule is held to it by `tools_suite`'s `read_images` tests: a head with a NUL or a byte that is no
/// UTF-8 is named by its format over the read limit, and a head that is text is `file_too_large`.
fn starts_as_text(head: &[u8]) -> bool {
    memchr(0, head).is_none()
        && match std::str::from_utf8(head) {
            Ok(_) => true,
            Err(error) => error.error_len().is_none(),
        }
}

/// The first [`HEAD_BYTES`] `source` gives, and not one byte more is asked of it.
fn head_of(source: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    source.take(HEAD_BYTES.get()).read_to_end(&mut head)?;
    Ok(head)
}

/// The refusal for an image error: a file that is no image at all is the same refusal a binary file always had.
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

/// What an engine that takes no images is told of an image it cannot be shown: what the file is and how big.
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

/// The result for a file that is not text: the image it is, shown when the engine takes images, and a named refusal
/// when it is an image that cannot be shown or no image at all (the vision design §c.1). The format is read from the
/// first bytes and never from the name.
fn show_image(path: &WorkPath, bytes: Vec<u8>, sight: Sight) -> Result<ToolOutput, ToolError> {
    let shown = path.shown().to_owned();
    let refused = |error: ImageError| image_refusal(path, error);
    let Some(sees) = sight.sees() else {
        // An engine that takes no image is told what the file is and that it cannot be shown, whatever its size: a
        // smaller copy would not help it.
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

/// The result for lines `start..=end` of `text`: a header, the lines, and a footer naming what was cut.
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

/// The whole lines of `wanted` that fit the limits, joined; how many; total source bytes of those lines; and, if the
/// first line alone is over the byte limit, `(bytes shown, bytes in the line)` for it.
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
