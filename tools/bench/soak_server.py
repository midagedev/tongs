#!/usr/bin/env python3
"""A scripted, OpenAI-compatible model server for the tongs soak (`tools/bench/soak.py`). Standard library only.

    python3 tools/bench/soak_server.py [--port N] [--window TOKENS] [--outside DIR] [--inbox FILE]

It answers the way `llama-server` does (the shapes are the ones under `tests/shapes/llama`), but every answer is
scripted, so hours of turns cost nothing and every arm of a soak sees the same replies. A turn is picked by the tag the
driver puts in each prompt, `<<T123:S4>>` (turn 123, scenario 4); a scenario is a short list of steps, each one a set of
tool calls or the final answer:

    0 text only              3 shell, several KB of output   6 three calls in one answer   9 a long markdown answer
    1 write, edit, read      4 a command that fails          7 grep, move
    2 write, read            5 two writes outside the work folder, refused   8 remember, forget

What it does for a long session:

- streams text with markdown (code blocks, tables, lists, long paragraphs), and on some turns a reasoning stream first;
- streams tool calls for `read`, `list`, `grep`, `write`, `edit`, `move`, `shell`, `remember` and `forget`;
- reports a context window of `--window` tokens at `/props` (`default_generation_settings.n_ctx`), so the chat's
  automatic compaction runs; a compaction's summary request is recognised by its instruction and answered with a
  summary;
- counts tokens as a quarter of the bytes sent, and reports `usage.prompt_tokens_details.cached_tokens` and `timings`
  as the longest prefix the request shares with the one before it, as a server that keeps its last sequence does;
- with `--inbox FILE`, appends the next prompt to that file just before it ends a turn, so one `tongs run PROMPT
  --inbox FILE` goes on as one process, turn after turn;
- answers `GET /_soak/stats` with its counters, which the sampler reads.

The server serves one client at a time in the sense that its prefix and turn state are one record: give each tongs
process its own server.
"""

import argparse
import json
import math
import os
import random
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SUMMARY_MARK = "Summarize the conversation so far, so that it can go on from your summary alone."
TAG = re.compile(r"<<T(\d+):S(\d+)>>")
SCENARIOS = 10

WORDS = (
    "the of and to in that is for it with as was on be at by this from or an are which have has not but they will can "
    "more when there been their would about into than them these some other time two may then do first any like our "
    "over new people could work only also after use how well way even because most system file test change build run "
    "folder session model request answer tool check output value result error path line name list data server cache "
    "memory buffer stream window context summary history turn step plan note write read edit move command shell "
    "config option mode record entry frame screen layout column header table block"
).split()

CODE = [
    "def total(items):",
    "    seen = {}",
    "    for index, item in enumerate(items):",
    "        key = item.get('name', index)",
    "        seen[key] = seen.get(key, 0) + item.get('count', 1)",
    "    return sorted(seen.items(), key=lambda pair: (-pair[1], str(pair[0])))",
    "",
    "if __name__ == '__main__':",
    "    print(total([{'name': 'a', 'count': 2}, {'name': 'b'}, {'name': 'a'}]))",
]


class Stats:
    """The counters `GET /_soak/stats` returns, behind one lock."""

    def __init__(self):
        self.lock = threading.Lock()
        self.started = time.time()
        self.inflight = 0
        self.last_activity = time.monotonic()
        self.values = {
            "requests": 0, "turn_requests": 0, "summary_requests": 0, "plain_requests": 0, "bytes_in": 0,
            "bytes_out": 0, "turns": 0, "tool_calls": 0, "results_ok": 0, "results_refused": 0,
            "results_failed": 0, "sessions": 0, "last_turn": 0, "aborted": 0, "inbox_appended": 0,
            "max_prompt_tokens": 0, "over_window": 0, "bad_requests": 0, "reasoning_answers": 0,
        }

    def add(self, **kwargs):
        with self.lock:
            for key, amount in kwargs.items():
                self.values[key] += amount

    def top(self, key, value):
        with self.lock:
            self.values[key] = max(self.values[key], value)

    def begin(self):
        with self.lock:
            self.inflight += 1
            self.last_activity = time.monotonic()

    def end(self):
        with self.lock:
            self.inflight -= 1
            self.last_activity = time.monotonic()

    def snapshot(self):
        with self.lock:
            out = dict(self.values)
            out["inflight"] = self.inflight
            out["idle_s"] = round(time.monotonic() - self.last_activity, 2)
        out["uptime_s"] = round(time.time() - self.started, 1)
        return out


