#!/usr/bin/env python3
"""Every short order of model and server events against one tongs binary, with no model. Linux, Python 3 only.

    python3 tools/explore/explore.py --binary PATH [--events core|all|window] [--depth N] [--no-cached] [--limit N]
                                     [--seed N] [--workers N] [--out FILE]
    python3 tools/explore/explore.py --binary PATH --order 'cut > shell > text' [--summary good|call|empty|cut] [--dump FILE]
    python3 tools/explore/explore.py --self-test

A scripted server plays the model. An order such as `cut > callCut > read` says what each request in turn is answered
with; when it is used up the model answers well, so a run that can go on ends with an answer. `tongs run PROMPT --json`
runs once an order in a new folder, and the rules below judge what it did. docs/explore.md says what the events are,
where they come from and what a clean run does not show.

The rules:

- ends       the run ends by itself, in a bounded number of requests, with a `result` and no panic
- answer     every whole answer the model gave is in the result's text once, no dropped half is, and `ok` has one
- stop       the result is `ok`; another end is allowed only where the order holds what causes it (ALLOWED_ENDS)
- arguments  a call that fits the tool's schema is not refused as `bad_arguments`, but for refused_by_design()
- pairs      in every request each call has one result and each result a call
- extends    a request begins with the one before it, unless a summary came between
- objects    the arguments of every past call are a JSON object
- processes  no process is left in the work folder, unless the order asked to keep one

Exit: 0 no rule broken, 1 a rule broken (the shortest order for each is printed), 2 misuse.
"""

import argparse
import collections
import itertools
import json
import multiprocessing
import os
import random
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HANG_S = 60
RETRIES = 5
HALF = "Half of a sen"
SPARE_REQUESTS = 14
WINDOW = {"core": 16384, "all": 16384, "window": 14000}
DEPTH = {"core": 2, "all": 1, "window": 4}
SUMMARIES = ("good", "call", "empty", "cut")
SUMMARY_ASKS = ("Summarize the conversation", "Answer with the summary as text")
LINES = "".join(f"line of text number {n} in the file that is being written\n" for n in range(230))


def call(name, arguments):
    return ("calls", [(name, json.dumps(arguments))])


SHELL = {"command": "echo hi", "cwd": ".", "timeout_s": 5, "run_in_background": True, "keep": True, "stop": "all"}


def shell_events():
    """`shell` with every subset of its optional arguments."""
    events = {}
    for size in range(len(SHELL) + 1):
        for names in itertools.combinations(SHELL, size):
            arguments = {name: SHELL[name] for name in names}
            if "run_in_background" in arguments and "command" in arguments:
                arguments["command"] = "sleep 25"
            events["shell{" + ",".join(names) + "}"] = call("shell", arguments)
    return events


EVENTS = {
    "text": ("text",),
    "empty": ("empty",),
    "thought": ("thought",),
    "textCut": ("textCut",),
    "thoughtFill": ("thoughtFill",),
    "callCut": ("callCut",),
    "read": call("read", {"path": "a.txt"}),
    "readMissing": call("read", {"path": "nope.txt"}),
    "list": call("list", {}),
    "grep": call("grep", {"pattern": "alpha"}),
    "grepBad": call("grep", {"pattern": "("}),
    "write": call("write", {"path": "w.txt", "content": "x\n"}),
    "writeMid": call("write", {"path": "mid.txt", "content": LINES[:5200]}),
    "writeBig": call("write", {"path": "big.txt", "content": LINES}),
    "editNoMatch": call("edit", {"path": "a.txt", "old_text": "zzz", "new_text": "y"}),
    "todo": call("todo", {"items": [{"text": "one", "state": "doing"}]}),
    "todoLong": call("todo", {"items": [{"text": "x" * 150}]}),
    "remember": call("remember", {"text": "a fact"}),
    "two": ("calls", [("read", '{"path": "a.txt"}'), ("read", '{"path": "b.txt"}')]),
    "notJson": ("calls", [("shell", '{"command": "echo')]),
    "noRequired": call("read", {}),
    "extraKey": call("shell", {"command": "true", "timeout": 5}),
    "unknownTool": call("stop", {"stop": "1"}),
    "shell": call("shell", {"command": "echo hi"}),
    "shellExit": call("shell", {"command": "exit 3"}),
    "shellBig": call("shell", {"command": "seq 1 9000"}),
    "shellAmp": call("shell", {"command": "sleep 25 & echo started"}),
    "shellShort": call("shell", {"command": "sleep 0.15", "run_in_background": True}),
    "http429": ("http", 429),
    "http500": ("http", 500),
    "http520": ("http", 520),
    "cut": ("cut",),
    "overloaded": ("overloaded",),
    **shell_events(),
}
CORE = (
    "text empty thought textCut thoughtFill callCut read readMissing writeBig two notJson noRequired unknownTool "
    "shell shellExit shellBig shellAmp shellShort todoLong shell{command,run_in_background} "
    "shell{command,run_in_background,keep} shell{command,keep} shell{command,stop} shell{stop} http520 cut overloaded"
).split()
NO_TEXT = "empty thought thoughtFill".split()
STEPS_THAT_FILL = "writeBig shellBig writeMid text".split()


