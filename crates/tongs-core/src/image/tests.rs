use super::*;

/// A fixture written by `tests/fixtures/images/make.py`.
fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../tests/fixtures/images/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap_or_else(|error| panic!("the fixture {name} must be readable: {error}"))
}

fn checked(name: &str) -> CheckedImage {
    CheckedImage::check(fixture(name), &ImageLimits::default())
        .unwrap_or_else(|error| panic!("{name} must pass the checks: {error}"))
}

#[test]
fn a_fixture_passes_the_checks_and_is_named_by_its_sha256() {
    let image = checked("px_red_8x6.png");
    assert_eq!(image.media(), ImageMedia::Png, "the magic bytes say png");
    assert_eq!(
        (image.width(), image.height()),
        (8, 6),
        "the header says 8 wide and 6 high"
    );
    assert_eq!(
        image.sha256().to_string(),
        "43d63867d042774ecd99695af8b9cd3de38098727e5ebf8fed47e30a58b768fa",
        "the name is the SHA-256 `shasum -a 256` prints for the file"
    );
    assert_eq!(
        image.image_ref(),
        ImageRef {
            sha256: image.sha256(),
            media: ImageMedia::Png,
            bytes: Bytes::new(74),
            width: 8,
            height: 6
        },
        "the journal's record carries the hash, the format, the 74 bytes of the file and the size"
    );
    assert_eq!(
        BlobHash::of(b"abc").to_string(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "SHA-256 of `abc`, FIPS 180-2 appendix B.1"
    );
}

#[test]
fn what_is_over_a_bound_or_not_sent_is_refused_by_name() {
    let limits = ImageLimits::default();
    let wide = fixture("px_wide_2049x1.png");
    assert_eq!(
        CheckedImage::check(wide.clone(), &limits),
        Err(ImageError::TooLarge {
            width: 2049,
            height: 1,
            bytes: Bytes::new(87),
            max_side: 2048,
            max_bytes: Bytes::new(3_932_160),
        }),
        "one pixel over 2048 on a side is refused"
    );
    let mut edge = wide;
    edge[19] = 0;
    assert_eq!(
        CheckedImage::check(edge, &limits).map(|image| (image.width(), image.height())),
        Ok((2048, 1)),
        "2048 on a side is within the bound"
    );
    let small = ImageLimits {
        max_side: 2048,
        max_bytes: Bytes::new(73),
    };
    assert!(
        matches!(
            CheckedImage::check(fixture("px_red_8x6.png"), &small),
            Err(ImageError::TooLarge { bytes, .. }) if bytes == Bytes::new(74)
        ),
        "a file one byte over the byte bound is refused"
    );
    assert_eq!(
        CheckedImage::check(
            fixture("px_red_8x6.png"),
            &ImageLimits {
                max_bytes: Bytes::new(74),
                ..small
            }
        )
        .map(|i| i.width()),
        Ok(8),
        "a file exactly at the byte bound passes"
    );
    assert_eq!(
        CheckedImage::check(fixture("px_red_1x1.gif"), &limits),
        Err(ImageError::UnsupportedFormat {
            format: Format::Gif
        }),
        "gif is known by name and not sent"
    );
    assert_eq!(
        CheckedImage::check(b"plain text".to_vec(), &limits),
        Err(ImageError::NotAnImage),
        "text is not an image"
    );
    assert_eq!(
        CheckedImage::check(fixture("px_red_8x6.png")[..20].to_vec(), &limits),
        Err(ImageError::HeaderDamaged {
            media: ImageMedia::Png,
            damage: Damage::Truncated
        }),
        "a png cut in its header has a name for it"
    );
}

#[test]
fn each_refusal_says_its_name_what_was_wrong_and_what_to_do() {
    let too_large = ImageError::TooLarge {
        width: 2049,
        height: 1,
        bytes: Bytes::new(87),
        max_side: 2048,
        max_bytes: MAX_BYTES,
    };
    assert_eq!(
        too_large.to_string(),
        "image_too_large: the image is 2049×1, 87 B; the bound is 2048 px a side and 3.75 MiB — make a smaller copy with a shell command and read it",
        "the wording of the design, with the bounds as a person reads them"
    );
    assert_eq!(
        ImageError::UnsupportedFormat {
            format: Format::Webp
        }
        .to_string(),
        "unsupported_image_format: the image is webp; tongs sends png and jpeg — convert it with a shell command and read the copy",
        "the format is named, and the way out"
    );
    for (bytes, text) in [
        (0, "0 B"),
        (1023, "1023 B"),
        (1024, "1 KiB"),
        (1536, "1.5 KiB"),
        (1024 * 1024, "1 MiB"),
        (3_932_160, "3.75 MiB"),
        (5 * 1024 * 1024 + 10_486, "5.01 MiB"),
    ] {
        assert_eq!(
            SizeText(Bytes::new(bytes)).to_string(),
            text,
            "{bytes} bytes as a person reads it"
        );
    }
    for (error, name) in [
        (ImageError::NotAnImage, "not_an_image: "),
        (
            ImageError::HeaderDamaged {
                media: ImageMedia::Jpeg,
                damage: Damage::NoFrame,
            },
            "image_header_damaged: the jpeg header is unreadable: the image data starts before any frame header",
        ),
    ] {
        assert!(
            error.to_string().starts_with(name),
            "{error} starts with its name"
        );
    }
}

#[test]
fn the_source_hands_out_bytes_only_for_a_hash_it_holds_whole() {
    let red = checked("px_red_8x6.png");
    let green = checked("px_green_6x8.png");
    let mut source = ImageSource::new();
    assert_eq!(
        source.verified(&red.image_ref()),
        Err(ImageUnavailable {
            sha256: red.sha256(),
            why: Unavailability::NotLoaded
        }),
        "a hash nothing was held for is not loaded: the source was never asked for it, which is no finding about the blob"
    );
    source.hold(&red);
    let sent = source.verified(&red.image_ref()).unwrap();
    assert_eq!(
        (sent.media(), sent.bytes()),
        (ImageMedia::Png, red.bytes()),
        "the bytes sent are the bytes held, whole"
    );

    source.offer(green.sha256(), fixture("px_green_6x8.png"));
    assert!(
        source.holds(green.sha256()),
        "bytes a store read that hash to their name are held"
    );
    let mut flipped = fixture("px_green_6x8.png");
    flipped[30] ^= 1;
    let mut other = ImageSource::new();
    other.offer(green.sha256(), flipped);
    assert_eq!(
        other.verified(&green.image_ref()),
        Err(ImageUnavailable {
            sha256: green.sha256(),
            why: Unavailability::Damaged
        }),
        "bytes one bit off their hash are damaged, however the store came by them"
    );

    let mut lying = red.image_ref();
    lying.bytes = Bytes::new(75);
    assert_eq!(
        source.verified(&lying).map(|_| ()),
        Err(ImageUnavailable {
            sha256: red.sha256(),
            why: Unavailability::Damaged
        }),
        "a line that records another length than the blob has is damaged"
    );
    source.lose(red.sha256(), Unavailability::Missing);
    assert!(
        !source.holds(red.sha256()),
        "a hash recorded lost is no longer held"
    );
}

#[test]
fn the_held_bound_is_twenty_largest_images_and_the_request_bound_is_twenty() {
    assert_eq!(
        IMAGES_PER_REQUEST, 20,
        "Anthropic's documented bound on a request"
    );
    assert_eq!(
        HELD_BYTES,
        Bytes::new(MAX_BYTES.get() * 20),
        "derived: the image bytes of the fullest request of the largest images"
    );
    assert_eq!(
        HELD_BYTES,
        Bytes::new(78_643_200),
        "as the PIN's comment writes it"
    );
}

#[test]
fn trim_lets_go_of_the_oldest_unpinned_bytes_first_and_never_of_a_pinned_hash() {
    let red = checked("px_red_8x6.png");
    let green = checked("px_green_6x8.png");
    let wide = checked("px_baseline_16x10.jpg");
    let size = |image: &CheckedImage| Bytes::of_len(image.bytes().len()).get();
    let mut source = ImageSource::new();
    source.hold(&red);
    source.hold(&green);
    source.hold(&wide);
    let all = size(&red) + size(&green) + size(&wide);
    assert_eq!(source.held_bytes(), Bytes::new(all), "every slot counts");

    source.trim(&[], Bytes::new(all));
    assert_eq!(
        source.held_bytes(),
        Bytes::new(all),
        "a source within its budget keeps everything"
    );

    source.trim(&[], Bytes::new(all - 1));
    assert!(
        !source.holds(red.sha256()) && source.holds(green.sha256()) && source.holds(wide.sha256()),
        "over by one byte, the oldest goes and no more"
    );
    assert_eq!(
        source.verified(&red.image_ref()),
        Err(ImageUnavailable {
            sha256: red.sha256(),
            why: Unavailability::NotLoaded
        }),
        "a hash let go is asked for again, not served, and is not missing: the blob is where it was"
    );

    source.trim(&[green.sha256()], Bytes::new(0));
    assert!(
        source.holds(green.sha256()) && !source.holds(wide.sha256()),
        "the path's own hash stays whatever the budget says, and the other goes"
    );
    assert_eq!(
        source.held_bytes(),
        Bytes::new(size(&green)),
        "what is left is the pinned image alone, so the bound holds beyond the path"
    );

    source.lose(wide.sha256(), Unavailability::Damaged);
    source.trim(&[], Bytes::new(0));
    assert!(
        source.lost(wide.sha256()),
        "what was recorded lost is a fact about the blob, not bytes: trimming keeps it"
    );
}

#[test]
fn a_data_url_is_the_media_type_and_the_padded_base64_of_the_file() {
    let red = checked("px_red_8x6.png");
    let mut source = ImageSource::new();
    source.hold(&red);
    let sent = source.verified(&red.image_ref()).unwrap();
    let mut url = Vec::new();
    sent.write_data_url(&mut url);
    let url = String::from_utf8(url).unwrap();
    assert!(
        url.starts_with("data:image/png;base64,iVBORw0KGgo"),
        "the PNG magic is `iVBORw0KGgo` in base64, after the media type: {url}"
    );
    assert_eq!(
        url.len(),
        sent.data_url_len(),
        "the length computed before writing is the length written"
    );
    assert!(
        url.ends_with('='),
        "74 bytes leave two over after the groups of three, so one padding character closes it"
    );
}

#[test]
fn a_record_is_written_flat_in_a_fixed_order_and_refuses_a_field_it_does_not_know() {
    let red = checked("px_red_8x6.png");
    let record = ToolImage::new("Image returned by read red.png: png 8×6", red.image_ref());
    let line = serde_json::to_string(&record).unwrap();
    assert_eq!(
        line,
        r#"{"label":"Image returned by read red.png: png 8×6","sha256":"43d63867d042774ecd99695af8b9cd3de38098727e5ebf8fed47e30a58b768fa","media":"image/png","bytes":74,"width":8,"height":6}"#,
        "label, then hash, media type, size, width and height"
    );
    assert_eq!(
        serde_json::from_str::<ToolImage>(&line).unwrap(),
        record,
        "the record reads back as written"
    );
    assert_eq!(
        record.image(),
        red.image_ref(),
        "the image is the record less its label"
    );
    let extra = line.replace("\"width\"", "\"dpi\":72,\"width\"");
    assert!(
        serde_json::from_str::<ToolImage>(&extra).is_err(),
        "a field this build does not know is refused, not dropped"
    );
}

const SENDABLE_FIXTURES: [&str; 5] = [
    "px_red_8x6.png",
    "px_green_6x8.png",
    "px_wide_2049x1.png",
    "px_baseline_16x10.jpg",
    "px_progressive_16x10.jpg",
];

/// A screenshot tool writes a file in pieces; a crash leaves a prefix. Whatever the prefix holds of the header, it is
/// not an image to send: the server would fail to decode it, and the journal, which only grows, would carry it into
/// every later request (the image-input review's F3).
#[test]
fn a_file_cut_anywhere_is_never_a_checked_image() {
    // No bounds, so the wide fixture (2049 px) is judged by its end alone.
    let limits = ImageLimits::none();
    for name in SENDABLE_FIXTURES {
        let whole = fixture(name);
        let mut named_not_whole = 0_usize;
        for cut in 0..whole.len() {
            let prefix = whole.get(..cut).unwrap_or_default().to_vec();
            let Err(error) = CheckedImage::check(prefix.clone(), &limits) else {
                panic!(
                    "{name} cut to {cut} of {} bytes passed the check",
                    whole.len()
                );
            };
            if let Sniffed::Sendable(media) = sniff(&prefix)
                && header::dimensions(&prefix, media).is_ok()
            {
                assert!(
                    error.to_string().starts_with("image_not_whole: "),
                    "{name} cut to {cut}: the header reads and the end is missing, so the name is image_not_whole, not {error}"
                );
                named_not_whole += 1;
            }
        }
        assert!(
            named_not_whole > 0,
            "{name}: some cut leaves a readable header and no end, or this test proves nothing"
        );
        assert!(
            CheckedImage::check(whole, &limits).is_ok(),
            "{name} whole still passes"
        );
    }
}

#[test]
fn a_header_with_junk_after_it_is_not_an_image() {
    let limits = ImageLimits::default();
    let red = fixture("px_red_8x6.png");
    // The review's two inputs: a header and nothing else, and a header whose body is not an image.
    let mut junk = red.get(..33).unwrap_or_default().to_vec();
    junk.resize(4096, 0xab);
    for (what, bytes) in [
        (
            "the 24 bytes that hold the size",
            red.get(..24).unwrap_or_default().to_vec(),
        ),
        ("the header and 4063 junk bytes", junk),
    ] {
        let error = CheckedImage::check(bytes, &limits).map(|_| ()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "image_not_whole: the png stops before its IEND chunk: the file is cut — save a whole copy of the image and read that",
            "{what}"
        );
    }
    let jpeg = fixture("px_baseline_16x10.jpg");
    let scan = jpeg
        .windows(2)
        .position(|pair| pair == [0xff, 0xda])
        .unwrap_or_default();
    let error = CheckedImage::check(jpeg.get(..scan).unwrap_or_default().to_vec(), &limits)
        .map(|_| ())
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "image_not_whole: the jpeg stops before its end-of-image marker (FF D9): the file is cut — save a whole copy of the image and read that",
        "a jpeg cut before its scan, the review's third input"
    );
}