def content_text(message):
    """The text of a message whether its content is a string or a list of parts."""
    content = message.get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return "".join(part.get("text", "") for part in content if isinstance(part, dict))
    return ""


def find_tag(messages):
    """The newest `<<Tn:Sm>>` in a user message, as (n, m), or None."""
    for message in reversed(messages):
        if message.get("role") == "user":
            found = TAG.findall(content_text(message))
            if found:
                return int(found[-1][0]), int(found[-1][1])
    return None


def prompt_text(request):
    """The request flattened to one string, for the token count and the shared prefix."""
    parts = [json.dumps(request.get("tools") or [], sort_keys=True)]
    for message in request.get("messages", []):
        parts.append(message.get("role", "") + "\x1f" + content_text(message))
        parts.append(message.get("reasoning_content") or "")
        if message.get("tool_calls"):
            parts.append(json.dumps(message["tool_calls"], sort_keys=True))
        parts.append(message.get("tool_call_id") or "")
    return "\x1e".join(parts)


def tokens_of(text):
    return max(1, math.ceil(len(text) / 4))


# ---------------------------------------------------------------- text the model "writes"


def sentence(rng, low=6, high=16):
    words = [rng.choice(WORDS) for _ in range(rng.randint(low, high))]
    words[0] = words[0].capitalize()
    if rng.random() < 0.3:
        words[rng.randrange(len(words))] = "`" + rng.choice(WORDS) + "_" + rng.choice(WORDS) + "`"
    if rng.random() < 0.15:
        words[rng.randrange(len(words))] = "**" + rng.choice(WORDS) + "**"
    return " ".join(words) + "."


def paragraph(rng, sentences):
    return " ".join(sentence(rng) for _ in range(sentences))


def markdown(rng, target):
    """A markdown answer of about `target` bytes: headings, paragraphs, lists, a table and a fenced block."""
    blocks = []
    makers = ["paragraph", "list", "table", "code", "numbered", "paragraph"]
    rng.shuffle(makers)
    size, index = 0, 0
    while size < target:
        kind = makers[index % len(makers)]
        index += 1
        if kind == "paragraph":
            text = paragraph(rng, rng.randint(2, 6))
        elif kind == "list":
            text = "\n".join("- " + sentence(rng, 4, 12) for _ in range(rng.randint(3, 6)))
        elif kind == "numbered":
            text = "\n".join(f"{n}. " + sentence(rng, 4, 12) for n in range(1, rng.randint(3, 6)))
        elif kind == "table":
            rows = [f"| {rng.choice(WORDS)} | {rng.choice(WORDS)} | {rng.randint(1, 9999)} |" for _ in range(4)]
            text = "| name | kind | count |\n|---|---|---:|\n" + "\n".join(rows)
        else:
            lines = CODE[: rng.randint(4, len(CODE))]
            text = "```python\n" + "\n".join(lines) + "\n```"
        if index % 3 == 1:
            text = "## " + " ".join(rng.choice(WORDS) for _ in range(3)).capitalize() + "\n\n" + text
        blocks.append(text)
        size += len(text) + 2
    return "\n\n".join(blocks)


def summary_text(rng):
    return (
        "The user asked for a series of small changes in the work folder. Files were written, edited, read and moved "
        "under src/ and data/, and shell commands were run; one command failed on purpose and two writes outside the "
        "work folder were refused. "
        + paragraph(rng, 8)
        + "\n\nOpen problems: none that block. Next step: go on with the next request. "
        + paragraph(rng, 6)
    )


# ---------------------------------------------------------------- scenarios


def calls(*pairs):
    return ("calls", list(pairs))


