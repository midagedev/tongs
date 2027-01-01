#!/usr/bin/env python3
"""Every short order of image reads and of what goes wrong with them, against one tongs binary, with no model. Linux, Python 3 only.

    python3 tools/explore/images.py --binary PATH [--depth N] [--workers N] [--limit N] [--seed N] [--out FILE]
    python3 tools/explore/images.py --binary PATH --order 'shots8 > shots8 > cut > shots8' [--then blind] [--dump FILE]
    python3 tools/explore/images.py --self-test

`shotsN` is an answer with N reads of N new picture files; the rest are EVENTS. After the order the session goes on with `tongs run -c`, as THENS
says: on the same server, on one that takes no images, with a picture's bytes gone from the session, or with the files changed since.

The rules, beside those of explore.py on each run (docs/design.md, "Images", says what is promised):

- count      no request holds more than 20 images
- seen       a picture that a call read is in the next request, with the bytes it had, and stays until it is let go
- letgo      pictures go only when a request would hold over 20, and an event tells it (the note in their place is not looked at)
- refused    a file that cannot be sent is refused by name, and no byte of it is in a request
- on         a session goes on with the pictures it had; where that cannot be, it is refused by name before anything is sent

Exit: 0 no rule broken, 1 a rule broken, 2 misuse.
"""

import argparse
import base64
import collections
import glob
import itertools
import json
import multiprocessing
import os
import random
import shutil
import struct
import sys
import tempfile
import time
import zlib

import explore as base

WINDOW = 60000
LIMIT = 20
THENS = ("same", "blind", "gone", "changed")
EVENTS = ("shots1", "shots8", "shots20", "shots21", "again", "half", "gif", "wide", "text", "textCut", "cut", "http520", "noRequired", "shellRan")
REFUSALS = {"half": "image_not_whole", "gif": "unsupported_image_format", "wide": "image_too_large"}
SIGHTLESS = "images_need_sight"
OWN = [name for name in EVENTS if name not in base.EVENTS]
base.EVENTS.update({name: ("calls", []) for name in OWN})


