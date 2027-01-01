#!/usr/bin/env python3
"""Every way a stop check can end, after every kind of turn, against one tongs binary, with no model. Linux, Python 3 only.

    python3 tools/explore/checks.py --binary PATH [--events one|two|modes|stop] [--workers N] [--limit N] [--seed N] [--out FILE]
    python3 tools/explore/checks.py --binary PATH --checks 'fail@any mend@w' --order 'write > text' [--mode all|edits|allow|plan] [--dump FILE]
    python3 tools/explore/checks.py --binary PATH --checks 'holdOnce@w' --order 'write > text' --how int|term|twice|timeout|kill
    python3 tools/explore/checks.py --self-test

A check is what its command does and the files that its `when` names: `w` the file that the order writes, `rs` files that it never writes.
`one` runs every check with every order of ORDERS, `two` every pair of checks, `modes` the modes that hold a command back, and `stop` stops the
run while a check is running. After each run the session goes on with `tongs run -c`, the same checks and a turn that changes nothing.

The rules, beside those of explore.py on each run (docs/config.md, "Stop checks", says what is promised):

- runs       a check runs at each end of a turn in which its file was written or a command ran, and at no other, and at most three times (once more where a job that still runs sends the model on)
- told       each round is told by one event of the right kind, with a line for each check that ran, and the result has the last one
- handed     findings go back to the model with the end of what the command printed, at most 8 KiB of it, and a clean round sends nothing
- held       a check that the mode does not let run does not run, and is told once in a run
- on         the next run goes well and runs no check, but for one that a stop cut off, which runs then; what a turn ended with is in
             its first request, whole, and asks for no fix
- reached    a run that was to be stopped in a check had come to one
- stopped    a run stopped in a check ends within STOP_S, names the stop, and leaves no process

Exit: 0 no rule broken, 1 a rule broken, 2 misuse.
"""

import argparse
import collections
import itertools
import json
import multiprocessing
import os
import random
import shutil
import sys
import tempfile
import threading
import time

import explore as base
import hooks

WINDOW = 16384
SEEN = "SEEN-AT-THE-END"
ROUNDS = 3
ASKS = "Fix what this shows"
ENDED = "tongs does not hand this back again"
NOTE_MOST = 8192 + 2048
ONCE = 'if [ "$(wc -l < runs-$0.txt)" -gt 1 ]; then exit 0; fi; '
ACTS = {
    "pass": "echo fine",
    "reads": "cat; exit 0",
    "helper": "sleep 2 & exit 0",
    "fail": f"echo {SEEN}; exit 1",
    "failErr": f"echo {SEEN} >&2; exit 2",
    "mend": ONCE + f"echo {SEEN}; exit 1",
    "big": f"seq 1 20000; echo {SEEN}; exit 1",
    "silent": "exit 3",
    "killed": f"echo {SEEN}; kill -9 $$",
    "hang": f"echo {SEEN}; sleep 25",
    "deaf": f"trap '' TERM; echo {SEEN}; sleep 25 & wait; sleep 25",
    "missing": f"echo {SEEN}; no-such-command-here",
    "holdOnce": ONCE + "sleep 25",
}
CLEAN = ("pass", "reads", "helper")
SAYS = ("fail", "failErr", "mend", "big", "killed", "hang", "deaf", "missing")
WHEN = {"w": "**/w.txt", "rs": "**/*.rs", "any": "**"}
ORDERS = ["text", "read > text", "write > text", "writeBig > text", "editNoMatch > text", "shellRan > text", "shellExit > text", "write > shellRan > text",
          "noRequired > write > text", "write > cut > text", "write > empty > text", "write > textCut > text", "write > text > read > text",
          "write > text > shellRan > text", "text > write > text", "todo > text", "shell{command,run_in_background} > text", "two > write > text"]
COMMANDS = ("shellRan", "shellExit", "shell{command,run_in_background}")


# A turn that ends with a job still running is asked for once more, and the job may have changed files since.
BACKGROUND = "shell{command,run_in_background}"
FILES = {"write": "w.txt", "writeBig": "big.txt"}


def name_of(nth, act):
    return f"c{nth}-{act}"