/// A png is stricter than a jpeg: PNG 3rd edition §15.3.1 says no chunk or other content follows `IEND`.
#[test]
fn bytes_after_a_pngs_end_chunk_are_refused_by_name_and_counted() {
    let limits = ImageLimits::default();
    let whole = fixture("px_red_8x6.png");
    for padding in [vec![0_u8], vec![0_u8; 7], whole.clone()] {
        let mut padded = whole.clone();
        padded.extend_from_slice(&padding);
        let error = CheckedImage::check(padded, &limits)
            .map(|_| ())
            .unwrap_err();
        let bytes = if padding.len() == 1 { "byte" } else { "bytes" };
        assert_eq!(
            error.to_string(),
            format!(
                "image_not_whole: the png has {} {bytes} after its IEND chunk — save a whole copy of the image and read that",
                padding.len()
            ),
            "a png with {} bytes after its end",
            padding.len()
        );
    }
}

/// The review's item 3: a phone's motion photo or a multi-picture file is a jpeg that ends with its end-of-image marker
/// and goes on (ITU T.81 asks of the image only that it end with the marker), and it was refused as `image_not_whole`.
/// It is accepted, and the bytes are the file as it is: none is cut.
#[test]
fn a_jpeg_with_bytes_after_its_end_marker_is_sent_as_the_file_is() {
    let limits = ImageLimits::default();
    for name in ["px_baseline_16x10.jpg", "px_progressive_16x10.jpg"] {
        let whole = fixture(name);
        for padding in [
            vec![0_u8],
            vec![0_u8; 7],
            fixture("px_progressive_16x10.jpg"),
        ] {
            let mut padded = whole.clone();
            padded.extend_from_slice(&padding);
            let image = CheckedImage::check(padded.clone(), &limits)
                .unwrap_or_else(|error| panic!("{name} + {} bytes: {error}", padding.len()));
            assert_eq!(
                image.bytes(),
                padded.as_slice(),
                "{name} + {} bytes: what is sent is the file as it is, the trailer too",
                padding.len()
            );
            assert_eq!(
                (image.width(), image.height(), image.sha256()),
                (16, 10, BlobHash::of(&padded)),
                "{name}: the picture is the first one, and the name is the hash of the whole file"
            );
        }
    }
}

