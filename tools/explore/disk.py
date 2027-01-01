#!/usr/bin/env python3
"""Every write of a tongs run or chat made to fail, one at a time, with no model. Linux, Python 3 and a C compiler.

    python3 tools/explore/disk.py --binary PATH [--events run|again|chat] [--workers N] [--limit N] [--seed N] [--out FILE]
    python3 tools/explore/disk.py --binary PATH --events run --order 'shellRan > text' --fault full:31 [--dump FILE]
    python3 tools/explore/disk.py --self-test

faults.c is put before the C library of the binary. It counts what the binary does under its folder: a file or a folder made, a
file opened to be written, a write, a sync, a cut, a rename, a removal. An order is played once with no fault, which tells
how many there are; then it is played once for each of them, and that one fails. What the commands of the model do is not counted.

- full       from that operation on there is no space: a write keeps its first half, and nothing new is made
- once       that operation alone fails: what takes space with `No space left`, the rest with an input/output error
- readonly   from that operation on nothing can be written, as when the system mounts a failing disk read-only

`--events run` fails a session's first run, `again` a run that goes on with `-c` from a journal whose last line is torn, and
`chat` a chat. Then the disk is well again and the session goes on: in a new run, or in the same chat and in one opened after it.

The rules:

- ends       the run ends by itself with no panic and leaves no process; the chat stays, or ends before its first prompt and the next one opens
- named      an operation on the journal that failed is told with the system's reason and the journal's path, and such a run is not `ok`
- true       what an `ok` run says is in the journal
- answer     an answer that had arrived is in the result, or on the chat's screen
- file       a file that `write` wrote is whole or not there, and nothing half made is left in the work folder
- on         the next run or message goes well, and its request holds every whole line of the journal and is well formed
- once       no command runs again, and one that ran is in the next request
- kept       the whole lines of the journal are still there at the end, each once, and every line can be read
- told       of each text that the chat's screen shows and the next request does not hold, the chat says so
- typed      a message that was not recorded is still on the chat's screen

Exit: 0 no rule broken, 1 a rule broken, 2 misuse.
"""

import argparse
import collections
import glob
import json
import multiprocessing
import os
import random
import shutil
import subprocess
import sys
import tempfile
import time

import chat as person_chat
import explore as base

MODES = ("full", "once", "readonly")
REASONS = ("No space left", "Input/output error", "Read-only file system")
TAKES_SPACE = ("write", "create", "mkdir")
RUNS = ["text", "read > two > text", "shellRan > text", "shellBig > text", "write > text", "todo > text", "remember > text", "cut > text",
        "textCut > empty > text", "http520 > text", "shell{command,run_in_background} > text", "shellRan > shellRan > write > text",
        "writeBig > writeBig > writeBig > writeBig > text"]
AGAIN = ["text", "shellRan > text", "write > text"]
CHATS = ["say", "bang", "bang say", "say say compact", "say new say"]
WINDOW = 14000
ASKS = {"TONGS_ASK_BUDGET": "on"}
# What the chat says of a text that is on its screen and not in the session, by the text's mark.
NOT_SENT = "nothingwassent"
UNREAD = {"MSG": (NOT_SENT, "yourmessageisnotinthesession"), "BANG": (NOT_SENT, "themodelwillnotreadit"),
          "ANSWER": ("lastanswermaynotbeinthesession",)}


def lines_of(path):
    with open(path, "rb") as file:
        return file.readlines()


def lines_in(folder):
    """The lines of the newest journal, the last one perhaps with no newline."""
    paths = person_chat.journals(folder)
    return lines_of(paths[-1]) if paths else []


def whole_lines(lines):
    return [line for line in lines if line.endswith(b"\n") and base.parsed(line) is not None]


def operations(path):
    """What faults.c wrote: each operation's name, the error it ended in and its path."""
    return [(name, int(error), where) for _, name, error, where in (line.split(" ", 3) for line in person_chat.read(path).splitlines())]