def config(folder, checks, mode):
    for nth, (act, _) in enumerate(checks):
        with open(os.path.join(folder, "work", f"{name_of(nth, act)}.sh"), "w", encoding="utf-8") as file:
            file.write(f"echo ran >> runs-$0.txt; {ACTS[act]}\n".replace("$0", name_of(nth, act)))
    rows = [{"name": name_of(nth, act), "command": f"sh {name_of(nth, act)}.sh", "when": WHEN[when], "timeout": 20 if act == "holdOnce" else 1}
            for nth, (act, when) in enumerate(checks)]
    held = {"permissions": {"allow": [f"shell({row['command']})" for row in rows]}} if mode == "allow" else {}
    path = os.path.join(folder, "config.json")
    with open(path, "w", encoding="utf-8") as file:
        json.dump({"stop_checks": rows, **held}, file)
    return ["--config", path]


def runs_of(folder, checks):
    return [base.lines_of(os.path.join(folder, "work", f"runs-{name_of(nth, act)}.txt")) for nth, (act, _) in enumerate(checks)]


def expected(checks, log, mode):
    """The rounds of a first run, each as the checks that are due in it and those that find something."""
    files, commanded, rounds, ran = set(), False, [], collections.Counter()
    for event in log:
        if event in FILES and mode != "plan":
            files.add(FILES[event])
        commanded = commanded or event in COMMANDS and mode == "all"
        if event not in ("text", "(text)"):
            continue
        due = [nth for nth, (_, when) in enumerate(checks) if commanded or files and when == "any" or "w.txt" in files and when == "w"]
        if not due:
            break
        ran.update(due)
        found = [nth for nth in due if not (checks[nth][0] in CLEAN or checks[nth][0] in ("mend", "holdOnce") and ran[nth] > 1)]
        rounds.append((due, found))
        if (not found or len(rounds) == ROUNDS) and BACKGROUND not in log:
            break
    return rounds


def last_text(body):
    return base.content(body["messages"][-1])


def excused(line, one, mode):
    """A model that is sent back says its last answer last, and a call that the mode refuses ends the run as refused."""
    result = next((event for event in one["events"] if event.get("event") == "result"), {})
    last = (one["play"].answers or [""])[-1]
    return line.startswith("answer: a whole") and last in result.get("text", "") or mode != "all" and line.startswith("stop: refused")


def judge_checks(checks, one, ran, mode):
    """The rules on a first run; `ran` has the runs of each check in it."""
    play, events = one["play"], one["events"]
    broken = [line for line in base.judge(play, events, one["hung"], one["status"], one["err"], one["left"]) if not excused(line, one, mode)]
    result = next((event for event in events if event.get("event") == "result"), {})
    rounds = expected(checks, play.log, mode)
    told = [event["check"] for event in events if event.get("event") == "checked"]
    held = [check for check in told if check["kind"] == "not_checked"]
    told = [check for check in told if check["kind"] != "not_checked"]
    if mode in ("edits", "plan"):
        if any(ran) or told:
            broken.append("held: a check ran that the mode does not let run")
        if sum(len(check["checks"]) for check in held) != (len(rounds[0][0]) if rounds else 0):
            broken.append("held: a check that is held is not told once")
        return broken
    if held:
        broken.append("held: a check that may run is told as not run")
    for nth, (act, when) in enumerate(checks):
        times = sum(nth in due for due, _ in rounds)
        if ran[nth] != times:
            broken.append(f"runs: {act}@{when} ran {ran[nth]} times, not {times}")
    kinds = ["clean" if not found else "failing" if nth >= ROUNDS else "returned" for nth, (_, found) in enumerate(rounds, 1)]
    if [check["kind"] for check in told] != kinds:
        broken.append(f"told: {' '.join(check['kind'] for check in told) or 'nothing'}, not {' '.join(kinds) or 'nothing'}")
    for check, (due, _) in zip(told, rounds):
        if any(not any(name_of(nth, checks[nth][0]) in line for line in check["lines"]) for nth in due):
            broken.append("told: a check that ran has no line")
    if (result.get("check") or {}).get("kind") != (kinds[-1] if kinds else None):
        broken.append("told: the result does not have the last round")
    notes = [body for body in play.bodies if ASKS in last_text(body)]
    sent = len({len(body["messages"]) for body in notes})
    if sent != kinds.count("returned"):
        broken.append(f"handed: findings went back {sent} times, not {kinds.count('returned')}")
    for body, (_, found) in zip(notes, rounds):
        note = last_text(body)
        if len(note.encode()) > NOTE_MOST * max(1, len(found)):
            broken.append("handed: a note is longer than the end of the output")
        if sum(checks[nth][0] in SAYS for nth in found) != note.count(SEEN):
            broken.append("handed: the end of a command's output is not in the note")
    return broken