/// The trailer is part of what is sent, so it counts against the byte bound, and the bounds are judged before the
/// end: a file over them is `image_too_large` and says so, whatever follows its end marker.
#[test]
fn a_file_over_the_byte_bound_is_too_large_and_not_not_whole_whatever_follows_its_end() {
    let jpeg = fixture("px_baseline_16x10.jpg");
    let mut padded = jpeg.clone();
    padded.extend_from_slice(&[0_u8; 5]);
    let fits = |max: usize| ImageLimits {
        max_side: 2048,
        max_bytes: Bytes::new(max as u64),
    };
    assert!(
        CheckedImage::check(jpeg.clone(), &fits(jpeg.len())).is_ok(),
        "the jpeg alone is at the bound"
    );
    assert_eq!(
        CheckedImage::check(padded.clone(), &fits(jpeg.len())),
        Err(ImageError::TooLarge {
            width: 16,
            height: 10,
            bytes: Bytes::new(padded.len() as u64),
            max_side: 2048,
            max_bytes: Bytes::new(jpeg.len() as u64),
        }),
        "the picture alone would fit, and the trailer takes the file over: too large, not not whole"
    );
    assert!(
        CheckedImage::check(padded.clone(), &fits(padded.len())).is_ok(),
        "the file with its trailer exactly at the bound passes"
    );
    let png = fixture("px_red_8x6.png");
    let mut png_padded = png.clone();
    png_padded.extend_from_slice(&[0_u8; 3]);
    assert!(
        matches!(
            CheckedImage::check(png_padded, &fits(png.len())),
            Err(ImageError::TooLarge { .. })
        ),
        "a png over the bound with bytes after its end is too large first: the bound is judged before the end"
    );
    let wide = fixture("px_wide_2049x1.png");
    let mut wide_padded = wide;
    wide_padded.extend_from_slice(&[0_u8; 3]);
    assert!(
        matches!(
            CheckedImage::check(wide_padded, &ImageLimits::default()),
            Err(ImageError::TooLarge { width: 2049, .. })
        ),
        "a side over the bound is too large before the end is looked at"
    );
}