def refused_by_design(tool, arguments):
    """docs/design.md §7.5: `shell` needs a command or a stop, and only a job started in the background is kept."""
    if tool != "shell":
        return False
    has = arguments.__contains__
    return (not has("command") and not has("stop")) or (has("command") and has("keep") and not has("run_in_background"))


def is_slip(event):
    if event in ("notJson", "noRequired", "extraKey", "unknownTool"):
        return True
    kind = EVENTS[event]
    return kind[0] == "calls" and any(refused_by_design(tool, parsed(text) or {}) for tool, text in kind[1])


def is_retried(event):
    return event in ("http429", "http520", "cut", "overloaded")


def in_a_row(order, what):
    """The longest run of events that are `what`; a failure that is asked again does not break it."""
    longest = now = 0
    for event in order:
        now = now + 1 if what(event) else now if is_retried(event) else 0
        longest = max(longest, now)
    return longest


def count(order, *events):
    return sum(event in events for event in order)


# (exit, stop, how the error begins, what the order must hold for this end to be right)
ALLOWED_ENDS = (
    ("incomplete", "slip_limit", "", lambda order, summary: in_a_row(order, is_slip) >= 2),
    ("incomplete", "end_turn", "", lambda order, summary: count(order, *NO_TEXT) >= 2),
    ("incomplete", "length", "", lambda order, summary: count(order, "thoughtFill", "textCut", "callCut") >= 3
     or ("thoughtFill" in order and count(order, *NO_TEXT) >= 2)),
    ("incomplete", "repeat_limit", "", lambda order, summary: max(collections.Counter(order).values()) >= 3),
    ("try_again", "failed", "http: the server answered 500", lambda order, summary: "http500" in order),
    ("try_again", "failed", "engine_unavailable", lambda order, summary: in_a_row(order, is_retried) > RETRIES),
    ("bad_script", "failed", "context_full", lambda order, summary: summary == "empty" and count(order, *STEPS_THAT_FILL[:3]) >= 2),
)


def parsed(text):
    try:
        value = json.loads(text)
    except (TypeError, ValueError):
        return None
    return value if isinstance(value, dict) else None


def fits(schema, arguments):
    types = {"string": str, "integer": int, "boolean": bool, "array": list, "object": dict}
    properties = schema.get("properties", {})
    return all(name in arguments for name in schema.get("required", [])) and all(
        name in properties and isinstance(value, types.get(properties[name].get("type"), object))
        for name, value in arguments.items()
    )


def tokens(value):
    return len(json.dumps(value, ensure_ascii=False).encode()) // 4


def content(message):
    text = message.get("content") or ""
    return text if isinstance(text, str) else " ".join(part.get("text", "") for part in text)


def asks_summary(messages):
    return bool(messages) and any(ask in content(messages[-1]) for ask in SUMMARY_ASKS)


