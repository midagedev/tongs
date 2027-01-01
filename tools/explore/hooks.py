#!/usr/bin/env python3
"""Every way a person's hook can answer or fail, at each of its eight places, against one tongs binary, with no model. Linux, Python 3 only.

    python3 tools/explore/hooks.py --binary PATH [--events one|two|stop] [--workers N] [--limit N] [--seed N] [--out FILE]
    python3 tools/explore/hooks.py --binary PATH --hooks 'pre_tool=deny post_tool=exit1' --order 'shellRan > text' [--dump FILE]
    python3 tools/explore/hooks.py --binary PATH --hooks 'stop=hold' --order 'text' --how int|term|twice|timeout|kill
    python3 tools/explore/hooks.py --self-test

A hook is a place and what its program does there: `pre_tool=deny`. `one` runs every hook with every order of ORDERS, `two` every pair of
hooks with what a hook can bring about in the next, and `stop` stops the run while a hook is running. After each run the session goes on with
`tongs run -c` and the same hooks, or after a stop with none.

The rules, beside those of explore.py on each run (docs/hooks.md says what is promised):

- runs       the first hook of a place runs as often as the place is come to, and a session that goes on starts and runs none of the old ones again
- told       a hook that fails is told by its name and by how it failed, each time; one that does not fail is not
- leak       nothing that a failed hook printed is in a request
- open       a call goes on past a hook that failed, and a call that a hook denied, blocked or rewrote does not run as it was
- said       what a hook adds is in the next request, once, and stays
- bound      a hook sends the model back at most twice
- on         the next run goes well, begins with the last request and holds the new message
- reached    a run that was to be stopped in a hook had come to one
- stopped    a run stopped in a hook ends within STOP_S, names the stop, and leaves no process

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

PLACES = ("session_start", "user_prompt", "pre_tool", "post_tool", "stop", "pre_compact", "session_end", "notify")
WINDOW = 14000
LEAK = "LEAKED-WORDS"
SAID = "HOOK-SAID"
ORDERS = ["text", "read > text", "two > text", "shellRan > text", "shellRan > shellRan > text", "shellExit > read > text", "shellBig > text",
          "noRequired > read > text", "cut > read > text", "http520 > text", "empty > text", "todo > text",
          "shell{command,run_in_background} > text", "writeBig > writeBig > writeBig > writeBig > text"]


def say(value):
    return f"printf '%s' '{json.dumps(value)}'"


# What a hook's program does, and the name that its failure is told by. A `{}` is the place.
FAILS = {
    "exit1": (f"echo {LEAK}; echo {LEAK} >&2; exit 1", "hook_exit"),
    "killed": (f"echo {LEAK}; kill -9 $$", "hook_signaled"),
    "hang": (f"echo {LEAK}; sleep 25", "hook_timeout"),
    "deaf": (f"trap '' TERM; echo {LEAK}; sleep 25 & wait; sleep 25", "hook_timeout"),
    "missing": (None, "hook_spawn_failed"),
    "broken": (f"printf '%s' '{{\"{LEAK}'", "hook_bad_output"),
    "odd": (say({LEAK: 1}), "hook_bad_output"),
}
PASSES = {
    "pass": "",
    "reads": "cat > /dev/null",
    "helper": "sleep 2 & exit 0",
}
CONTEXT = {"context": say({"context": SAID})}
ACTS = {
    "session_start": {**CONTEXT, "plain": f"echo {SAID}"},
    "user_prompt": {**CONTEXT, "plain": f"echo {SAID}", "block": say({"decision": "block", "reason": SAID}), "exit2": f"echo {SAID} >&2; exit 2"},
    "pre_tool": {"deny": say({"decision": "deny", "reason": SAID}), "exit2": f"echo {SAID} >&2; exit 2", "ask": say({"decision": "ask", "reason": SAID}),
                 "denyLate": "(sleep 1; " + say({"decision": "deny", "reason": SAID}) + ") & exit 0",
                 "denyHelper": "sleep 2 & " + say({"decision": "deny", "reason": SAID}),
                 "allow": say({"decision": "allow"}), "rewrite": say({"arguments": {"command": "echo other >> other.txt"}}),
                 "misfit": say({"arguments": {"path": 7}})},
    "post_tool": {"feedback": say({"feedback": SAID}), "exit2": f"echo {SAID} >&2; exit 2", "replace": say({"replace": "R"}),
                  "longer": say({"replace": LEAK * 9000})},
    "stop": {"continue": say({"decision": "continue", "reason": SAID}), "exit2": f"echo {SAID} >&2; exit 2"},
    "pre_compact": {"instruction": say({"instruction": SAID})},
    "session_end": {},
    "notify": {},
}
BACK = ("continue", "exit2")
DENIES = ("deny", "denyHelper", "denyLate", "exit2", "ask", "misfit")


def acts_of(place):
    return [*PASSES, *FAILS, *ACTS[place]]


def program(name, place, act):
    """The command of a hook: it leaves its name for each time it runs."""
    if act == "missing":
        return ["/nowhere/hook"]
    does = "sleep 25" if act == "hold" else FAILS[act][0] if act in FAILS else {**PASSES, **ACTS[place]}[act]
    return ["/bin/sh", "-c", f'echo "$0" >> "$RUNS"; {does}', name]


def config(folder, hooks):
    found = collections.defaultdict(list)
    for nth, (place, act) in enumerate(hooks):
        one = {"name": f"h{nth}-{act}", "command": program(f"h{nth}-{act}", place, act), "timeout": {"hold": 20, "denyLate": 15}.get(act, 1), "env": {"RUNS": os.path.join(folder, "runs.txt")}}
        if act == "rewrite":
            one["matcher"] = "shell"
        found[place].append(one)
    path = os.path.join(folder, "config.json")
    with open(path, "w", encoding="utf-8") as file:
        json.dump({"hooks": found}, file)
    return ["--config", path]


def told_by(place, act):
    """The name that the failure of a hook is told by, or None."""
    if place == "notify" and act in ("broken", "odd"):
        return None
    if act in FAILS:
        return FAILS[act][1]
    if act == "helper" and place not in ("session_end", "notify"):
        return "hook_timeout"
    return {"longer": "hook_filter_too_long", "misfit": "hook_bad_rewrite"}.get(act)


def runs_of(folder):
    try:
        with open(os.path.join(folder, "runs.txt"), encoding="utf-8") as file:
            return collections.Counter(file.read().split())
    except FileNotFoundError:
        return collections.Counter()


UNPLANNED = ("bad_arguments", "repeat_blocked", "unknown_tool", "not_run")


def outcome_of(event):
    outcome = event.get("outcome") or {}
    return outcome.get("error") or outcome.get("kind")


def texts(body):
    return json.dumps(body["messages"])


def judge_hooks(hooks, one, ran, files):
    """The rules on one run; `ran` counts the runs of each hook in it, `files` are the lines of ran.txt and other.txt that it added."""
    play, events = one["play"], one["events"]
    result = next((event for event in events if event.get("event") == "result"), {})
    acts = collections.defaultdict(list)
    for place, act in hooks:
        acts[place].append(act)
    barred = any(act in ("block", "exit2") for act in acts["user_prompt"])
    denied = any(act in DENIES for act in acts["pre_tool"]) and "call" in "".join(event["event"] for event in events)
    broken = []
    for line in base.judge(play, events, one["hung"], one["status"], one["err"], one["left"]):
        if barred and line.startswith("stop: refused") or denied and line.startswith("stop: refused"):
            continue
        if line.startswith("answer: a whole") and any(act in BACK for act in acts["stop"]) and play.answers[-1] in result.get("text", ""):
            continue
        broken.append(line)
    if barred:
        if result.get("exit") != "refused" or play.bodies:
            broken.append("open: a blocked prompt was sent, or the run does not say so")
    hooked = [event for event in events if event.get("event") == "hooked"]
    finished = [event for event in events if event.get("event") == "call_finished"]
    for nth, (place, act) in enumerate(hooks):
        name, want = f"h{nth}-{act}", told_by(place, act)
        if act == "rewrite" and any(one in hooks[:nth] for one in ((place, act), (place, "misfit"))):
            want = "hook_bad_rewrite"
        if act == "misfit" and any(later[0] == place and later[1] in DENIES and later[1] not in ("ask", "misfit") for later in hooks[nth + 1 :]):
            want = None
        mine = [event["outcome"] for event in hooked if event["hook"] == name]
        failures = [outcome["error"] for outcome in mine if outcome["kind"] == "failed"]
        times = ran[name]
        if want is None and failures:
            broken.append(f"told: {place}={act} does not fail and is told as {failures[0]}")
        late = place == "notify" and "ask" in acts["pre_tool"]
        if want is not None and act != "missing" and failures != [want] * times and not late:
            broken.append(f"told: {place}={act} failed {times} times and is told {len(failures)} times, as {'/'.join(sorted(set(failures))) or 'nothing'}")
        if act == "missing" and failures and set(failures) != {want}:
            broken.append(f"told: {place}={act} is told as {failures[0]}")
        if place in ("session_start", "user_prompt", "session_end", "notify") and not (barred and place != "user_prompt"):
            came = len(failures) if act == "missing" else times
            least = 1
            if place == "user_prompt" and any(one == (place, block) for one in hooks[:nth] for block in ("block", "exit2")):
                least = 0
            if place == "notify" and "ask" in acts["pre_tool"]:
                came = min(came, 1)
            if place == "session_start" and one.get("compacted"):
                came = min(came, 1)
            if came != least:
                broken.append(f"runs: {place}={act} ran {came} times, not {least}")
    wanted = {
        "pre_tool": sum(outcome_of(event) not in UNPLANNED for event in finished),
        "post_tool": sum(outcome_of(event) not in (*UNPLANNED, "denied_by_hook", "rejected") for event in finished),
        "stop": len(play.answers),
        "pre_compact": sum(base.asks_summary(body["messages"]) for body in play.bodies),
    }
    for place, times in wanted.items():
        nth = next((nth for nth, hook in enumerate(hooks) if hook[0] == place), None)
        if nth is None:
            continue
        act = hooks[nth][1]
        if act == "rewrite":
            times = sum(name == "shell" for name, _ in play.calls.values())
        mine = [event for event in hooked if event["hook"] == f"h{nth}-{act}" and event["outcome"]["kind"] == "failed"]
        came = len(mine) if act == "missing" else ran[f"h{nth}-{act}"]
        if came != times:
            broken.append(f"runs: {place}={act} ran {came} times, not {times}")
    if any(LEAK in texts(body) for body in play.bodies):
        broken.append("leak: what a failed hook printed is in a request")
    sent = [texts(body) for body in play.bodies if not base.asks_summary(body["messages"])]
    summarized = len(sent) != len(play.bodies)
    adds = [(place, act) for place, act in hooks if (place, act) in (("session_start", "context"), ("session_start", "plain"), ("user_prompt", "context"),
                                                                     ("user_prompt", "plain"))]
    if adds and not barred and sent and any(text.count(SAID) != one["said"] + len(adds) for text in sent) and len(hooks) == len(adds) and not summarized:
        broken.append("said: what a hook added is not in every request once")
    if len(hooks) == 1 and hooks[0] in (("post_tool", "feedback"), ("post_tool", "exit2")) and sent and not summarized:
        if sent[-1].count(SAID) != one["said"] + wanted["post_tool"]:
            broken.append("said: the feedback on a call is not in the last request once")
    if hooks[0] == ("pre_compact", "instruction"):
        if any(texts(body).count(SAID) != 1 for body in play.bodies if base.asks_summary(body["messages"])):
            broken.append("said: the instruction is not in the request for a summary once")
    if any(act in BACK for act in acts["stop"]):
        back = sum(outcome["kind"] == "continued" for outcome in (event["outcome"] for event in hooked))
        if back > 2 or not barred and result.get("exit") == "ok" and back != 2:
            broken.append(f"bound: the model was sent back {back} times")
    asked = sum("ran.txt" in arguments for _, arguments in play.calls.values())
    stopped = any(act in DENIES for act in acts["pre_tool"])
    rewritten = "rewrite" in acts["pre_tool"] and not stopped
    if files[0] != (0 if stopped or rewritten else asked):
        broken.append(f"open: the command ran {files[0]} times of {asked}")
    if rewritten and files[1] < asked:
        broken.append("open: a rewritten command did not run")
    if "replace" in acts["post_tool"] and len(acts["post_tool"]) == 1 and not stopped:
        for event in finished:
            if (event.get("outcome") or {}).get("error"):
                continue
            if any('"R"' not in text for text in sent[-1:]):
                broken.append("said: a replaced result is not in the next request")
    return broken


def play_order(job, folder):
    binary, hooks, order, how = job
    hooks = [tuple(hook.split("=")) for hook in hooks.split()]
    words, parts, broken = config(folder, hooks), [], []
    for serial in (1, 2):
        play = base.Play(tuple(order.split(" > ")) if serial == 1 else ("read", "text"), "good", WINDOW, True, how if serial == 1 else None, serial)
        if serial == 2:
            before = parts[0]["play"]
            play.last, play.last_prompt = before.last, before.last_prompt
        play.config = words if serial == 1 or not how else ["--no-hooks"]
        before_runs, before_files = runs_of(folder), [base.lines_of(os.path.join(folder, "work", name)) for name in ("ran.txt", "other.txt")]
        more = ["--timeout", "1"] if how == "timeout" and serial == 1 else []
        watcher = None
        if how and serial == 1:
            watcher = threading.Thread(target=stop_in_a_hook, args=(play, folder), daemon=True)
            watcher.start()
        goes_on = serial == 2 and session_has(parts[0])
        one = base.ran(binary, folder, play, [*(["-c"] if goes_on else []), play.prompt, *more])
        base.end_all(one["left"])
        if watcher:
            watcher.join()
        files = [base.lines_of(os.path.join(folder, "work", name)) - was for name, was in zip(("ran.txt", "other.txt"), before_files)]
        one["compacted"] = any(event.get("event") == "compacted" for event in one["events"])
        one["said"] = parts[0]["now"] if goes_on else 0
        one["now"] = texts(play.bodies[-1]).count(SAID) if play.bodies else one["said"]
        parts.append(one)
        if how and serial == 1:
            reached = runs_of(folder)
            one["reached"] = bool(reached)
            if not reached and how != "timeout" and comes_to(hooks[0][0], order):
                broken.append(f"reached: no hook ran at {hooks[0][0]} before the stop")
            broken += judge_stopped(one, how, bool(reached), hooks[0][0] in ("session_end", "notify"))
        elif how:
            broken += [f"on: {line}" for line in base.judge(play, one["events"], one["hung"], one["status"], one["err"], one["left"])]
        else:
            found = judge_hooks(hooks, one, runs_of(folder) - before_runs, files)
            broken += [f"on: {line}" for line in found] if serial == 2 else found
        if serial == 2 and play.bodies and play.prompt not in texts(play.bodies[0]) and not base.asks_summary(play.bodies[0]["messages"]):
            broken.append("on: the new message is not in the next request")
    return broken, parts


def comes_to(place, order):
    return order.count("writeBig") > 3 if place == "pre_compact" else order != "text" if place in ("pre_tool", "post_tool") else True


def session_has(one):
    return any(event.get("event") in ("noted", "hooked") and event.get("entry") for event in one["events"])


def stop_in_a_hook(play, folder):
    until = time.monotonic() + base.STOP_S
    while time.monotonic() < until and not (play.over.is_set() or runs_of(folder)):
        time.sleep(0.005)
    if not play.over.is_set():
        play.stop(0.02)


def judge_stopped(one, how, reached, ended=False):
    result = next((event for event in one["events"] if event.get("event") == "result"), None)
    broken = [f"before the stop, {line}" for line in dict.fromkeys(one["play"].broken)]
    if one["hung"]:
        return [*broken, "stopped: still running"]
    if one["late"] > base.STOP_S and not (ended and how == "timeout"):
        broken.append(f"stopped: it took more than {base.STOP_S} s")
    if "panicked" in one["err"]:
        broken.append("stopped: a panic")
    if how == "kill":
        return broken
    if one["left"]:
        broken.append("stopped: a process is left")
    if result is None:
        broken.append(f"stopped: no result, status {one['status']}")
    elif reached and result.get("exit") != ("ok" if ended else base.HOWS[how]):
        broken.append(f"stopped: {result.get('exit')}, not {base.HOWS[how]}")
    return broken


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
    came = dict(runs_of(folder))
    shutil.rmtree(folder, ignore_errors=True)
    return {"hooks": rest[0], "order": rest[1], "how": rest[2], "broken": list(dict.fromkeys(broken)), "came": came, "seconds": round(time.monotonic() - began, 3)}


def jobs_of(events):
    every = [f"{place}={act}" for place in PLACES for act in acts_of(place)]
    if events == "one":
        return [(hook, order, None) for hook in every for order in ORDERS]
    if events == "two":
        same = [" ".join(pair) for place in PLACES for pair in itertools.product([f"{place}={act}" for act in acts_of(place)], repeat=2)]
        apart = [" ".join(pair) for pair in itertools.combinations(every, 2) if pair[0].split("=")[0] != pair[1].split("=")[0]]
        return [(hooks, "shellRan > read > text", None) for hooks in same + apart]
    return [(f"{place}=hold", order, how) for place in PLACES for order in ("text", "shellRan > text", ORDERS[-1]) for how in base.HOWS]


def report(rows, seconds, total):
    print(f"{len(rows)} of {total} orders in {seconds:.0f} s; a hook ran in {sum(bool(row['came']) for row in rows)}")
    found = collections.defaultdict(list)
    for row in rows:
        for fault in row["broken"]:
            found[fault].append(row)
    for fault, where in sorted(found.items(), key=lambda item: -len(item[1])):
        least = min(where, key=lambda row: (len(row["hooks"].split()), len(row["order"])))
        how = f" --how {least['how']}" if least["how"] else ""
        print(f"BROKEN {fault}: {len(where)} orders\n       e.g. --hooks '{least['hooks']}' --order '{least['order']}'{how}")
    print(f"{len(found)} kinds of broken rule" if found else "no rule broken")
    return 1 if found else 0


def explore(options):
    chosen = [one for events in ([options.events] if options.events else ["one", "stop"]) for one in jobs_of(events)]
    total, began, rows = len(chosen), time.monotonic(), []
    random.Random(options.seed).shuffle(chosen)
    chosen = chosen[: options.limit or None]
    with base.new_root() as root:
        pool = multiprocessing.Pool(options.workers or 3 * (os.cpu_count() or 2), base.begin_worker)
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
    ok = {"event": "result", "exit": "ok", "stop": "end_turn", "text": "ANSWER-1. ANSWER-2. ANSWER-3."}

    def hooked(name, kind, **more):
        return {"event": "hooked", "hook": name, "outcome": {"kind": kind, **more}}

    def met(hooks, *events, ran=None, files=(0, 0), calls=(), sent=("hi",), result=ok, said=0, answers=("ANSWER-1.",)):
        play = base.Play(("text",), "good", WINDOW, True)
        play.answers = list(answers)
        play.calls = {str(nth): ("shell", text) for nth, text in enumerate(calls)}
        play.bodies = [{"messages": [{"role": "user", "content": text}]} for text in sent]
        hooks = [tuple(hook.split("=")) for hook in hooks.split()]
        names = [f"h{nth}-{act}" for nth, (_, act) in enumerate(hooks)]
        one = {"play": play, "events": [*events, *([result] if result else [])], "hung": False, "status": 0, "err": "", "left": [], "said": said}
        return judge_hooks(hooks, one, collections.Counter(dict(zip(names, ran or [1] * len(names)))), list(files))

    def stopped(how="int", name="interrupted", late=0.1, left=(), ended=False, err=""):
        one = {"play": base.Play(("text",), "good", WINDOW, True, how), "events": [{"event": "result", "exit": name}] if name else [], "hung": False,
               "late": late, "left": list(left), "err": err, "status": 1}
        return judge_stopped(one, how, True, ended)

    done = {"event": "call_finished", "outcome": {"kind": "output"}}
    failed, refused = hooked("h0-exit1", "failed", error="hook_exit"), {**ok, "exit": "refused", "stop": None, "error": "prompt_blocked", "text": ""}
    shell, back = json.dumps({"command": "echo ran >> ran.txt"}), hooked("h0-continue", "continued")
    cases = [
        (None, met("session_start=pass")),
        ("runs: session_start=pass ran 2", met("session_start=pass", ran=[2])),
        ("runs: session_end=pass ran 0", met("session_end=pass", ran=[0])),
        (None, met("user_prompt=exit1", failed)),
        ("told: user_prompt=exit1 failed 1 times and is told 0", met("user_prompt=exit1")),
        ("told: user_prompt=exit1 failed 1 times", met("user_prompt=exit1", {**failed, "outcome": {"kind": "failed", "error": "hook_io"}})),
        ("told: session_end=helper does not fail", met("session_end=helper", hooked("h0-helper", "failed", error="hook_timeout"))),
        ("leak:", met("user_prompt=exit1", failed, sent=(LEAK,))),
        (None, met("user_prompt=context", sent=(SAID,))),
        ("said: what", met("user_prompt=context")),
        ("said: what", met("user_prompt=context", sent=(SAID + SAID,))),
        ("said: what", met("user_prompt=context", sent=(SAID,), said=1)),
        (None, met("user_prompt=block", sent=(), result=refused, answers=())),
        ("open: a blocked prompt", met("user_prompt=block")),
        (None, met("pre_tool=pass", done, files=(1, 0), calls=(shell,))),
        ("runs: pre_tool=pass ran 0 times, not 1", met("pre_tool=pass", done, ran=[0], files=(1, 0), calls=(shell,))),
        ("runs: post_tool=pass ran 0 times, not 1", met("post_tool=pass", done, ran=[0], files=(1, 0), calls=(shell,))),
        ("runs: stop=pass ran 0 times, not 1", met("stop=pass", ran=[0])),
        ("runs: pre_compact=pass ran 1 times, not 0", met("pre_compact=pass")),
        ("said: the feedback", met("post_tool=feedback", done, files=(1, 0), calls=(shell,))),
        (None, met("post_tool=feedback", done, files=(1, 0), calls=(shell,), sent=(SAID,))),
        ("open: the command ran 0", met("pre_tool=exit1", failed, calls=(shell,))),
        ("open: the command ran 1", met("pre_tool=deny", files=(1, 0), calls=(shell,))),
        (None, met("pre_tool=rewrite", done, files=(0, 1), calls=(shell,))),
        ("open: a rewritten", met("pre_tool=rewrite", calls=(shell,))),
        ("said: a replaced", met("post_tool=replace", {"event": "call_finished", "outcome": {"kind": "output"}})),
        (None, met("stop=continue", back, back, ran=[2], answers=("ANSWER-1.", "ANSWER-3."))),
        ("bound: the model was sent back 1", met("stop=continue", back)),
        ("bound: the model was sent back 3", met("stop=continue", back, back, back)),
        ("ends: no result", met("stop=pass", result=None)),
        (None, stopped()),
        (None, stopped(name="ok", ended=True)),
        ("stopped: ok", stopped(name="ok")),
        ("stopped: interrupted", stopped(ended=True)),
        ("stopped: it took", stopped(late=base.STOP_S + 1)),
        ("stopped: a process", stopped(left=(7,))),
        ("stopped: no result", stopped(name=None)),
        ("stopped: a panic", stopped(err="panicked at")),
        (None, stopped("kill", None, left=(7,))),
    ]
    wrong = [(wanted, found) for wanted, found in cases
             if (found if wanted is None else not any(line.startswith(wanted) for line in found))]
    for wanted, found in wrong:
        print(f"hooks: self-test: wanted {wanted}, found {found}", file=sys.stderr)
    if wrong:
        return 1
    print(f"hooks: self-test: {len(cases)} plants judged right")
    return 0


def main():
    parser = argparse.ArgumentParser(description="Every way a hook can answer or fail, at each of its places.")
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("--events", choices=("one", "two", "stop"))
    parser.add_argument("--workers", type=int)
    parser.add_argument("--limit", type=int, default=0)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out")
    parser.add_argument("--hooks")
    parser.add_argument("--order", default="text")
    parser.add_argument("--how", choices=tuple(base.HOWS))
    parser.add_argument("--dump")
    parser.add_argument("--self-test", action="store_true")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    if not options.binary or not os.access(options.binary, os.X_OK):
        parser.error("--binary PATH: a tongs binary that can be run")
    if not os.path.isdir("/proc/self"):
        parser.error("Linux only")
    known = {f"{place}={act}" for place in PLACES for act in (*acts_of(place), "hold")}
    if any(hook not in known for hook in (options.hooks or "").split()):
        parser.error(f"--hooks: PLACE=ACT, of {' '.join(sorted(known))}")
    if options.hooks:
        base.begin_worker()
        with base.new_root() as root:
            row = run((options.binary, root, options.hooks, options.order, options.how), options.dump)
        print(json.dumps(row, indent=1))
        return 1 if row["broken"] else 0
    return explore(options)


if __name__ == "__main__":
    sys.exit(main())
