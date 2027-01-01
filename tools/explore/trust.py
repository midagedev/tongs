#!/usr/bin/env python3
"""Every short order of acts on the hooks that a repository carries, against one tongs binary, with no model. Linux, Python 3 only.

    python3 tools/explore/trust.py --binary PATH [--depth N] [--limit N] [--seed N] [--workers N] [--out FILE]
    python3 tools/explore/trust.py --binary PATH --order 'yes: writeB say trust untrust' [--dump FOLDER]
    python3 tools/explore/trust.py --self-test

An order is the answer to the question at the start of `tongs chat`, in a folder whose `.tongs/hooks.json` is version A, and what the person, or
somebody who changes the folder, does next. `Model` holds in a few lines what docs/hooks.md promises: which version is on the disk, which one a
decision is kept for, and which one is in force. After each act tongs is compared with it.

- ran        a message runs the hooks of the version in force, each place once, and the person's own; none of another version runs, ever
- asked      a chat asks at its start exactly when the version on the disk has no decision, and shows each of its commands before it asks
- kept       the decision that the config file holds is the one the person took last, and for that version
- listed     /hooks names the commands in force, and those that wait, and none of them as both
- told       a start, and a `tongs run`, that leaves hooks out says so, and a file that cannot be read is named
- alive      the chat comes to rest, and ends when it is asked to

Exit: 0 no rule broken, 1 a rule broken, 2 misuse.
"""

import argparse
import collections
import hashlib
import itertools
import json
import multiprocessing
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import time

import chat
import explore as base

PLACES = ("session_start", "user_prompt", "pre_tool", "post_tool", "stop", "session_end")
OF_A_TURN = ("user_prompt", "pre_tool", "post_tool", "stop")
NATIVE, COMPAT, LOCAL = ".tongs/hooks.json", ".claude/settings.json", ".claude/settings.local.json"
STARTS = ("yes", "no", "enter", "flag")
ACTS = ("say", "review", "trust", "trustLong", "trustOther", "untrust", "writeA", "writeB", "broken", "gone", "compat", "link", "linkFolder",
        "midTrust", "midUntrust", "againYes", "againNo", "run", "runFlag", "runOther", "new", "deny", "local", "localBroken", "localNone")
CLAUDE = {"compat": (COMPAT, "C"), "local": (LOCAL, "D"), "localBroken": (LOCAL, "localBroken"), "localNone": (LOCAL, None)}
VERSIONS = "ABCDL"
CHANGES = ("writeA", "writeB", "broken", "gone", "link", "linkFolder", *CLAUDE)


def version(name, folder):
    """The text of a hooks file; each of its hooks leaves `VERSION PLACE`."""
    found = {place: [{"name": f"{name}-{place}"[:32], "command": ["/bin/sh", "-c", f"echo {name} {place} >> {folder}/runs.txt"]}] for place in PLACES}
    return json.dumps({"hooks": found})


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


class Model:
    """What is on the disk, decided and in force; `None` is no version."""

    def __init__(self):
        self.native, self.decided, self.force, self.waits = "A", None, None, None
        self.claude = {LOCAL: None, COMPAT: None}

    def disk(self):
        """The version that a start would read. A file that cannot be used stands before the other one."""
        return self.native or self.claude[LOCAL] or self.claude[COMPAT]

    def usable(self):
        return self.disk() if self.disk() in tuple(VERSIONS) else None

    def change(self, act):
        if act in CLAUDE:
            where, name = CLAUDE[act]
            self.claude[where] = name
        else:
            self.native = {"writeA": "A", "writeB": "B", "gone": None, "linkFolder": "L"}.get(act, act)

    def asks(self):
        return self.usable() is not None and (self.decided is None or self.decided[0] != self.usable())

    def start(self, answer):
        on = self.usable()
        if answer == "flag":
            self.force = on
        elif on is None:
            self.force = None
        else:
            if self.asks():
                self.decided = (on, answer == "yes")
            self.force = on if self.decided[1] else None
        self.waits = on if self.force is None else None

    def trust(self):
        if self.usable():
            self.decided, self.force, self.waits = (self.usable(), True), self.usable(), None

    def review(self):
        """A look at the file, or a hash that is not its own."""
        if self.usable():
            self.waits = self.usable() if self.usable() != self.force else None

    def untrust(self):
        about = self.usable() or self.force
        if about:
            self.decided, self.waits = (about, False), about
        self.force = None

    def run(self, flag=None):
        on = self.usable()
        return on if on and (flag == on or self.decided == (on, True)) else None


