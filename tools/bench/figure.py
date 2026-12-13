#!/usr/bin/env python3
"""The benchmark figure, drawn from its data file.

    python3 tools/bench/figure.py           write docs/assets/bench-page.svg, bench-page-dark.svg, and the alt text of
                                            each page in PAGES that shows the figure
    python3 tools/bench/figure.py --check   exit 1 when a figure file or a page's alt text is out of date
    python3 tools/bench/figure.py --alt     print the alt text a page's <picture> of the figure carries

The data file, docs/assets/bench-page.json, holds one row per run and the figure's words. Every median, axis and label
is computed here from the rows, so a new run is a new row and this one command; nothing in the drawing is typed by hand.
A row the figure cannot draw (an arm with no runs, an unknown check class, a missing number, a line too long for the
width) stops the script with its name and exit 2, never a figure that leaves it out.

The figure: one row per arm. Left, the page check of each run as a mark (filled square pass, open square
inconclusive, cross fail: told apart by shape, not colour). Then three strips, model requests, generated tokens and
wall time, each run a dot on an axis that starts at 0 and is shared by every arm; dots that would overlap are moved
apart vertically (that offset means nothing), and a line with its number marks the median. Below, the harness's own
process alone (CPU seconds, memory) as plain numbers, and a note naming what that leaves out, with the whole process
tree of the first arm styled `lead`. A `lead` arm is drawn in the accent colour; an arm styled `quiet` is the same
harness with a setting changed, drawn as open dots.

Python standard library only. The SVGs use the system font stack and nothing external (no font, script or image link).
"""

import argparse
import html
import json
import math
import re
import statistics
import sys
from decimal import ROUND_HALF_UP, Decimal
from pathlib import Path
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "docs" / "assets" / "bench-page.json"
OUT = {
    "light": ROOT / "docs" / "assets" / "bench-page.svg",
    "dark": ROOT / "docs" / "assets" / "bench-page-dark.svg",
}

# Colours per theme. Surfaces are GitHub's page colours, so the figure sits on a page there as part of it. The accent is
# Gleed's ember (docs/assets/gleed.svg) in light; in dark, Gleed's own #ff8f40 is above the dark lightness band of the
# palette check (OKLCH L 0.758 against 0.48-0.70), so the accent is the same hue and chroma stepped to L 0.68.
THEMES = {
    "light": {
        "surface": "#ffffff",
        "ink": "#1f2328",
        "muted": "#59636e",
        "grid": "#e4e7eb",
        "accent": "#b04500",
        "context": "#8c8c8c",
    },
    "dark": {
        "surface": "#0d1117",
        "ink": "#f0f6fc",
        "muted": "#9198a1",
        "grid": "#262c36",
        "accent": "#e47620",
        "context": "#6e7681",
    },
}

FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI', 'Noto Sans', Helvetica, Arial, sans-serif"
CHECKS = ("pass", "inconclusive", "fail")
STYLES = ("lead", "quiet", "context")
NUMBERS = ("requests", "generated_tokens", "wall_s", "cpu_s", "rss_mb", "tree_cpu_s", "tree_rss_mb")

# Geometry, in px at the figure's own width.
W = 840
LEFT, RIGHT = 20, 820
PASS_X = 170  # the page-check column
STRIP_X = 284  # the first strip
STRIP_W = 162
STRIP_GAP = 25
ROW_H = 62
DOT_R = 4.5
RING = 1.5  # the surface ring around a dot
SWARM_DY = 15.5  # the most a dot is moved off its row's line, each way

# Gleed's path, from docs/assets/gleed.svg (its eyes are holes, so they show the surface).
GLEED = (
    "M44 1 C44 6 41 9 41 13 C41 16 44 18 44 24 C44 32 48 38 48 47 C48 58 40 64 28 64 C15 64 8 57 8 47 C8 35 20 27 29 "
    "19 C35 14 41 9 44 1 Z M30 40 H30 A2 2 0 0 1 32 42 V46 A2 2 0 0 1 30 48 H30 A2 2 0 0 1 28 46 V42 A2 2 0 0 1 30 40 "
    "Z M38 40 H38 A2 2 0 0 1 40 42 V46 A2 2 0 0 1 38 48 H38 A2 2 0 0 1 36 46 V42 A2 2 0 0 1 38 40 Z"
)


