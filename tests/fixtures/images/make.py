#!/usr/bin/env python3
"""Writes the tiny image fixtures the image tests read, next to this script.

The PNGs are written with the standard library only. The two JPEGs need Pillow (`pip install pillow`); their bytes
depend on the libjpeg Pillow ships, so the files are committed and the tests read the committed bytes, never a
regenerated copy. Run `python3 make.py` after a change here and commit what it writes.

The bmp, gif and webp files are the formats tongs recognises and does not send: each is a real, whole file of its format
(a 1 x 1 or 2 x 2 red picture that Pillow decodes), so a test that says "this is a bitmap" is not made on a header written
by hand. The bmp and the gif are written below with the standard library; the webp needs Pillow (its bytes depend on the
libwebp Pillow ships, so it is committed like the jpegs).
"""
import struct
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent


def png(width, height, rgb):
    """A truecolour PNG, `width` x `height`, every pixel `rgb` (a 3-tuple)."""
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    row = b"\x00" + bytes(rgb) * width
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(row * height, 9))
        + chunk(b"IEND", b"")
    )


def bmp(width, height, rgb):
    """A 24-bit BMP, `width` x `height`, every pixel `rgb`: the 14-byte file header, a 40-byte BITMAPINFOHEADER, and rows
    of BGR triples padded to four bytes."""
    row = bytes((rgb[2], rgb[1], rgb[0])) * width
    row += b"\x00" * (-len(row) % 4)
    pixels = row * height
    offset = 14 + 40
    return (
        b"BM"
        + struct.pack("<IHHI", offset + len(pixels), 0, 0, offset)
        + struct.pack("<IiiHHIIiiII", 40, width, height, 1, 24, 0, len(pixels), 2835, 2835, 0, 0)
        + pixels
    )


def gif(rgb):
    """A GIF89a of one pixel: the screen descriptor, a global colour table of two entries (`rgb` and black), one image
    block (LZW minimum code size 2, one sub-block of two bytes) and the trailer."""
    return (
        b"GIF89a"
        + struct.pack("<HHBBB", 1, 1, 0x80, 0, 0)
        + bytes(rgb)
        + b"\x00\x00\x00"
        + b"\x2c"
        + struct.pack("<HHHHB", 0, 0, 1, 1, 0)
        + b"\x02\x02\x44\x01\x00"
        + b"\x3b"
    )


def main():
    (HERE / "px_red_8x6.png").write_bytes(png(8, 6, (200, 30, 30)))
    (HERE / "px_green_6x8.png").write_bytes(png(6, 8, (30, 160, 60)))
    (HERE / "px_wide_2049x1.png").write_bytes(png(2049, 1, (10, 10, 10)))
    (HERE / "px_red_2x2.bmp").write_bytes(bmp(2, 2, (200, 30, 30)))
    (HERE / "px_red_1x1.gif").write_bytes(gif((200, 30, 30)))
    from PIL import Image

    Image.new("RGB", (1, 1), (200, 30, 30)).save(HERE / "px_red_1x1.webp", lossless=True)
    gradient = Image.new("RGB", (16, 10))
    gradient.putdata([(x * 16, y * 24, 128) for y in range(10) for x in range(16)])
    gradient.save(HERE / "px_baseline_16x10.jpg", "JPEG", quality=75, progressive=False, optimize=False)
    gradient.save(HERE / "px_progressive_16x10.jpg", "JPEG", quality=75, progressive=True)


if __name__ == "__main__":
    main()
