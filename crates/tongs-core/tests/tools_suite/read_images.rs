//! `read` on a file that is not text (the vision design §c.1): an image it shows to an engine that takes images, and the
//! named refusals for every other case. The format is read from the first bytes, never from the file's name.

use std::fs;
use std::path::Path;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::image::{ImageMedia, ImageRef};
use tongs_core::sight::{Declared, Route, Sight};
use tongs_core::tools::{ToolCx, ToolError, ToolOutput, Toolbox};

use crate::support::{TempDir, cx_over, toolbox};

/// A fixture's bytes, written by `tests/fixtures/images/make.py`.
fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/images")
        .join(name);
    fs::read(&path).unwrap_or_else(|error| panic!("the fixture {name} must read: {error}"))
}

/// The sight of an engine that declared `vision` at `/props`.
fn declared(vision: bool) -> Sight {
    Sight::decide(
        None,
        Some(Declared {
            vision,
            route: Route::Props,
        }),
    )
}

/// A toolbox over `dir` whose session sees as `sight` says.
fn seeing(dir: &TempDir, sight: Sight) -> Toolbox {
    let cx: ToolCx = cx_over(&[dir.path()]).with_sight(sight);
    toolbox(cx)
}

/// Runs `read` of `path` and returns the whole output, or the error.
async fn read(toolbox: &Toolbox, path: &str) -> Result<ToolOutput, ToolError> {
    let cancel = CancellationToken::new();
    toolbox
        .execute("read", &json!({ "path": path }).to_string(), &cancel)
        .await
        .map(|executed| executed.output)
}

#[tokio::test]
async fn a_png_the_engine_can_see_comes_back_as_text_and_an_image() {
    let dir = TempDir::new("read_png_sees");
    dir.bytes("shot.png", &fixture("px_red_8x6.png"));
    let output = read(&seeing(&dir, declared(true)), "shot.png")
        .await
        .expect("a png within the bounds is shown to an engine that sees");
    assert_eq!(
        output.text(),
        "shot.png: png image, 8×6, 74 B; the image follows the tool results",
        "the text says what the file is and that the picture comes after the results"
    );
    let [shown] = output.images() else {
        panic!("one image: {:?}", output.images());
    };
    assert_eq!(
        shown.image.image_ref(),
        ImageRef {
            sha256: shown.image.sha256(),
            media: ImageMedia::Png,
            bytes: tongs_core::units::Bytes::new(74),
            width: 8,
            height: 6
        },
        "the image is the file's bytes, whole"
    );
    assert_eq!(
        shown.label, "Image returned by read shot.png: png 8×6",
        "the label the model reads before the picture names the call and the file"
    );
}

#[tokio::test]
async fn a_jpeg_is_sent_as_it_is_and_the_format_is_read_from_the_bytes_not_the_name() {
    let dir = TempDir::new("read_jpeg_sees");
    dir.bytes("picture.dat", &fixture("px_baseline_16x10.jpg"));
    let output = read(&seeing(&dir, declared(true)), "picture.dat")
        .await
        .expect("the magic bytes say jpeg whatever the file is called");
    assert!(
        output
            .text()
            .starts_with("picture.dat: jpeg image, 16×10, "),
        "{}",
        output.text()
    );
    assert_eq!(output.images().len(), 1, "one image");
    // And a png under a name that says jpg is a png.
    dir.bytes("liar.jpg", &fixture("px_red_8x6.png"));
    let liar = read(&seeing(&dir, declared(true)), "liar.jpg")
        .await
        .expect("a png named .jpg");
    assert!(
        liar.text().contains(": png image,"),
        "the name does not decide: {}",
        liar.text()
    );
}

