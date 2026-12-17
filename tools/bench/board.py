#!/usr/bin/env python3
"""The leaderboard figure, drawn from its data file.

    python3 tools/bench/board.py           write docs/assets/bench-board.svg, bench-board-dark.svg and the page's alt text
    python3 tools/bench/board.py --check   exit 1 when a figure file or the alt text is not what the data draws

The data file, docs/assets/bench-board.json, holds the passed and scored attempts of every harness on the board and of
tongs's own batch, with that batch's interval. Every percentage, the order and the count of rows inside the interval are
computed here, so a new batch is new numbers in the data file and this one command.

The figure: tongs in a row of its own above the board, because it is not a row on the board; its interval as a line, and
as a band down through the board's rows; each harness a dot. The axis does not start at 0 and says so: a dot marks a
place on it, and no length is read from it.

Python standard library only. Colours, font and text measure are those of figure.py.
"""

import argparse
import html
import json
import re
import sys
from pathlib import Path
from xml.sax.saxutils import escape

sys.path.insert(0, str(Path(__file__).resolve().parent))
from figure import FONT, THEMES, Svg, gleed, half_up, text_width  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "docs" / "assets" / "bench-board.json"
OUT = {
    "light": ROOT / "docs" / "assets" / "bench-board.svg",
    "dark": ROOT / "docs" / "assets" / "bench-board-dark.svg",
}
PAGE = ROOT / "docs" / "benchmarks.md"
IMG = re.compile(r'(<img src="[^"]*assets/bench-board\.svg"[^>]*? alt=")([^"]*)(")')

W = 840
LEFT, RIGHT = 20, 820
AXIS_X, AXIS_END = 210, 740
AXIS_LOW, AXIS_HIGH = 40, 80
ROW_H = 18


def fail(message):
    print(f"board: {message}", file=sys.stderr)
    sys.exit(2)


def rate(row):
    return 100 * row["passed"] / row["scored"]


def percent(value):
    return f"{half_up(value, 1)} %"


def load(path):
    data = json.loads(path.read_text())
    tongs = data["tongs"]
    for row in [tongs, *data["board"]]:
        if not 0 < row["passed"] <= row["scored"]:
            fail(f"{row}: passed and scored do not fit")
        if not AXIS_LOW <= rate(row) <= AXIS_HIGH:
            fail(f"{row}: {rate(row):.1f} is outside the axis")
    if not AXIS_LOW <= tongs["low"] <= rate(tongs) <= tongs["high"] <= AXIS_HIGH:
        fail(f"tongs's interval does not hold its rate or leaves the axis: {tongs}")
    data["board"].sort(key=lambda row: (-rate(row), row["harness"]))
    return data


def inside(data):
    """The rows whose figure, as printed, is inside tongs's interval."""
    tongs = data["tongs"]
    return [row for row in data["board"] if tongs["low"] <= float(half_up(rate(row), 1)) <= tongs["high"]]


def words(data):
    tongs, board = data["tongs"], data["board"]
    span = f"{tongs['low']}-{tongs['high']} %"
    caption = [
        f"The {data['tasks']} tasks of the public Harness Leaderboard, {data['attempts']} attempts each. The band is "
        f"tongs's 95 % interval, {span}:",
        f"{len(inside(data))} of the board's {len(board)} harnesses are inside it, so this run cannot rank tongs among "
        "them.",
    ]
    notes = [
        f"tongs: our own run, build {tongs['build']}, {tongs['date']}, {tongs['passed']} of {tongs['scored']} scored "
        f"attempts; {tongs['tuned']} of the tasks were used while tuning.",
        f"The board: read {data['read']}. Its provider and host differ from ours; docs/benchmarks.md has the conditions.",
    ]
    alt = (
        f"{data['title']}. tongs, our own run and not a row on the board: {percent(rate(tongs))}, 95 % interval {span}. "
        f"The board's {len(board)} harnesses: "
        + ", ".join(f"{row['harness']} {percent(rate(row))}" for row in board)
        + f". {len(inside(data))} of them are inside that interval."
    )
    return caption, notes, alt