def put(folder, act):
    native = os.path.join(folder, "work", NATIVE)
    if act in CLAUDE:
        where, name = CLAUDE[act]
        path = os.path.join(folder, "work", where)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        write(path, '{"permissions": {"allow": ["Bash"]}}' if name is None else '{"hooks": {' if name == "localBroken" else version(name, folder))
        return
    where = os.path.dirname(native)
    if os.path.islink(where):
        os.unlink(where)
    else:
        shutil.rmtree(where, ignore_errors=True)
    if act == "gone":
        return
    other = os.path.join(folder, "work", "other")
    os.makedirs(other, exist_ok=True)
    write(os.path.join(other, "hooks.json"), version("L", folder))
    if act == "linkFolder":
        os.symlink("other", where)
        return
    os.mkdir(where)
    if act == "link":
        os.symlink("../other/hooks.json", native)
    else:
        write(native, '{"hooks": {' if act == "broken" else version(act[-1], folder))


def write(path, text):
    with open(path, "w", encoding="utf-8") as file:
        file.write(text)


def runs_of(folder):
    return collections.Counter(chat.read(os.path.join(folder, "runs.txt")).splitlines())


def hooks_of(name, places):
    return collections.Counter(f"{name} {place}" for place in places) if name else collections.Counter()


def judge_runs(came, want, force):
    return [f"ran: {one} ran and should not, with {force} in force" for one in came - want] + [
        f"ran: {one} did not run, with {force} in force" for one in want - came]


def judge_listing(rows, force, waits=None):
    """What /hooks says, with no blanks in it."""
    active, _, waiting = rows.partition("untrustedrepositoryhooks")
    broken = []
    if {name for name in VERSIONS if f"{name}-stop" in active} != set(filter(None, [force])):
        broken.append("listed: /hooks does not name just the hooks in force")
    if "own" not in active:
        broken.append("listed: /hooks does not name the person's own hooks")
    if force and f"{force}-stop" in waiting:
        broken.append("listed: /hooks names hooks in force as ones that wait for trust too")
    if {name for name in VERSIONS if f"{name}-stop" in waiting} - {force} != set(filter(None, [waits])):
        broken.append("listed: /hooks does not name just the hooks that wait for trust")
    return broken


def judge_kept(kept, decided, named=str):
    held = kept[0] if kept else None
    return [f"kept: the config file holds {named(held)}, not {named(decided)}"] if len(kept) > 1 or held != decided else []