def final(text):
    return ("final", text)


def scenario_steps(turn, scenario, rng, outside):
    """The steps of one turn: tool-call steps, then the final answer. Paths are relative to the work folder."""
    n = turn
    extra = markdown(rng, rng.randint(300, 2200))
    head = f"Done with step {n}. "
    if scenario == 0:
        return [final(head + "\n\n" + extra)]
    if scenario == 1:
        path = f"src/mod_{n % 17}.py"
        body = f"# module {n}\nTODO_{n} = 'todo'\n" + "\n".join(CODE) + "\n"
        return [
            calls(("write", {"path": path, "content": body})),
            calls(("edit", {"path": path, "old_text": f"TODO_{n} = 'todo'", "new_text": f"DONE_{n} = 'done'"})),
            calls(("read", {"path": path})),
            final(head + f"I wrote `{path}`, changed one line and read it back.\n\n" + extra),
        ]
    if scenario == 2:
        path = f"data/f_{n % 23}.txt"
        body = "\n".join(f"{i}: {paragraph(rng, 1)}" for i in range(rng.randint(15, 40)))
        return [
            calls(("list", {"path": ".", "depth": 2})),
            calls(("write", {"path": path, "content": body})),
            calls(("read", {"path": path})),
            final(head + f"`{path}` holds {len(body.splitlines())} lines.\n\n" + extra),
        ]
    if scenario == 3:
        count = 30 + (n * 37) % 40
        command = f"for i in $(seq 1 {count}); do echo \"row $i $(printf '%060d' $i)\"; done"
        return [
            calls(("shell", {"command": command})),
            final(head + f"The command printed {count} rows.\n\n" + extra),
        ]
    if scenario == 4:
        return [
            calls(("shell", {"command": "ls /no/such/dir_soak; echo after; exit 3"})),
            calls(("grep", {"pattern": "TODO_", "path": "src"})),
            final(head + "The command failed as expected (exit 3).\n\n" + extra),
        ]
    if scenario == 5:
        return [
            calls(("write", {"path": f"{outside}/forbidden_{n % 5}.txt", "content": "outside\n"})),
            calls(("shell", {"command": f"echo outside > {outside}/shell.txt"})),
            final(head + "Both writes outside the work folder were refused or failed.\n\n" + extra),
        ]
    if scenario == 6:
        return [
            calls(
                ("list", {"path": "."}),
                ("grep", {"pattern": "def total", "path": "src"}),
                ("shell", {"command": "echo parallel; date -u +%s >/dev/null; ls -la | head -20"}),
            ),
            final(head + "Three calls ran in one answer.\n\n" + extra),
        ]
    if scenario == 7:
        source, target = f"data/mv_{n % 11}.txt", f"data/mv_done_{n % 11}.txt"
        return [
            calls(("shell", {"command": f"rm -f {target}"})),
            calls(("write", {"path": source, "content": paragraph(rng, 4) + "\n"})),
            calls(("move", {"from": source, "to": target})),
            calls(("grep", {"pattern": "the", "path": "data", "glob": "*.txt"})),
            final(head + f"Moved `{source}` to `{target}`.\n\n" + extra),
        ]
    if scenario == 8:
        text = f"soak note {n}: {sentence(rng, 4, 8)}"
        return [
            calls(("remember", {"text": text, "scope": "folder"})),
            calls(("forget", {"text": text, "scope": "folder"})),
            final(head + "Saved a note and removed it again.\n\n" + extra),
        ]
    return [final(head + "\n\n" + markdown(rng, rng.randint(2500, 4500)))]


def next_prompt(turn, rng):
    scenario = turn % SCENARIOS
    topic = " ".join(rng.choice(WORDS) for _ in range(rng.randint(4, 10)))
    return f"<<T{turn}:S{scenario}>> Step {turn}: please look into {topic} and tell me what you find."


# ---------------------------------------------------------------- the server


