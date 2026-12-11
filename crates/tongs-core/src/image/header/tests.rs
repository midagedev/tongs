use super::*;

/// A fixture written by `tests/fixtures/images/make.py`.
fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../tests/fixtures/images/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap_or_else(|error| panic!("the fixture {name} must be readable: {error}"))
}

/// A tiny deterministic generator (xorshift64), so the random inputs are the same on every run and every machine.
struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn byte(&mut self) -> u8 {
        self.next().to_le_bytes()[0]
    }
}

#[test]
fn the_magic_bytes_name_the_format_and_a_file_name_never_does() {
    for (bytes, expected) in [
        (
            fixture("px_red_8x6.png"),
            Sniffed::Sendable(ImageMedia::Png),
        ),
        (
            fixture("px_baseline_16x10.jpg"),
            Sniffed::Sendable(ImageMedia::Jpeg),
        ),
        (fixture("px_red_1x1.gif"), Sniffed::Other(Format::Gif)),
        // Both gif versions are read: a plain image is written the same under either, so the fixture with the 1987
        // version in its header is a whole `GIF87a` file, and a version that never existed names no image.
        (
            {
                let mut older = fixture("px_red_1x1.gif");
                older[4..6].copy_from_slice(b"7a");
                older
            },
            Sniffed::Other(Format::Gif),
        ),
        (
            {
                let mut never = fixture("px_red_1x1.gif");
                never[4..6].copy_from_slice(b"9b");
                never
            },
            Sniffed::NotAnImage,
        ),
        (fixture("px_red_1x1.webp"), Sniffed::Other(Format::Webp)),
        (fixture("px_red_2x2.bmp"), Sniffed::Other(Format::Bmp)),
        (
            b"RIFF\x24\x00\x00\x00WAVEfmt ".to_vec(),
            Sniffed::NotAnImage,
        ),
        (b"%PDF-1.7".to_vec(), Sniffed::NotAnImage),
        (Vec::new(), Sniffed::NotAnImage),
        (vec![0xff, 0xd8], Sniffed::NotAnImage),
    ] {
        assert_eq!(
            sniff(&bytes),
            expected,
            "the first bytes {:02x?} name this format",
            bytes.iter().take(12).collect::<Vec<_>>()
        );
    }
}

/// The class fix for the review's regression: a text file that starts with the letters of a format was refused as an
/// image on its first two bytes. Each non-sent format needs the bytes its structure fixes, and a text file has none of
/// them. This walks the table in [`sniff`]'s documentation, format by format: the real file passes, a text file that
/// starts with the magic does not, and so does the real file cut anywhere short of the bytes that decide.
#[test]
fn a_format_tongs_does_not_send_is_named_only_past_the_bytes_its_structure_fixes() {
    // (the real file, the bytes of evidence it needs, a text that starts with the magic, the format)
    let formats = [
        (
            fixture("px_red_2x2.bmp"),
            18,
            b"BM25 scores for the run: 3 of 4 passed\n".as_slice(),
            Format::Bmp,
        ),
        (
            fixture("px_red_1x1.gif"),
            20,
            b"GIF89a is the version this reader supports\n".as_slice(),
            Format::Gif,
        ),
        (
            fixture("px_red_1x1.webp"),
            16,
            b"RIFF    WEBP is a container, not this file\n".as_slice(),
            Format::Webp,
        ),
    ];
    for (real, evidence, text, format) in formats {
        assert_eq!(
            sniff(&real),
            Sniffed::Other(format),
            "{}: the real file",
            format.name()
        );
        assert_eq!(
            sniff(real.get(..evidence).unwrap_or_default()),
            Sniffed::Other(format),
            "{}: its {evidence} bytes of evidence are enough",
            format.name()
        );
        for cut in 0..evidence {
            assert_eq!(
                sniff(real.get(..cut).unwrap_or_default()),
                Sniffed::NotAnImage,
                "{}: {cut} of {evidence} bytes are not enough to say a format",
                format.name()
            );
        }
        assert_eq!(
            sniff(text),
            Sniffed::NotAnImage,
            "{}: a text file that starts with the magic is no image",
            format.name()
        );
        assert!(
            std::str::from_utf8(text).is_ok(),
            "{}: and the text path reads it, which is the point",
            format.name()
        );
    }
}