def variables(where, folder, fault):
    mode, _, at = fault.partition(":")
    return {"LD_PRELOAD": os.path.join(where, "faults.so"), "FAULT_ROOT": folder + "/", "FAULT_LIFT": os.path.join(folder + ".lift"),
            **ASKS, "FAULT_AT": at or "0", "FAULT_MODE": mode, "FAULT_LOG": folder + ".log"}


def struck(log):
    """Whether an operation on a journal failed."""
    return any(error and where.endswith("journal.jsonl") for _, error, where in log)


def told(text):
    """Whether the system's reason is given for the journal itself, however the screen wraps it."""
    flat = "".join(text.split())
    return any("journal.jsonl:" + "".join(reason.split()) in flat for reason in REASONS)


def unsaid_in(shown, unsaid):
    """The marks of what the next request lacks and the chat does not speak of."""
    flat, kinds = "".join(shown.split()), collections.defaultdict(list)
    for mark in unsaid:
        kinds[mark.split("-")[0]].append(mark)
    return [mark for kind, marks in kinds.items() for mark in marks[sum(flat.count(words) for words in UNREAD[kind]) :]]


def judge_files(work):
    broken = []
    for name in os.listdir(work):
        if name.startswith("."):
            broken.append("file: a half made file is left in the work folder")
    for name, event in (("w.txt", "write"), ("big.txt", "writeBig")):
        path = os.path.join(work, name)
        if os.path.exists(path) and person_chat.read(path) != json.loads(base.EVENTS[event][1][0][1])["content"]:
            broken.append("file: a file is neither whole nor absent")
    return broken


def judge_fault(one, log, lines):
    """The rules on the run that met the fault."""
    play, result = one["play"], next((event for event in one["events"] if event.get("event") == "result"), None)
    broken = list(dict.fromkeys(play.broken))
    if one["hung"]:
        broken.append(f"ends: still running after {base.HANG_S} s")
    if "panicked" in one["err"]:
        broken.append("ends: a panic")
    if one["left"]:
        broken.append("ends: a process is left")
    said = one["err"] + json.dumps(one["events"])
    good = one["status"] == 0 and result is not None and result.get("exit") == "ok"
    if struck(log) and not told(said):
        broken.append("named: the journal could not be written and nothing says so")
    if struck(log) and good:
        broken.append("named: the journal could not be written and the run is ok")
    if result is None and not one["hung"] and not any(reason in one["err"] for reason in REASONS):
        broken.append("named: no result and no reason")
    if result is not None and any(answer not in (result.get("text") or "") for answer in play.answers):
        broken.append("answer: an answer that arrived is not in the result")
    journaled = person_chat.answers_in([json.loads(line) for line in whole_lines(lines)])
    if good and any(answer not in journaled for answer in play.answers):
        broken.append("true: the run is ok and its answer is not in the journal")
    return broken


def judge_kept(before, after):
    """`after` holds what was whole in `before`, and can be read."""
    kept, now = whole_lines(before), whole_lines(after)
    broken = []
    if len(now) != len(after):
        broken.append("kept: a line of the journal cannot be read")
    if now[: len(kept)] != kept:
        broken.append("kept: a whole line of the journal is gone")
    if len(set(now)) != len(now):
        broken.append("kept: a line is there twice")
    return broken


def begun(lines):
    return any(json.loads(line)["kind"] == "user" for line in whole_lines(lines))


