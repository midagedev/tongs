use super::*;

#[test]
fn the_rfc_4648_vectors_decode_as_the_rfc_writes_them() {
    // RFC 4648 §10 (the file's own copy of the vectors, not tongs-core's).
    for (text, bytes) in [
        ("", &b""[..]),
        ("Zg==", b"f"),
        ("Zm8=", b"fo"),
        ("Zm9v", b"foo"),
        ("Zm9vYg==", b"foob"),
        ("Zm9vYmE=", b"fooba"),
        ("Zm9vYmFy", b"foobar"),
    ] {
        assert_eq!(
            decode(text).as_deref(),
            Ok(bytes),
            "{text:?} decodes to {bytes:?}"
        );
    }
}

#[test]
fn the_last_two_symbols_and_every_byte_value_decode() {
    assert_eq!(
        decode("+/+/").as_deref(),
        Ok(&[0xfb_u8, 0xff, 0xbf][..]),
        "62 and 63 are '+' and '/'"
    );
    let all: Vec<u8> = (0..=255).collect();
    // The standard encoding of the bytes 0 to 255, from an encoder outside this repository (Python's base64).
    let text = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+P0BBQkNERUZHSElKS0xNTk9QUVJTVFVWV1hZWltcXV5fYGFiY2RlZmdoaWprbG1ub3BxcnN0dXZ3eHl6e3x9fn+AgYKDhIWGh4iJiouMjY6PkJGSk5SVlpeYmZqbnJ2en6ChoqOkpaanqKmqq6ytrq+wsbKztLW2t7i5uru8vb6/wMHCw8TFxsfIycrLzM3Oz9DR0tPU1dbX2Nna29zd3t/g4eLj5OXm5+jp6uvs7e7v8PHy8/T19vf4+fr7/P3+/w==";
    assert_eq!(
        decode(text).as_deref(),
        Ok(all.as_slice()),
        "all 256 byte values decode"
    );
}

#[test]
fn text_that_is_not_what_an_encoder_writes_is_refused_by_name() {
    for (text, error) in [
        ("Zg=", DecodeError::Length(3)),
        ("Zg", DecodeError::Length(2)),
        ("Zg==Zg==", DecodeError::Symbol { at: 2 }),
        ("Zm9 ", DecodeError::Symbol { at: 3 }),
        ("Zm9\n", DecodeError::Symbol { at: 3 }),
        ("Z===", DecodeError::Padding),
        ("====", DecodeError::Padding),
        ("Zh==", DecodeError::TrailingBits),
        ("Zm9=", DecodeError::TrailingBits),
        ("Zm-v", DecodeError::Symbol { at: 2 }),
    ] {
        assert_eq!(decode(text), Err(error), "{text:?} is refused as {error:?}");
    }
}

#[test]
fn a_data_url_gives_its_media_type_and_bytes() {
    assert_eq!(
        read_data_url("data:image/png;base64,Zm9v"),
        Ok(SeenImage {
            media: "image/png".to_owned(),
            bytes: b"foo".to_vec()
        }),
        "the media type and the decoded bytes"
    );
    for (url, error) in [
        ("https://x/y.png", UrlError::NotDataUrl),
        ("data:image/png,Zm9v", UrlError::NotBase64),
        (
            "data:text/plain;base64,Zm9v",
            UrlError::NotImage("text/plain".to_owned()),
        ),
        (
            "data:image/;base64,Zm9v",
            UrlError::NotImage("image/".to_owned()),
        ),
        (
            "data:image/png;base64,Zm9",
            UrlError::Base64(DecodeError::Length(3)),
        ),
    ] {
        assert_eq!(
            read_data_url(url),
            Err(error.clone()),
            "{url} is refused: {error}"
        );
    }
}

#[test]
fn the_sha256_is_the_digest_of_the_decoded_bytes() {
    let abc = SeenImage {
        media: "image/png".to_owned(),
        bytes: b"abc".to_vec(),
    };
    assert_eq!(
        abc.sha256(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "SHA-256 of `abc`, FIPS 180-2 appendix B.1"
    );
}