/// Every byte of a structure that the sniff reads is read for a reason, and a file that gets one of them wrong is not
/// that format: each is flipped in a real file and the sniff must say no.
#[test]
fn a_bitmap_gif_or_webp_with_one_structure_byte_wrong_is_not_one() {
    let bmp = fixture("px_red_2x2.bmp");
    // A DIB header size is judged against the sizes that exist, not only through the offset rule: 0, 8, 24 and 36 are
    // none of them and still end their headers before the pixel data (at 54 = 14 + 40 here), so a sniff that took any
    // size for a bitmap would name these; 255 is past the largest, which the offset rule refuses as well.
    for (what, at, value) in [
        ("a reserved field that is not zero", 6, 1_u8),
        ("the second reserved field that is not zero", 9, 1),
        ("a DIB header size of 0, which no bitmap has", 14, 0),
        ("a DIB header size of 8, which no bitmap has", 14, 8),
        ("a DIB header size of 24, which no bitmap has", 14, 24),
        ("a DIB header size of 36, which no bitmap has", 14, 36),
        ("a DIB header size of 255, past the largest", 14, 255),
    ] {
        let mut bytes = bmp.clone();
        bytes[at] = value;
        assert_eq!(sniff(&bytes), Sniffed::NotAnImage, "bmp with {what}");
    }
    let mut early = bmp.clone();
    early[10] = 40;
    assert_eq!(
        sniff(&early),
        Sniffed::NotAnImage,
        "bmp whose pixel data starts inside its own headers"
    );
    for size in [12_u8, 16, 40, 52, 56, 64, 108, 124] {
        let mut bytes = bmp.clone();
        bytes[14] = size;
        bytes[10] = 14 + size;
        assert_eq!(
            sniff(&bytes),
            Sniffed::Other(Format::Bmp),
            "bmp with a DIB header of {size} bytes, which one exists"
        );
    }
    let gif = fixture("px_red_1x1.gif");
    let mut block = gif.clone();
    block[19] = b'x';
    assert_eq!(
        sniff(&block),
        Sniffed::NotAnImage,
        "gif whose first block starts with a byte no block starts with"
    );
    let mut table = gif;
    table[10] = 0x00;
    assert_eq!(
        sniff(&table),
        Sniffed::NotAnImage,
        "gif whose flags say there is no colour table: the byte after the descriptor is then a colour, not a block"
    );
    let webp = fixture("px_red_1x1.webp");
    let mut chunk = webp.clone();
    chunk[12..16].copy_from_slice(b"fmt ");
    assert_eq!(
        sniff(&chunk),
        Sniffed::NotAnImage,
        "riff webp whose first chunk is not a webp chunk"
    );
    for name in [b"VP8 ", b"VP8L", b"VP8X"] {
        let mut named = webp.clone();
        named[12..16].copy_from_slice(name);
        assert_eq!(
            sniff(&named),
            Sniffed::Other(Format::Webp),
            "webp whose first chunk is {}",
            String::from_utf8_lossy(name)
        );
    }
}

#[test]
fn a_png_gives_its_width_then_its_height() {
    assert_eq!(
        dimensions(&fixture("px_red_8x6.png"), ImageMedia::Png),
        Ok((8, 6)),
        "the fixture is 8 wide and 6 high, written by make.py"
    );
    assert_eq!(
        dimensions(&fixture("px_green_6x8.png"), ImageMedia::Png),
        Ok((6, 8)),
        "the second fixture swaps the two, so an order that is wrong fails one of them"
    );
    assert_eq!(
        dimensions(&fixture("px_wide_2049x1.png"), ImageMedia::Png),
        Ok((2049, 1)),
        "a width past one byte reads whole"
    );
}