class Play:
    """One order: what is left of it, and what the server saw."""

    def __init__(self, order, summary, window, cached):
        self.order, self.summary, self.window, self.cached = tuple(order), summary, window, cached
        self.lock = threading.Lock()
        self.next = self.requests = self.summaries = self.last_prompt = 0
        self.last = None
        self.answers, self.log, self.bodies = [], [], []
        self.calls, self.tools, self.broken = {}, {}, []

    def see(self, body, is_summary):
        self.bodies.append(body)
        for tool in body.get("tools") or []:
            self.tools[tool["function"]["name"]] = tool["function"]["parameters"]
        messages = body["messages"]
        self.broken += request_faults(messages)
        if is_summary:
            self.last = None
            return
        if self.last is not None and not extends(self.last, messages):
            self.broken.append("extends: a request does not begin with the one before it")
        self.last = messages

    def reply(self, is_summary):
        if is_summary:
            self.summaries += 1
            how = self.summary if self.summaries <= 2 else "good"
            self.log.append(f"summary:{how}")
            return {"good": ("text",), "call": EVENTS["read"], "empty": ("empty",), "cut": ("textCut",)}[how]
        if self.next < len(self.order):
            event = self.order[self.next]
            self.next += 1
            self.log.append(event)
            return EVENTS[event]
        self.log.append("(text)")
        return ("text",)


def request_faults(messages):
    faults, open_calls = [], []
    for message in messages:
        if message["role"] == "tool":
            if message.get("tool_call_id") in open_calls:
                open_calls.remove(message["tool_call_id"])
            else:
                faults.append("pairs: a result without its call")
            continue
        if open_calls:
            faults.append("pairs: a call without its result")
        open_calls = [one["id"] for one in message.get("tool_calls") or []]
        if any(parsed(one["function"]["arguments"]) is None for one in message.get("tool_calls") or []):
            faults.append("objects: the arguments sent back are no JSON object")
    if open_calls:
        faults.append("pairs: a call without its result")
    return faults


def extends(before, now):
    """The last message may have grown: tongs joins a note to the user message before it."""
    whole, tail = before[:-1], before[-1]
    if now[: len(whole)] != whole or len(now) <= len(whole):
        return False
    grown = now[len(whole)]
    return grown == tail or (grown["role"] == tail["role"] == "user" and content(grown).startswith(content(tail)))