/// Each is a whole file of its format (`tests/fixtures/images/make.py`): a format is named by its structure, so a header
/// written by hand in a test is the file the text path reads, not a bitmap.
#[tokio::test]
async fn webp_gif_and_bmp_are_refused_by_name_and_the_message_says_what_to_do() {
    let dir = TempDir::new("read_other_formats");
    dir.bytes("shot.webp", &fixture("px_red_1x1.webp"));
    dir.bytes("anim.gif", &fixture("px_red_1x1.gif"));
    dir.bytes("old.bmp", &fixture("px_red_2x2.bmp"));
    let toolbox = seeing(&dir, declared(true));
    for (path, format) in [
        ("shot.webp", "webp"),
        ("anim.gif", "gif"),
        ("old.bmp", "bmp"),
    ] {
        let error = read(&toolbox, path)
            .await
            .expect_err("tongs sends png and jpeg only");
        assert_eq!(error.name(), "unsupported_image_format", "{path}");
        assert_eq!(
            error.for_model(),
            format!(
                "unsupported_image_format: {path} is {format}; tongs sends png and jpeg — convert it with a shell command and read the copy"
            ),
            "{path}: the model is told the format and the way on"
        );
    }
}

#[tokio::test]
async fn an_image_over_a_bound_is_refused_by_name_with_its_size_and_the_bound() {
    let dir = TempDir::new("read_too_large");
    dir.bytes("wide.png", &fixture("px_wide_2049x1.png"));
    let error = read(&seeing(&dir, declared(true)), "wide.png")
        .await
        .expect_err("2049 px is one over the bound on a side");
    assert_eq!(error.name(), "image_too_large");
    assert_eq!(
        error.to_string(),
        "image_too_large: wide.png is 2049×1, 87 B; the bound is 2048 px a side and 3.75 MiB — make a smaller copy with a shell command and read it",
        "the person reads the same words"
    );
}

#[tokio::test]
async fn an_engine_that_cannot_see_is_told_what_the_file_is_and_why_it_is_not_shown() {
    let dir = TempDir::new("read_cannot_see");
    dir.bytes("shot.png", &fixture("px_red_8x6.png"));
    let error = read(&seeing(&dir, declared(false)), "shot.png")
        .await
        .expect_err("a server that declared no vision is shown no image");
    assert_eq!(error.name(), "cannot_see");
    assert_eq!(
        error.for_model(),
        "cannot_see: shot.png is a png image, 8×6, 74 B; this engine takes no images (vision false, declared by /props) — ask for an engine that takes images, or work from the file's name and size",
        "name, dimensions, size and where the verdict came from"
    );
    // Configured false says so as well, and its source is the configuration.
    let configured = Sight::decide(Some(false), None);
    let error = read(&seeing(&dir, configured), "shot.png")
        .await
        .expect_err("configured blind");
    assert!(
        error.to_string().contains("(vision false, configured)"),
        "{error}"
    );
}

#[tokio::test]
async fn an_engine_nothing_says_anything_of_gets_no_image_and_is_told_how_to_set_the_key() {
    let dir = TempDir::new("read_unknown");
    dir.bytes("shot.png", &fixture("px_red_8x6.png"));
    let error = read(&seeing(&dir, Sight::decide(None, None)), "shot.png")
        .await
        .expect_err("unknown sends no image");
    assert_eq!(error.name(), "cannot_see");
    assert!(
        error
            .for_model()
            .contains("set vision = true on it in the config file"),
        "the way to say it sees is named: {}",
        error.for_model()
    );
    // A toolbox that was never given a sight is unknown too.
    let bare = toolbox(cx_over(&[dir.path()]));
    let error = read(&bare, "shot.png")
        .await
        .expect_err("a context with no sight is unknown");
    assert_eq!(error.name(), "cannot_see");
}

#[tokio::test]
async fn a_blind_engine_is_told_the_size_even_of_an_image_over_the_bound() {
    let dir = TempDir::new("read_blind_wide");
    dir.bytes("wide.png", &fixture("px_wide_2049x1.png"));
    let error = read(&seeing(&dir, declared(false)), "wide.png")
        .await
        .expect_err("blind");
    assert_eq!(
        error.name(),
        "cannot_see",
        "a smaller copy would not help an engine that takes no image, so the cause is its sight"
    );
    assert!(error.to_string().contains("2049×1"), "{error}");
}