def judge_next(one, ran, cut_off, returned, failing=0, says=0):
    """The rules on the run that goes on: it changed nothing, so only a check that a stop cut off may run."""
    play = one["play"]
    asked = sum(base.content(message).count(ASKS) for message in play.bodies[0]["messages"]) if play.bodies else 0
    broken = [f"on: {line}" for line in base.judge(play, one["events"], one["hung"], one["status"], one["err"], one["left"]) if not excused(line, one, "all")]
    if asked > returned:
        broken.append(f"on: the findings of an ended turn still ask for a fix, {asked} times for {returned} returns")
    ends = [base.content(message) for message in play.bodies[0]["messages"] if ENDED in base.content(message)] if play.bodies else []
    if sum(text.count(ENDED) for text in ends) != failing or sum(text.count(SEEN) for text in ends) != says * failing:
        broken.append("on: what the turn ended with is not in the next request, whole and once")
    if ran != cut_off:
        broken.append(f"on: the checks ran {ran} times, not {cut_off}")
    if play.bodies and play.prompt not in json.dumps(play.bodies[0]["messages"]):
        broken.append("on: the new message is not in the next request")
    return broken


def stop_in_a_check(play, folder, checks):
    until = time.monotonic() + base.STOP_S
    while time.monotonic() < until and not (play.over.is_set() or any(runs_of(folder, checks))):
        time.sleep(0.005)
    if not play.over.is_set():
        play.stop(0.02)


def play_order(job, folder):
    binary, named, order, mode, how = job
    checks = [tuple(check.split("@")) for check in named.split()]
    words, parts, broken = config(folder, checks, mode), [], []
    for serial in (1, 2):
        play = base.Play(tuple(order.split(" > ")) if serial == 1 else ("read", "text"), "good", WINDOW, True, how if serial == 1 else None, serial)
        play.config, play.mode = words, "edits" if mode == "allow" else mode
        if serial == 2:
            before = parts[0]["play"]
            play.last, play.last_prompt = before.last, before.last_prompt
        was, watcher = runs_of(folder, checks), None
        if how and serial == 1:
            watcher = threading.Thread(target=stop_in_a_check, args=(play, folder, checks), daemon=True)
            watcher.start()
        more = ["--timeout", "1"] if how == "timeout" and serial == 1 else []
        one = base.ran(binary, folder, play, [*(["-c"] if serial == 2 else []), play.prompt, *more])
        base.end_all(one["left"])
        if watcher:
            watcher.join()
        ran = [now - then for now, then in zip(runs_of(folder, checks), was)]
        parts.append(one)
        if serial == 2:
            back = sum(event.get("event") == "checked" and event["check"]["kind"] == "returned" for event in parts[0]["events"])
            last = [round_ for round_ in expected(checks, before.log, mode) if round_[1]][-1:] if not how else []
            failing = sum(event.get("event") == "checked" and event["check"]["kind"] == "failing" for event in parts[0]["events"])
            says = sum(checks[nth][0] in SAYS for nth in last[0][1]) if last else 0
            broken += judge_next(one, ran, [1] * len(checks) if how else [0] * len(checks), back, failing, says)
        elif how:
            one["reached"] = any(ran)
            if not any(ran):
                broken.append("reached: no check ran before the stop")
            broken += hooks.judge_stopped(one, how, any(ran))
        else:
            broken += judge_checks(checks, one, ran, mode)
    return broken, parts