def png(number, side=4):
    """A whole picture whose one colour names it."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    row = b"\0" + bytes((number % 256, number // 256, 7)) * side
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(row * side)) + chunk(b"IEND", b"")


FILES = {"half": ("half.png", png(900)[:-20]), "gif": ("one.gif", b"GIF89a\x04\0\x04\0\x80\0\0\xff\xff\xff\0\0\0!\xf9\x04\0\0\0\0\0,\0\0\0\0\x04\0\x04\0\0\x02\x04\x84\x8f\t\x05\0;"),
         "wide": ("wide.png", png(901, 2100))}


def images_in(message):
    parts = message.get("content")
    return [part["image_url"]["url"].split(",", 1)[1] for part in parts if part.get("type") == "image_url"] if isinstance(parts, list) else []


class Album(base.Play):
    """A play whose calls read pictures, and which knows what each request should hold."""

    def __init__(self, order, serial=1, start=0):
        super().__init__(order, "good", WINDOW, True, None, serial)
        self.sight, self.taken, self.unseen, self.seen, self.letgo = True, start, [], [], 0

    def see(self, body, is_summary):
        self.last = None if is_summary else self.last
        now = [image for message in body["messages"] for image in images_in(message)]
        if self.last is not None and sum(len(images_in(message)) for message in self.last) + len(self.unseen) > LIMIT:
            self.last = None
        super().see(body, is_summary)
        if len(now) > LIMIT:
            self.broken.append("count: a request holds more than 20 images")
        if is_summary:
            return
        if any(image not in now for image in self.unseen):
            self.broken.append("seen: a picture just read is not in the next request")
        gone = [image for image in self.seen if image not in now]
        if gone and len(self.seen) + len(self.unseen) <= LIMIT and not self.summaries:
            self.broken.append("letgo: a picture is gone from a request that had room")
        if gone:
            self.letgo += len(gone)
        if [image for image in now if image not in self.seen and image not in self.unseen]:
            self.broken.append("seen: a request holds a picture that was not read, or other bytes of it")
        if len(now) != len(set(now)) and "again" not in (*self.before, *self.log):
            self.broken.append("seen: a picture is in a request twice")
        self.seen = now

    def reply(self, is_summary):
        if is_summary or self.next >= len(self.order):
            kind = super().reply(is_summary)
        else:
            event = self.order[self.next]
            if event not in OWN:
                kind = super().reply(is_summary)
            else:
                self.next += 1
                self.log.append(event)
                kind = ("calls", [("read", json.dumps({"path": path})) for path in self.shoot(event)])
        if kind[0] not in ("http", "cut"):
            self.unseen = self.pending
        self.pending = []
        return kind

    pending, before = [], ()

    def shoot(self, event):
        if event in FILES:
            name, data = FILES[event]
            with open(os.path.join(self.work, name), "wb") as file:
                file.write(data)
            return [name]
        if event == "again":
            self.pending = [base64.b64encode(png(self.taken)).decode()] if self.taken else []
            return [f"{self.taken}.png"]
        paths = []
        for _ in range(int(event[5:])):
            self.taken += 1
            paths.append(f"{self.taken}.png")
            with open(os.path.join(self.work, paths[-1]), "wb") as file:
                file.write(png(self.taken))
            if len(paths) <= LIMIT:
                self.pending = [*self.pending, base64.b64encode(png(self.taken)).decode()]
        return paths


class Camera(base.Server):
    def do_GET(self):
        play = self.server.play
        if self.path.endswith("/props"):
            self.json({"model_alias": "m", "default_generation_settings": {"n_ctx": play.window}, "total_slots": 1,
                       "modalities": {"vision": getattr(play, "sight", False), "audio": False}})
        else:
            super().do_GET()


def begin_worker():
    base.Server = Camera
    base.begin_worker()


def refusals_of(one):
    return collections.Counter((event.get("outcome") or {}).get("error") for event in one["events"] if event.get("event") == "call_finished")


def judge_album(one):
    play = one["play"]
    broken = base.judge(play, one["events"], one["hung"], one["status"], one["err"], one["left"])
    refusals, log = refusals_of(one), collections.Counter(play.log)
    for event, name in REFUSALS.items():
        if refusals[name] != log[event]:
            broken.append(f"refused: {event} is refused {refusals[name]} times of {log[event]} as {name}")
    if refusals["too_many_images"] != log["shots21"]:
        broken.append(f"refused: a 21st image is refused {refusals['too_many_images']} times of {log['shots21']}")
    notes = sum(event.get("count", 0) for event in one["events"] if event.get("event") == "images_let_go")
    if bool(notes) != bool(play.letgo):
        broken.append(f"letgo: {play.letgo} pictures went and {notes} are told")
    return broken


def run(job, dump=None):
    binary, root, order, then = job
    folder = tempfile.mkdtemp(dir=root)
    work = os.path.join(folder, "work")
    os.mkdir(work)
    for name, text in (("a.txt", "alpha\n"), ("b.txt", "beta\n")):
        with open(os.path.join(work, name), "w", encoding="utf-8") as file:
            file.write(text)
    began = time.monotonic()
    first = base.ran(binary, folder, play := Album(order), [play.prompt])
    base.end_all(first["left"])
    broken = judge_album(first)
    on = Album(("read", "text"), 2, play.taken)
    on.last_prompt, on.seen, on.unseen = play.last_prompt, play.seen, play.unseen
    on.last, on.before = play.last, tuple(play.log)
    held = bool(play.seen or play.unseen)
    on.sight = then != "blind"
    blobs = [path for path in glob.glob(os.path.join(folder, "state", "sessions", "*", "**"), recursive=True) if os.path.isfile(path) and "blob" in path]
    if then == "gone" and blobs:
        last = (play.seen or play.unseen)[-1:] if held else []
        for path in blobs:
            with open(path, "rb") as file:
                if base64.b64encode(file.read()).decode() in last:
                    os.remove(path)
    if then == "changed":
        for path in glob.glob(os.path.join(work, "*.png")):
            with open(path, "wb") as file:
                file.write(png(999))
    second = base.ran(binary, folder, on, ["-c", on.prompt])
    base.end_all(second["left"])
    refused = {"blind": SIGHTLESS, "gone": "image_unavailable"}.get(then) if held else None
    if then == "gone" and not blobs and held:
        broken.append("on: the pictures of a session are not found on the disk")
    if refused:
        said = second["err"] + json.dumps(second["events"][-1:])
        if on.bodies:
            broken.append(f"on: a request went out where {refused} was due")
        if refused not in said:
            broken.append(f"on: {then} is not told as {refused}, status {second['status']}")
    else:
        broken += [f"on: {line}" for line in judge_album(second)]
    if dump:
        with open(dump, "w", encoding="utf-8") as file:
            json.dump([{"requests": one["play"].bodies, "events": one["events"], "stderr": one["err"], "status": one["status"]} for one in (first, second)], file, indent=1)
    shutil.rmtree(folder, ignore_errors=True)
    return {"order": list(order), "then": then, "log": play.log, "broken": list(dict.fromkeys(broken)), "most": len(play.seen), "letgo": play.letgo,
            "seconds": round(time.monotonic() - began, 3)}


def report(rows, seconds, total):
    print(f"{len(rows)} of {total} orders in {seconds:.0f} s; pictures were let go in {sum(row['letgo'] > 0 for row in rows)}")
    found = collections.defaultdict(list)
    for row in rows:
        for fault in row["broken"]:
            found[fault].append(row)
    for fault, where in sorted(found.items(), key=lambda item: -len(item[1])):
        least = min(where, key=lambda row: (len(row["log"]), row["log"]))
        print(f"BROKEN {fault}: {len(where)} orders\n       e.g. --order '{' > '.join(least['order'])}' --then {least['then']}")
    print(f"{len(found)} kinds of broken rule" if found else "no rule broken")
    return 1 if found else 0


def explore(options):
    orders = [(*some, "text") for size in range(1, options.depth + 1) for some in itertools.product(EVENTS, repeat=size)]
    chosen = [(order, then) for order in orders for then in THENS]
    total, began, rows = len(chosen), time.monotonic(), []
    random.Random(options.seed).shuffle(chosen)
    chosen = chosen[: options.limit or None]
    with base.new_root() as root:
        pool = multiprocessing.Pool(options.workers or os.cpu_count() or 2, begin_worker)
        try:
            rows.extend(pool.imap_unordered(run, [(options.binary, root, *one) for one in chosen]))
        finally:
            pool.terminate()
            pool.join()
    if options.out:
        with open(options.out, "w", encoding="utf-8") as file:
            file.writelines(json.dumps(row) + "\n" for row in rows)
    return report(rows, time.monotonic() - began, total)


def self_test():
    """Each rule broken once by hand, and a clean case of each."""
    def message(*images):
        return {"role": "user", "content": [{"type": "text", "text": "x.png"}, *({"type": "image_url", "image_url": {"url": f"data:image/png;base64,{one}"}} for one in images)]}

    def sent(images, seen=(), unseen=(), before=()):
        album = Album(("text",))
        album.seen, album.unseen, album.before = list(seen), list(unseen), before
        album.see({"messages": [message(*images)]}, False)
        return album.broken

    def album(events=(), log=(), letgo=0):
        play = Album(tuple(log) or ("text",))
        play.log, play.letgo, play.answers = list(log), letgo, ["ANSWER-1."]
        done = {"event": "result", "exit": "ok", "stop": "end_turn", "text": "ANSWER-1."}
        return judge_album({"play": play, "events": [*events, done], "hung": False, "status": 0, "err": "", "left": []})

    def refusal(name):
        return {"event": "call_finished", "outcome": {"error": name}}

    many = [str(nth) for nth in range(LIMIT + 1)]
    cases = [
        (None, sent(["a", "b"], ["a"], ["b"])),
        ("seen: a picture just", sent(["a"], ["a"], ["b"])),
        ("seen: a request holds", sent(["a", "c"], ["a"])),
        ("seen: a picture is in", sent(["a", "a"], ["a"])),
        (None, sent(["a", "a"], ["a"], before=("again",))),
        ("letgo: a picture is gone", sent(["b"], ["a", "b"])),
        (None, sent(many[11:], many[:-1], many[-1:])),
        ("count:", sent(many, many[:-1], many[-1:])),
        (None, album([refusal("image_not_whole")], ("half",))),
        ("refused: half", album((), ("half",))),
        ("refused: gif", album([refusal("image_not_whole")], ("gif",))),
        ("refused: a 21st", album((), ("shots21",))),
        (None, album([{"event": "images_let_go", "count": 3}], letgo=3)),
        ("letgo: 3", album(letgo=3)),
        ("letgo: 0", album([{"event": "images_let_go", "count": 3}])),
    ]
    wrong = [(wanted, found) for wanted, found in cases
             if (found if wanted is None else not any(line.startswith(wanted) for line in found))]
    for wanted, found in wrong:
        print(f"images: self-test: wanted {wanted}, found {found}", file=sys.stderr)
    if wrong:
        return 1
    print(f"images: self-test: {len(cases)} plants judged right")
    return 0


def main():
    parser = argparse.ArgumentParser(description="Every short order of image reads.")
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("--depth", type=int, default=2)
    parser.add_argument("--workers", type=int)
    parser.add_argument("--limit", type=int, default=0)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out")
    parser.add_argument("--order")
    parser.add_argument("--then", choices=THENS, default="same")
    parser.add_argument("--dump")
    parser.add_argument("--self-test", action="store_true")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    if not options.binary or not os.access(options.binary, os.X_OK):
        parser.error("--binary PATH: a tongs binary that can be run")
    if not os.path.isdir("/proc/self"):
        parser.error("Linux only")
    unknown = [name for name in (options.order or "text").split(" > ") if name not in base.EVENTS]
    if unknown:
        parser.error(f"--order: no such event: {', '.join(unknown)}")
    if options.order:
        begin_worker()
        with base.new_root() as root:
            row = run((options.binary, root, tuple(options.order.split(" > ")), options.then), options.dump)
        print(json.dumps(row, indent=1))
        return 1 if row["broken"] else 0
    return explore(options)


if __name__ == "__main__":
    sys.exit(main())