#[tokio::test]
async fn a_binary_file_that_is_no_image_is_not_text_whatever_the_engine_sees() {
    let dir = TempDir::new("read_not_text");
    dir.bytes("blob.bin", &[0x00, 0x01, 0xfe, 0xff, 0x10]);
    for sight in [declared(true), declared(false), Sight::decide(None, None)] {
        let error = read(&seeing(&dir, sight), "blob.bin")
            .await
            .expect_err("not text and not an image");
        assert_eq!(error.name(), "not_text", "{sight:?}");
    }
}

#[tokio::test]
async fn a_cut_png_is_a_damaged_header_by_name() {
    let dir = TempDir::new("read_cut_png");
    let whole = fixture("px_red_8x6.png");
    dir.bytes("cut.png", &whole[..12]);
    let error = read(&seeing(&dir, declared(true)), "cut.png")
        .await
        .expect_err("the header ends inside the first chunk");
    assert_eq!(error.name(), "image_header_damaged");
}

#[tokio::test]
async fn the_description_does_not_depend_on_the_engine_and_names_images_once() {
    let dir = TempDir::new("read_description");
    let sees = seeing(&dir, declared(true));
    let blind = seeing(&dir, declared(false));
    let description = |toolbox: &Toolbox| {
        toolbox
            .registry()
            .specs()
            .find(|spec| spec.name().as_str() == "read")
            .map(|spec| spec.description().to_owned())
            .expect("read is registered")
    };
    assert_eq!(
        description(&sees),
        description(&blind),
        "the tool list is part of the prefix: it must not move with the engine's sight"
    );
    assert!(
        description(&sees).ends_with(
            "An image file (png, jpeg) is shown when the engine takes images; otherwise the result says why."
        ),
        "{}",
        description(&sees)
    );
}

/// A whole png of `len` bytes, 8×6 as the red fixture is: its magic and `IHDR`, one `IDAT` chunk that holds `salt`
/// bytes (the check walks chunks and does not decode them), and `IEND`.
fn png_of_len(len: usize, salt: u8) -> Vec<u8> {
    let red = fixture("px_red_8x6.png");
    let mut png = red[..33].to_vec();
    let data = len - 33 - 12 - 12;
    png.extend_from_slice(&u32::try_from(data).unwrap().to_be_bytes());
    png.extend_from_slice(b"IDAT");
    png.resize(png.len() + data, salt);
    png.extend_from_slice(&[0; 4]);
    png.extend_from_slice(&red[red.len() - 12..]);
    assert_eq!(png.len(), len);
    png
}

const MIB: usize = 1024 * 1024;

#[tokio::test]
async fn an_image_between_the_image_bound_and_the_read_limit_is_refused_as_an_image() {
    let dir = TempDir::new("read_five_mib");
    dir.bytes("big.png", &png_of_len(5 * MIB, 7));
    let error = read(&seeing(&dir, declared(true)), "big.png")
        .await
        .expect_err("5 MiB is over the 3.75 MiB image bound and under the 8 MiB read limit");
    assert_eq!(
        error.to_string(),
        "image_too_large: big.png is 8×6, 5 MiB; the bound is 2048 px a side and 3.75 MiB — make a smaller copy with a shell command and read it"
    );
}

/// The review's F6: the same image, over the read limit, was `file_too_large` with advice about grep.
#[tokio::test]
async fn an_image_over_the_read_limit_is_still_an_image_too_large_and_not_a_file_too_large() {
    let dir = TempDir::new("read_nine_mib");
    dir.bytes("huge.png", &png_of_len(9 * MIB, 7));
    let error = read(&seeing(&dir, declared(true)), "huge.png")
        .await
        .expect_err("9 MiB is over the read limit and the image bound");
    assert_eq!(error.name(), "image_too_large", "{error}");
    assert_eq!(
        error.to_string(),
        "image_too_large: huge.png is 8×6, 9 MiB; the bound is 2048 px a side and 3.75 MiB — make a smaller copy with a shell command and read it",
        "the image's own advice, not grep's"
    );
}