def fail(message):
    print(f"figure: {message}", file=sys.stderr)
    sys.exit(2)


def half_up(value, places=0):
    """Round half away from zero, as the result tables do (352.5 s is 353 s), not Python's half-to-even."""
    quantum = Decimal(1).scaleb(-places)
    return Decimal(str(value)).quantize(quantum, rounding=ROUND_HALF_UP)


def thousands(value):
    return f"{int(value):,}"


def fmt_count(value):
    return thousands(value) if float(value).is_integer() else f"{half_up(value, 1)}"


def fmt_tokens(value):
    return f"{half_up(value / 1000, 1)}k"


def fmt_seconds(value):
    return f"{thousands(half_up(value))} s"


def fmt_cpu(value):
    return f"{half_up(value, 1)} s"


def fmt_mb(value):
    return f"{thousands(half_up(value))} MB"


# The three strips: field, header, the median's label, a tick's label.
MEASURES = (
    ("requests", "model requests", fmt_count, lambda v: thousands(v)),
    ("generated_tokens", "generated tokens", fmt_tokens, lambda v: "0" if v == 0 else f"{v // 1000:,}k"),
    ("wall_s", "wall time", fmt_seconds, lambda v: f"{thousands(v)} s" if v else "0"),
)


def text_width(text, size, weight=400):
    """A conservative estimate of the rendered width of `text` in the system sans, in px."""
    narrow = set("iljtf.,:;'|!() ")
    wide = set("mwMW%")
    units = 0.0
    for ch in text:
        if ch in narrow:
            units += 0.32
        elif ch in wide:
            units += 0.86
        elif ch.isupper() or ch.isdigit():
            units += 0.64
        else:
            units += 0.55
    return units * size * (1.06 if weight >= 600 else 1.0)


def nice_max(value):
    """The smallest of 1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 8 times a power of ten that holds `value`; even, so its half
    is a whole tick."""
    if value <= 0:
        return 1
    power = 10 ** math.floor(math.log10(value))
    for step in (1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10):
        top = step * power
        if top >= value and float(top / 2).is_integer():
            return int(top)
    return int(10 * power)


def load(path):
    try:
        data = json.loads(path.read_text())
    except (OSError, ValueError) as error:
        fail(f"{path}: {error}")
    for key in ("title", "caption", "footprint_title", "footprint_note", "footnotes", "arms", "runs"):
        if key not in data:
            fail(f"{path}: no `{key}`")
    arms = data["arms"]
    ids = [arm.get("id") for arm in arms]
    if len(set(ids)) != len(ids) or not all(ids):
        fail(f"{path}: arm ids must be present and different: {ids}")
    for arm in arms:
        for key in ("name", "note", "short", "style", "alt"):
            if not isinstance(arm.get(key), str):
                fail(f"{path}: arm `{arm['id']}` has no `{key}`")
        if arm["style"] not in STYLES:
            fail(f"{path}: arm `{arm['id']}` has style `{arm['style']}`, not one of {STYLES}")
    runs = {arm_id: [] for arm_id in ids}
    for at, run in enumerate(data["runs"]):
        if run.get("arm") not in runs:
            fail(f"{path}: run {at} names arm `{run.get('arm')}`, which `arms` does not have")
        if run.get("check") not in CHECKS:
            fail(f"{path}: run {at} ({run['arm']}) has check `{run.get('check')}`, not one of {CHECKS}")
        for key in NUMBERS:
            value = run.get(key)
            if not isinstance(value, (int, float)) or isinstance(value, bool) or value < 0:
                fail(f"{path}: run {at} ({run['arm']}) has no number `{key}` (got {value!r})")
        runs[run["arm"]].append(run)
    for arm_id, rows in runs.items():
        if not rows:
            fail(f"{path}: arm `{arm_id}` has no runs")
    return data, runs