def run(job, dump=None):
    _, root, *rest = job
    folder = tempfile.mkdtemp(dir=root)
    os.mkdir(os.path.join(folder, "work"))
    for name, text in (("a.txt", "alpha\n"), ("b.txt", "beta\n")):
        with open(os.path.join(folder, "work", name), "w", encoding="utf-8") as file:
            file.write(text)
    began = time.monotonic()
    broken, parts = play_order((job[0], *rest), folder)
    if dump:
        with open(dump, "w", encoding="utf-8") as file:
            json.dump([{"requests": one["play"].bodies, "events": one["events"], "stderr": one["err"], "status": one["status"]} for one in parts], file, indent=1)
    shutil.rmtree(folder, ignore_errors=True)
    rounds = sum(event.get("event") == "checked" for one in parts for event in one["events"])
    return {"checks": rest[0], "order": rest[1], "mode": rest[2], "how": rest[3], "broken": list(dict.fromkeys(broken)), "rounds": rounds,
            "seconds": round(time.monotonic() - began, 3)}


def jobs_of(events):
    acts = [act for act in ACTS if act != "holdOnce"]
    if events == "one":
        return [(f"{act}@{when}", order, "all", None) for act in acts for when in WHEN for order in ORDERS]
    if events == "two":
        return [(f"{one}@w {two}@{when}", order, "all", None) for one, two in itertools.product(acts, repeat=2) for when in ("w", "rs")
                for order in ("write > text", "shellRan > text")]
    if events == "modes":
        return [(checks, order, mode, None) for checks in ("pass@w", "fail@any", "mend@rs fail@w") for order in ORDERS for mode in ("edits", "allow", "plan")]
    return [(checks, order, "all", how) for checks in ("holdOnce@w", "holdOnce@w pass@any") for order in ("write > text", "shellRan > text", "write > text > read > text")
            for how in base.HOWS]


def report(rows, seconds, total):
    print(f"{len(rows)} of {total} orders in {seconds:.0f} s; rounds of checks: {sum(row['rounds'] for row in rows)}")
    found = collections.defaultdict(list)
    for row in rows:
        for fault in row["broken"]:
            found[fault].append(row)
    for fault, where in sorted(found.items(), key=lambda item: -len(item[1])):
        least = min(where, key=lambda row: (len(row["checks"].split()), len(row["order"])))
        how = f" --how {least['how']}" if least["how"] else ""
        print(f"BROKEN {fault}: {len(where)} orders\n       e.g. --checks '{least['checks']}' --order '{least['order']}' --mode {least['mode']}{how}")
    print(f"{len(found)} kinds of broken rule" if found else "no rule broken")
    return 1 if found else 0


