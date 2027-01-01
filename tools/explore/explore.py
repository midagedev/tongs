#!/usr/bin/env python3
"""Every short order of model and server events against one tongs binary, with no model. Linux, Python 3 only.

    python3 tools/explore/explore.py --binary PATH [--events core|all|window|stop|torn|mcp] [--depth N] [--no-cached] [--limit N]
                                     [--seed N] [--workers N] [--out FILE]
    python3 tools/explore/explore.py --binary PATH --order 'cut > shell > text' [--summary good|call|empty|cut] [--dump FILE]
    python3 tools/explore/explore.py --binary PATH --order 'read > stopRunning > text' --how int|term|twice|timeout|kill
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

An order of `--events stop` holds a place or two where the run is stopped: by a signal, by two, by its --timeout or by SIGKILL.
After each, `tongs run -c` goes on in the session with what is left of the order, and the last run must keep every rule above.
Of a stop itself:

- stopped    the run ends within STOP_S, with a `result` that names the stop (after SIGKILL there is none to ask for)
- carried    the first request after the stop (after a summary, the first that is none) holds the new message, the calls whose
             results no answer had read and the prompt they were made for; with no summary between, it goes on from the last
             request before the stop and holds, but after SIGKILL, the text that had arrived
- once       a command runs as often as the model asked for it: going on does not run it again
- reached    at least half of the orders of each place come to their stop, so that no place passes for never being tried

`--events torn` cuts the journal of a finished run where a crash in a write could: after each of its last lines, and in the
middle of it. `tongs run -c` goes on from each: what the whole lines hold is in its request (`carried`), no command runs again
(`once`), and the run ends well. `--events mcp` gives the run two scripted MCP servers, and one that ends at its start:

- mcp        a call to a server ends in the result or the name that docs/mcp.md gives, also once the server is gone

Exit: 0 no rule broken, 1 a rule broken (the shortest order for each is printed), 2 misuse.
"""

import argparse
import collections
import glob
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
STOP_S = 8
RETRIES = 5
HALF = "Half of a sen"
STOPPED = "The part before the sto"
PROMPT = "Do the task, part {}."
SPARE_REQUESTS = 14
WINDOW = {"core": 16384, "all": 16384, "window": 14000, "stop": 14000, "torn": 14000, "mcp": 16384}
DEPTH = {"core": 2, "all": 1, "window": 4, "stop": 1, "torn": 2, "mcp": 2}
SUMMARIES = ("good", "call", "empty", "cut")
SUMMARY_ASKS = ("Summarize the conversation", "Answer with the summary as text")
LINES = "".join(f"line of text number {n} in the file that is being written\n" for n in range(230))