class Server(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def json(self, value, status=200, headers=()):
        body = json.dumps(value).encode()
        self.send_response(status)
        for name, text in (("Content-Type", "application/json"), ("Content-Length", str(len(body))), *headers):
            self.send_header(name, text)
        self.end_headers()
        self.wfile.write(body)

    def refuse(self, status, kind, message, **more):
        error = {"message": message, "type": kind, "code": status, **more}
        self.json({"error": error}, status, (("Retry-After", "0"),))

    def do_GET(self):
        window = self.server.play.window
        if self.path.endswith("/models"):
            self.json({"object": "list", "data": [{"id": "m", "object": "model", "meta": {"n_ctx_train": window}}]})
        elif self.path.endswith("/props"):
            self.json({"model_alias": "m", "default_generation_settings": {"n_ctx": window}, "total_slots": 1})
        else:
            self.refuse(404, "not_found_error", "not found")

    def do_POST(self):
        play = self.server.play
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)))
        if not self.path.endswith("/chat/completions"):
            self.refuse(404, "not_found_error", "not found")
            return
        messages = body["messages"]
        prompt = tokens(messages) + tokens(body.get("tools") or [])
        is_summary = asks_summary(messages)
        if not body.get("tools") and len(messages) <= 2 and not is_summary:
            self.stream(play, prompt, 0, ("probe",), 0)
            return
        with play.lock:
            play.requests += 1
            turn = play.requests
            play.see(body, is_summary)
            if prompt >= play.window:
                play.log.append("(over)")
                what = f"the request exceeds the available context size ({prompt} >= {play.window})"
                self.refuse(400, "exceed_context_size_error", what, n_prompt_tokens=prompt, n_ctx=play.window)
                return
            kind = play.reply(is_summary)
            cached, play.last_prompt = min(play.last_prompt, prompt - 1), prompt
        if kind[0] == "http":
            self.refuse(kind[1], "overloaded_error", "busy")
            return
        self.stream(play, prompt, cached, kind, turn, is_summary)

    def stream(self, play, prompt, cached, kind, turn, is_summary=False):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True

        def send(value):
            self.wfile.write(b"data: " + json.dumps(value).encode() + b"\n\n")

        def delta(piece, finish=None, usage=None):
            choice = {"index": 0, "delta": piece, "finish_reason": finish}
            send({"id": f"c{turn}", "object": "chat.completion.chunk", "created": 1, "model": "m", "choices": [choice],
                  **({"usage": usage} if usage else {})})

        def end(finish, completion):
            usage = {"prompt_tokens": prompt, "completion_tokens": completion, "total_tokens": prompt + completion}
            if play.cached:
                usage["prompt_tokens_details"] = {"cached_tokens": cached}
            delta({}, finish, usage)
            self.wfile.write(b"data: [DONE]\n\n")

        def one_call(index, name, arguments):
            identity = f"x{turn}_{index}"
            function = {"name": name, "arguments": ""}
            delta({"tool_calls": [{"index": index, "id": identity, "type": "function", "function": function}]})
            delta({"tool_calls": [{"index": index, "function": {"arguments": arguments}}]})
            return identity

        what = kind[0]
        try:
            if what == "probe":
                delta({"content": "ok"})
                end("stop", 1)
            elif what == "text":
                if is_summary:
                    text = "SUMMARY: the task is to do what was asked, and the files a.txt and b.txt were read. " * 8
                else:
                    if "shellShort" in play.order:
                        time.sleep(0.4)
                    mark = f"ANSWER-{turn}."
                    play.answers.append(mark)
                    text = f"{mark} The whole answer to what was asked, with the path a.txt and the value alpha."
                delta({"content": text[:20]})
                delta({"content": text[20:]})
                end("stop", len(text) // 4 + 1)
            elif what == "empty":
                end("stop", 1)
            elif what == "thought":
                delta({"reasoning_content": "I think about it."})
                end("stop", 5)
            elif what == "textCut":
                delta({"content": "This is a part of an answer that was"})
                end("length", 9)
            elif what == "thoughtFill":
                room = max(play.window - prompt, 16)
                delta({"reasoning_content": "thinking on " * (room // 3)})
                end("length", room)
            elif what == "callCut":
                one_call(0, "shell", '{"command":"echo ')
                end("length", 20)
            elif what == "cut":
                delta({"content": HALF})
                self.wfile.flush()
                self.connection.shutdown(socket.SHUT_RDWR)
            elif what == "overloaded":
                send({"error": {"message": "server overloaded", "type": "overloaded_error", "code": 503}})
            elif what == "calls":
                for index, (name, arguments) in enumerate(kind[1]):
                    play.calls[one_call(index, name, arguments)] = (name, arguments)
                end("tool_calls", tokens(kind[1]) + 4)
        except OSError:
            pass


def processes_in(folder):
    found = []
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            if os.readlink(f"/proc/{pid}/cwd").startswith(folder):
                found.append(int(pid))
        except OSError:
            pass
    return found


def judge(play, events, hung, status, error_text, left):
    """The rules on one run, as a list of `rule: what` lines; pure, so that --self-test can plant each one."""
    result = next((event for event in events if event.get("event") == "result"), None)
    broken = list(dict.fromkeys(play.broken))
    if hung:
        broken.append(f"ends: still running after {HANG_S} s")
    elif result is None:
        broken.append(f"ends: no result, status {status}")
    if "panicked" in error_text:
        broken.append("ends: a panic")
    if play.requests > len(play.order) + SPARE_REQUESTS:
        broken.append("ends: too many requests")
    if result is not None:
        text = result.get("text") or ""
        lost = sum(answer not in text for answer in play.answers)
        if lost:
            broken.append("answer: a whole answer is not in the result")
        end = (result.get("exit"), result.get("stop"))
        if (HALF in text and end[0] == "ok") or any(text.count(answer) > 1 for answer in play.answers):
            broken.append("answer: a dropped half or an answer twice in the result")
        if end == ("ok", "end_turn") and not play.answers:
            broken.append("answer: ok with no whole answer")
        error = result.get("error") or ""
        allowed = any(
            end == (name, stop) and error.startswith(begins) and right(play.order, play.summary)
            for name, stop, begins, right in ALLOWED_ENDS
        )
        if end != ("ok", "end_turn") and not allowed:
            broken.append(f"stop: {end[0]}/{end[1]} {error.split(':')[0]}")
    for event in events:
        if event.get("event") != "call_finished" or (event.get("outcome") or {}).get("error") != "bad_arguments":
            continue
        tool, raw = play.calls.get(event.get("call"), (None, None))
        arguments = parsed(raw)
        if arguments is None or tool not in play.tools or refused_by_design(tool, arguments):
            continue
        if fits(play.tools[tool], arguments):
            broken.append(f"arguments: {tool}{{{','.join(arguments)}}} fits the schema and is refused")
    kept = any("run_in_background" in event and "keep" in event for event in play.order)
    if left and not kept:
        broken.append("processes: one is left")
    return broken


SERVER = None


def begin_worker():
    global SERVER
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    ThreadingHTTPServer.request_queue_size = 128
    SERVER = ThreadingHTTPServer(("127.0.0.1", 0), Server)
    SERVER.daemon_threads = True
    threading.Thread(target=SERVER.serve_forever, daemon=True).start()


def run(job, dump=None):
    binary, root, order, summary, window, cached = job
    SERVER.play = play = Play(order, summary, window, cached)
    folder = tempfile.mkdtemp(dir=root)
    work = os.path.join(folder, "work")
    os.mkdir(work)
    for name, text in (("a.txt", "alpha\n"), ("b.txt", "beta\n")):
        with open(os.path.join(work, name), "w", encoding="utf-8") as file:
            file.write(text)
    command = [binary, "run", "Do the task.", "--endpoint", f"http://127.0.0.1:{SERVER.server_port}/v1", "--model", "m",
               "--state-dir", os.path.join(folder, "state"), "--mode", "all", "--json", "--json-deltas", "off"]
    environment = {"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": folder, "TMPDIR": folder, "LANG": "C.UTF-8"}
    began, hung = time.monotonic(), False
    child = subprocess.Popen(command, cwd=work, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, start_new_session=True)
    try:
        out, err = child.communicate(timeout=HANG_S)
    except subprocess.TimeoutExpired:
        hung = True
        child.kill()
        out, err = child.communicate()
    seconds = time.monotonic() - began
    time.sleep(0.02)
    left = processes_in(folder)
    events = [event for event in map(parsed, out.decode(errors="replace").splitlines()) if event is not None]
    broken = judge(play, events, hung, child.returncode, err.decode(errors="replace"), left)
    for pid in left:
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass
    shutil.rmtree(folder, ignore_errors=True)
    if dump:
        with open(dump, "w", encoding="utf-8") as file:
            json.dump({"requests": play.bodies, "events": events, "stderr": err.decode(errors="replace")}, file, indent=1)
    result = next((event for event in events if event.get("event") == "result"), {})
    return {"order": list(order), "summary": summary, "log": play.log, "broken": broken, "seconds": round(seconds, 3),
            "exit": result.get("exit"), "stop": result.get("stop"), "error": result.get("error")}


def new_root():
    """One folder over every run's, so that an interrupted exploration leaves nothing."""
    where = "/dev/shm" if os.access("/dev/shm", os.W_OK) else None
    return tempfile.TemporaryDirectory(prefix="tongs-explore-", dir=where, ignore_cleanup_errors=True)


def orders(events, depth):
    if events == "window":
        return [(order, how) for order in itertools.product(STEPS_THAT_FILL, repeat=depth) for how in SUMMARIES]
    names = CORE if events == "core" else list(EVENTS)
    return [(order, "good") for order in itertools.product(names, repeat=depth)]


def report(rows, seconds, total):
    ends = collections.Counter(f"{row['exit']}/{row['stop']}" for row in rows)
    print(f"{len(rows)} of {total} orders in {seconds:.0f} s; ends: " + ", ".join(f"{end} {n}" for end, n in ends.most_common()))
    faults = collections.defaultdict(list)
    for row in rows:
        for fault in row["broken"]:
            faults[fault].append(row)
    for fault, where in sorted(faults.items(), key=lambda item: -len(item[1])):
        least = min(where, key=lambda row: (len(row["log"]), row["log"]))
        print(f"BROKEN {fault}: {len(where)} orders\n       e.g. --order '{' > '.join(least['order'])}' --summary {least['summary']}"
              f"\n       it went {' > '.join(least['log'])}")
    print("no rule broken" if not faults else f"{len(faults)} kinds of broken rule")
    return 1 if faults else 0


def explore(options):
    window = options.window or WINDOW[options.events]
    chosen = orders(options.events, options.depth or DEPTH[options.events])
    total = len(chosen)
    random.Random(options.seed).shuffle(chosen)
    chosen = chosen[: options.limit or None]
    began, rows = time.monotonic(), []
    with new_root() as root:
        jobs = [(options.binary, root, order, how, window, not options.no_cached) for order, how in chosen]
        pool = multiprocessing.Pool(options.workers, begin_worker)
        try:
            rows.extend(pool.imap_unordered(run, jobs))
        finally:
            pool.terminate()
            pool.join()
    if options.out:
        with open(options.out, "w", encoding="utf-8") as file:
            file.writelines(json.dumps(row) + "\n" for row in rows)
    return report(rows, time.monotonic() - began, total)


def one_order(options):
    order = [name.strip() for name in options.order.split(" > ")]
    unknown = [name for name in order if name not in EVENTS]
    if unknown:
        print(f"explore: no such event: {', '.join(unknown)} — the events: {' '.join(EVENTS)}", file=sys.stderr)
        return 2
    begin_worker()
    with new_root() as root:
        window = options.window or WINDOW["core"]
        row = run((options.binary, root, order, options.summary, window, not options.no_cached), options.dump)
    print(json.dumps(row, indent=1))
    return 1 if row["broken"] else 0


def self_test():
    tools = {"shell": {"properties": {name: {} for name in SHELL}}, "read": {"properties": {"path": {}}, "required": ["path"]}}

    def fault(order=("text",), summary="good", hung=False, status=0, err="", left=(), events=None, **state):
        play = Play(order, summary, 1000, True)
        play.tools, play.answers = tools, ["ANSWER-1."]
        for name, value in state.items():
            setattr(play, name, value)
        good = [{"event": "result", "exit": "ok", "stop": "end_turn", "text": "ANSWER-1. done"}]
        found = judge(play, good if events is None else events, hung, status, err, list(left))
        return [line.split(":")[0] for line in found]

    def ended(name, stop, error=""):
        return [{"event": "result", "exit": name, "stop": stop, "text": "ANSWER-1.", "error": error}]

    def said(text):
        return [{"event": "result", "exit": "ok", "stop": "end_turn", "text": text}]

    def refusal(tool, text):
        done = {"event": "result", "exit": "ok", "stop": "end_turn", "text": "ANSWER-1."}
        refused = {"event": "call_finished", "call": "c", "outcome": {"error": "bad_arguments"}}
        return {"events": [refused, done], "calls": {"c": (tool, text)}}

    system, user = {"role": "system", "content": "s"}, {"role": "user", "content": "u"}

    def called(text, answered=True):
        one = {"id": "c", "function": {"name": "read", "arguments": text}}
        return [user, {"role": "assistant", "tool_calls": [one]}] + ([{"role": "tool", "tool_call_id": "c"}] if answered else [])

    plants = [
        ("a clean run", fault(), []),
        ("ok with no answer", fault(answers=[]), ["answer"]),
        ("a dropped half in the result", fault(events=said(HALF + "\n\nANSWER-1.")), ["answer"]),
        ("an answer twice", fault(events=said("ANSWER-1. ANSWER-1.")), ["answer"]),
        ("a hang", fault(hung=True, events=[]), ["ends"]),
        ("no result", fault(status=101, events=[]), ["ends"]),
        ("a panic", fault(err="thread 'main' panicked at x"), ["ends"]),
        ("a run that never stops asking", fault(requests=99), ["ends"]),
        ("a lost answer", fault(answers=["ANSWER-7."]), ["answer"]),
        ("a slip limit after two slips", fault(("notJson", "shell{}"), events=ended("incomplete", "slip_limit")), []),
        ("a slip limit over a retried failure", fault(("notJson", "cut", "shell{}"), events=ended("incomplete", "slip_limit")), []),
        ("a slip limit after two slips apart", fault(("notJson", "read", "notJson"), events=ended("incomplete", "slip_limit")), ["stop"]),
        ("a length end after one cut answer", fault(("textCut",), events=ended("incomplete", "length")), ["stop"]),
        ("a length end after two turns with no text", fault(("empty", "thoughtFill"), events=ended("incomplete", "length")), []),
        ("a server that fails six times", fault(("cut",) * 6, events=ended("try_again", "failed", "engine_unavailable: x")), []),
        ("a server that fails five times", fault(("cut",) * 5, events=ended("try_again", "failed", "engine_unavailable: x")), ["stop"]),
        ("a slip limit after one", fault(("notJson", "read"), events=ended("incomplete", "slip_limit")), ["stop"]),
        ("a full window though summaries work", fault(events=ended("bad_script", "failed", "context_full: x")), ["stop"]),
        ("a full window that nothing filled", fault(summary="empty", events=ended("bad_script", "failed", "context_full: x")), ["stop"]),
        ("a full window with no summary", fault(("writeBig", "shellBig"), summary="empty", events=ended("bad_script", "failed", "context_full: x")), []),
        ("a cut that ends the run", fault(("cut",), events=ended("try_again", "failed", "stream_cut: x")), ["stop"]),
        ("a fitting call refused", fault(**refusal("shell", '{"command": "a", "stop": "1"}')), ["arguments"]),
        ("a call refused by design", fault(**refusal("shell", '{"command": "a", "keep": true}')), []),
        ("a call that does not fit", fault(**refusal("read", "{}")), []),
        ("a process left", fault(left=[1]), ["processes"]),
        ("a job kept as asked", fault(("shell{command,run_in_background,keep}",), left=[1]), []),
        ("a paired call", request_faults(called("{}")), []),
        ("a call with no result", request_faults(called("{}", answered=False)), ["pairs: a call without its result"]),
        ("a result with no call", request_faults([user, {"role": "tool", "tool_call_id": "z"}]), ["pairs: a result without its call"]),
        ("broken arguments", request_faults(called('{"path": "a')), ["objects: the arguments sent back are no JSON object"]),
        ("a request that goes on", extends([system, user], [system, user, system]), True),
        ("a user message that grew", extends([system, user], [system, {"role": "user", "content": "u\n\nnote"}]), True),
        ("a changed head", extends([system, user], [user, user]), False),
        ("a request that got shorter", extends([system, user], [system]), False),
        ("the window's orders", len(orders("window", 2)), len(STEPS_THAT_FILL) ** 2 * len(SUMMARIES)),
        ("every core event exists", [name for name in CORE + STEPS_THAT_FILL if name not in EVENTS], []),
    ]
    failed = [f"{name}: {got!r}, not {wanted!r}" for name, got, wanted in plants if got != wanted]
    print("\n".join(f"explore: self-test: {line}" for line in failed) or f"explore: self-test: {len(plants)} plants judged right")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description="Every short order of model and server events against one tongs binary.")
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("--events", choices=("core", "all", "window"), default="core")
    parser.add_argument("--depth", type=int)
    parser.add_argument("--window", type=int)
    parser.add_argument("--no-cached", action="store_true", help="the server names no cached count")
    parser.add_argument("--limit", type=int, default=0, help="this many of the orders, drawn with --seed")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--workers", type=int, default=max(2, (os.cpu_count() or 2) // 2))
    parser.add_argument("--out", help="one JSON line an order")
    parser.add_argument("--order", help="run this one order, its events joined by ' > '")
    parser.add_argument("--summary", choices=SUMMARIES, default="good")
    parser.add_argument("--dump", help="with --order: the requests and events of the run")
    parser.add_argument("--self-test", action="store_true")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    if not options.binary or not os.access(options.binary, os.X_OK):
        parser.error("--binary PATH: a tongs binary that can be run")
    if not os.path.isdir("/proc/self"):
        parser.error("Linux only: it finds the processes a run leaves in /proc")
    return one_order(options) if options.order else explore(options)


if __name__ == "__main__":
    sys.exit(main())