/// `HEAD_BYTES` is derived, not measured: a jpeg's frame header is found in the head when at most fifteen marker
/// segments of the largest size come before it. This builds both sides of the claim from the pin's arithmetic and
/// reads each head as the `read` tool does: the start-of-image marker, `n` segments of 65 535 bytes (a 16-bit length
/// that counts itself) with their marker bytes, and then the frame header.
#[test]
fn a_jpegs_frame_header_is_in_the_head_after_fifteen_segments_of_the_largest_size_and_not_after_sixteen()
 {
    let jpeg_with = |segments: usize| {
        let mut bytes = vec![0xff, 0xd8];
        for _ in 0..segments {
            bytes.extend_from_slice(&[0xff, 0xe1, 0xff, 0xff]);
            bytes.resize(bytes.len() + 65_533, 0);
        }
        // SOF0: marker, length 11, precision 8, height 3, width 4, one component.
        bytes.extend_from_slice(&[
            0xff, 0xc0, 0x00, 0x0b, 0x08, 0x00, 0x03, 0x00, 0x04, 0x01, 0x01, 0x11, 0x00,
        ]);
        bytes
    };
    let head_of = |bytes: &[u8]| {
        let head = usize::try_from(HEAD_BYTES.get()).unwrap_or(usize::MAX);
        bytes.get(..head).unwrap_or(bytes).to_vec()
    };
    let fifteen = jpeg_with(15);
    assert_eq!(
        fifteen.len() - 13 + 9,
        983_066,
        "2 + 15 × 65 537 + the frame header's first 9 bytes, as the pin says"
    );
    assert_eq!(
        header::dimensions(&head_of(&fifteen), ImageMedia::Jpeg),
        Ok((4, 3)),
        "fifteen segments of the largest size: the frame header is in the head"
    );
    let sixteen = jpeg_with(16);
    assert_eq!(
        sixteen.len() - 13 + 9,
        1_048_603,
        "2 + 16 × 65 537 + 9, the pin's 27 bytes over the head"
    );
    assert_eq!(
        header::dimensions(&head_of(&sixteen), ImageMedia::Jpeg),
        Err(Damage::Truncated),
        "sixteen do not fit: the head ends before the frame header, which is the file being too large for its head"
    );
}