def play_run(job, where, folder):
    binary, events, order, fault = job
    steps, parts = tuple(order.split(" > ")), []
    state = os.path.join(folder, "state")

    def run(play, words, faulty=False):
        play.environment = variables(where, folder, fault) if faulty else {}
        one = base.ran(binary, folder, play, words)
        base.end_all(one["left"])
        parts.append(one)
        return one

    if events == "again":
        run(base.Play(("text",), "good", WINDOW, True), [base.PROMPT.format(1)])
        lines = lines_in(folder)
        with open(person_chat.journals(folder)[-1], "wb") as file:
            file.write(base.torn(lines, 1))
    serial = len(parts) + 1
    play = base.Play(steps, "good", WINDOW, True, None, serial)
    before = lines_in(folder)
    first = run(play, ["-c", play.prompt] if before else [play.prompt], True)
    log, lines = operations(folder + ".log"), lines_in(folder)
    broken = judge_fault(first, log, lines) + judge_files(os.path.join(folder, "work"))
    if before:
        broken += [line for line in judge_kept(before, lines) if "is gone" in line]
    on = base.Play(("text",), "good", WINDOW, True, None, serial + 1)
    on.last_prompt = play.last_prompt
    goes_on = begun(lines)
    second = run(on, ["-c", on.prompt] if goes_on else [on.prompt])
    if goes_on:
        whole = whole_lines(lines)
        broken += [f"on: {line}" for line in base.judge_torn(whole, len(whole), first, second)]
        broken += judge_kept(lines, lines_in(folder))
        opening = json.dumps(on.bodies[0]["messages"]) if on.bodies else ""
        if opening.count("echo ran >> ran.txt") < first["ran"] and "Summarize" not in opening and "summary" not in opening:
            broken.append("once: a command that ran is not in the next request")
    else:
        broken += [f"on: a new session, {line}" for line in base.judge(on, second["events"], second["hung"], second["status"], second["err"], second["left"])]
        broken += judge_kept([], lines_in(folder))
    left = [name for name in glob.glob(os.path.join(state, "**", ".tmp-*"), recursive=True)]
    return broken, log, {"runs": [{"events": one["events"], "stderr": one["err"], "requests": one["play"].bodies} for one in parts], "left": left}


def answered(play):
    """The marks of the answers that the chat's server gave, but for summaries."""
    return [f"ANSWER-{turn}." for turn, body in enumerate(play.bodies, 1) if not base.asks_summary(body["messages"])]


def starts_again(binary, folder, play, chats):
    """After a fault that let no chat begin, a new one opens and answers."""
    chats.append(person_chat.Chat(binary, folder, person_chat.SERVER.server_port, (), ASKS))
    person = person_chat.Person(chats[-1], play, "slow")
    person.rest("at a new start")
    person.say("LAST-1.")
    person.rest("at a new start, after a message")
    answers = [mark for mark in answered(play) if mark in chats[-1].screen.text()]
    person.quit()
    return [f"on: {line}" for line in dict.fromkeys(play.broken)] + ["on: a new chat gives no answer"] * (not answers)