#[test]
fn a_baseline_and_a_progressive_jpeg_give_the_same_size() {
    for name in ["px_baseline_16x10.jpg", "px_progressive_16x10.jpg"] {
        assert_eq!(
            dimensions(&fixture(name), ImageMedia::Jpeg),
            Ok((16, 10)),
            "{name} is 16 wide and 10 high: SOF0 and SOF2 are read alike"
        );
    }
}

#[test]
fn a_jpeg_frame_is_found_past_fill_bytes_standalone_markers_and_other_segments() {
    // SOI, fill bytes before APP0 (length 2, no data), TEM, RST0, DHT (not a frame), then SOF1 for 4 x 3.
    let jpeg = [
        0xff, 0xd8, 0xff, 0xff, 0xff, 0xe0, 0x00, 0x02, 0xff, 0x01, 0xff, 0xd0, 0xff, 0xc4, 0x00,
        0x02, 0xff, 0xc1, 0x00, 0x0b, 0x08, 0x00, 0x03, 0x00, 0x04, 0x01, 0x01, 0x11, 0x00,
    ];
    assert_eq!(
        dimensions(&jpeg, ImageMedia::Jpeg),
        Ok((4, 3)),
        "fill bytes, TEM, RSTn and a DHT segment are walked past; SOF1 gives height 3 then width 4"
    );
}

#[test]
fn a_header_that_cannot_be_read_is_a_named_damage() {
    let cases: [(&str, Vec<u8>, ImageMedia, Damage); 8] = [
        (
            "a png cut inside its width",
            fixture("px_red_8x6.png")[..18].to_vec(),
            ImageMedia::Png,
            Damage::Truncated,
        ),
        (
            "a png whose first chunk is not IHDR",
            {
                let mut bytes = fixture("px_red_8x6.png");
                bytes[12..16].copy_from_slice(b"IDAT");
                bytes
            },
            ImageMedia::Png,
            Damage::NoIhdr,
        ),
        (
            "a png of width zero",
            {
                let mut bytes = fixture("px_red_8x6.png");
                bytes[16..20].copy_from_slice(&[0, 0, 0, 0]);
                bytes
            },
            ImageMedia::Png,
            Damage::ZeroSize,
        ),
        (
            "a jpeg that is only its start",
            vec![0xff, 0xd8, 0xff],
            ImageMedia::Jpeg,
            Damage::Truncated,
        ),
        (
            "a jpeg whose scan comes before any frame",
            vec![0xff, 0xd8, 0xff, 0xda, 0x00, 0x02],
            ImageMedia::Jpeg,
            Damage::NoFrame,
        ),
        (
            "a jpeg that ends before any frame",
            vec![0xff, 0xd8, 0xff, 0xd9],
            ImageMedia::Jpeg,
            Damage::NoFrame,
        ),
        (
            "a jpeg segment shorter than its own length field",
            vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x01],
            ImageMedia::Jpeg,
            Damage::BadMarker,
        ),
        (
            "a jpeg with no marker where one is due",
            vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x02, 0x12, 0x34],
            ImageMedia::Jpeg,
            Damage::BadMarker,
        ),
    ];
    for (what, bytes, media, damage) in cases {
        assert_eq!(
            dimensions(&bytes, media),
            Err(damage),
            "{what} is refused as {damage:?}"
        );
    }
}

#[test]
fn a_header_cut_anywhere_never_reads_a_wrong_size() {
    for (name, media) in [
        ("px_red_8x6.png", ImageMedia::Png),
        ("px_wide_2049x1.png", ImageMedia::Png),
        ("px_baseline_16x10.jpg", ImageMedia::Jpeg),
        ("px_progressive_16x10.jpg", ImageMedia::Jpeg),
    ] {
        let whole = fixture(name);
        let size = dimensions(&whole, media).unwrap();
        let mut read_whole_at = None;
        for cut in 0..=whole.len() {
            match dimensions(&whole[..cut], media) {
                Ok(read) => {
                    assert_eq!(
                        read, size,
                        "{name} cut to {cut} bytes reads the whole file's size or nothing"
                    );
                    read_whole_at.get_or_insert(cut);
                }
                Err(_) => assert!(
                    read_whole_at.is_none(),
                    "{name}: once a prefix reads, every longer one does ({cut} does not)"
                ),
            }
        }
        assert!(
            read_whole_at.is_some_and(|at| at < whole.len()),
            "{name}: the size is read from the header, before the image data ends"
        );
    }
}