#[tokio::test]
async fn a_blind_engine_is_told_what_an_image_over_the_read_limit_is() {
    let dir = TempDir::new("read_nine_mib_blind");
    dir.bytes("huge.png", &png_of_len(9 * MIB, 7));
    let error = read(&seeing(&dir, declared(false)), "huge.png")
        .await
        .expect_err("blind");
    assert_eq!(error.name(), "cannot_see", "{error}");
    assert!(
        error
            .to_string()
            .contains("huge.png is a png image, 8×6, 9 MiB"),
        "its size, which a smaller copy would not change for an engine that takes no image: {error}"
    );
}

#[tokio::test]
async fn a_file_over_the_read_limit_that_is_no_png_or_jpeg_is_as_large_as_any_file() {
    let dir = TempDir::new("read_nine_mib_other");
    dir.bytes("log.txt", &vec![b'a'; 9 * MIB]);
    // A real gif's first bytes, then padding: the head holds the whole structure the format fixes.
    let mut gif = fixture("px_red_1x1.gif");
    gif.resize(9 * MIB, 0);
    dir.bytes("anim.gif", &gif);
    // A png magic whose first chunk is not an IHDR: the head says nothing of the image, so the file is only large.
    let mut junk = fixture("px_red_8x6.png")[..12].to_vec();
    junk.resize(9 * MIB, 0xab);
    dir.bytes("junk.png", &junk);
    let toolbox = seeing(&dir, declared(true));
    for (path, name) in [
        ("log.txt", "file_too_large"),
        ("anim.gif", "unsupported_image_format"),
        ("junk.png", "file_too_large"),
    ] {
        let error = read(&toolbox, path).await.expect_err(path);
        assert_eq!(error.name(), name, "{path}: {error}");
    }
}

#[tokio::test]
async fn a_text_file_between_the_image_bound_and_the_read_limit_is_still_read() {
    let dir = TempDir::new("read_five_mib_text");
    dir.bytes("notes.txt", &vec![b'a'; 5 * MIB]);
    let output = read(&seeing(&dir, declared(true)), "notes.txt")
        .await
        .expect("5 MiB of text is under the read limit");
    assert!(
        output.text().starts_with("notes.txt ("),
        "{}",
        output.text()
    );
}

/// The review's regression and its class: a head sniff must never turn a file the text path would have read into a
/// refusal. A text file that starts with the letters of a format tongs does not send is text, at a size the engine's image
/// bound refuses (3.75 MiB) and under the read limit (8 MiB), and over the read limit it is as large as any file. The
/// last one starts as a gif's whole first block does (`GIF89a format, ...` has a flags byte with no colour table and a
/// comma where the first block starts), so the structure alone cannot say it is no text: within the read limit the text
/// path decides, and the head decides nothing.
#[tokio::test]
async fn a_text_file_that_starts_like_a_format_tongs_does_not_send_is_read_as_text_at_any_size_the_text_path_reads()
 {
    let starts = [
        ("bm.txt", "BM25 scores, one per line\n"),
        ("gif.txt", "GIF89a format, as the converter writes it\n"),
        ("webp.txt", "RIFF    WEBPVP8 is how the container starts\n"),
    ];
    let dir = TempDir::new("read_text_like_a_format");
    for sight in [declared(true), declared(false)] {
        for (name, first) in starts {
            let mut text = first.to_owned();
            while text.len() < 4 * MIB {
                text.push_str("line of ordinary text, 0123456789\n");
            }
            dir.bytes(name, text.as_bytes());
            let output = read(&seeing(&dir, sight), name)
                .await
                .unwrap_or_else(|error| panic!("{name} ({sight:?}): text, not a refusal: {error}"));
            assert!(
                output.text().starts_with(&format!("{name} (lines 1-"))
                    && output.text().contains(first.trim_end()),
                "{name} ({sight:?}) is read as the text it is: {}",
                output.text().chars().take(120).collect::<String>()
            );
            assert!(output.images().is_empty(), "{name}: no image");

            let mut large = first.to_owned();
            while large.len() < 9 * MIB {
                large.push_str("line of ordinary text, 0123456789\n");
            }
            dir.bytes(name, large.as_bytes());
            let error = read(&seeing(&dir, sight), name)
                .await
                .expect_err("9 MiB is over the read limit");
            assert_eq!(
                error.name(),
                "file_too_large",
                "{name} ({sight:?}): over the read limit it is as large as any text file: {error}"
            );
        }
    }
}