# What a call to the scripted MCP server ends in, and whether the server is gone after it.
MCP_ENDS = {
    "echo": ("SAID", False),
    "big": ("xxxxxxxx", False),
    "helper": ("SAID", False),
    "fail": ("mcp_tool_error", False),
    "refuse": ("mcp_server_error", False),
    "odd": ("mcp_bad_result", False),
    "crash": ("mcp_server_exited", True),
    "close": ("mcp_server_exited", True),
    "garbage": ("mcp_protocol_error", True),
}
MCP_SERVER = """
import json, os, subprocess, sys, time
if sys.argv[1] == "dead":
    sys.exit(7)
for line in sys.stdin:
    asked = json.loads(line)
    def reply(**what):
        print(json.dumps({"jsonrpc": "2.0", "id": asked["id"], **what}), flush=True)
    def say(text, **more):
        reply(result={"content": [{"type": "text", "text": text}], **more})
    method = asked.get("method")
    if method == "initialize":
        reply(result={"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}, "serverInfo": {"name": "s", "version": "1"}})
    elif method == "tools/list":
        reply(result={"tools": [{"name": name, "inputSchema": {"type": "object"}} for name in sys.argv[2].split()]})
    elif method == "tools/call":
        tool = asked["params"]["name"]
        if tool == "helper":
            subprocess.Popen(["sleep", "2"])
        if tool == "fail":
            say("no such thing", isError=True)
        elif tool == "refuse":
            reply(error={"code": -32603, "message": "not today"})
        elif tool == "odd":
            reply(result={"content": "no list"})
        elif tool == "crash":
            sys.exit(3)
        elif tool == "close":
            os.close(1)
            time.sleep(60)
        elif tool == "garbage":
            print("this is not json", flush=True)
        elif tool == "hang":
            with open("ran.txt", "a") as file:
                file.write("ran\\n")
            time.sleep(60)
        else:
            say("x" * 200000 if tool == "big" else "SAID")
"""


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
    "shellRan": call("shell", {"command": "echo ran >> ran.txt"}),
    **{f"mcp{tool.capitalize()}": call(f"mcp__one__{tool}", {}) for tool in MCP_ENDS},
    "mcpOther": call("mcp__two__echo", {}),
    "stopWaiting": ("stop", "waiting"),
    "stopStreaming": ("stop", "streaming"),
    "stopThinking": ("stop", "thinking"),
    "stopCalling": ("stop", "calling"),
    "stopRunning": ("stop", "running"),
    "stopServing": ("stop", "serving"),
    "stopRetrying": ("stop", "retrying"),
    "stopAnswered": ("stop", "answered"),
    "stopSummarizing": ("stop", "summarizing"),
}
HOWS = {"int": "interrupted", "term": "terminated", "twice": "terminated", "timeout": "timed_out", "kill": None}
STOPS = [name for name, kind in EVENTS.items() if kind[0] == "stop"]
BEFORE_A_STOP = (
    "read two writeBig noRequired empty thought textCut callCut http520 cut shellShort shell{command,run_in_background} "
    "shell{command,run_in_background,keep}"
).split()
AFTER_A_STOP = ("text", "read")
RAN = "ran.txt"
SLOW = json.dumps({"command": f"echo ran >> {RAN}; sleep 25"})
RUNNING = {"stopRunning": ("shell", SLOW), "stopServing": ("mcp__one__hang", "{}")}
MCP = [name for name in EVENTS if name.startswith("mcp")]
MCP_LAST = [f"mcp{tool.capitalize()}" for tool, (_, ends) in MCP_ENDS.items() if ends]
BEFORE_A_TEAR = (
    "text read two shellRan todo noRequired empty textCut thoughtFill callCut cut http520 shell{command,run_in_background}"
).split()
TEARS = 24
CORE = (
    "text empty thought textCut thoughtFill callCut read readMissing writeBig two notJson noRequired unknownTool "
    "shell shellExit shellBig shellAmp shellShort todoLong shell{command,run_in_background} "
    "shell{command,run_in_background,keep} shell{command,keep} shell{command,stop} shell{stop} http520 cut overloaded"
).split()
NO_TEXT = "empty thought thoughtFill".split()
STEPS_THAT_FILL = "writeBig shellBig writeMid text".split()
FILLS = [
    tuple(f"{steps} writeBig".split())
    for steps in ("writeBig writeBig writeBig", "writeBig writeBig shellBig", "writeBig shellBig writeBig", "shellBig writeBig writeBig",
                  "writeBig shellBig shellBig", "shellBig writeBig shellBig", "shellBig shellBig writeBig", "writeMid writeBig writeBig",
                  "writeBig writeMid writeBig", "writeBig writeBig writeMid")
]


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


def in_a_row(order, what, over=()):
    """The longest run of events that are `what`; a failure that is asked again does not break it, nor do the events `over`."""
    longest = now = 0
    for event in order:
        now = now + 1 if what(event) else now if is_retried(event) or event in over else 0
        longest = max(longest, now)
    return longest


def count(order, *events):
    return sum(event in events for event in order)