class Session:
    """One order: a chat, what was done in it, and the model beside it."""

    def __init__(self, binary, folder, port, play):
        self.binary, self.folder, self.port, self.play = binary, folder, port, play
        self.model, self.broken, self.chats, self.person = Model(), [], [], None
        self.config = os.path.join(folder, "config.json")
        own = {place: [{"name": "own", "command": ["/bin/sh", "-c", f"echo own {place} >> {folder}/runs.txt"]}] for place in PLACES}
        write(self.config, json.dumps({"hooks": own}))
        self.begun, self.messages = False, 0
        put(folder, "writeA")

    def fault(self, text):
        self.broken.append(text)

    def text(self, name):
        return version(name, self.folder)

    def open(self, answer, more=()):
        asks = self.model.asks() and answer != "flag"
        flag = ("--trust-project-hooks", digest(self.text(self.model.usable()))) if answer == "flag" and self.model.usable() else ()
        here = chat.Chat(self.binary, self.folder, self.port, ("--config", self.config, *flag, *more))
        self.chats.append(here)
        self.person = chat.Person(here, self.play, "slow")
        here.until(lambda: "[y/N]" in here.screen.text() or here.screen.state in ("idle", "done"), chat.REST_S)
        asked = "[y/N]" in here.screen.text()
        if asked != asks:
            self.fault(f"asked: the start {'asks' if asked else 'does not ask'} about {self.shown()}")
        if asked:
            shown = re.sub(r"\s", "", here.screen.text())
            if self.model.usable() and any(f"echo{self.model.usable()}{place}>>" not in shown for place in PLACES):
                self.fault("asked: a command is not shown before the question")
            here.write({"yes": "y\r", "no": "n\r"}.get(answer, "\r"))
        self.person.rest("at the start")
        self.model.start(answer)
        screen = self.screen()
        waits = self.model.usable() and self.model.force is None
        if bool(waits) != ("inthisrepository,nottrusted" in screen):
            self.fault(f"told: the start {'does not say' if waits else 'says'} that hooks wait, with {self.shown()}")
        if self.model.disk() and not self.model.usable() and "project_hooks_invalid" not in screen:
            self.fault(f"told: the start does not name a file that cannot be used, {self.model.disk()}")
        self.begun = False

    def shown(self):
        return f"{self.model.disk()} on the disk"

    def screen(self):
        return re.sub(r"\s", "", self.chats[-1].screen.text())

    def say(self, mid=None):
        """A message whose answer first reads a file; `mid` is typed while the call is being written."""
        self.messages += 1
        before, force = runs_of(self.folder), self.model.force
        self.play.places.append("calling")
        self.play.reached.clear()
        self.play.release.clear()
        self.person.say(f"PROMPT-{self.messages}.")
        here = self.chats[-1]
        if not here.until(self.play.reached.is_set, 8):
            self.fault("alive: the message was not sent")
        if mid:
            here.write(mid())
            here.settle_keys()
        self.play.release.set()
        self.person.rest("after a message")
        now = self.model.force if mid else force
        early = ["user_prompt"] + ([] if self.begun else ["session_start"])
        self.begun = True
        self.compare(before, hooks_of(force, early) + hooks_of(now, OF_A_TURN[1:]) + hooks_of("own", [*early, *OF_A_TURN[1:]]))

    def compare(self, before, want):
        self.broken += judge_runs(runs_of(self.folder) - before, want, self.model.force)

    def trust_words(self, name, long=False):
        return f"/hooks trust {digest(self.text(name))[: 64 if long else 12]}\r"

    def decide(self, trusting):
        if trusting:
            name = self.model.usable() or "A"
            self.model.trust()
            return self.trust_words(name)
        self.model.untrust()
        return "/hooks untrust\r"

    def act(self, name):
        here, model = self.chats[-1], self.model
        if name in CHANGES:
            put(self.folder, name)
            model.change(name)
        elif name == "say":
            self.say()
        elif name in ("midTrust", "midUntrust"):
            self.say(lambda: self.decide(name == "midTrust"))
        elif name in ("trust", "untrust"):
            self.command(self.decide(name == "trust"))
        elif name == "trustLong":
            words = self.trust_words(model.usable() or "A", True)
            model.trust()
            self.command(words)
        elif name == "trustOther":
            model.review()
            self.command(self.trust_words("B" if model.usable() != "B" else "A"))
        elif name == "review":
            model.review()
            self.command("/hooks trust\r")
        elif name == "deny":
            model.review()
            self.command("/hooks trust yes\r")
        elif name == "new":
            before = runs_of(self.folder)
            self.play.renewed = True
            here.write("/new\r")
            here.settle_keys()
            self.person.rest("after /new")
            ends = ["session_end"] if self.begun else []
            came = runs_of(self.folder) - before
            if self.begun:
                self.compare(before, hooks_of(model.force, ends) + hooks_of("own", ends))
            elif any(not one.startswith(("own", model.force or "own")) for one in came):
                self.fault("ran: a hook that is not in force ran after /new")
            self.begun = False
        elif name.startswith("again"):
            self.close()
            self.open(name[5:].lower(), ("-c",) if self.messages and not self.fresh() else ())
        else:
            self.run({"run": None, "runFlag": model.usable(), "runOther": "B" if model.usable() != "B" else "A"}[name])
        self.look()

    def fresh(self):
        return not chat.journals(self.folder)

    def command(self, words):
        here = self.chats[-1]
        here.write(words)
        here.settle_keys()
        self.person.rest("after a command")

    def close(self):
        here, before = self.chats[-1], runs_of(self.folder)
        self.person.quit()
        if not here.until(lambda: here.child.poll() is not None, base.STOP_S):
            raise chat.Stuck("alive: still running after the quit")
        here.drain()
        came = runs_of(self.folder) - before
        allowed = hooks_of(self.model.force, ["session_end"]) + hooks_of("own", ["session_end"])
        if came - allowed or self.begun and came != allowed:
            self.fault(f"ran: at the quit ran {sorted(came)}, not {sorted(allowed)}")

    def run(self, flag):
        on, before = self.model.run(flag), runs_of(self.folder)
        words = [self.binary, "run", "go", "--config", self.config, "--endpoint", f"http://127.0.0.1:{self.port}/v1", "--model", "m", "--state-dir",
                 os.path.join(self.folder, "state2"), "--mode", "all"]
        words += ["--trust-project-hooks", digest(self.text(flag))] if flag else []
        self.play.renewed, last, self.play.last = True, self.play.last, None
        done = subprocess.run(words, cwd=os.path.join(self.folder, "work"), env={"PATH": "/usr/bin:/bin", "HOME": self.folder, "TMPDIR": self.folder},
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=base.HANG_S, check=False)
        self.play.last = last
        if done.returncode:
            self.fault(f"alive: `tongs run` ended {done.returncode}")
        places = ("session_start", "user_prompt", "stop", "session_end")
        self.compare(before, hooks_of(on, places) + hooks_of("own", places))
        skipped = "skipped (not trusted)" in done.stderr
        if skipped != bool(self.model.usable() and not on):
            self.fault(f"told: `tongs run` {'says' if skipped else 'does not say'} that it skips hooks, with {self.shown()}")
        if skipped and digest(self.text(self.model.usable())) not in done.stderr:
            self.fault("told: `tongs run` does not give the hash to trust")
        if self.model.disk() and not self.model.usable() and "project_hooks_invalid" not in done.stderr:
            self.fault(f"told: `tongs run` does not name a file that cannot be used, {self.model.disk()}")

    def look(self):
        """What the config file and /hooks say after an act."""
        kept = json.loads(chat.read(self.config)).get("trusted_project_hooks", {})
        decided = self.model.decided and {"sha256": digest(self.text(self.model.decided[0])), "trusted": self.model.decided[1]}
        self.broken += judge_kept(list(kept.values()), decided, self.named)
        here = self.chats[-1]
        here.write("/hooks\r")
        here.settle_keys()
        self.person.rest("after /hooks")
        rows = re.sub(r"\s", "", here.screen.text()).rpartition("commandsthatrunatsetmoments")[2]
        self.broken += judge_listing(rows, self.model.force, self.model.waits)

    def named(self, kept):
        if not kept:
            return "no decision"
        name = next((name for name in VERSIONS if digest(self.text(name)) == kept["sha256"]), "?")
        return f"{'yes' if kept['trusted'] else 'no'} to {name}"


