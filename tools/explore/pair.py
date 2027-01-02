#!/usr/bin/env python3
"""Several tongs at once over one state directory, against one binary, with no model. Linux, Python 3 only.

    python3 tools/explore/pair.py --binary PATH [--events held|race|notes|chats|config] [--times N] [--workers N] [--out FILE]
    python3 tools/explore/pair.py --binary PATH --events held --case 'running: run -c' [--dump FILE]
    python3 tools/explore/pair.py --self-test

`held` keeps one run at a place and starts another command beside it, `race` starts several at the same instant, and `notes` has several sessions
save notes of one folder at the same instant. `chats` has a chat in a session, idle or at a place of a turn, and another chat or a command beside it, and `config`
several that change the config file at the same instant.

The rules (docs/sessions.md says what is promised):

- locked     a second run of a session that is open is refused as `locked`, at once, and sends nothing
- beside     a command that only reads, and a run of another session, work beside it
- intact     the journal of the session is what one run wrote, each line whole and once, and the run that had it ends well
- one        of several that start at once in one session, each either ends well or is refused as `locked`; none is lost
- notes      every note that a run was told is saved is in the file, once, and each line is whole
- config     every change that was said to be written is in the file, and no other file is left
- on         the session goes on afterwards, also right after the run that had it was killed

Exit: 0 no rule broken, 1 a rule broken, 2 misuse.
"""

import argparse
import collections
import glob
import json
import multiprocessing
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

import chat as chatting
import explore as base

WINDOW = 14000
QUICK_S = 5
PLACES = ("waiting", "streaming", "running", "retrying", "hook")
BESIDE = ("run -c", "run --session", "run", "sessions", "sessions export", "killed: run -c")
SECOND = {"run -c": "locked", "run --session": "locked", "run": None, "sessions": None, "sessions export": None, "killed: run -c": None}


class Desk(base.Server):
    """Plays the model for many runs at once: what a run is answered with is said by the mark in its newest message."""

    held = False

    def do_GET(self):
        self.server.play = type("Window", (), {"window": WINDOW, "sight": False})
        super().do_GET()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)))
        desk, messages = self.server.desk, body["messages"]
        play = base.Play((), "good", WINDOW, True)
        if not body.get("tools") and len(messages) <= 2:
            self.stream(play, 9, 0, ("probe",), 0)
            return
        text = base.content([one for one in messages if one["role"] == "user"][-1])
        calls = sum(one["role"] == "tool" for one in messages[max(at for at, one in enumerate(messages) if one["role"] == "user") :])
        with desk.lock:
            desk.bodies.append(messages)
            turn = len(desk.bodies)
        if "HOLD on." in text and not desk.free.is_set():
            self.hold(desk, play, calls, turn)
        elif "NOTE-" in text and not calls:
            mark = text[text.rindex("NOTE-") :].split()[0]
            kind = ("calls", [("remember", json.dumps({"text": f"{mark}.{nth}"})) for nth in range(4)])
            self.stream(play, 99, 0, kind, turn)
        else:
            self.stream(play, 99, 0, ("text",), turn)

    def hold(self, desk, play, calls, turn):
        place = desk.place
        if place == "retrying":
            self.json({"error": {"message": "busy", "type": "overloaded_error", "code": 503}}, 503, (("Retry-After", "1"),))
            desk.here.set()
            return
        if place == "running" and not calls:
            command = "echo on >> here.txt; while [ ! -e free.txt ]; do sleep 0.02; done"
            self.stream(play, 99, 0, ("calls", [("shell", json.dumps({"command": command}))]), turn)
            return
        if place == "waiting":
            desk.here.set()
            desk.free.wait(base.HANG_S)
        self.held = place == "streaming"
        self.stream(play, 99, 0, ("text",), turn)

    def end_headers(self):
        super().end_headers()
        desk = getattr(self.server, "desk", None)
        if desk and self.held:
            self.wfile.flush()
            desk.here.set()
            desk.free.wait(base.HANG_S)


class Bench:
    def __init__(self, place):
        self.place, self.bodies, self.lock = place, [], threading.Lock()
        self.here, self.free = threading.Event(), threading.Event()


def begin_worker():
    base.Server = Desk
    base.begin_worker()