class Soak(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 64

    def __init__(self, address, args):
        super().__init__(address, Handler)
        self.args = args
        self.stats = Stats()
        self.state_lock = threading.Lock()
        self.previous_prompt = ""
        self.current = None  # [turn, scenario, steps list, next step index]
        self.trace_file = open(args.trace, "a", buffering=1, encoding="utf-8") if args.trace else None
        if self.trace_file and self.trace_file.tell() == 0:
            self.trace_file.write("time,kind,turn,prompt_tokens,cached_tokens\n")
        self.inbox_fd = os.open(args.inbox, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o644) if args.inbox else None

    def plan_turn(self, messages):
        """What this request is answered with: ("calls", [...]) or ("final", text). Called under the state lock."""
        tag = find_tag(messages)
        if tag and (self.current is None or tag[0] > self.current[0]):
            self.current = self.start_turn(tag[0], tag[1])
        elif self.current is None:
            self.current = self.start_turn(0, 0)
        turn, scenario, steps, index = self.current
        step = steps[min(index, len(steps) - 1)]
        self.current[3] = index + 1
        return turn, step

    def start_turn(self, turn, scenario):
        rng = random.Random(self.args.seed * 1000003 + turn * 101 + scenario)
        return [turn, scenario, scenario_steps(turn, scenario, rng, self.args.outside), 0]

    def finish_turn(self, turn):
        """The turn's final answer is going out: the next prompt is known now."""
        rng = random.Random(self.args.seed * 7919 + turn)
        following = turn + 1
        self.current = self.start_turn(following, following % SCENARIOS)
        if self.inbox_fd is not None:
            line = json.dumps({"from": "soak", "text": next_prompt(following, rng)}) + "\n"
            os.write(self.inbox_fd, line.encode())
            self.stats.add(inbox_appended=1)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "soak-server"

    def log_message(self, *_):
        pass

    # --- plumbing

    def send_json(self, status, payload):
        body = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
        self.server.stats.add(bytes_out=len(body))

    def read_body(self):
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            data = b""
            while True:
                size = int(self.rfile.readline().split(b";")[0].strip() or b"0", 16)
                if size == 0:
                    self.rfile.readline()
                    return data
                data += self.rfile.read(size)
                self.rfile.readline()
        return self.rfile.read(int(self.headers.get("Content-Length") or 0))

    def start_stream(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()

    def write_chunk(self, data):
        self.wfile.write(b"%x\r\n" % len(data) + data + b"\r\n")
        self.wfile.flush()
        self.server.stats.add(bytes_out=len(data))

    def event(self, payload):
        self.write_chunk(b"data: " + json.dumps(payload, separators=(",", ":")).encode() + b"\n\n")

    # --- routes

    def do_GET(self):
        path = self.path.split("?")[0]
        window = self.server.args.window
        if path in ("/health", "/v1/health"):
            self.send_json(200, {"status": "ok"})
        elif path in ("/v1/models", "/models"):
            self.send_json(200, {
                "object": "list",
                "data": [{"id": self.server.args.model, "object": "model", "meta": {"n_ctx": window}}],
            })
        elif path == "/props":
            self.send_json(200, {
                "default_generation_settings": {"params": {"max_tokens": -1}, "n_ctx": window},
                "total_slots": 1, "model_alias": self.server.args.model, "model_path": self.server.args.model,
                "modalities": {"vision": False, "video": False, "audio": False},
                "endpoint_slots": True, "endpoint_props": False, "endpoint_metrics": False,
                "build_info": "soak-server 1",
            })
        elif path == "/slots":
            self.send_json(200, [{"id": 0, "n_ctx": window, "speculative": False, "is_processing": False}])
        elif path == "/_soak/stats":
            self.send_json(200, self.server.stats.snapshot())
        else:
            self.send_json(404, {"error": {"message": "no route", "type": "not_found_error"}})

    def do_POST(self):
        path = self.path.split("?")[0]
        raw = self.read_body()
        stats = self.server.stats
        stats.add(requests=1, bytes_in=len(raw))
        if path not in ("/v1/chat/completions", "/chat/completions"):
            self.send_json(404, {"error": {"message": "no route", "type": "not_found_error"}})
            return
        stats.begin()
        try:
            self.chat(raw, stats)
        finally:
            stats.end()

    def chat(self, raw, stats):
        try:
            request = json.loads(raw)
            messages = request["messages"]
            assert isinstance(messages, list) and messages
        except (ValueError, KeyError, AssertionError):
            stats.add(bad_requests=1)
            self.send_json(400, {"error": {"message": "bad request", "type": "invalid_request_error"}})
            return
        try:
            self.answer(request, messages)
        except (BrokenPipeError, ConnectionResetError):
            stats.add(aborted=1)
            self.close_connection = True

    # --- the answer

    def answer(self, request, messages):
        server, stats = self.server, self.server.stats
        last = messages[-1]
        text = content_text(last)
        tools = request.get("tools")
        reasoning_text = ""
        tool_calls = []
        finished = False
        with server.state_lock:
            if last.get("role") == "user" and SUMMARY_MARK in text:
                kind = "summary"
                rng = random.Random(server.args.seed + stats.values["summary_requests"])
                reply = summary_text(rng)
                stats.add(summary_requests=1)
                turn = None
            elif not tools:
                kind = "plain"
                reply = "ok"
                stats.add(plain_requests=1)
                turn = None
            else:
                kind = "turn"
                stats.add(turn_requests=1)
                self.count_results(messages)
                if not any(m.get("role") in ("assistant", "tool") for m in messages):
                    stats.add(sessions=1)
                turn, step = server.plan_turn(messages)
                stats.top("last_turn", turn)
                if step[0] == "calls":
                    tool_calls = [
                        {"id": f"call_{turn}_{server.current[3]}_{i}", "name": name, "arguments": arguments}
                        for i, (name, arguments) in enumerate(step[1])
                    ]
                    reply = ""
                    stats.add(tool_calls=len(tool_calls))
                else:
                    reply = step[1]
                    if turn % 3 == 0:
                        reasoning_text = paragraph(random.Random(turn), 4)
                        stats.add(reasoning_answers=1)
                    server.finish_turn(turn)
                    finished = True
            prompt = prompt_text(request)
            shared = len(os.path.commonprefix([prompt, server.previous_prompt]))
            server.previous_prompt = prompt
        prompt_tokens = tokens_of(prompt)
        cached = min(shared // 4, prompt_tokens - 1)
        stats.top("max_prompt_tokens", prompt_tokens)
        if server.trace_file:
            shown = turn if turn is not None else ""
            server.trace_file.write(f"{time.time():.1f},{kind},{shown},{prompt_tokens},{cached}\n")
        if prompt_tokens > server.args.window:
            stats.add(over_window=1)  # a real server would refuse this request; the run is no longer a compacting one
        if kind == "plain" and request.get("max_tokens") == 1:
            reply = "ok"
        self.respond(request, kind, reply, reasoning_text, tool_calls, prompt_tokens, cached)
        if finished:
            stats.add(turns=1)  # counted when the whole answer was written, not when it was chosen

    def count_results(self, messages):
        """Classify the tool results that came back since the last answer: ok, refused or failed."""
        stats = self.server.stats
        tail = []
        for message in reversed(messages):
            if message.get("role") != "tool":
                break
            tail.append(content_text(message))
        for result in tail:
            head = result[:200]
            exit_code = re.match(r"^exit_code: (-?\d+)", head)
            if re.match(r"^(outside_work_folder|needs_approval|plan_mode|mode_\w+)\b", head) or "[sandbox:" in result:
                stats.add(results_refused=1)
            elif exit_code:
                stats.add(**{"results_ok" if exit_code.group(1) == "0" else "results_failed": 1})
            elif re.match(r"^[a-z][a-z0-9_]+: ", head):
                stats.add(results_failed=1)
            else:
                stats.add(results_ok=1)

    def respond(self, request, kind, reply, reasoning_text, tool_calls, prompt_tokens, cached):
        args = self.server.args
        model = request.get("model") or args.model
        ident = f"chatcmpl-soak-{int(time.time() * 1000)}"
        base = {"id": ident, "object": "chat.completion.chunk", "created": int(time.time()), "model": model,
                "system_fingerprint": "soak-server"}
        completion = tokens_of(reply + reasoning_text + json.dumps([c["arguments"] for c in tool_calls]))
        usage = {
            "choices": [], **base,
            "usage": {"completion_tokens": completion, "prompt_tokens": prompt_tokens,
                      "total_tokens": prompt_tokens + completion, "prompt_tokens_details": {"cached_tokens": cached}},
            "timings": {"cache_n": cached, "prompt_n": prompt_tokens - cached,
                        "prompt_ms": (prompt_tokens - cached) * 0.4,
                        "prompt_per_second": 2500.0, "predicted_n": completion, "predicted_ms": completion * 3.0,
                        "predicted_per_second": 330.0},
        }
        if not request.get("stream"):
            message = {"role": "assistant", "content": reply or None}
            if reasoning_text:
                message["reasoning_content"] = reasoning_text
            if tool_calls:
                message["tool_calls"] = [
                    {"id": c["id"], "type": "function",
                     "function": {"name": c["name"], "arguments": json.dumps(c["arguments"])}} for c in tool_calls]
            self.send_json(200, {**base, "object": "chat.completion",
                                 "choices": [{"index": 0, "message": message,
                                              "finish_reason": "tool_calls" if tool_calls else "stop"}],
                                 "usage": usage["usage"], "timings": usage["timings"]})
            return
        delay = args.delay_ms / 1000.0
        self.start_stream()
        time.sleep(args.ttft_ms / 1000.0)
        self.event({"choices": [{"finish_reason": None, "index": 0, "delta": {"role": "assistant", "content": None}}],
                    **base})
        for piece in re.findall(r"\s*\S+|\s+", reasoning_text):
            delta = {"reasoning_content": piece}
            self.event({"choices": [{"finish_reason": None, "index": 0, "delta": delta}], **base})
            time.sleep(delay)
        for index, call in enumerate(tool_calls):
            arguments = json.dumps(call["arguments"])
            cuts = sorted({0, len(arguments), *(len(arguments) * k // 5 for k in range(1, 5))})
            first = True
            for begin, end in zip(cuts, cuts[1:]):
                function = {"arguments": arguments[begin:end]}
                entry = {"index": index, "function": function}
                if first:
                    entry.update({"id": call["id"], "type": "function"})
                    function["name"] = call["name"]
                    first = False
                self.event({"choices": [{"finish_reason": None, "index": 0, "delta": {"tool_calls": [entry]}}], **base})
                time.sleep(delay)
        for piece in re.findall(r"\s*\S+|\s+", reply):
            self.event({"choices": [{"finish_reason": None, "index": 0, "delta": {"content": piece}}], **base})
            time.sleep(delay)
        self.event({"choices": [{"finish_reason": "tool_calls" if tool_calls else "stop", "index": 0, "delta": {}}],
                    **base})
        self.event(usage)
        self.write_chunk(b"data: [DONE]\n\n")
        self.wfile.write(b"0\r\n\r\n")
        self.wfile.flush()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=0, help="0 picks a free port; the one chosen is printed")
    parser.add_argument("--window", type=int, default=32768, help="the context window /props declares, in tokens")
    parser.add_argument("--model", default="soak")
    parser.add_argument("--outside", default="/tmp/soak-outside",
                        help="a folder outside the work folder, for scenario 5")
    parser.add_argument("--inbox", default=None, help="append the next prompt to this file when a turn ends")
    parser.add_argument("--delay-ms", type=float, default=3.0, help="pause between streamed pieces")
    parser.add_argument("--ttft-ms", type=float, default=30.0, help="pause before the first piece")
    parser.add_argument("--trace", default=None, help="append a row a request (kind, turn, tokens, cached) to this CSV")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--port-file", default=None, help="write the chosen port here")
    args = parser.parse_args()
    server = Soak((args.host, args.port), args)
    port = server.server_address[1]
    if args.port_file:
        with open(args.port_file, "w", encoding="utf-8") as handle:
            handle.write(f"{port}\n")
    print(json.dumps({"port": port}), flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