def explore(options):
    chosen = [one for events in ([options.events] if options.events else ["one", "two", "modes", "stop"]) for one in jobs_of(events)]
    total, began, rows = len(chosen), time.monotonic(), []
    random.Random(options.seed).shuffle(chosen)
    chosen = chosen[: options.limit or None]
    with base.new_root() as root:
        pool = multiprocessing.Pool(options.workers or 2 * (os.cpu_count() or 2), base.begin_worker)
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
    def told(kind, name="c0-fail", nth=None):
        more = {"checks": [name]} if kind == "not_checked" else {"lines": [f"{name} exited 1"]}
        return {"event": "checked", "check": {"kind": kind, **more, **({"nth": nth} if nth else {})}}

    def met(checks, *events, ran=(1,), mode="all", notes=(), order=("write", "text"), last=None):
        play = base.Play(order, "good", WINDOW, True)
        play.log, play.answers = list(order), ["ANSWER-1."]
        play.bodies = [{"messages": [{"role": "user", "content": "x" * nth}] * (nth + 1) + [{"role": "user", "content": note}]} for nth, note in enumerate(notes)]
        result = {"event": "result", "exit": "ok", "stop": "end_turn", "text": "ANSWER-1.", "check": last or (events[-1]["check"] if events else None)}
        one = {"play": play, "events": [*events, result], "hung": False, "status": 0, "err": "", "left": []}
        return judge_checks([tuple(check.split("@")) for check in checks.split()], one, list(ran), mode)

    def after(ran=(0,), texts=(), returned=0, failing=0):
        play = base.Play(("text",), "good", WINDOW, True, None, 2)
        play.log, play.answers = ["text"], ["ANSWER-2."]
        play.bodies = [{"messages": [{"role": "user", "content": text} for text in (*texts, play.prompt)]}]
        result = {"event": "result", "exit": "ok", "stop": "end_turn", "text": "ANSWER-2."}
        return judge_next({"play": play, "events": [result], "hung": False, "status": 0, "err": "", "left": []}, list(ran), [0], returned, failing, 1)

    clean = told("clean", "c0-pass")
    thrice = [told("returned", nth=1), told("returned", nth=2), told("failing")]
    notes, long = (f"{ASKS} {SEEN}",) * 2, ("write", "text", "text", "text")
    cases = [
        (None, met("pass@w", clean)),
        (None, met("pass@rs", ran=(0,))),
        ("runs: pass@w ran 2", met("pass@w", clean, ran=(2,))),
        ("runs: pass@rs ran 1", met("pass@rs", clean)),
        ("told: nothing, not clean", met("pass@w")),
        ("told: a check that ran has no line", met("pass@w", told("clean", "c9"))),
        ("told: the result", met("pass@w", clean, last={"kind": "failing"})),
        (None, met("fail@w", *thrice, ran=(3,), notes=notes, order=long)),
        ("handed: findings went back 1 times", met("fail@w", *thrice, ran=(3,), notes=notes[:1], order=long)),
        ("handed: the end of a command", met("fail@w", *thrice, ran=(3,), notes=(ASKS,) * 2, order=long)),
        ("handed: a note is longer", met("fail@w", *thrice, ran=(3,), notes=(notes[0] + "x" * 20000, notes[1]), order=long)),
        (None, met("fail@w", told("not_checked"), ran=(0,), mode="edits")),
        ("held: a check ran", met("fail@w", told("not_checked"), mode="edits")),
        ("held: a check that is held", met("fail@w", ran=(0,), mode="edits")),
        ("held: a check that may run", met("pass@w", told("not_checked", "c0-pass"), clean)),
        (None, after()),
        ("on: the checks ran", after(ran=(1,))),
        (None, after(texts=(ASKS,), returned=1)),
        (None, after(texts=(f"{SEEN} {ENDED}",), failing=1)),
        ("on: what the turn ended with", after(failing=1)),
        ("on: what the turn ended with", after(texts=(ENDED,), failing=1)),
        ("on: what the turn ended with", after(texts=(f"{SEEN} {ENDED}",) * 2, failing=1)),
        ("on: the findings of an ended turn", after(texts=(ASKS, ASKS), returned=1)),
    ]
    wrong = [(want, found) for want, found in cases if (found if want is None else not any(line.startswith(want) for line in found))]
    for want, found in wrong:
        print(f"self-test: wanted {want}, found {found}", file=sys.stderr)
    print(f"checks: self-test, {len(cases)} cases" + (f", {len(wrong)} wrong" if wrong else ""))
    return 1 if wrong else 0


def main():
    parser = argparse.ArgumentParser(description="Every way a stop check can end against one tongs binary.")
    parser.add_argument("--binary")
    parser.add_argument("--events", choices=["one", "two", "modes", "stop"])
    parser.add_argument("--checks", default="fail@any")
    parser.add_argument("--order")
    parser.add_argument("--mode", choices=["all", "edits", "allow", "plan"], default="all")
    parser.add_argument("--how", choices=list(base.HOWS))
    parser.add_argument("--dump")
    parser.add_argument("--workers", type=int)
    parser.add_argument("--limit", type=int)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out")
    parser.add_argument("--self-test", action="store_true")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    if not options.binary or not os.access(options.binary, os.X_OK):
        parser.error("--binary PATH: a tongs binary that can be run")
    if not os.path.isdir("/proc/self"):
        parser.error("Linux only")
    options.binary = os.path.abspath(options.binary)
    if not options.order:
        return explore(options)
    base.begin_worker()
    with base.new_root() as root:
        row = run((options.binary, root, options.checks, options.order, options.mode, options.how), options.dump)
    print(json.dumps(row, indent=1))
    return 1 if row["broken"] else 0


if __name__ == "__main__":
    sys.exit(main())