#[test]
fn arbitrary_bytes_never_panic_the_reader() {
    let mut random = Xorshift(0x9e37_79b9_7f4a_7c15);
    let png = fixture("px_red_8x6.png");
    let jpeg = fixture("px_progressive_16x10.jpg");
    let (mut read, mut refused) = (0_u32, 0_u32);
    for round in 0..20_000_u32 {
        let len = usize::try_from(random.next() % 80).unwrap();
        let mut bytes: Vec<u8> = (0..len).map(|_| random.byte()).collect();
        // A third of the inputs start like a png and a third like a jpeg, so the walk goes further than a random first
        // byte allows; one in six is a whole header with three of its bytes replaced.
        match round % 3 {
            0 => bytes = png.iter().take(8).copied().chain(bytes).collect(),
            1 => bytes = [0xff, 0xd8, 0xff].into_iter().chain(bytes).collect(),
            _ => {}
        }
        if round % 6 == 0 {
            let mut mixed = if round % 12 == 0 {
                png.clone()
            } else {
                jpeg.clone()
            };
            for _ in 0..3 {
                let at = usize::try_from(random.next()).unwrap() % mixed.len();
                mixed[at] = random.byte();
            }
            bytes = mixed;
        }
        std::hint::black_box(sniff(&bytes));
        for media in [ImageMedia::Png, ImageMedia::Jpeg] {
            if dimensions(&bytes, media).is_ok() {
                read += 1;
            } else {
                refused += 1;
            }
        }
    }
    assert!(
        read > 0 && refused > 0,
        "the inputs reach both ends of the reader: {read} read, {refused} refused"
    );
}

#[test]
fn every_fixture_ends_where_its_format_ends() {
    for (name, media) in [
        ("px_red_8x6.png", ImageMedia::Png),
        ("px_green_6x8.png", ImageMedia::Png),
        ("px_wide_2049x1.png", ImageMedia::Png),
        ("px_baseline_16x10.jpg", ImageMedia::Jpeg),
        ("px_progressive_16x10.jpg", ImageMedia::Jpeg),
    ] {
        assert_eq!(
            ending(&fixture(name), media),
            Ok(()),
            "{name}: a chunk or segment walk from the start reaches the end marker at the last byte"
        );
    }
}

#[test]
fn a_png_end_chunk_must_be_the_fixed_one_and_the_last_bytes() {
    let whole = fixture("px_red_8x6.png");
    let end = whole.len();
    // IEND's own chunk is the last 12 bytes: length 0, the type, the CRC of the four letters.
    assert_eq!(
        whole.get(end - 12..),
        Some(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82][..]),
        "the fixture's IEND chunk is the specification's example"
    );
    let mut wrong_crc = whole.clone();
    wrong_crc[end - 1] ^= 1;
    assert_eq!(
        ending(&wrong_crc, ImageMedia::Png),
        Err(Ending::Unfinished),
        "an IEND chunk with another CRC is not a well-formed end"
    );
    let mut with_data = whole.clone();
    with_data[end - 9] = 1;
    assert_eq!(
        ending(&with_data, ImageMedia::Png),
        Err(Ending::Unfinished),
        "an IEND chunk that claims data is not a well-formed end"
    );
    let mut huge = whole.clone();
    huge[33..37].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
    assert_eq!(
        ending(&huge, ImageMedia::Png),
        Err(Ending::Unfinished),
        "a chunk whose length runs past the file is cut, and the walk does not overflow"
    );
    let mut padded = whole;
    padded.extend_from_slice(&[0; 5]);
    assert_eq!(
        ending(&padded, ImageMedia::Png),
        Err(Ending::Padded { extra: 5 }),
        "bytes after IEND are counted"
    );
}