def runs_phrase(runs):
    counts = sorted({len(rows) for rows in runs.values()})
    if len(counts) == 1:
        return f"{counts[0]} runs each"
    return f"{counts[0]} to {counts[-1]} runs each"


def median_phrase(runs):
    counts = sorted({len(rows) for rows in runs.values()})
    if len(counts) == 1:
        return f"{counts[0]} runs"
    return "each arm's runs"


def check_counts(rows):
    return {kind: sum(1 for run in rows if run["check"] == kind) for kind in CHECKS}


def check_words(rows):
    counts = check_counts(rows)
    words = f"{counts['pass']} of {len(rows)} page checks passed"
    rest = [
        f"{counts[kind]} {'failed' if kind == 'fail' else kind}" for kind in ("fail", "inconclusive") if counts[kind]
    ]
    return words + (f" ({', '.join(rest)})" if rest else "")


def alt_text(data, runs):
    parts = []
    for arm in data["arms"]:
        rows = runs[arm["id"]]
        med = {field: statistics.median(run[field] for run in rows) for field in NUMBERS}
        parts.append(
            f"{arm['alt']}: {check_words(rows)}, {fmt_count(med['requests'])} requests, "
            f"{fmt_tokens(med['generated_tokens'])} generated tokens, {fmt_seconds(med['wall_s'])}, harness process "
            f"{fmt_cpu(med['cpu_s'])} CPU and {fmt_mb(med['rss_mb'])}"
        )
    head = data["title"].replace("{runs}", runs_phrase(runs))
    return f"{head}. Medians: " + "; ".join(parts) + ". " + " ".join(footprint_note(data, runs))


def footprint_note(data, runs):
    """The note under the harness-process panel, its `{lead_tree_cpu}` and `{lead_tree_rss}` filled with the medians
    of the lead arm's whole process tree."""
    lead = next((arm for arm in data["arms"] if arm["style"] == "lead"), None)
    lines = data["footprint_note"]
    if lead is None:
        if any("{lead_" in line for line in lines):
            fail("`footprint_note` names the lead arm's tree and no arm is styled `lead`")
        return lines
    rows = runs[lead["id"]]
    fill = {
        "{lead_tree_cpu}": fmt_cpu(statistics.median(run["tree_cpu_s"] for run in rows)) + " CPU",
        "{lead_tree_rss}": fmt_mb(statistics.median(run["tree_rss_mb"] for run in rows)),
    }
    out = []
    for line in lines:
        for key, value in fill.items():
            line = line.replace(key, value)
        out.append(line)
    return out


# The pages that show the figure, from the repository's root. Each holds exactly one <img> of it, whose alt text this
# script keeps equal to the data. 2026-12-13: the README no longer shows the figure, and no other page does yet, so the
# list is empty; a page that shows it is added here. A page that shows it and is not listed stops the script by name, so
# no copy of the alt text goes unchecked.
PAGES = []
FIGURE_IMG = re.compile(r'(<img src="[^"]*assets/bench-page\.svg"[^>]*? alt=")([^"]*)(")')


def pages_with_alt(alt):
    """(path, its text, its text with the alt text the data gives) for each page in PAGES."""
    candidates = [ROOT / "README.md", *sorted((ROOT / "docs").rglob("*.md"))]
    shown = [path.relative_to(ROOT).as_posix() for path in candidates if FIGURE_IMG.search(path.read_text())]
    unlisted = [name for name in shown if name not in PAGES]
    if unlisted:
        fail(f"a page shows the figure and is not in PAGES, whose alt text this script keeps: {', '.join(unlisted)}")
    out = []
    for name in PAGES:
        path = ROOT / name
        text = path.read_text()
        found = FIGURE_IMG.findall(text)
        if len(found) != 1:
            fail(f"{name} has {len(found)} <img> of the figure with an alt; it needs exactly one")
        out.append((path, text, FIGURE_IMG.sub(lambda m: m.group(1) + html.escape(alt, quote=True) + m.group(3), text)))
    return out