# (exit, stop, how the error begins, what the order must hold for this end to be right)
ALLOWED_ENDS = (
    ("incomplete", "slip_limit", "", lambda order, summary: in_a_row(order, is_slip, ("textCut", "callCut", "thoughtFill")) >= 2),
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

    def __init__(self, order, summary, window, cached, how=None, serial=1):
        self.serial, self.prompt, self.half = serial, PROMPT.format(serial), f"{STOPPED} {serial}"
        self.order, self.summary, self.window, self.cached = tuple(order), summary, window, cached
        self.how, self.work, self.pid, self.stopped_at = how, None, None, None
        self.mode = "all"
        self.over = threading.Event()
        self.unread, self.asked_slow, self.config, self.environment = [], 0, [], {}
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
        if is_summary and "stopSummarizing" in self.order[self.next :]:
            self.order = tuple(name for name in self.order if name != "stopSummarizing")
            self.log.append("stopSummarizing")
            return EVENTS["stopSummarizing"]
        if is_summary:
            self.summaries += 1
            how = self.summary if self.summaries <= 2 else "good"
            self.log.append(f"summary:{how}")
            return {"good": ("text",), "call": EVENTS["read"], "empty": ("empty",), "cut": ("textCut",)}[how]
        if self.next < len(self.order) and self.order[self.next] == "stopSummarizing":
            self.next += 1
        if self.next < len(self.order):
            event = self.order[self.next]
            self.next += 1
            self.log.append(event)
            if event not in STOPS and not is_retried(event) and event not in NO_TEXT:
                self.unread = []
            return EVENTS[event]
        self.log.append("(text)")
        return ("text",)

    def stop(self, after=0.0):
        """Stops the run from the server's side; a --timeout does it by itself, and the answer is held until then."""
        time.sleep(after)
        if self.how != "timeout":
            self.stopped_at = time.monotonic()
            for number in {"int": [signal.SIGINT], "term": [signal.SIGTERM], "twice": [signal.SIGTERM] * 2,
                           "kill": [signal.SIGKILL]}[self.how]:
                try:
                    os.kill(self.pid, number)
                except OSError:
                    pass
                time.sleep(0.002)

    def stop_once_it_runs(self):
        until = time.monotonic() + STOP_S
        while time.monotonic() < until and lines_of(os.path.join(self.work, RAN)) < self.asked_slow:
            time.sleep(0.005)
        self.stop()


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
    disable_nagle_algorithm = True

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
        if kind == EVENTS["stopWaiting"] or kind == EVENTS["stopSummarizing"]:
            play.stop(0.01)
            play.over.wait(HANG_S)
            return
        if kind == EVENTS["stopRetrying"]:
            error = {"message": "busy", "type": "overloaded_error", "code": 503}
            self.json({"error": error}, 503, (("Retry-After", "30"),))
            play.stop(0.05)
            return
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

        def held():
            self.wfile.flush()
            play.stop(0.03)
            play.over.wait(HANG_S)

        def one_call(index, name, arguments):
            identity = f"x{play.serial}_{turn}_{index}"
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
                    mark = f"ANSWER-{play.serial}.{turn}."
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
                    play.unread.append(one_call(index, name, arguments))
                    play.calls[play.unread[-1]] = (name, arguments)
                end("tool_calls", tokens(kind[1]) + 4)
            elif kind == EVENTS["stopStreaming"]:
                delta({"content": play.half})
                held()
            elif kind == EVENTS["stopThinking"]:
                delta({"reasoning_content": "I think about it."})
                held()
            elif kind == EVENTS["stopCalling"]:
                one_call(0, "shell", '{"command":"echo ')
                held()
            elif play.log[-1] in RUNNING:
                play.asked_slow += 1
                play.unread = [one_call(0, *RUNNING[play.log[-1]])]
                end("tool_calls", 20)
                self.wfile.flush()
                play.stop_once_it_runs()
            elif kind == EVENTS["stopAnswered"]:
                mark = f"ANSWER-{play.serial}.{turn}."
                play.answers.append(mark)
                play.unread = []
                delta({"content": f"{mark} The whole answer."})
                end("stop", 9)
                self.wfile.flush()
                play.stop()
        except OSError:
            pass


def lines_of(path):
    try:
        with open(path, encoding="utf-8") as file:
            return len(file.readlines())
    except FileNotFoundError:
        return 0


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


def timeout_of(order):
    """The --timeout of a run that it is to stop, in seconds: 1, and 1 for each time the run first waits to send again."""
    before = itertools.takewhile(lambda name: name not in STOPS, order)
    return 1 + sum(map(is_retried, before))


def begin_worker():
    global SERVER
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    ThreadingHTTPServer.request_queue_size = 128
    SERVER = ThreadingHTTPServer(("127.0.0.1", 0), Server)
    SERVER.daemon_threads = True
    threading.Thread(target=SERVER.serve_forever, daemon=True).start()


def judge_stop(first, second):
    """The rules on a stop and on the run that goes on after it; the runs are `ran()`'s."""
    play, on = first["play"], second["play"]
    result = next((event for event in first["events"] if event.get("event") == "result"), None)
    broken = [f"before the stop, {fault}" for fault in dict.fromkeys(play.broken)]
    killed, reached = play.how == "kill", any(name in STOPS for name in play.log)
    if first["hung"]:
        broken.append("stopped: still running")
    elif first["late"] > STOP_S:
        broken.append(f"stopped: it took more than {STOP_S} s")
    if "panicked" in first["err"]:
        broken.append("stopped: a panic")
    if not killed and result is None and not first["hung"]:
        broken.append(f"stopped: no result, status {first['status']}")
    if result is not None and result.get("exit") != HOWS[play.how]:
        if not reached:
            broken += judge(play, first["events"], False, first["status"], first["err"], first["left"])
        elif result.get("exit") != "ok" or "stopAnswered" not in play.log:
            broken.append(f"stopped: {result.get('exit')}/{result.get('stop')}, not {HOWS[play.how]}")
    kept = any("run_in_background" in event and "keep" in event for event in play.order)
    if first["left"] and not kept and not killed:
        broken.append("stopped: a process is left")
    arrived = "".join(event.get("text") or "" for event in first["events"] if event.get("event") == "text_delta")
    if result is not None and any(text in arrived and text not in (result.get("text") or "") for text in [*play.answers, play.half]):
        broken.append("stopped: an answer that arrived is not in the result")
    asked = [body["messages"] for body in on.bodies]
    opening = next((messages for messages in asked if not asks_summary(messages)), None)
    if opening is not None:
        sent, summarized = json.dumps(opening), opening is not asked[0]
        if on.prompt not in sent:
            broken.append("carried: the new message is not in the next request")
        if any(f'"{identity}"' not in sent for identity in play.unread):
            broken.append("carried: a call with an unread result is not in the next request")
        if (play.unread or not summarized) and play.prompt not in sent:
            broken.append("carried: the prompt of the stopped run is not in the next request")
        lost = any(text in arrived and text not in sent for text in [*play.answers, play.half])
        if lost and not killed and not summarized:
            broken.append("carried: text that had arrived is not in the next request")
    if first["ran"] > play.asked_slow or second["ran"] > on.asked_slow or second["ran"] < first["ran"]:
        broken.append("once: a command ran again")
    return broken


def torn(lines, point):
    """The journal a crash leaves: point 1 is half of the last line, 2 is without it, 3 is half of the one before, ..."""
    gone = (point + 1) // 2
    if not any(json.loads(line)["kind"] == "user" for line in lines[:-gone]):
        return None
    half = lines[-gone][: len(lines[-gone]) // 2] if point % 2 else b""
    return b"".join(lines[:-gone]) + half


def marks(lines):
    """What the whole lines of a journal hold that the next request must send, each as the message it stands in: the prompts,
    the calls, the texts of answers and the results. After a summary that is its turn's prompt and what it kept."""
    entries = [json.loads(line) for line in lines]
    summaries = [(at, entry["why"]["compaction"]["tail_start"]) for at, entry in enumerate(entries)
                 if entry["kind"] == "header" and "compaction" in (entry.get("why") or ())]
    if summaries:
        at, tail = summaries[-1]
        start = next(number for number, entry in enumerate(entries) if entry["id"] == tail)
        prompts = [entry for entry in entries[:start] if entry["kind"] == "user" and entry.get("origin") == "typed"]
        entries = [*prompts[-1:], *entries[start:]] if entries[start]["kind"] == "assistant" else entries[start:]
    found = []
    for entry in entries:
        if entry["kind"] == "user" and entry.get("origin") == "typed":
            found.append(("user", None, entry["text"]))
        elif entry["kind"] == "assistant":
            found += [("assistant", one["id"], "") for one in entry["answer"].get("calls", [])]
            found.append(("assistant", None, entry["answer"]["text"]))
        elif entry["kind"] == "tool" and "output" in entry["result"]:
            found.append(("tool", entry["call"], entry["result"]["output"]["text"]))
    return found


def sends(messages, mark):
    role, call_id, text = mark
    for message in messages:
        held = [message.get("tool_call_id"), *(one["id"] for one in message.get("tool_calls") or [])]
        if message["role"] == role and (call_id is None or call_id in held) and text in content(message):
            return True
    return False


def judge_torn(lines, whole, first, second):
    """The rules on a run that goes on from a journal of which `whole` lines were left."""
    on = second["play"]
    broken = [f"after the tear, {fault}" for fault in
              judge(on, second["events"], second["hung"], second["status"], second["err"], second["left"])]
    opening = next((body["messages"] for body in on.bodies if not asks_summary(body["messages"])), None)
    if opening is not None:
        if not sends(opening, ("user", None, on.prompt)):
            broken.append("carried: the new message is not in the request after the tear")
        if opening is on.bodies[0]["messages"] and not all(sends(opening, mark) for mark in marks(lines[:whole])):
            broken.append("carried: a whole line of the journal is not in the request after the tear")
    if second["ran"] != first["ran"]:
        broken.append("once: a command ran again")
    return broken


def run_torn(job, folder, dump=None):
    binary, _, order, summary, window, cached, how = job
    first = ran(binary, folder, Play(order, summary, window, cached), [PROMPT.format(1)])
    end_all(first["left"])
    state, saved = os.path.join(folder, "state"), os.path.join(folder, "saved")
    os.rename(state, saved)
    (journal,) = glob.glob(os.path.join(saved, "sessions", "*", "journal.jsonl"))
    with open(journal, "rb") as file:
        lines = file.readlines()
    points = range(1, TEARS + 1) if how == "torn" else [int(how.removeprefix("torn"))]
    found, last, tried = {}, first, 0
    for point in points:
        left = torn(lines, point)
        if left is None:
            break  # no prompt was written yet, so there is no session to go on with
        tried += 1
        shutil.copytree(saved, state)
        with open(os.path.join(state, os.path.relpath(journal, saved)), "wb") as file:
            file.write(left)
        on = Play(("text",), summary, window, cached, None, 2)
        last = ran(binary, folder, on, ["-c", on.prompt])
        end_all(last["left"])
        shutil.rmtree(state)
        for fault in judge_torn(lines, left.count(b"\n"), first, last):
            found.setdefault(fault, f"torn{point}")
    plain = judge(first["play"], first["events"], first["hung"], first["status"], first["err"], first["left"])
    if dump:
        with open(dump, "w", encoding="utf-8") as file:
            json.dump([{"requests": one["play"].bodies, "events": one["events"], "stderr": one["err"]} for one in (first, last)], file, indent=1)
    return [first, last], plain + [f"{fault} (--how {point})" for fault, point in found.items()], how, tried


def with_servers(folder):
    """A config file with two scripted MCP servers, and one that ends at its start."""
    def server(*words):
        return {"command": "python3", "args": ["-I", "-S", "-c", MCP_SERVER, *words]}

    path = os.path.join(folder, "config.json")
    with open(path, "w", encoding="utf-8") as file:
        json.dump({"mcpServers": {"dead": server("dead"), "one": server("one", " ".join([*MCP_ENDS, "hang"])), "two": server("two", "echo")}}, file)
    return ["--config", path]


def judge_mcp(play):
    """Each call's result names how it ended, and every later one to a server that is gone names the same end."""
    broken, results, gone = [], {}, None
    for body in play.bodies:
        for message in body["messages"]:
            if message["role"] == "tool":
                results.setdefault(message["tool_call_id"], content(message))
    for identity, (tool, _) in play.calls.items():
        if not tool.startswith("mcp__") or identity not in results:
            continue
        end, ends = MCP_ENDS[tool.split("__")[2]]
        other = tool.startswith("mcp__two")
        wanted = end if other else gone or end
        if not other and ends:
            gone = gone or end
        if wanted not in results[identity]:
            broken.append(f"mcp: {tool} does not end in {wanted}")
    return broken


def ran(binary, folder, play, words):
    """One `tongs run` of `play` in the folder, as the parts that the rules read."""
    SERVER.play, work = play, os.path.join(folder, "work")
    play.work = work
    command = [binary, "run", *words, *play.config, "--endpoint", f"http://127.0.0.1:{SERVER.server_port}/v1", "--model", "m",
               "--state-dir", os.path.join(folder, "state"), "--mode", play.mode, "--json", "--json-deltas", "off"]
    environment = {"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": folder, "TMPDIR": folder, "LANG": "C.UTF-8", **play.environment}
    began, hung = time.monotonic(), False
    child = subprocess.Popen(command, cwd=work, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, start_new_session=True)
    play.pid = child.pid
    try:
        out, err = child.communicate(timeout=HANG_S)
    except subprocess.TimeoutExpired:
        hung = True
        child.kill()
        out, err = child.communicate()
    play.over.set()
    ended = time.monotonic()
    time.sleep(0.02)
    events = [event for event in map(parsed, out.decode(errors="replace").splitlines()) if event is not None]
    return {"play": play, "events": events, "hung": hung, "status": child.returncode, "err": err.decode(errors="replace"),
            "left": processes_in(folder), "seconds": ended - began, "ran": lines_of(os.path.join(work, RAN)),
            "late": ended - (play.stopped_at or (began + timeout_of(play.order) if play.how == "timeout" else ended))}


def end_all(processes):
    for pid in processes:
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass


def run(job, dump=None):
    _, root, order, summary, window, _, how = job
    folder = tempfile.mkdtemp(dir=root)
    work = os.path.join(folder, "work")
    os.mkdir(work)
    for name, text in (("a.txt", "alpha\n"), ("b.txt", "beta\n")):
        with open(os.path.join(work, name), "w", encoding="utf-8") as file:
            file.write(text)
    tears = 0
    if (how or "").startswith("torn"):
        runs, broken, how, tears = run_torn(job, folder, dump)
    else:
        runs, broken = run_stops(job, folder, dump)
    broken = list(dict.fromkeys(broken))
    shutil.rmtree(folder, ignore_errors=True)
    result = next((event for event in runs[-1]["events"] if event.get("event") == "result"), {})
    log = [name for one in runs for name in ("|", *one["play"].log)][1:]
    return {"order": list(order), "summary": summary, "how": how, "log": log, "broken": broken, "tears": tears,
            "reached": all(name in log for name in order if name in STOPS), "window": window, "seconds": round(sum(one["seconds"] for one in runs), 3),
            "exit": result.get("exit"), "stop": result.get("stop"), "error": result.get("error")}


def run_stops(job, folder, dump=None):
    binary, _, order, summary, window, cached, how = job
    config = with_servers(folder) if any(name in MCP or name == "stopServing" for name in order) else []
    runs, rest, broken = [], tuple(order), []
    while True:
        play, stops = Play(rest, summary, window, cached, how, len(runs) + 1), any(name in STOPS for name in rest)
        play.config = config
        if runs:
            before = runs[-1]["play"]
            play.last, play.tools, play.last_prompt = before.last, before.tools, before.last_prompt
            play.asked_slow = before.asked_slow
        words = ["-c", play.prompt] if runs else [play.prompt]
        runs.append(ran(binary, folder, play, [*words, *(["--timeout", str(timeout_of(rest))] if stops and how == "timeout" else [])]))
        one = runs[-1]
        end_all(one["left"])
        broken += judge_mcp(play)
        if len(runs) > 1:
            broken += judge_stop(*runs[-2:])
        if not stops:
            found = judge(play, one["events"], one["hung"], one["status"], one["err"], one["left"])
            broken += [f"after the stop, {fault}" for fault in found] if len(runs) > 1 else found
            break
        rest = play.order[play.next :]
        if play.stopped_at is None and how != "timeout" or not any(name in STOPS for name in play.log):
            rest = tuple(name for name in rest if name not in STOPS)
    if dump:
        with open(dump, "w", encoding="utf-8") as file:
            parts = [{"requests": one["play"].bodies, "events": one["events"], "stderr": one["err"]} for one in runs]
            json.dump(parts if len(parts) > 1 else parts[0], file, indent=1)
    return runs, broken


def new_root():
    """One folder over every run's, so that an interrupted exploration leaves nothing."""
    where = "/dev/shm" if os.access("/dev/shm", os.W_OK) else None
    return tempfile.TemporaryDirectory(prefix="tongs-explore-", dir=where, ignore_cleanup_errors=True)


def orders(events, depth):
    """Each as its events, what the summaries are, and how it is stopped."""
    if events == "window":
        return [(order, summary, None) for order in itertools.product(STEPS_THAT_FILL, repeat=depth) for summary in SUMMARIES]
    if events == "stop":
        places = [name for name in STOPS if name not in ("stopSummarizing", "stopServing")]
        before = [some for size in range(depth + 1) for some in itertools.product(BEFORE_A_STOP, repeat=size)]
        plain = [(*some, place, after) for some in before for place in places for after in AFTER_A_STOP]
        full = [(*earlier, *some, "stopSummarizing", "text") for earlier in ((), ("stopAnswered",)) for some in FILLS]
        twice = [("read", *pair, "text") for pair in itertools.product(places, repeat=2)]
        return [(order, "good", how) for order in plain + full + twice for how in HOWS]
    if events == "torn":
        some = [(*some, "text") for size in range(1, depth + 1) for some in itertools.product(BEFORE_A_TEAR, repeat=size)]
        return [(order, "good", "torn") for order in some + [(*fill, "text") for fill in FILLS]]
    if events == "mcp":
        names = [*MCP, "read"]
        calls = [(order, "good", None) for order in itertools.product(names, repeat=depth)]
        return calls + [((*some, "stopServing", "mcpEcho"), "good", how) for some in ((), *((name,) for name in names if name not in MCP_LAST)) for how in HOWS]
    names = CORE if events == "core" else [name for name in EVENTS if name not in (*STOPS, *MCP)]
    return [(order, "good", None) for order in itertools.product(names, repeat=depth)]


def never_tried(rows):
    tried = collections.defaultdict(list)
    for row in rows:
        for place in filter(STOPS.__contains__, row["order"]):
            tried[place].append(place in row["log"])
    return [f"reached: {place} in {sum(came)} of {len(came)} orders" for place, came in tried.items() if 2 * sum(came) < len(came)]


def report(rows, seconds, total):
    ends = collections.Counter(f"{row['exit']}/{row['stop']}" for row in rows)
    print(f"{len(rows)} of {total} orders in {seconds:.0f} s; ends: " + ", ".join(f"{end} {n}" for end, n in ends.most_common()))
    if any(row["tears"] for row in rows):
        print(f"journals torn and gone on from: {sum(row['tears'] for row in rows)}")
    if any(row["how"] in HOWS for row in rows):
        stopped = [row["reached"] for row in rows if row["how"] in HOWS]
        print(f"stopped where the order says: {sum(stopped)} of {len(stopped)}")
    faults = collections.defaultdict(list)
    for row in rows:
        for fault in row["broken"]:
            faults[fault].append(row)
    for fault, where in sorted(faults.items(), key=lambda item: -len(item[1])):
        least = min(where, key=lambda row: (len(row["log"]), row["log"]))
        how = f" --how {least['how']}" if least["how"] else ""
        print(f"BROKEN {fault}: {len(where)} orders\n       e.g. --order '{' > '.join(least['order'])}' --summary {least['summary']}{how} --window {least['window']}"
              f"\n       it went {' > '.join(least['log'])}")
    untried = never_tried(rows)
    print("\n".join([*(f"BROKEN {line}" for line in untried),
                     f"{len(faults) + len(untried)} kinds of broken rule" if faults or untried else "no rule broken"]))
    return 1 if faults or untried else 0


def explore(options):
    window = options.window or WINDOW[options.events]
    chosen = orders(options.events, DEPTH[options.events] if options.depth is None else options.depth)
    if options.summary:
        chosen = [one for one in chosen if one[1] == options.summary]
    if not chosen:
        print(f"explore: no order of {options.events} has the summary {options.summary}", file=sys.stderr)
        return 2
    total = len(chosen)
    random.Random(options.seed).shuffle(chosen)
    chosen = chosen[: options.limit or None]
    began, rows = time.monotonic(), []
    with new_root() as root:
        jobs = [(options.binary, root, order, summary, window, not options.no_cached, how) for order, summary, how in chosen]
        cores = os.cpu_count() or 2
        workers = options.workers or {"stop": 2 * cores, "torn": cores, "mcp": cores}.get(options.events, max(2, cores // 2))
        pool = multiprocessing.Pool(workers, begin_worker)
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
        how = options.how if any(name in STOPS for name in order) or options.how.startswith("torn") else None
        row = run((options.binary, root, order, options.summary or "good", window, not options.no_cached, how), options.dump)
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

    begun, half = "x1_1_0", f"{STOPPED} 1"
    whole = (PROMPT.format(1), begun, half, PROMPT.format(2))

    def stopped(how="term", name="terminated", lost=(), text=half, late=0.1, ran=(1, 1), before=("stopRunning",), summary=False, **more):
        play, on = Play(("stopRunning",), "good", 1000, True, how), Play((), "good", 1000, True, serial=2)
        play.log, play.unread, play.asked_slow, on.asked_slow = list(before), [begun], 1, 1
        sent = [user, *({"role": "tool", "tool_call_id": one, "content": one} for one in whole if one not in lost)]
        on.bodies = [{"messages": [{"role": "user", "content": SUMMARY_ASKS[0]}]}] * summary + [{"messages": sent}]
        events = [{"event": "text_delta", "text": half}, {"event": "result", "exit": name, "stop": "cancelled", "text": text}]
        first = {"play": play, "events": events if name else [], "hung": False, "status": 1, "err": "", "left": [],
                 "late": late, "ran": ran[0], **more}
        return [line.split(":")[0] for line in judge_stop(first, {"play": on, "ran": ran[1]})]

    def step(name, text):
        return [{"kind": "assistant", "id": name, "answer": {"text": f"I call {name}.", "calls": [{"id": name}]}},
                {"kind": "tool", "id": f"of {name}", "call": name, "result": {"output": {"text": text}}}]

    entries = [{"kind": "header", "id": "h"}, {"kind": "user", "id": "u", "origin": "typed", "text": PROMPT.format(1)}, *step("x1_1_0", "alpha")]
    summarized = [*entries, *step("x1_2_0", "beta"), {"kind": "header", "id": "s", "why": {"compaction": {"tail_start": "x1_2_0"}}}]
    journal = [json.dumps(entry).encode() + b"\n" for entry in entries]

    def tear(lost=None, again=1, name="ok", summary=False, of=entries):
        on = Play(("text",), "good", 1000, True, serial=2)
        on.answers = ["ANSWER-2."]
        sent = [{"role": "user", "content": PROMPT.format(1)}]
        for entry in of[-3:-1] if of is summarized else of[2:]:
            if entry["kind"] == "assistant":
                sent.append({"role": "assistant", "content": entry["answer"]["text"], "tool_calls": entry["answer"]["calls"]})
            else:
                sent.append({"role": "tool", "tool_call_id": entry["call"], "content": entry["result"]["output"]["text"]})
        sent.append({"role": "user", "content": on.prompt})
        if lost is not None:
            sent[lost] = {**sent[lost], "content": "interrupted: no result"}
        asked = [{"messages": [{"role": "user", "content": SUMMARY_ASKS[0]}]}] * summary
        on.bodies = [*asked, {"messages": sent}]
        end = {"event": "result", "exit": name, "stop": "end_turn" if name == "ok" else "failed", "text": "ANSWER-2."}
        second = {"play": on, "events": [end], "hung": False, "status": 0, "err": "", "left": [], "ran": again}
        lines = [json.dumps(entry).encode() + b"\n" for entry in of]
        return [line.split(":")[0] for line in judge_torn(lines, len(lines), {"ran": 1}, second)]

    def served(*ends, two=False):
        play = Play((), "good", 1000, True)
        for at, (tool, text) in enumerate(ends):
            play.calls[f"c{at}"] = (f"mcp__{'two' if two and at else 'one'}__{tool}", "{}")
            play.bodies = [{"messages": [*(play.bodies[0]["messages"] if play.bodies else []), {"role": "tool", "tool_call_id": f"c{at}", "content": text}]}]
        return [line.split(":")[0] for line in judge_mcp(play)]

    def tried(*reached):
        rows = [{"order": ["read", "stopWaiting"], "how": "term", "log": ["stopWaiting"] if one else []} for one in reached]
        return [line.split(":")[0] for line in never_tried(rows)]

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
        ("a stop that is carried on", stopped(), []),
        ("a stop with another name", stopped(name="ok"), ["stopped"]),
        ("a run that ended before its stop, for no reason", stopped(name="incomplete", before=()), ["stop"]),
        ("a stop with no result", stopped(name=None), ["stopped"]),
        ("a kill with no result", stopped("kill", None, lost=(half,)), []),
        ("a stop that takes long", stopped(late=STOP_S + 1), ["stopped"]),
        ("a stop that never comes", stopped(hung=True), ["stopped"]),
        ("a panic at the stop", stopped(err="panicked at x"), ["stopped"]),
        ("a process left by a stop", stopped(left=[1]), ["stopped"]),
        ("a process left by a kill", stopped("kill", None, lost=(half,), left=[1]), []),
        ("arrived text that the result lost", stopped(text=""), ["stopped"]),
        ("arrived text that the next request lost", stopped(lost=(half,)), ["carried"]),
        ("arrived text that a summary may stand for", stopped(lost=(half,), summary=True), []),
        ("an unread call that the next request lost", stopped(lost=(begun,)), ["carried"]),
        ("an unread call lost behind a summary", stopped(lost=(begun,), summary=True), ["carried"]),
        ("an unread call that a kill lost", stopped("kill", None, lost=(begun, half)), ["carried"]),
        ("the stopped run's prompt lost behind a summary", stopped(lost=whole[:1], summary=True), ["carried"]),
        ("the new message lost behind a summary", stopped(lost=whole[3:], summary=True), ["carried"]),
        ("a command that ran again", stopped(ran=(1, 2)), ["once"]),
        ("a place that is tried", tried(True, False), []),
        ("a place that is hardly tried", tried(True, False, False), ["reached"]),
        ("a journal torn in its last line", [torn(journal, 1).endswith(b"\n")], [False]),
        ("a journal torn after a line", [torn(journal, point) for point in (2, 4)], [b"".join(journal[:-1]), b"".join(journal[:-2])]),
        ("a journal torn before its prompt", [torn(journal, point) for point in (5, 6)], [None, None]),
        ("going on from a torn journal", tear(), []),
        ("a prompt lost after a tear", tear(lost=0), ["carried"]),
        ("an answer's text lost after a tear", tear(lost=1), ["carried"]),
        ("a result lost after a tear", tear(lost=2), ["carried"]),
        ("the new message lost after a tear", tear(lost=3), ["carried"]),
        ("a result lost behind a new summary", tear(lost=2, summary=True), []),
        ("going on from a torn journal with a summary", tear(of=summarized), []),
        ("a kept prompt lost after a summary", tear(lost=0, of=summarized), ["carried"]),
        ("a kept result lost after a summary", tear(lost=2, of=summarized), ["carried"]),
        ("a command that ran again after a tear", tear(again=2), ["once"]),
        ("a run that fails after a tear", tear(name="failed"), ["after the tear, stop"]),
        ("a server's results", served(("echo", "SAID"), ("crash", "mcp_server_exited: x"), ("echo", "mcp_server_exited: x")), []),
        ("a server's error as a result", served(("fail", "no such thing")), ["mcp"]),
        ("a good call with no result", served(("echo", "")), ["mcp"]),
        ("a big result that is lost", served(("big", "nothing at all")), ["mcp"]),
        ("a good call that ends in an error", served(("echo", "mcp_closed: x")), ["mcp"]),
        ("a dead server under another name", served(("garbage", "mcp_protocol_error"), ("echo", "mcp_server_exited")), ["mcp"]),
        ("the other server after one died", served(("crash", "mcp_server_exited"), ("echo", "mcp_server_exited"), two=True), ["mcp"]),
        ("the window's orders", len(orders("window", 2)), len(STEPS_THAT_FILL) ** 2 * len(SUMMARIES)),
        ("a timeout falls where the order says", [timeout_of(one) for one in (("read", "stopRunning", "cut"), ("cut", "stopRunning"))], [1, 2]),
        ("every core event exists", [name for name in (*CORE, *STEPS_THAT_FILL, *BEFORE_A_STOP, *AFTER_A_STOP) if name not in EVENTS], []),
    ]
    failed = [f"{name}: {got!r}, not {wanted!r}" for name, got, wanted in plants if got != wanted]
    print("\n".join(f"explore: self-test: {line}" for line in failed) or f"explore: self-test: {len(plants)} plants judged right")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description="Every short order of model and server events against one tongs binary.")
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("--events", choices=tuple(WINDOW), default="core")
    parser.add_argument("--depth", type=int)
    parser.add_argument("--window", type=int)
    parser.add_argument("--no-cached", action="store_true", help="the server names no cached count")
    parser.add_argument("--limit", type=int, default=0, help="this many of the orders, drawn with --seed")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--workers", type=int, help="half the cores; all of them for `torn` and `mcp`; twice as many for `stop`, whose runs mostly wait")
    parser.add_argument("--out", help="one JSON line an order")
    parser.add_argument("--order", help="run this one order, its events joined by ' > '")
    parser.add_argument("--summary", choices=SUMMARIES, help="what the summaries are: only these orders of a set, or with --order (good)")
    parser.add_argument("--how", choices=(*HOWS, "torn", *(f"torn{point}" for point in range(1, TEARS + 1))), default="term",
                        metavar="HOW", help=f"with a stop in --order: what stops the run ({', '.join(HOWS)}); or tornN: go on from its journal torn at point N")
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