def play_chat(job, where, folder):
    binary, _, order, fault = job
    play = person_chat.Talk(["idle"])
    person_chat.SERVER.play = play
    play.release.set()
    chat = person_chat.Chat(binary, folder, person_chat.SERVER.server_port, (), variables(where, folder, fault))
    person, broken, chats = person_chat.Person(chat, play, "slow"), [], [chat]
    lifted = folder + ".lift"
    try:
        try:
            person.rest("at the start")
            for act in order.split():
                person.act(act)
                person.rest(f"after {act}")
        except person_chat.Stuck as stuck:
            log, text = operations(folder + ".log"), chat.screen.text()
            if chat.child.poll() is None or person.typed or not any(reason in text for reason in REASONS):
                broken.append(f"ends: {stuck}")
                return broken, log, {"screen": text}
            open(lifted, "w", encoding="utf-8").close()
            return broken + starts_again(binary, folder, play, chats), log, {"screen": text}
        log, text = operations(folder + ".log"), chat.screen.text()
        before = {path: lines_of(path) for path in person_chat.journals(folder)}
        if struck(log) and not told(text):
            broken.append("named: the journal could not be written and the screen does not say so")
        open(lifted, "w", encoding="utf-8").close()
        entries = person_chat.entries_of(folder)
        if any(mark not in text and mark not in json.dumps(entries) for mark in person.typed):
            broken.append("typed: a message is neither recorded nor on the screen")
        if any(mark not in text for mark in answered(play)):
            broken.append("answer: an answer that arrived is not on the screen")
        chat.write("\x03" if chat.screen.composer().strip("› \n") else "")
        chat.settle_keys()
        for mark in ("LAST-1.", "LAST-2."):
            answers = len(answered(play))
            person.say(mark)
            person.rest("once the disk is well")
            if len(answered(play)) == answers or answered(play)[-1] not in chat.screen.text():
                broken.append("on: a message in the same chat gets no answer")
            if mark not in json.dumps(person_chat.newest(folder)):
                broken.append("on: a message in the same chat is not recorded")
        broken += [f"on: {line}" for line in dict.fromkeys(play.broken)]
        for path, lines in before.items():
            broken += judge_kept(lines, lines_of(path))
        opening = next((json.dumps(body["messages"]) for body in play.bodies if "LAST-1." in json.dumps(body["messages"])), "")
        unsaid = [mark for mark in [*person.typed[:-2], *answered(play)[:-2]] if mark not in opening]
        left = "new" in order.split() or person_chat.compacted(entries)
        if not left and unsaid_in(text, unsaid):
            broken.append("told: the screen shows what the model does not read, and does not say so")
        asked = play.requests
        person.quit()
        chats.append(person_chat.Chat(binary, folder, person_chat.SERVER.server_port, ("-c",), ASKS))
        person.chat = chats[-1]
        person.rest("opened again")
        if play.requests != asked:
            broken.append("on: the reopened chat sent a request by itself")
        broken += person_chat.judge_reopened(chats[-1].screen.text(), person_chat.newest(folder))
        ran = person_chat.read(os.path.join(folder, "work", "bang.txt")).split()
        if len(ran) != len(set(ran)):
            broken.append("once: a command ran again")
        person.quit()
        return broken, log, {"unsaid": unsaid, "screens": [one.screen.text() for one in chats], "requests": [body["messages"][1:] for body in play.bodies]}
    except person_chat.Stuck as stuck:
        return [*broken, f"ends: {stuck}"], operations(folder + ".log"), {"screens": [one.screen.text() for one in chats]}
    finally:
        if any(b"panicked" in one.raw for one in chats):
            broken.append("ends: a panic")
        for one in chats:
            one.close()


def begin_worker():
    base.begin_worker()
    person_chat.begin_worker()


def run(job, dump=None):
    binary, where, events, order, fault = job
    folder = tempfile.mkdtemp(dir=where)
    os.mkdir(os.path.join(folder, "work"))
    for name, text in (("a.txt", "alpha\n"), ("b.txt", "beta\n")):
        with open(os.path.join(folder, "work", name), "w", encoding="utf-8") as file:
            file.write(text)
    began = time.monotonic()
    play = play_chat if events == "chat" else play_run
    broken, log, seen = play((binary, events, order, fault), where, folder)
    if dump:
        with open(dump, "w", encoding="utf-8") as file:
            json.dump({**seen, "operations": log, "journal": person_chat.entries_of(folder)}, file, indent=1)
    time.sleep(0.02)
    base.end_all(base.processes_in(folder))
    shutil.rmtree(folder, ignore_errors=True)
    for name in (".log", ".lift"):
        if os.path.exists(folder + name):
            os.remove(folder + name)
    hit = next(((name, where) for name, error, where in log if error), None)
    return {"events": events, "order": order, "fault": fault, "broken": list(dict.fromkeys(broken)), "hit": hit, "unsaid": seen.get("unsaid"), "log": log if fault == "none" else None,
            "seconds": round(time.monotonic() - began, 3)}


def built(where):
    """faults.c as a library in the folder of the exploration."""
    source = os.path.join(os.path.dirname(os.path.abspath(__file__)), "faults.c")
    subprocess.run([os.environ.get("CC", "cc"), "-Wall", "-Wextra", "-Werror", "-O1", "-shared", "-fPIC", "-o", os.path.join(where, "faults.so"), source, "-ldl"],
                   check=True)