def swarm(xs):
    """Vertical offsets for dots at `xs` so that no two overlap: each dot, left to right, takes the offset nearest the
    line that keeps it clear of the dots already placed. A pile deeper than SWARM_DY each way overlaps; the surface
    ring keeps those dots apart."""
    gap = 2 * DOT_R + RING
    placed = []
    offsets = [0.0] * len(xs)
    for index in sorted(range(len(xs)), key=lambda i: (xs[i], i)):
        x = xs[index]
        near = [(px, py) for px, py in placed if abs(px - x) < gap]
        candidates = [0.0]
        for px, py in near:
            dy = math.sqrt(gap * gap - (px - x) ** 2)
            candidates += [py + dy, py - dy]

        def clear(y):
            return all((px - x) ** 2 + (py - y) ** 2 >= gap * gap - 1e-6 for px, py in near)

        fits = sorted((c for c in candidates if clear(c) and abs(c) <= SWARM_DY + 1e-6), key=lambda c: (abs(c), -c))
        y = fits[0] if fits else min(candidates, key=lambda c: (abs(c), -c))
        offsets[index] = max(-SWARM_DY, min(SWARM_DY, y))
        placed.append((x, offsets[index]))
    return offsets


class Svg:
    def __init__(self):
        self.parts = []

    def add(self, element):
        self.parts.append(element)

    def text(self, x, y, words, size, fill, weight=400, anchor="start", extra=""):
        weight_attr = f' font-weight="{weight}"' if weight != 400 else ""
        anchor_attr = f' text-anchor="{anchor}"' if anchor != "start" else ""
        self.add(
            f'<text x="{x:g}" y="{y:g}" font-size="{size}" fill="{fill}"{weight_attr}{anchor_attr}{extra}>'
            f"{escape(words)}</text>"
        )


def mark(svg, kind, x, y, size, colour, surface):
    """A page-check mark centred at (x, y): filled square pass, open square inconclusive, cross fail."""
    half = size / 2
    if kind == "pass":
        svg.add(
            f'<rect x="{x - half:g}" y="{y - half:g}" width="{size:g}" height="{size:g}" rx="1.5" fill="{colour}"/>'
        )
    elif kind == "inconclusive":
        inner = size - 2
        svg.add(
            f'<rect x="{x - inner / 2:g}" y="{y - inner / 2:g}" width="{inner:g}" height="{inner:g}" rx="1" '
            f'fill="{surface}" stroke="{colour}" stroke-width="2"/>'
        )
    else:
        arm = half - 0.5
        svg.add(
            f'<path d="M{x - arm:g} {y - arm:g}L{x + arm:g} {y + arm:g}'
            f'M{x + arm:g} {y - arm:g}L{x - arm:g} {y + arm:g}" '
            f'stroke="{colour}" stroke-width="2.2" stroke-linecap="round" fill="none"/>'
        )


def dot(svg, x, y, style, colour, surface):
    if style == "quiet":
        svg.add(
            f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{DOT_R - 0.75:g}" fill="{surface}" stroke="{colour}" '
            f'stroke-width="2.2"/>'
        )
    else:
        svg.add(
            f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{DOT_R + RING / 2:g}" fill="{colour}" stroke="{surface}" '
            f'stroke-width="{RING:g}"/>'
        )


def gleed(svg, x, y, height, colour):
    """Gleed with the top-left of its body at (x, y), `height` px tall."""
    scale = height / 63
    svg.add(
        f'<path transform="translate({x - 8 * scale:.2f} {y - 1 * scale:.2f}) scale({scale:.4f})" fill="{colour}" '
        f'fill-rule="evenodd" d="{GLEED}"/>'
    )