def run(job, dump=None):
    binary, root, answer, acts = job
    folder = tempfile.mkdtemp(dir=root)
    os.mkdir(os.path.join(folder, "work"))
    for name in ("a.txt", "b.txt"):
        write(os.path.join(folder, "work", name), "alpha\n")
    play = chat.SERVER.play = chat.Talk([])
    session, began = Session(binary, folder, chat.SERVER.server_port, play), time.monotonic()
    try:
        session.open(answer)
        session.look()
        for act in acts:
            session.act(act)
        session.say()
        session.look()
        session.close()
    except chat.Stuck as stuck:
        session.fault(str(stuck))
    except OSError as error:
        session.fault(f"alive: the terminal went away: {error.strerror}")
    play.release.set()
    if any(b"panicked" in one.raw for one in session.chats):
        session.fault("alive: a panic")
    if dump:
        os.makedirs(dump, exist_ok=True)
        for number, one in enumerate(session.chats, 1):
            write(os.path.join(dump, f"screen{number}.txt"), one.screen.text())
        write(os.path.join(dump, "runs.txt"), chat.read(os.path.join(folder, "runs.txt")))
        write(os.path.join(dump, "config.json"), chat.read(session.config))
    for one in session.chats:
        one.close()
    base.end_all(base.processes_in(folder))
    shutil.rmtree(folder, ignore_errors=True)
    return {"order": f"{answer}: {' '.join(acts)}", "acts": len(acts), "broken": list(dict.fromkeys(session.broken)), "ran": bool(session.messages),
            "seconds": round(time.monotonic() - began, 3)}