def draw(data, name):
    theme = THEMES[name]
    ink, muted, surface, accent = theme["ink"], theme["muted"], theme["surface"], theme["accent"]
    tongs, board = data["tongs"], data["board"]
    caption, notes, alt = words(data)
    for line, size, weight in [(data["title"], 17, 600), *((x, 13, 400) for x in caption), *((x, 12, 400) for x in notes)]:
        if text_width(line, size, weight) > RIGHT - LEFT:
            fail(f"a line is too long for the figure: {line!r}")

    def xpos(value):
        return AXIS_X + (AXIS_END - AXIS_X) * (value - AXIS_LOW) / (AXIS_HIGH - AXIS_LOW)

    svg = Svg()
    svg.text(LEFT, 30, data["title"], 17, ink, 600)
    y = 52
    for line in caption:
        svg.text(LEFT, y, line, 13, muted)
        y += 18
    top = y + 4
    own_y = top + 18
    board_top = own_y + 22
    bottom = board_top + ROW_H * len(board) + 4
    low, high = xpos(tongs["low"]), xpos(tongs["high"])
    svg.add(
        f'<rect x="{low:.1f}" y="{top}" width="{high - low:.1f}" height="{bottom - top}" fill="{accent}" '
        f'fill-opacity="0.12"/>'
    )
    for tick in range(AXIS_LOW, AXIS_HIGH + 1, 10):
        x = xpos(tick)
        svg.add(f'<line x1="{x:.1f}" y1="{top}" x2="{x:.1f}" y2="{bottom}" stroke="{theme["grid"]}" stroke-width="1"/>')
        svg.text(x, bottom + 16, f"{tick} %", 12, muted, anchor="middle")
    svg.text(LEFT, bottom + 16, f"the axis starts at {AXIS_LOW} %", 12, muted)

    figures = ' style="font-variant-numeric:tabular-nums"'
    svg.text(LEFT, own_y + 5, "tongs", 14, ink, 600)
    after = LEFT + text_width("tongs", 14, 600)
    gleed(svg, after + 5, own_y - 8, 14, accent)
    svg.text(after + 24, own_y + 5, "our run, not listed", 12, muted)
    svg.add(
        f'<path d="M{low:.1f} {own_y}H{high:.1f}M{low:.1f} {own_y - 5}v10M{high:.1f} {own_y - 5}v10" stroke="{accent}" '
        f'stroke-width="2" fill="none"/>'
    )
    svg.add(
        f'<circle cx="{xpos(rate(tongs)):.1f}" cy="{own_y}" r="6" fill="{accent}" stroke="{surface}" stroke-width="2"/>'
    )
    svg.text(RIGHT, own_y + 5, percent(rate(tongs)), 14, ink, 600, anchor="end", extra=figures)
    rule = board_top - 4
    svg.add(f'<line x1="{LEFT}" y1="{rule}" x2="{RIGHT}" y2="{rule}" stroke="{theme["grid"]}" stroke-width="1"/>')
    for index, row in enumerate(board):
        line_y = board_top + ROW_H * index + ROW_H / 2
        svg.text(LEFT, line_y + 4, row["harness"], 12.5, ink)
        svg.add(
            f'<circle cx="{xpos(rate(row)):.1f}" cy="{line_y:g}" r="4.5" fill="{theme["context"]}" stroke="{surface}" '
            f'stroke-width="1.5"/>'
        )
        svg.text(RIGHT, line_y + 4, percent(rate(row)), 12.5, ink, anchor="end", extra=figures)
    y = bottom + 42
    for line in notes:
        svg.text(LEFT, y, line, 12, muted)
        y += 17
    height = y + 2
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{height}" viewBox="0 0 {W} {height}" role="img" '
        f'aria-labelledby="t d" font-family="{FONT}"><title id="t">{escape(data["title"])}</title>'
        f'<desc id="d">{escape(alt)}</desc><rect width="{W}" height="{height}" fill="{surface}"/>'
        + "".join(svg.parts)
        + "</svg>\n"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--check", action="store_true", help="exit 1 when an output is not what the data draws")
    args = parser.parse_args()
    data = load(DATA)
    page = PAGE.read_text()
    if len(IMG.findall(page)) != 1:
        fail(f"{PAGE.name} needs exactly one <img> of the figure with an alt")
    alt = html.escape(words(data)[2], quote=True)
    wanted = {path: draw(data, theme) for theme, path in OUT.items()}
    wanted[PAGE] = IMG.sub(lambda m: m.group(1) + alt + m.group(3), page)
    stale = [path for path, text in wanted.items() if not path.exists() or path.read_text() != text]
    names = ", ".join(str(path.relative_to(ROOT)) for path in stale)
    if args.check:
        if stale:
            print(f"board: out of date, run `python3 tools/bench/board.py`: {names}", file=sys.stderr)
        return 1 if stale else 0
    for path in stale:
        path.write_text(wanted[path])
    print(f"wrote {names or 'nothing: all up to date'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