def draw(data, runs, theme_name):
    theme = THEMES[theme_name]
    ink, muted, grid = theme["ink"], theme["muted"], theme["grid"]
    surface = theme["surface"]
    arms = data["arms"]
    svg = Svg()

    def colour_of(arm):
        return theme["context"] if arm["style"] == "context" else theme["accent"]

    # Words and their checks.
    title = data["title"].replace("{runs}", runs_phrase(runs))
    footprint_title = data["footprint_title"].replace("{runs}", median_phrase(runs))
    width_room = RIGHT - LEFT
    for line, size, weight in (
        [(title, 17, 600)]
        + [(line, 13, 400) for line in data["caption"]]
        + [(line, 12, 400) for line in footprint_note(data, runs) + data["footnotes"]]
    ):
        if text_width(line, size, weight) > width_room:
            wide = text_width(line, size, weight)
            fail(f"a line is too long for the figure ({wide:.0f} px of {width_room}): {line!r}")

    y = 30
    svg.text(LEFT, y, title, 17, ink, 600)
    y += 22
    for line in data["caption"]:
        svg.text(LEFT, y, line, 13, muted)
        y += 18

    # The key: the page-check marks, then the dots and the median.
    y += 10
    key_y = y
    x = LEFT
    svg.text(x, key_y, "Page check:", 12, muted)
    x += text_width("Page check:", 12) + 8
    for kind in CHECKS:
        mark(svg, kind, x + 5, key_y - 4, 10, ink, surface)
        x += 14
        svg.text(x, key_y, kind, 12, muted)
        x += text_width(kind, 12) + 14
    x = max(STRIP_X, x + 18)
    dot(svg, x + 5, key_y - 4, "context", ink, surface)
    x += 14
    svg.text(x, key_y, "one run", 12, muted)
    x += text_width("one run", 12) + 16
    svg.add(f'<line x1="{x:g}" y1="{key_y - 12}" x2="{x:g}" y2="{key_y + 3}" stroke="{ink}" stroke-width="2"/>')
    x += 8
    svg.text(x, key_y, "the median, labelled", 12, muted)
    x += text_width("the median, labelled", 12) + 16
    svg.text(x, key_y, "Every axis starts at 0.", 12, muted)

    # Column heads.
    y += 30
    head_y = y
    svg.text(PASS_X, head_y, "page check", 13, ink, 600)
    strips = []
    for index, (field, head, label_of, tick_of) in enumerate(MEASURES):
        left = STRIP_X + index * (STRIP_W + STRIP_GAP)
        top = nice_max(max(run[field] for rows in runs.values() for run in rows))
        strips.append((field, left, top, label_of, tick_of))
        svg.text(left, head_y, head, 13, ink, 600)

    rows_top = head_y + 8
    rows_bottom = rows_top + ROW_H * len(arms)

    def xpos(left, top, value):
        return left + STRIP_W * value / top

    # Gridlines at each strip's ticks, under everything.
    for field, left, top, _label_of, tick_of in strips:
        for tick in (0, top // 2, top):
            gx = xpos(left, top, tick)
            svg.add(
                f'<line x1="{gx:.1f}" y1="{rows_top}" x2="{gx:.1f}" y2="{rows_bottom}" stroke="{grid}" '
                f'stroke-width="1"/>'
            )
            anchor = "start" if tick == 0 else ("end" if tick == top else "middle")
            svg.text(gx, rows_bottom + 16, tick_of(tick), 12, muted, anchor=anchor)

    for row, arm in enumerate(arms):
        top_y = rows_top + row * ROW_H
        line_y = top_y + 38
        rows = runs[arm["id"]]
        colour = colour_of(arm)
        lead = arm["style"] == "lead"
        name_colour = muted if arm["style"] == "quiet" else ink

        # Name and note.
        svg.text(LEFT, top_y + 33, arm["name"], 14, name_colour, 600 if lead else 400)
        if lead:
            gleed(svg, LEFT + text_width(arm["name"], 14, 600) + 5, top_y + 21, 14, theme["accent"])
        svg.text(LEFT, top_y + 50, arm["note"], 12, muted)

        # Page-check marks, passes first, then inconclusive, then fails.
        ordered = sorted(rows, key=lambda run: CHECKS.index(run["check"]))
        for index, run in enumerate(ordered):
            mark(svg, run["check"], PASS_X + 5 + index * 14, top_y + 29, 10, colour, surface)
        counts = check_counts(rows)
        svg.text(PASS_X, top_y + 50, f"{counts['pass']} of {len(rows)}", 12, muted)

        # The strips.
        for field, left, top, label_of, _tick_of in strips:
            values = [run[field] for run in rows]
            xs = [xpos(left, top, value) for value in values]
            median = statistics.median(values)
            mx = xpos(left, top, median)
            svg.add(
                f'<line x1="{mx:.1f}" y1="{line_y - SWARM_DY - DOT_R - 2:.1f}" x2="{mx:.1f}" '
                f'y2="{line_y + SWARM_DY + DOT_R + 2:.1f}" stroke="{ink}" stroke-width="2"/>'
            )
            for value_x, offset in zip(xs, swarm(xs)):
                dot(svg, value_x, line_y + offset, arm["style"], colour, surface)
            label = label_of(median)
            size, weight = 13, (600 if lead else 400)
            half = text_width(label, size, weight) / 2
            lx = min(max(mx, left + half), left + STRIP_W - half)
            svg.text(lx, top_y + 14, label, size, ink, weight, anchor="middle")

    # The harness itself.
    y = rows_bottom + 50
    svg.text(LEFT, y, footprint_title, 13, ink, 600)
    # The harness's own process: two numbers per arm, each right-aligned under its head.
    cells = {}
    for arm in arms:
        rows = runs[arm["id"]]
        cells[arm["id"]] = (
            fmt_cpu(statistics.median(run["cpu_s"] for run in rows)),
            fmt_mb(statistics.median(run["rss_mb"] for run in rows)),
        )
    cpu_right = STRIP_X + max(text_width(cpu, 13, 600) for cpu, _mem in [*cells.values(), ("CPU time", "")])
    mem_right = cpu_right + 44 + max(text_width(mem, 13, 600) for _cpu, mem in [*cells.values(), ("", "memory")])
    svg.text(cpu_right, y, "CPU time", 12, muted, anchor="end")
    svg.text(mem_right, y, "memory", 12, muted, anchor="end")
    y += 4
    figures = ' style="font-variant-numeric:tabular-nums"'
    for arm in arms:
        y += 18
        lead = arm["style"] == "lead"
        weight = 600 if lead else 400
        svg.text(LEFT, y, arm["short"], 13, muted if arm["style"] == "quiet" else ink, weight)
        cpu, mem = cells[arm["id"]]
        svg.text(cpu_right, y, cpu, 13, ink, weight, anchor="end", extra=figures)
        svg.text(mem_right, y, mem, 13, ink, weight, anchor="end", extra=figures)
    y += 26
    for line in footprint_note(data, runs):
        svg.text(LEFT, y, line, 12, muted)
        y += 17

    y += 13
    for line in data["footnotes"]:
        svg.text(LEFT, y, line, 12, muted)
        y += 17
    height = y + 4

    desc = alt_text(data, runs)
    head = (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{height}" viewBox="0 0 {W} {height}" '
        f'role="img" aria-labelledby="t d" font-family="{FONT}">'
        f'<title id="t">{escape(title)}</title><desc id="d">{escape(desc)}</desc>'
        f'<rect width="{W}" height="{height}" fill="{surface}"/>'
    )
    return head + "".join(svg.parts) + "</svg>\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--check", action="store_true", help="exit 1 when an output is not what the data draws")
    parser.add_argument("--alt", action="store_true", help="print the alt text for a page that shows the figure")
    parser.add_argument("--data", type=Path, default=DATA, help="the data file (default: %(default)s)")
    args = parser.parse_args()

    data, runs = load(args.data)
    if args.alt:
        print(alt_text(data, runs))
        return 0
    stale = []
    for theme, path in OUT.items():
        drawn = draw(data, runs, theme)
        if args.check:
            if not path.exists() or path.read_text() != drawn:
                stale.append(path.relative_to(ROOT))
        else:
            path.write_text(drawn)
            print(f"wrote {path.relative_to(ROOT)} ({len(drawn.encode()):,} bytes)")
    for path, before, after in pages_with_alt(alt_text(data, runs)):
        if before != after:
            name = path.relative_to(ROOT)
            if args.check:
                stale.append(f"{name} (the figure's alt text)")
            else:
                path.write_text(after)
                print(f"wrote {name} (the figure's alt text)")
    if stale:
        names = ", ".join(map(str, stale))
        print(f"figure: out of date, run `python3 tools/bench/figure.py`: {names}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