def jobs_of(depth):
    return [(answer, acts) for size in range(depth + 1) for answer in STARTS for acts in itertools.product(ACTS, repeat=size)]


def explore(options):
    chosen = jobs_of(options.depth)
    total, began, rows = len(chosen), time.monotonic(), []
    random.Random(options.seed).shuffle(chosen)
    chosen = chosen[: options.limit or None]
    with base.new_root() as root:
        pool = multiprocessing.Pool(options.workers or 4 * (os.cpu_count() or 2), chat.begin_worker)
        try:
            rows.extend(pool.imap_unordered(run, [(options.binary, root, *one) for one in chosen]))
        finally:
            pool.terminate()
            pool.join()
    if options.out:
        with open(options.out, "w", encoding="utf-8") as file:
            file.writelines(json.dumps(row) + "\n" for row in rows)
    print(f"{len(rows)} of {total} orders in {time.monotonic() - began:.0f} s; an order takes {sum(row['seconds'] for row in rows) / max(1, len(rows)):.1f} s")
    found = collections.defaultdict(list)
    for row in rows:
        for fault in row["broken"]:
            found[fault].append(row)
    for fault, where in sorted(found.items(), key=lambda item: -len(item[1])):
        least = min(where, key=lambda row: (row["acts"], len(row["order"])))
        print(f"BROKEN {fault}: {len(where)} orders\n       e.g. --order '{least['order']}'")
    print(f"{len(found)} kinds of broken rule" if found else "no rule broken")
    return 1 if found else 0