def faults(log):
    """Each fault that differs: a full disk begins at what takes space."""
    found = []
    for at, (name, _, _) in enumerate(log, 1):
        found += [f"{mode}:{at}" for mode in MODES if mode != "full" or name in TAKES_SPACE]
    return found


def report(rows, seconds, total, say=print):
    hit = sum(row["hit"] is not None for row in rows)
    say(f"{len(rows)} of {total} faults in {seconds:.0f} s, {hit} of them met")
    found = collections.defaultdict(list)
    for row in rows:
        for fault in row["broken"]:
            found[fault].append(row)
    for fault, where in sorted(found.items(), key=lambda item: -len(item[1])):
        least = min(where, key=lambda row: (len(row["order"]), int(row["fault"].partition(":")[2] or 0)))
        say(f"BROKEN {fault}: {len(where)} faults\n       e.g. --events {least['events']} --order '{least['order']}' --fault {least['fault']}"
              f"\n       it met {' '.join(least['hit'] or ('nothing',))}")
    few = not rows or 2 * hit < len(rows)
    if few:
        say("BROKEN reached: no fault, or less than half of them, was met")
    say(f"{len(found) + few} kinds of broken rule" if found or few else "no rule broken")
    return 1 if found or few else 0


def explore(options):
    began, rows = time.monotonic(), []
    sets = [options.events] if options.events else ["run", "again", "chat"]
    chosen = [(events, order) for events in sets for order in {"run": RUNS, "again": AGAIN, "chat": CHATS}[events]]
    with base.new_root() as root:
        built(root)
        pool = multiprocessing.Pool(options.workers or 2 * (os.cpu_count() or 2), begin_worker)
        try:
            plain = pool.map(run, [(options.binary, root, *one, "none") for one in chosen], 1)
            rows += [row for row in plain if row["broken"]]
            jobs = [(options.binary, root, row["events"], row["order"], fault) for row in plain for fault in faults(row["log"])]
            total = len(jobs)
            random.Random(options.seed).shuffle(jobs)
            jobs = jobs[: options.limit or None]
            rows += pool.imap_unordered(run, jobs)
        finally:
            pool.terminate()
            pool.join()
    if options.out:
        with open(options.out, "w", encoding="utf-8") as file:
            file.writelines(json.dumps(row) + "\n" for row in rows)
    return report(rows, time.monotonic() - began, total)


def one_fault(options):
    begin_worker()
    with base.new_root() as root:
        built(root)
        row = run((options.binary, root, options.events or "run", options.order, options.fault), dump=options.dump)
    print(json.dumps(row, indent=1))
    return 1 if row["broken"] else 0