class Room:
    """A state directory, a work folder, and the commands run over them."""

    def __init__(self, binary, root, place=None):
        self.binary, self.folder = binary, tempfile.mkdtemp(dir=root)
        self.work, self.state = os.path.join(self.folder, "work"), os.path.join(self.folder, "state")
        os.mkdir(self.work)
        self.desk = base.SERVER.desk = Bench(place)
        self.config = []
        if place == "hook":
            path = os.path.join(self.folder, "config.json")
            does = "echo on >> here.txt; while [ ! -e free.txt ]; do sleep 0.02; done"
            with open(path, "w", encoding="utf-8") as file:
                json.dump({"hooks": {"stop": [{"name": "h", "command": ["/bin/sh", "-c", does], "timeout": 30}]}}, file)
            self.config = ["--config", path]

    def start(self, *words, config=()):
        run = words[0] == "run"
        more = ["--endpoint", f"http://127.0.0.1:{base.SERVER.server_port}/v1", "--model", "m", "--mode", "all", "--json"] if run else []
        environment = {"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": self.folder, "TMPDIR": self.folder, "LANG": "C.UTF-8"}
        child = subprocess.Popen([self.binary, *words, *config, *more, "--state-dir", self.state], cwd=self.work, env=environment, start_new_session=True,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        child.began = time.monotonic()
        return child

    def journals(self):
        found = {}
        for path in glob.glob(os.path.join(self.state, "sessions", "*", "journal.jsonl")):
            with open(path, encoding="utf-8") as file:
                found[path.split(os.sep)[-2]] = file.read()
        return found

    def come(self):
        """Waits until the held run is at its place."""
        until = time.monotonic() + base.STOP_S
        while time.monotonic() < until:
            if self.desk.here.is_set() or os.path.exists(os.path.join(self.work, "here.txt")):
                return True
            time.sleep(0.005)
        return False

    def go(self):
        open(os.path.join(self.work, "free.txt"), "w", encoding="utf-8").close()
        self.desk.free.set()

    def close(self):
        self.go()
        base.end_all(base.processes_in(self.folder))
        shutil.rmtree(self.folder, ignore_errors=True)


def ended(child):
    try:
        out, err = child.communicate(timeout=base.HANG_S)
    except subprocess.TimeoutExpired:
        child.kill()
        out, err = child.communicate()
        err += " STILL RUNNING"
    events = [event for event in map(base.parsed, out.splitlines()) if event]
    result = next((event for event in events if event.get("event") == "result"), {})
    return {"status": child.returncode, "out": out, "err": err, "exit": result.get("exit"), "seconds": time.monotonic() - child.began,
            "notes": sum(event.get("event") == "call_finished" and not (event.get("outcome") or {}).get("error") for event in events),
            "events": events}


def judge_journal(text, name="the journal"):
    """Whole lines, no id twice, every parent there, and one path: no two runs wrote it at once."""
    broken, seen = [], set()
    if text and not text.endswith("\n"):
        broken.append(f"intact: {name} ends in half a line")
    for line in text.splitlines():
        entry = base.parsed(line)
        if entry is None:
            broken.append(f"intact: a line of {name} cannot be read")
            continue
        if entry["id"] in seen:
            broken.append(f"intact: an entry is in {name} twice")
        if entry.get("parent") and entry["parent"] not in seen:
            broken.append(f"intact: an entry of {name} has no parent")
        seen.add(entry["id"])
    return broken


def judge_second(words, one, sent):
    want = SECOND[words]
    broken = []
    if "STILL RUNNING" in one["err"] or "panicked" in one["err"]:
        broken.append(f"beside: `{words}` hangs or panics")
    if want:
        if want not in one["err"] and want not in json.dumps(one["events"]):
            broken.append(f"{want}: `{words}` is not refused so, status {one['status']}")
        if sent:
            broken.append(f"{want}: `{words}` sent a request")
        if one["status"] == 0:
            broken.append(f"{want}: `{words}` ends well")
    elif one["status"] != 0:
        broken.append(f"beside: `{words}` ends with status {one['status']}")
    if one["seconds"] > QUICK_S:
        broken.append(f"beside: `{words}` took more than {QUICK_S} s")
    return broken


def held(room, case, seen):
    place, words = case.split(": ", 1)
    first = ended(room.start("run", "Begin."))
    broken = [] if first["exit"] == "ok" else ["on: the first run does not end well"]
    session = next(iter(room.journals()))
    holder = room.start("run", "-c", "HOLD on.", config=room.config)
    if not room.come():
        broken.append(f"reached: nothing is held at {place}")
    before, sent = room.journals()[session], len(room.desk.bodies)
    if words.startswith("killed"):
        os.kill(holder.pid, signal.SIGKILL)
        holder.wait()
        room.go()
    command = {"run -c": ("run", "-c", "Second."), "killed: run -c": ("run", "-c", "Second."), "run --session": ("run", "--session", session, "Second."),
               "run": ("run", "Second."), "sessions": ("sessions",), "sessions export": ("sessions", "export", session)}[words]
    second = ended(room.start(*command))
    # While `retrying` the held run asks again by itself.
    sent = 0 if place == "retrying" else len(room.desk.bodies) - sent
    broken += judge_second(words, second, sent)
    if SECOND[words] and place != "retrying" and room.journals()[session] != before:
        broken.append("intact: the refused run changed the journal")
    room.go()
    last = ended(holder)
    if not words.startswith("killed") and last["exit"] != "ok":
        broken.append(f"intact: the run that had the session ends as {last['exit']}")
    after = ended(room.start("run", "-c", "After."))
    if after["exit"] != "ok":
        broken.append(f"on: the session does not go on, status {after['status']}")
    for text in room.journals().values():
        broken += judge_journal(text)
    seen.update(first=first, second=second, holder=last, after=after, journals=room.journals())
    return broken


def race(room, case, seen):
    """`N WORDS`: so many at the same instant, in one session or each in its own."""
    count, words = case.split(" ", 1)
    broken = []
    if words == "run -c":
        broken += [] if ended(room.start("run", "Begin."))["exit"] == "ok" else ["on: the first run does not end well"]
    marks = [f"PART-{nth}." for nth in range(int(count))]
    ends = [ended(child) for child in [room.start(*words.split(), mark) for mark in marks]]
    journals = room.journals()
    everything = "".join(journals.values())
    for mark, one in zip(marks, ends):
        well, locked = one["exit"] == "ok", "locked" in one["err"] + json.dumps(one["events"])
        if not well and not (locked and words == "run -c"):
            broken.append(f"one: a run that started with others ends with status {one['status']}: {one['err'].strip().splitlines()[-1][:60] if one['err'].strip() else ''}")
        if everything.count(f'{mark}"') != int(well):
            broken.append("one: a message is not in the journals as often as its run says")
    if not any(one["exit"] == "ok" for one in ends):
        broken.append("one: none of them ran")
    for text in journals.values():
        broken += judge_journal(text)
    if ended(room.start("run", "-c", "After."))["exit"] != "ok":
        broken.append("on: the session does not go on")
    seen.update(ends=ends, journals=journals)
    return broken


def notes(room, case, seen):
    marks = [f"NOTE-{nth}" for nth in range(int(case))]
    ends = [ended(child) for child in [room.start("run", mark) for mark in marks]]
    text = "".join(open(path, encoding="utf-8").read() for path in glob.glob(os.path.join(room.state, "memory", "projects", "*.md")))
    broken, saved = [], 0
    for mark, one in zip(marks, ends):
        if one["exit"] != "ok":
            broken.append(f"notes: a run ends with status {one['status']}")
        found = sum(text.count(f"{mark}.{nth}\n") for nth in range(4))
        saved += one["notes"]
        if found != one["notes"]:
            broken.append("notes: a run was told that a note is saved, and the file lacks it or has it twice")
    left = [name for name in glob.glob(os.path.join(room.state, "memory", "**", "*"), recursive=True) if os.path.isfile(name) and not name.endswith((".md", ".lock", "lock"))]
    if left:
        broken.append("notes: a half made file is left")
    if not saved:
        broken.append("notes: none was saved")
    seen.update(ends=ends, notes=text)
    return broken


def judge_config(ends, text, old, mode, left):
    broken = ["config: a change is refused"] if any(ends) else []
    if any(text.count(f'"e{nth}"') != 1 for nth, status in enumerate(ends) if not status):
        broken.append("config: a change that was said to be written is not in the file once")
    if old != "none" and ("// kept" not in text or '"max_turns": 7' not in text or mode != (0o400 if old == "readonly" else 0o600)):
        broken.append("config: what was in the file, or its mode, is not kept")
    if left:
        broken.append("config: a half made file is left")
    return broken


def judge_locked(ended_itself, raw, status, sent):
    """A second chat in a session that is open."""
    broken = [] if ended_itself else ["locked: a second chat in an open session does not end"]
    if b"locked" not in raw or status == 0:
        broken.append(f"locked: a second chat is not refused so, status {status}")
    if sent:
        broken.append("locked: a refused chat sent a request")
    return broken


def judge_own(journals, held):
    """A new chat beside it: its message is in a session of its own."""
    if sum('"Mine."' in text for text in journals) != 1 or "Mine." in held:
        return ["beside: its message is not in a session of its own, once"]
    return []


def judge_first(before, after, rested, at_the_end):
    """The chat that had the session: nothing beside it wrote there, and it goes on."""
    broken = [] if before == after else ["intact: what was beside it changed the journal"]
    if not rested or at_the_end.count('"More."') != 1:
        broken.append("intact: the chat that had the session does not go on")
    return broken


def config(room, case, seen):
    """`N [OLD]`: so many at the same instant, on no file, on one with a comment, or on one that is read-only."""
    count, old = case.split()
    path = os.path.join(room.folder, "config.json")
    if old != "none":
        with open(path, "w", encoding="utf-8") as file:
            file.write('{\n  // kept\n  "max_turns": 7\n}\n')
        os.chmod(path, 0o400 if old == "readonly" else 0o600)
    environment = {"PATH": "/usr/bin:/bin", "HOME": room.folder, "TONGS_CONFIG": path}
    if old == "none":
        environment = {"PATH": "/usr/bin:/bin", "HOME": room.folder}
    children = [subprocess.Popen([room.binary, "config", "set", f"engines.e{nth}.context", str(9000 + nth)], cwd=room.work, env=environment,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) for nth in range(int(count))]
    ends = [(*child.communicate(timeout=base.HANG_S), child.returncode) for child in children]
    paths = [path] if old != "none" else glob.glob(os.path.join(room.folder, ".config", "tongs", "config.json"))
    text = "".join(open(one, encoding="utf-8").read() for one in paths)
    mode = os.stat(path).st_mode & 0o777 if old != "none" else None
    left = any(".tongs-" in name for one in paths for name in os.listdir(os.path.dirname(one)))
    broken = judge_config([status for _, _, status in ends], text, old, mode, left)
    seen.update(ends=ends, text=text)
    return broken


def rests(chat, seconds=base.STOP_S):
    return chat.until(lambda: chat.child.poll() is None and chat.screen.state in ("idle", "done", "error") and chat.quiet(0.2), seconds)


def chats(room, case, seen):
    """`PLACE: BESIDE`: a chat is in a session, idle or at a place of a turn, and something else starts beside it."""
    place, words = case.split(": ", 1)
    port = base.SERVER.server_port
    broken = [] if ended(room.start("run", "Begin."))["exit"] == "ok" else ["on: the first run does not end well"]
    session = next(iter(room.journals()))
    path = os.path.join(room.state, "sessions", session, "journal.jsonl")
    first = chatting.Chat(room.binary, room.folder, port, ("-c", "--allow-all", "--mode", "all"))
    others = []
    try:
        if not rests(first):
            broken.append("reached: the first chat does not come to rest")
        if place != "idle":
            first.write("HOLD on.\r")
            if not first.until(lambda: room.desk.here.is_set() or os.path.exists(os.path.join(room.work, "here.txt")), base.STOP_S):
                broken.append(f"reached: nothing is held at {place}")
        first.settle_keys()
        before, sent = chatting.read(path), len(room.desk.bodies)
        if words in SECOND:
            one = ended(room.start(*(("run", "--session", session, "Second.") if words == "run --session" else (*words.split(), *(("Second.",) if words != "sessions" else ())))))
            broken += judge_second(words, one, len(room.desk.bodies) - sent)
            seen["second"] = one
        else:
            second = chatting.Chat(room.binary, room.folder, port, {"chat -c": ("-c",), "chat --session": ("--session", session)}.get(words, ()))
            others.append(second)
            if words in ("chat -c", "chat --session"):
                ended_itself = second.until(lambda: second.child.poll() is not None, QUICK_S)
                second.drain()
                broken += judge_locked(ended_itself, second.raw, second.child.poll(), len(room.desk.bodies) - sent)
            else:
                if not rests(second):
                    broken.append("beside: a new chat does not come to rest")
                if words == "chat, and the list":
                    second.write("\x0f")
                    second.settle_keys()
                    second.write("\r")
                    if not second.until(lambda: "locked" in second.screen.text(), QUICK_S):
                        broken.append("locked: an open session chosen in the list is not refused so")
                    rests(second)
                second.write("\x1b")
                second.until(lambda: False, 0.1)
                second.write("Mine.\r")
                if not second.until(lambda: "ANSWER" in second.screen.text(), QUICK_S) or not rests(second):
                    broken.append("beside: a chat in a session of its own gets no answer")
                broken += judge_own(room.journals().values(), chatting.read(path))
        after = chatting.read(path)
        room.go()
        if not rests(first):
            broken.append("intact: the chat that had the session does not come to rest")
        first.write("More.\r")
        rested = first.until(lambda: '"More."' in chatting.read(path), QUICK_S) and rests(first)
        broken += judge_first(before, after, rested, chatting.read(path))
        for chat in (*others, first):
            for _ in range(3):
                if chat.child.poll() is None:
                    chat.write("\x04")
                    chat.until(lambda: chat.child.poll() is not None, 1)
            if chat.child.poll() is None:
                broken.append("intact: a chat does not end")
            chat.drain()
            if b"panicked" in chat.raw:
                broken.append("beside: a panic")
    finally:
        seen["screens"] = [chat.screen.text() for chat in (first, *others)]
        for chat in (first, *others):
            chat.close()
    if ended(room.start("run", "--session", session, "After."))["exit"] != "ok":
        broken.append("on: the session does not go on")
    for text in room.journals().values():
        broken += judge_journal(text)
    seen["journals"] = room.journals()
    return broken


KINDS = {"held": held, "race": race, "notes": notes, "chats": chats, "config": config}
CASES = {
    "held": [f"{place}: {words}" for place in PLACES for words in BESIDE],
    "race": [f"{count} {words}" for count in (2, 3, 6) for words in ("run -c", "run")],
    "notes": ["2", "4", "8"],
    "chats": [f"{place}: {words}" for place in ("idle", "waiting", "streaming", "running")
              for words in ("run -c", "run --session", "run", "sessions", "chat -c", "chat --session", "chat", "chat, and the list")],
    "config": [f"{count} {old}" for count in (2, 4, 8) for old in ("none", "some", "readonly")],
}


def run(job, dump=None):
    binary, root, events, case = job
    room, seen, began = Room(binary, root, case.split(":")[0] if events in ("held", "chats") else None), {}, time.monotonic()
    try:
        broken = KINDS[events](room, case, seen)
    finally:
        room.close()
    if dump:
        with open(dump, "w", encoding="utf-8") as file:
            json.dump(seen, file, indent=1)
    return {"events": events, "case": case, "broken": list(dict.fromkeys(broken)), "seconds": round(time.monotonic() - began, 3)}


def report(rows, seconds):
    print(f"{len(rows)} cases in {seconds:.0f} s")
    found = collections.defaultdict(list)
    for row in rows:
        for fault in row["broken"]:
            found[fault].append(row)
    for fault, where in sorted(found.items(), key=lambda item: -len(item[1])):
        print(f"BROKEN {fault}: {len(where)} cases\n       e.g. --events {where[0]['events']} --case '{where[0]['case']}'")
    print(f"{len(found)} kinds of broken rule" if found else "no rule broken")
    return 1 if found else 0


def explore(options):
    times = {"held": max(1, options.times // 10), "race": options.times, "notes": options.times, "chats": max(1, options.times // 10), "config": options.times}
    chosen = [(events, case) for events in ([options.events] if options.events else list(CASES)) for case in CASES[events] for _ in range(times[events])]
    began, rows = time.monotonic(), []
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
    return report(rows, time.monotonic() - began)


def self_test():
    """Each rule broken once by hand, and a clean case of each."""
    def line(identity, parent=None):
        return json.dumps({"id": identity, "parent": parent}) + "\n"

    def second(words, status=0, err="", sent=0, seconds=0.1):
        return judge_second(words, {"status": status, "err": err, "events": [], "seconds": seconds}, sent)

    whole = line("a") + line("b", "a")
    kept = '// kept "max_turns": 7 '
    cases = [
        (None, judge_journal(whole)),
        ("intact: the journal ends", judge_journal(whole[:-1])),
        ("intact: a line of", judge_journal(whole + "{half\n")),
        ("intact: an entry is in", judge_journal(whole + line("b", "a"))),
        ("intact: an entry of", judge_journal(whole + line("d", "c"))),
        (None, second("run -c", 75, "tongs: locked: process 7")),
        ("locked: `run -c` is not", second("run -c", 75, "tongs: io")),
        ("locked: `run -c` sent", second("run -c", 75, "locked", sent=1)),
        ("locked: `run -c` ends well", second("run -c", 0, "locked")),
        (None, second("sessions")),
        ("beside: `sessions` ends", second("sessions", 75, "locked")),
        ("beside: `run` took", second("run", seconds=QUICK_S + 1)),
        ("beside: `run` hangs", second("run", err=" STILL RUNNING")),
        (None, judge_config([0, 0], kept + '"e0" "e1"', "commented", 0o600, False)),
        (None, judge_config([0], '"e0"', "none", None, False)),
        ("config: a change is refused", judge_config([0, 1], kept + '"e0"', "commented", 0o600, False)),
        ("config: a change that was said", judge_config([0, 0], kept + '"e0"', "commented", 0o600, False)),
        ("config: what was in", judge_config([0], '"e0"', "commented", 0o600, False)),
        ("config: what was in", judge_config([0], kept + '"e0"', "readonly", 0o600, False)),
        ("config: a half made", judge_config([0], kept + '"e0"', "commented", 0o600, True)),
        (None, judge_locked(True, b"locked: process 7", 75, 0)),
        ("locked: a second chat in", judge_locked(False, b"locked", None, 0)),
        ("locked: a second chat is not", judge_locked(True, b"io", 74, 0)),
        ("locked: a second chat is not", judge_locked(True, b"locked", 0, 0)),
        ("locked: a refused chat", judge_locked(True, b"locked", 75, 1)),
        (None, judge_own([whole, '"Mine."'], whole)),
        ("beside: its message", judge_own([whole, whole], whole)),
        ("beside: its message", judge_own(['"Mine."', whole], '"Mine."')),
        (None, judge_first(whole, whole, True, whole + '"More."')),
        ("intact: what was beside", judge_first(whole, whole + line("c", "b"), True, '"More."')),
        ("intact: the chat that had", judge_first(whole, whole, True, whole)),
        ("intact: the chat that had", judge_first(whole, whole, False, '"More."')),
    ]
    wrong = [(wanted, found) for wanted, found in cases
             if (found if wanted is None else not any(line.startswith(wanted) for line in found))]
    for wanted, found in wrong:
        print(f"pair: self-test: wanted {wanted}, found {found}", file=sys.stderr)
    if wrong:
        return 1
    print(f"pair: self-test: {len(cases)} plants judged right")
    return 0


def main():
    parser = argparse.ArgumentParser(description="Several tongs at once over one state directory.")
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("--events", choices=tuple(CASES))
    parser.add_argument("--case")
    parser.add_argument("--times", type=int, default=20)
    parser.add_argument("--workers", type=int)
    parser.add_argument("--out")
    parser.add_argument("--dump")
    parser.add_argument("--self-test", action="store_true")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    if not options.binary or not os.access(options.binary, os.X_OK):
        parser.error("--binary PATH: a tongs binary that can be run")
    if not os.path.isdir("/proc/self"):
        parser.error("Linux only")
    if options.case and not options.events:
        parser.error("--case needs --events")
    if options.case:
        begin_worker()
        with base.new_root() as root:
            row = run((options.binary, root, options.events, options.case), options.dump)
        print(json.dumps(row, indent=1))
        return 1 if row["broken"] else 0
    return explore(options)


if __name__ == "__main__":
    sys.exit(main())