#[test]
fn a_nested_end_marker_is_not_the_files_end_and_stuffed_bytes_are_not_markers() {
    let limits = ImageLimits::default();
    // SOI, an APP1 segment whose data holds an FF D9 (an embedded thumbnail's end), SOF0 for 4x3, SOS with a two-byte
    // header, entropy-coded bytes holding a stuffed FF 00, a restart marker FF D0 and fill bytes, then EOI.
    let jpeg = |tail: &[u8]| {
        let mut bytes = vec![
            0xff, 0xd8, 0xff, 0xe1, 0x00, 0x06, 0xff, 0xd9, 0x01, 0x02, 0xff, 0xc0, 0x00, 0x0b,
            0x08, 0x00, 0x03, 0x00, 0x04, 0x01, 0x01, 0x11, 0x00, 0xff, 0xda, 0x00, 0x02, 0x12,
            0xff, 0x00, 0x34, 0xff, 0xd0, 0x56,
        ];
        bytes.extend_from_slice(tail);
        bytes
    };
    assert!(
        CheckedImage::check(jpeg(&[0xff, 0xff, 0xd9]), &limits).is_ok(),
        "the walk goes past the nested EOI, the stuffed zero, the restart marker and the fill byte to the real end"
    );
    let cut = CheckedImage::check(jpeg(&[0x78]), &limits)
        .map(|_| ())
        .unwrap_err();
    assert!(
        cut.to_string()
            .starts_with("image_not_whole: the jpeg stops before"),
        "a file that stops inside the scan is cut, and the nested EOI did not end it: {cut}"
    );
}