/// The other side of the same rule: a real bitmap or gif that the text path cannot read is named by its format, at any
/// size, small or between the image bound and the read limit or over it.
#[tokio::test]
async fn a_real_bitmap_or_gif_is_named_by_its_format_at_every_size() {
    let dir = TempDir::new("read_real_formats_sizes");
    for (name, whole, format) in [
        ("old.bmp", fixture("px_red_2x2.bmp"), "bmp"),
        ("anim.gif", fixture("px_red_1x1.gif"), "gif"),
        ("shot.webp", fixture("px_red_1x1.webp"), "webp"),
    ] {
        for size in [whole.len(), 4 * MIB, 9 * MIB] {
            let mut bytes = whole.clone();
            bytes.resize(size, 0);
            dir.bytes(name, &bytes);
            let error = read(&seeing(&dir, declared(true)), name)
                .await
                .expect_err("tongs sends png and jpeg only");
            assert_eq!(
                error.name(),
                "unsupported_image_format",
                "{name} at {size} B: {error}"
            );
            assert!(
                error.to_string().contains(&format!("{name} is {format}")),
                "{name} at {size} B: {error}"
            );
        }
    }
}

/// The other half of the text rule on a head: a gif that passes the structure table and holds a byte that is no UTF-8 (its
/// width) is no text, so over the read limit it is named by its format and not `file_too_large`; with that byte a letter it
/// is the review's text file. The NUL half is the real fixtures of the test above.
#[tokio::test]
async fn a_head_that_passes_the_gif_table_is_text_or_not_by_whether_it_is_utf8() {
    let dir = TempDir::new("read_head_utf8");
    // `GIF89a`, width and height, flags `m` (no colour table), background, aspect, then `,` (an image block).
    for (width, name, expected) in [
        (b"\xff\xfe", "broken.gif", "unsupported_image_format"),
        (b"AA", "text.gif", "file_too_large"),
    ] {
        let mut bytes = b"GIF89a".to_vec();
        bytes.extend_from_slice(width);
        bytes.extend_from_slice(b"AAmxy,");
        bytes.resize(9 * MIB, b'a');
        dir.bytes(name, &bytes);
        let error = read(&seeing(&dir, declared(true)), name)
            .await
            .expect_err("a file over the read limit is refused");
        assert_eq!(error.name(), expected, "{name}: {error}");
    }
}

/// A jpeg may have bytes after its end-of-image marker (a motion photo, a multi-picture file) and is shown as the file is,
/// none cut; the bound is judged on the whole file, so a trailer that takes it over is `image_too_large`.
#[tokio::test]
async fn a_jpeg_with_a_trailer_is_shown_as_the_file_is_and_a_trailer_over_the_bound_is_too_large() {
    let dir = TempDir::new("read_jpeg_trailer");
    let jpeg = fixture("px_baseline_16x10.jpg");
    let mut motion = jpeg.clone();
    motion.extend_from_slice(&[0x5a; 4096]);
    dir.bytes("motion.jpg", &motion);
    let output = read(&seeing(&dir, declared(true)), "motion.jpg")
        .await
        .expect("a jpeg that ends with its marker and goes on is an image");
    let [shown] = output.images() else {
        panic!("one image: {:?}", output.images());
    };
    assert_eq!(
        shown.image.bytes(),
        motion.as_slice(),
        "the bytes sent are the file as it is, the trailer too"
    );
    let mut over = jpeg;
    over.extend_from_slice(&vec![0x5a; 4 * MIB]);
    dir.bytes("over.jpg", &over);
    let error = read(&seeing(&dir, declared(true)), "over.jpg")
        .await
        .expect_err("the trailer takes the file over the 3.75 MiB bound");
    assert_eq!(error.name(), "image_too_large", "{error}");
}