def self_test():
    """Each rule broken once by hand, and a clean case of each."""
    def line(kind, **more):
        return json.dumps({"id": more.pop("id", kind), "kind": kind, **more}).encode() + b"\n"

    user = line("user", origin="typed", text="hi")
    answer = line("assistant", answer={"text": "SAID one"})
    good = [{"event": "result", "exit": "ok", "text": "SAID one"}]
    bad = [{"event": "result", "exit": "cant_create", "text": "SAID one", "error": "io: cannot append to x/journal.jsonl: No space left on device"}]
    journal, other = [("write", 28, "state/sessions/x/journal.jsonl")], [("write", 28, "state/sessions/facts/y")]

    def met(events, log, lines=(user, answer), status=0, err="", hung=False, left=(), broken=()):
        play = base.Play(("text",), "good", WINDOW, True)
        play.answers, play.broken = ["SAID one"], list(broken)
        return judge_fault({"play": play, "events": events, "status": status, "err": err, "hung": hung, "left": left}, log, list(lines))

    with tempfile.TemporaryDirectory() as where:
        def holds(name, text):
            folder = tempfile.mkdtemp(dir=where)
            with open(os.path.join(folder, name), "w", encoding="utf-8") as file:
                file.write(text)
            return judge_files(folder)

        cases = [
            (None, met(good, other)),
            (None, met(bad, journal, (user,), 73)),
            (None, met([], journal, (), 73, "tongs: io: cannot create x/journal.jsonl: No space left on device")),
            ("ends: still", met([], [], hung=True)),
            ("ends: a panic", met(bad, journal, status=73, err="thread panicked at")),
            ("ends: a process", met(good, other, left=(7,))),
            ("pairs", met(good, other, broken=("pairs: a call without its result",))),
            ("named: the journal could not be written and nothing", met([{**bad[0], "error": "stopped"}], journal, status=73)),
            ("named: the journal could not be written and the run is ok", met(good, journal, err="journal.jsonl: No space left on device")),
            ("named: no result", met([], other, status=73)),
            ("answer:", met([{**bad[0], "text": ""}], journal, status=73)),
            ("true:", met(good, other, (user,))),
            (None, holds("w.txt", "x\n")),
            ("file: a file is neither", holds("w.txt", "x")),
            ("file: a half", holds(".w.txt.tongs-0", "x")),
            (None, judge_kept([user, answer[:9]], [user, answer])),
            ("kept: a whole line", judge_kept([user, answer], [user])),
            ("kept: a line of", judge_kept([user], [user, answer[:9]])),
            ("kept: a line is there twice", judge_kept([user], [user, answer, answer])),
            (None, unsaid_in("your message is not in the\nsession", ["MSG-1."])),
            ("ANSWER", unsaid_in("your message is not in the session", ["MSG-1.", "ANSWER-1."])),
            ("MSG-2", unsaid_in("your message is not in the session", ["MSG-1.", "MSG-2."])),
            ("named: the journal could not be written and nothing", met([{**bad[0], "error": "history.jsonl: No space left on device"}], journal, status=73)),
        ]
    wrong = [(wanted, found) for wanted, found in cases
             if (found if wanted is None else len(found) != 1 or not found[0].startswith(wanted))]
    log = [("mkdir", 0, "a"), ("sync", 0, "a")]
    if faults(log) != ["full:1", "once:1", "readonly:1", "once:2", "readonly:2"]:
        wrong.append(("faults", faults(log)))
    if report([], 0, 0, say=lambda _: None) != 1:
        wrong.append(("reached", "a run with no fault passes"))
    for wanted, found in wrong:
        print(f"disk: self-test: wanted {wanted}, found {found}", file=sys.stderr)
    if wrong:
        return 1
    print(f"disk: self-test: {len(cases) + 2} plants judged right")
    return 0


def main():
    parser = argparse.ArgumentParser(description="Every write of a tongs run or chat made to fail, one at a time.")
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("--events", choices=("run", "again", "chat"), help="all three without it")
    parser.add_argument("--workers", type=int, help="twice the cores")
    parser.add_argument("--limit", type=int, default=0, help="this many of the faults, drawn with --seed")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out", help="one JSON line a fault")
    parser.add_argument("--order", help="this one order, with --fault")
    parser.add_argument("--fault", default="none", help="MODE:N, the operation that fails first; none")
    parser.add_argument("--dump", help="with --order: the operations, the requests, the journal and what was shown")
    parser.add_argument("--self-test", action="store_true")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    if not options.binary or not os.access(options.binary, os.X_OK):
        parser.error("--binary PATH: a tongs binary that can be run")
    if not os.path.isdir("/proc/self"):
        parser.error("Linux only")
    mode, _, at = options.fault.partition(":")
    if options.fault != "none" and (mode not in MODES or not at.isdigit() or at == "0"):
        parser.error(f"--fault MODE:N, with one of {', '.join(MODES)}")
    return one_fault(options) if options.order else explore(options)


if __name__ == "__main__":
    sys.exit(main())