def self_test():
    """The model on the promises it stands for, and each rule broken once by hand."""
    def after(answer, *acts):
        model = Model()
        model.start(answer)
        for act in acts:
            if act in CHANGES:
                model.change(act)
            elif act in STARTS:
                model.start(act)
            else:
                getattr(model, act)()
        return model.force, model.decided, model.run()

    a_stop, trusted = collections.Counter({"A stop": 1}), {"sha256": "1", "trusted": True}
    plants = [
        ("trusted at the start", after("yes"), ("A", ("A", True), "A")),
        ("declined at the start", after("no"), (None, ("A", False), None)),
        ("trusted for one chat", after("flag"), ("A", None, None)),
        ("a changed file is not in force, and not in a run", after("yes", "writeB"), ("A", ("A", True), None)),
        ("a changed file asks again", after("yes", "writeB", "no"), (None, ("B", False), None)),
        ("a file that came back is not asked about", after("yes", "writeB", "writeA", "no"), ("A", ("A", True), "A")),
        ("trusted in the chat", after("no", "trust"), ("A", ("A", True), "A")),
        ("untrusted in the chat", after("yes", "untrust"), (None, ("A", False), None)),
        ("a broken file hides the other one", after("yes", "compat", "broken", "yes"), (None, ("A", True), None)),
        ("the other file, once the first is gone", after("yes", "compat", "gone", "yes"), ("C", ("C", True), "C")),
        ("the local file stands before the other one of Claude's", after("yes", "compat", "local", "gone", "yes"), ("D", ("D", True), "D")),
        ("a local file without hooks leaves the other one", after("yes", "compat", "localNone", "gone", "yes"), ("C", ("C", True), "C")),
        ("a broken local file hides the other one", after("yes", "compat", "localBroken", "gone", "yes"), (None, ("A", True), None)),
        ("the repository's own file stands before all", after("yes", "local", "compat", "yes"), ("A", ("A", True), "A")),
        ("a file that is a link", after("yes", "link", "yes"), (None, ("A", True), None)),
        ("a folder that is a link", after("yes", "linkFolder", "yes"), ("L", ("L", True), "L")),
        ("a run as it should be", judge_runs(a_stop, a_stop, "A"), []),
        ("a hook that is not in force", len(judge_runs(a_stop, collections.Counter(), None)), 1),
        ("a hook that did not run", len(judge_runs(collections.Counter(), a_stop, "A")), 1),
        ("a hook that ran twice", len(judge_runs(a_stop + a_stop, a_stop, "A")), 1),
        ("a list as it should be", judge_listing("ownA-stopuntrustedrepositoryhooksB-stop", "A", "B"), []),
        ("a list that hides the hooks that wait", len(judge_listing("own", None, "A")), 1),
        ("a list without the hooks in force", len(judge_listing("own", "A")), 1),
        ("a list that takes a waiting hook for one in force", len(judge_listing("ownB-stop", None)), 1),
        ("a list with a hook twice", len(judge_listing("ownA-stopuntrustedrepositoryhooksA-stop", "A")), 1),
        ("a list without the person's own", len(judge_listing("A-stop", "A")), 1),
        ("a decision kept", judge_kept([trusted], trusted), []),
        ("a decision lost", len(judge_kept([], trusted)), 1),
        ("a decision nobody took", len(judge_kept([trusted], None)), 1),
        ("two decisions for one folder", len(judge_kept([trusted, trusted], trusted)), 1),
    ]
    failed = [f"{name}: {got!r}, not {wanted!r}" for name, got, wanted in plants if got != wanted]
    print("\n".join(f"trust: self-test: {line}" for line in failed) or f"trust: self-test: {len(plants)} plants judged right")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description="Every short order of acts on the hooks that a repository carries.")
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("--depth", type=int, default=2)
    parser.add_argument("--workers", type=int)
    parser.add_argument("--limit", type=int, default=0)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out")
    parser.add_argument("--order")
    parser.add_argument("--dump")
    parser.add_argument("--self-test", action="store_true")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    if not options.binary or not os.access(options.binary, os.X_OK):
        parser.error("--binary PATH: a tongs binary that can be run")
    if not os.path.isdir("/proc/self"):
        parser.error("Linux only")
    if options.order:
        answer, _, acts = options.order.partition(":")
        if answer not in STARTS or any(act not in ACTS for act in acts.split()):
            parser.error(f"--order 'START: ACT ACT', of {' '.join(STARTS)} and {' '.join(ACTS)}")
        chat.begin_worker()
        with base.new_root() as root:
            row = run((options.binary, root, answer, tuple(acts.split())), options.dump)
        print(json.dumps(row, indent=1))
        return 1 if row["broken"] else 0
    return explore(options)


if __name__ == "__main__":
    sys.exit(main())
