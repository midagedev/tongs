#!/usr/bin/env python3
"""Every short order of a person's acts in `tongs chat`, at every place of a turn, with no model. Linux, Python 3 only.

    python3 tools/explore/chat.py --binary PATH [--depth N] [--steps 2] [--places A,B] [--pace slow|fast] [--limit N] [--seed N]
                                  [--times N] [--workers N] [--out FILE]
    python3 tools/explore/chat.py --binary PATH --order 'streaming: say esc' [--pace slow|fast] [--dump FOLDER]
    python3 tools/explore/chat.py --self-test

A scripted server plays the model and holds its answer at a place; the acts are typed into the chat's pseudo-terminal there,
and the answer goes on. Then the chat is brought to rest, one more message is sent, and the chat is quit and opened again.
docs/explore.md says what the places and acts are and what a clean run does not show.

The rules:

- alive      the chat comes to rest after each place, ends when it is asked to, and does not panic
- rest       at rest the screen does not say that something is queued, waited for or stopping
- said       every text the person typed is in the journal once, or in the composer, or was cleared by their own Ctrl-C; in the
             order typed; and what was queued does not go when the turn before it was stopped
- answer     what the person saw of an answer stays on the screen and in the journal, once; a whole one is drawn to its end; and
             every message gets one, unless the person stopped something
- stop       a stopped turn does not go on to its answer, and a stopped compaction compacts nothing
- acts       /compact compacts, /new leaves the session and Shift-Tab changes the mode
- consent    a command of the model runs once if it was allowed and never if not; a `!` line runs at most once
- pairs, extends, objects   of every request, as in explore.py
- terminal   at the end the terminal is as it was: main screen, cursor shown, no paste or focus reports, line editing on
- reopened   the session opened again shows the answers of its journal, once each, and sends nothing by itself
- processes  no process is left
- mcp        a call to a server ends in its result or its named failure, a tool that is always allowed asks once, and a server that failed at its start is told

Exit: 0 no rule broken, 1 a rule broken (the shortest order for each is printed), 2 misuse.
"""

import argparse
import collections
import fcntl
import glob
import itertools
import json
import multiprocessing
import os
import pty
import random
import re
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
import unicodedata
from http.server import ThreadingHTTPServer

import explore as base
import hooks as hooked

REST_S = 20
QUIET_S = 0.12
ARMED_S = 0.45
COLS, ROWS, NARROW = 80, 24, (56, 16)
WINDOW = 32768
QUERY = b"\x1b[?u\x1b[c"
PLACES = ("waiting", "thinking", "streaming", "calling", "early", "card", "running", "retrying", "cut", "ended", "idle", "summarizing")
# A hook that runs while the person acts, and then answers so; `hang` is ended by its timeout of 2 s, `over` by the chat after 5 s, and the others wait for the acts.
AT_A_HOOK = {"session_start": ("pass", "context", "exit1", "hang"), "user_prompt": ("pass", "context", "block", "exit1", "hang"),
             "pre_tool": ("pass", "deny", "ask", "exit1", "hang"), "post_tool": ("pass", "feedback", "exit1", "hang"),
             "stop": ("pass", "continue", "exit1", "hang"), "pre_compact": ("pass", "instruction", "exit1", "hang"), "session_end": ("pass", "exit1", "hang", "over"), "notify": ("pass", "exit1", "hang")}
HOOKED = tuple(f"{place}={act}" for place, acts in AT_A_HOOK.items() for act in acts)
# A call to an MCP server: `asked` holds at its card, and at the others the server holds the call while the person acts and then does so.
SERVED = {"served-echo": "SAID", "served-big": "xxxxxxxx", "served-fail": "mcp_tool_error", "served-refuse": "mcp_server_error",
          "served-crash": "mcp_server_exited", "served-close": "mcp_server_exited", "served-garbage": "mcp_protocol_error"}
SERVING = ("asked", *SERVED)
# A server that did this is gone for the rest of the chat: a later call to it ends at once with the same name.
DYING = ("served-crash", "served-close", "served-garbage")
HELD = ("waiting", "thinking", "streaming", "calling", "running", *SERVED)
CARDS = ("early", "card", "asked")
ASKS_AT_A_HOOK = tuple(f"notify={act}" for act in AT_A_HOOK["notify"])
CARDS = (*CARDS, *ASKS_AT_A_HOOK)
RUNNING = ("running", *SERVED)
BEFORE_THE_ANSWER = ("session_start", "user_prompt", "pre_tool", "post_tool")
TOLD = {"exit1": "exited with status 1", "hang": "timed out", "over": "the chat waits 5 s for session_end hooks"}
UNHEARD = "the message you stopped is not in the session"
UNSENT = "the chat ended before the request was sent"
TEXTS = {"say": ("MSG", "MSG-{0}. go on\r"), "bang": ("BANG", "!echo BANG-{0}. >> bang.txt\r"), "draft": ("DRAFT", "DRAFT-{0}. "),
         "paste": ("PASTE", "\x1b[200~PASTE-{0}. one\nPART-{0}. two\x1b[201~\r")}
KEYS = {"esc": "\x1b", "ctrlC": "\x03", "up": "\x1b[A", "down": "\x1b[B", "new": "/new\r", "compact": "/compact\r", "mode": "\x1b[Z", "inspect": "\x18",
        "tree": "/tree\r", "sessions": "\x0f", "ctrlB": "\x02", "yes": "y", "no": "n", "always": "a"}
SIGNALS = {"term": signal.SIGTERM, "hup": signal.SIGHUP, "kill": signal.SIGKILL}
ENDS = ("quit", "gone", *SIGNALS)
ACTS = (*TEXTS, "esc", "ctrlC", "up", "new", "compact", "mode", "inspect", "tree", "sessions", "resize")
VIEWS = ("inspect", "tree", "sessions")
PAIRED = ("say", "bang", "draft", "esc", "ctrlC", "up", "compact", "resize")
MARK = re.compile(r"(?:MSG|DRAFT|PASTE|PROMPT|BANG|LAST|ANSWER|TAIL|RAN)-\d+\.")


class Screen:
    """The part of a terminal that the chat draws with; a sequence it does not know is kept in `unknown`."""

    def __init__(self, cols, rows):
        self.cols, self.height = cols, rows
        self.above, self.main, self.other = [], [[] for _ in range(rows)], None
        self.row = self.col = 0
        self.wrap = False
        self.modes, self.state, self.unknown, self.rest = {"25": True}, None, [], ""
        self.states = []

    def fitted(self, lines, row, rows):
        """A lower screen pushes its first rows up, as xterm does; nothing is wrapped again."""
        while len(lines) > rows:
            if row < len(lines) - 1 and not any(lines[-1]):
                lines.pop()
            else:
                self.above.append(lines.pop(0))
                row = max(0, row - 1)
        return lines + [[] for _ in range(rows - len(lines))], row

    def resize(self, cols, rows):
        if self.other is None:
            self.main, self.row = self.fitted(self.main, self.row, rows)
        else:
            self.other = (*self.fitted(self.other[0], self.other[1], rows), self.other[2])
            self.main, self.row = (self.main + [[] for _ in range(rows)])[:rows], min(self.row, rows - 1)
        self.cols, self.height, self.wrap, self.col = cols, rows, False, min(self.col, cols - 1)

    def feed(self, text):
        text, self.rest = self.rest + text, ""
        at = 0
        while at < len(text):
            if text[at] != "\x1b":
                self.put(text[at])
                at += 1
                continue
            found = re.compile(r"\x1b(?:\[([0-9;:?<>=]*)([@-~])|\]([^\x07\x1b]*)(?:\x07|\x1b\\)|([^\[\]]))").match(text, at)
            if not found:
                self.rest = text[at:]
                return
            at = found.end()
            if found[2]:
                self.control(found[1], found[2])
            elif found[3] is not None:
                if found[3].startswith("7501;"):
                    self.state = re.search(r"state=(\w+)", found[3])[1]
                    self.states.append(self.state)
            elif found[4] not in ">=":
                self.unknown.append(found[0])

    def line(self):
        row = self.main[self.row]
        row += [" "] * (self.col - len(row))
        return row

    def put(self, char):
        if char == "\r":
            self.col, self.wrap = 0, False
        elif char == "\n":
            self.down()
        elif char == "\b":
            self.col = max(0, self.col - 1)
        elif char >= " ":
            wide = 0 if unicodedata.combining(char) or char in "\u200d\ufe0f" else 2 if unicodedata.east_asian_width(char) in "WF" else 1
            if not wide:
                return
            if self.wrap or self.col + wide > self.cols:
                self.col, self.wrap = 0, False
                self.down()
            row = self.line()
            row[self.col : self.col + wide] = [char, ""][:wide]
            self.col += wide
            if self.col >= self.cols:
                self.col, self.wrap = self.cols - 1, True

    def down(self):
        self.wrap = False
        if self.row < self.height - 1:
            self.row += 1
            return
        gone = self.main.pop(0)
        if self.other is None:
            self.above.append(gone)
        self.main.append([])

    def control(self, given, final):
        if final in "mtcqn" or (final == "u" and given[:1] in tuple("?<>=")):
            return
        if final in "hl":
            for mode in given.lstrip("?").split(";"):
                self.modes[mode] = final == "h"
                if mode == "1049" and (final == "h") != (self.other is not None):
                    if final == "h":
                        self.other, self.main = (self.main, self.row, self.col), [[] for _ in range(self.height)]
                    else:
                        (self.main, self.row, self.col), self.other = self.other, None
                        self.col = min(self.col, self.cols - 1)
            return
        numbers = [int(part) if part.isdigit() else 0 for part in given.split(";")]
        n = max(1, numbers[0])
        self.wrap = False
        if final == "A":
            self.row = max(0, self.row - n)
        elif final == "B":
            self.row = min(self.height - 1, self.row + n)
        elif final == "C":
            self.col = min(self.cols - 1, self.col + n)
        elif final == "D":
            self.col = max(0, self.col - n)
        elif final == "G":
            self.col = min(self.cols, n) - 1
        elif final == "H":
            self.row, self.col = min(self.height, n) - 1, min(self.cols, max(1, (numbers + [1])[1])) - 1
        elif final == "K" and numbers[0] == 0:
            del self.main[self.row][self.col :]
        elif final == "K" and numbers[0] == 1:
            row = self.line()
            row[: self.col + 1] = [" "] * min(len(row), self.col + 1)
        elif final == "K":
            self.main[self.row] = []
        elif final == "J":
            if numbers[0] == 0:
                del self.main[self.row][self.col :]
                self.main[self.row + 1 :] = [[] for _ in self.main[self.row + 1 :]]
            else:
                self.main = [[] for _ in self.main]
                if numbers[0] == 3:
                    self.above = []
        else:
            self.unknown.append(f"CSI {given}{final}")

    def rows(self):
        shown = self.main if self.other is None else self.other[0]
        return ["".join(row).rstrip() for row in [*self.above, *shown]]

    def text(self):
        return "\n".join(self.rows())

    def composer(self):
        """The rows from the last `› ` on; an empty text where none is drawn."""
        shown = ["".join(row).rstrip() for row in self.main]
        starts = [at for at, row in enumerate(shown) if row.startswith("›")]
        return "\n".join(shown[starts[-1] :]) if starts else ""


class Talk(base.Play):
    """What the server plays to one chat: a place for each `PROMPT-n.`, and a whole answer to everything else."""

    def __init__(self, places):
        super().__init__((), "good", WINDOW, True)
        self.places, self.served, self.active = list(places), set(), 0
        self.reached, self.release = threading.Event(), threading.Event()
        self.hold_summary, self.renewed, self.dropped = False, False, set()

    def see(self, body, is_summary):
        if self.renewed and len(body["messages"]) == 2 and body["messages"] != self.last:
            self.last = None
        super().see(body, is_summary)

    def hold(self):
        self.reached.set()
        self.release.wait(base.HANG_S)

    def place(self, messages):
        said = base.content(messages[-1]) if messages[-1]["role"] == "user" else ""
        for number, place in enumerate(self.places, 1):
            if f"PROMPT-{number}." in said and number not in self.served:
                self.served.add(number)
                return number, place
        return 0, "text"


class Server(base.Server):
    def do_POST(self):
        play = self.server.play
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)))
        if not self.path.endswith("/chat/completions"):
            self.refuse(404, "not_found_error", "not found")
            return
        with play.lock:
            play.active += 1
        try:
            self.answer(play, body)
        except OSError:
            pass
        finally:
            with play.lock:
                play.active -= 1

    def answer(self, play, body):
        messages = body["messages"]
        prompt = base.tokens(messages) + base.tokens(body.get("tools") or [])
        summary = base.asks_summary(messages)
        probe = not body.get("tools") and len(messages) <= 2 and not summary
        with play.lock:
            number, place = (0, "text")
            if not probe:
                play.requests += 1
                play.see(body, summary)
                if not summary:
                    number, place = play.place(messages)
            turn = play.requests
        if place == "waiting" or (summary and play.hold_summary):
            play.hold()
        if place == "retrying":
            self.json({"error": {"message": "busy", "type": "overloaded_error", "code": 503}}, 503, (("Retry-After", "1"),))
            play.reached.set()
            return
        self.send_response(200)
        for name, text in (("Content-Type", "text/event-stream"), ("Connection", "close")):
            self.send_header(name, text)
        self.end_headers()
        self.close_connection = True

        def send(piece, finish=None, usage=None):
            choice = {"index": 0, "delta": piece, "finish_reason": finish}
            chunk = {"id": f"c{turn}", "object": "chat.completion.chunk", "created": 1, "model": "m", "choices": [choice]}
            self.wfile.write(b"data: " + json.dumps({**chunk, **({"usage": usage} if usage else {})}).encode() + b"\n\n")
            self.wfile.flush()

        def end(finish):
            send({}, finish, {"prompt_tokens": prompt, "completion_tokens": 9, "total_tokens": prompt + 9})
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()

        def begin_call(name):
            send({"tool_calls": [{"index": 0, "id": f"x{turn}", "type": "function", "function": {"name": name, "arguments": ""}}]})

        def arguments(text):
            send({"tool_calls": [{"index": 0, "function": {"arguments": text}}]})

        if probe:
            send({"content": "ok"})
            end("stop")
        elif summary:
            send({"content": "SUMMARY: the task is to do what was asked, and the files a.txt and b.txt were read. " * 8})
            end("stop")
        elif place == "calling":
            begin_call("read")
            arguments('{"path":')
            play.hold()
            arguments('"a.txt"}')
            end("tool_calls")
        elif place.startswith("post_tool"):
            begin_call("read")
            arguments('{"path":"a.txt"}')
            end("tool_calls")
        elif place in SERVING:
            begin_call(f"mcp__one__{place.partition('-')[2] or 'echo'}")
            arguments(json.dumps({"mark": f"RAN-{number}.", "go": f"go-{number}" if place in SERVED else ""}))
            end("tool_calls")
        elif place in ("early", "card", "running") or place.startswith(("pre_tool", "notify")):
            wait = f"; while [ ! -e go-{number} ]; do sleep 0.02; done" if place == "running" else ""
            begin_call("shell")
            arguments(json.dumps({"command": f"echo RAN-{number}. >> ran.txt{wait}"}))
            end("tool_calls")
        else:
            if place == "thinking":
                send({"reasoning_content": "I think about it. "})
                play.hold()
            send({"content": f"ANSWER-{turn}. The first half"})
            if place == "cut":
                play.dropped.add(f"ANSWER-{turn}.")
                self.connection.shutdown(socket.SHUT_RDWR)
                play.reached.set()
                return
            if place == "streaming":
                play.hold()
            send({"content": f" TAIL-{turn}. and the second half."})
            end("stop")
            if place == "ended":
                play.reached.set()


class Chat:
    """`tongs chat` on a pseudo-terminal."""

    def __init__(self, binary, folder, port, more=(), variables=()):
        self.folder, self.work = folder, os.path.join(folder, "work")
        self.screen, self.raw, self.last_output = Screen(COLS, ROWS), b"", time.monotonic()
        self.master, self.slave = pty.openpty()
        self.size(COLS, ROWS)
        environment = {"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": folder, "TMPDIR": folder, "LANG": "C.UTF-8", "TERM": "xterm-256color",
                       "TONGS_ASK_BUDGET": "off", "TONGS_REDUCED_MOTION": "1", **dict(variables)}
        command = [binary, "chat", *more, "--endpoint", f"http://127.0.0.1:{port}/v1", "--model", "m", "--state-dir", os.path.join(folder, "state"),
                   "--work", self.work]
        self.before = termios.tcgetattr(self.slave)
        self.child = subprocess.Popen(command, cwd=self.work, env=environment, stdin=self.slave, stdout=self.slave, stderr=self.slave,
                                      start_new_session=True, preexec_fn=lambda: fcntl.ioctl(0, termios.TIOCSCTTY, 0))
        self.partial = b""

    def size(self, cols, rows):
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def hang_up(self):
        """The terminal goes away, as when its window is closed."""
        os.close(self.slave)
        os.close(self.master)
        self.master = self.slave = None

    def pump(self, seconds):
        if self.master is None:
            time.sleep(seconds)
            return
        if not select.select([self.master], [], [], seconds)[0]:
            return
        chunk = os.read(self.master, 65536)
        self.raw += chunk
        self.last_output = time.monotonic()
        for _ in range((self.raw[-len(chunk) - len(QUERY) + 1 :]).count(QUERY)):
            os.write(self.master, b"\x1b[?62;c")
        whole = self.partial + chunk
        text = whole.decode(errors="ignore")
        for cut in range(1, 4):
            try:
                text = whole[: len(whole) - cut + 1].decode()
                self.partial = whole[len(whole) - cut + 1 :]
                break
            except UnicodeDecodeError:
                self.partial = b""
        self.screen.feed(text)

    def until(self, test, seconds=REST_S):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if test():
                return True
            self.pump(0.01)
        return test()

    def quiet(self, seconds=QUIET_S):
        return time.monotonic() - self.last_output > seconds

    def drain(self):
        """What an ended chat wrote last."""
        while self.master is not None and select.select([self.master], [], [], 0.05)[0]:
            self.pump(0)

    def settle_keys(self):
        began = time.monotonic()
        self.until(lambda: time.monotonic() - began > 0.04 and self.quiet(0.04), 0.5)

    def write(self, text):
        os.write(self.master, text.encode())
        self.last_output = time.monotonic()

    def close(self):
        if self.child.poll() is None:
            self.child.kill()
        self.child.wait()
        if self.master is not None:
            self.hang_up()


class Stuck(Exception):
    pass


class Person:
    """Types one order into a chat, and keeps what they did and saw."""

    def __init__(self, chat, play, pace):
        self.chat, self.play, self.pace = chat, play, pace
        self.typed, self.cleared, self.kept, self.seen, self.allowed = [], set(), set(), set(), collections.Counter()
        self.number, self.ended, self.odd, self.too_early, self.refused = 0, None, set(), False, False
        self.holds_keys, self.always, self.asked_again = False, False, False

    def undrawn(self):
        """A draft typed while a session_end hook holds the chat: it is drawn after the hook, and a Ctrl-C of then clears it."""
        text = self.chat.screen.text()
        return {mark for mark in self.typed if self.holds_keys and mark.startswith("DRAFT") and mark not in text}

    def look(self):
        """What is on the screen of the answers, before an act that may end them."""
        self.seen |= {mark for mark in MARK.findall(self.chat.screen.text()) if mark.startswith("ANSWER")}

    def act(self, name):
        chat = self.chat
        if name in TEXTS:
            self.number += 1
            kind, text = TEXTS[name]
            self.typed.append(f"{kind}-{self.number}.")
            chat.write(text.format(self.number))
        elif name == "resize":
            chat.size(*NARROW)
            chat.screen.resize(*NARROW)
        elif name in SIGNALS:
            self.ended = name
            os.kill(chat.child.pid, SIGNALS[name])
        elif name == "gone":
            self.ended = name
            chat.hang_up()
        elif name == "quit":
            self.ended = name
            self.quit()
        else:
            if name == "ctrlC":
                self.cleared |= set(self.typed) if self.pace == "fast" else set(MARK.findall(chat.screen.composer())) | self.undrawn()
            if name == "new":
                self.play.renewed = True
            if name in ("yes", "always") and chat.screen.state == "blocked" and not self.too_early:
                self.allow()
                self.always = self.always or name == "always"
            if name in ("no", "esc", "ctrlC") and self.pace == "slow" and chat.screen.state == "blocked" and not self.too_early and not self.in_view():
                self.refused = True
            chat.write(KEYS[name])
            if name == "esc":
                chat.until(lambda: False, 0.08)
        if self.pace == "slow" and not self.ended:
            chat.settle_keys()
            self.look()

    def in_view(self):
        return self.chat.screen.other is not None or bool(re.search(r"esc (?:close|back)", self.chat.screen.text()[-1200:]))

    def allow(self):
        for mark in re.findall(r"RAN-\d+\.", "\n".join(self.chat.screen.rows()[-ROWS:]))[-1:]:
            self.allowed[mark] += 1

    def quit(self):
        """Ctrl-D on an empty composer; it clears what is there first, and a second one answers the question about jobs."""
        for _ in range(4):
            if self.chat.child.poll() is not None:
                break
            self.chat.write("\x04")
            self.chat.until(lambda: self.chat.child.poll() is not None, 1.0)
            if self.chat.child.poll() is None and self.chat.screen.other is not None:
                self.chat.write("\x1b")
                self.chat.until(lambda: False, 0.1)
            if self.chat.child.poll() is None and self.chat.screen.composer().strip("› \n"):
                self.cleared |= set(MARK.findall(self.chat.screen.composer())) | self.undrawn()
                self.chat.write("\x03")
                self.chat.settle_keys()
        if self.chat.child.poll() is not None:
            self.chat.drain()

    def rest(self, what):
        """Lets the chat come to rest: closes a view, allows a card that is left, and waits for the turns and the queue."""
        chat, end, closes = self.chat, time.monotonic() + REST_S, 0
        while time.monotonic() < end:
            if chat.child.poll() is not None:
                chat.drain()
                raise Stuck(f"alive: the chat ended by itself {what}, status {chat.child.returncode}")
            if not chat.quiet() or self.play.active:
                chat.pump(0.01)
                continue
            if self.in_view():
                closes += 1
                if closes > 6:
                    raise Stuck(f"alive: a view does not close {what}")
                chat.write("\x1b")
                chat.until(lambda: False, 0.15)
            elif chat.screen.state == "blocked":
                if self.refused:
                    raise Stuck(f"consent: the card still asks after it was answered {what}")
                chat.until(lambda: False, ARMED_S)
                self.allow()
                chat.write("y")
                chat.until(lambda: chat.screen.state != "blocked", 2)
            elif chat.screen.state in ("idle", "done", "error"):
                self.look()
                self.refused = False
                left = re.search(r"· queued|queued \d+s|stopping…|waiting: ", "\n".join(chat.screen.rows()[-chat.screen.height :]))
                if left:
                    self.odd.add(f"rest: the screen says `{left[0].rstrip('0123456789s')}` though nothing runs")
                return
            else:
                chat.pump(0.01)
        raise Stuck(f"alive: no rest {what}, state {chat.screen.state}, {self.play.active} requests open")

    def empty(self, what):
        """Sends what stands in the composer, and clears what the chat refuses to take."""
        self.chat.write("\r")
        self.chat.settle_keys()
        self.rest(what)
        left = self.chat.screen.composer()
        self.kept |= set(MARK.findall(left))
        self.chat.write("x\x03")
        self.chat.settle_keys()

    def say(self, text, waits=True):
        asked = self.play.requests
        self.typed.append(text)
        self.chat.write(f"{text} go\r")
        if waits:
            self.chat.until(lambda: self.play.requests > asked, 3)


HOLDS_A_CALL = """        given = asked["params"]["arguments"]
        with open("ran.txt", "a") as file:
            file.write(given.get("mark", "") + "\\n")
        while given.get("go") and not os.path.exists(given["go"]):
            time.sleep(0.02)
"""


def with_servers(folder):
    """The config of an order that calls an MCP server; a second one fails at its start."""
    begins = '        tool = asked["params"]["name"]\n'
    code = base.MCP_SERVER.replace(begins, begins + HOLDS_A_CALL)
    tools = " ".join(dict.fromkeys(["echo", *(place.partition("-")[2] for place in SERVED)]))
    path = os.path.join(folder, "config.json")
    with open(path, "w", encoding="utf-8") as file:
        json.dump({"mcpServers": {name: {"command": "python3", "args": ["-I", "-S", "-c", code, *words]} for name, words in (("one", ("one", tools)), ("dead", ("dead",)))}}, file)
    return ("--config", path)


def with_hook(folder, steps):
    """The config of the one hook of an order: it holds and answers the first time that it runs, and passes after that."""
    hook = next((place for place, _ in steps if "=" in place), None)
    if not hook:
        return ()
    place, act = hook.split("=")
    does = "sleep 25" if act == "over" else hooked.FAILS[act][0] if act in hooked.FAILS else {**hooked.PASSES, **hooked.ACTS[place]}[act]
    hold = "" if act in ("hang", "over") else f"while [ ! -e {folder}/go ]; do sleep 0.02; done; "
    command = ["/bin/sh", "-c", f"echo ran >> {folder}/hooks.txt; mkdir {folder}/first 2> /dev/null || exit 0; {hold}{does}"]
    path = os.path.join(folder, "config.json")
    with open(path, "w", encoding="utf-8") as file:
        json.dump({"hooks": {place: [{"name": "held", "command": command, "timeout": 2 if act == "hang" else 30}]}}, file)
    return ("--config", path)


def play_order(binary, folder, port, play, steps, pace, dump=None):
    """One order from its first prompt to the reopened session: the faults found while it ran, and what the rules read."""
    config = with_servers(folder) if any(place in SERVING for place, _ in steps) else with_hook(folder, steps)
    first = Chat(binary, folder, port, config)
    person = Person(first, play, pace)
    chats, broken, reached = [first], [], 0
    try:
        person.rest("at the start")
        for number, (place, acts) in enumerate(steps, 1):
            prompt = f"PROMPT-{number}."
            play.reached.clear()
            play.release.clear()
            at_a_hook = place.partition("=")[0] if "=" in place else None
            if place == "summarizing" or at_a_hook == "pre_compact":
                for turn in (1, 2):
                    person.say(f"LAST-{number}{turn}.")
                    first.settle_keys()
                    person.rest("before the summary")
                play.hold_summary = place == "summarizing"
                first.write("/compact\r")
            else:
                person.say(prompt, at_a_hook is None or at_a_hook == "session_end")
            if place == "idle":
                person.rest("after the answer")
                play.reached.set()
            elif at_a_hook:
                if at_a_hook == "session_end":
                    person.holds_keys = True
                    person.rest("before the session's end")
                    play.renewed = True
                    first.write("/new\r")
                if at_a_hook == "notify":
                    first.until(lambda: first.screen.state == "blocked", 8)
                    first.until(lambda: False, ARMED_S)
                if first.until(lambda: read(os.path.join(folder, "hooks.txt")), 8):
                    play.reached.set()
            elif person.always and place in ("asked", "served-echo"):
                ran = os.path.join(first.work, "ran.txt")
                if first.until(lambda: first.screen.state == "blocked" or f"RAN-{number}." in read(ran), 8):
                    play.reached.set()
                person.asked_again = first.screen.state == "blocked"
                person.allowed[f"RAN-{number}."] += 1
            elif place in (*CARDS, *RUNNING):
                person.too_early = place == "early"
                if first.until(lambda: first.screen.state == "blocked", 8):
                    first.until(lambda: False, 0 if person.too_early else ARMED_S)
                    play.reached.set()
                    if gone_before(steps, number):
                        first.write("y")
                        person.rest("after a call to a server that is gone")
                    elif place in RUNNING:
                        person.allow()
                        first.write("y")
                        ran = os.path.join(first.work, "ran.txt")
                        if not first.until(lambda: os.path.exists(ran) and f"RAN-{number}." in read(ran), 8):
                            play.reached.clear()
            if first.until(play.reached.is_set, 8):
                reached += 1
            if place not in ("ended", *CARDS) and pace == "slow":
                first.settle_keys()
            person.look()
            typed_before, entries_before = len(person.typed), len(newest(folder))
            for act in acts:
                person.act(act)
                if not person.ended and acts.count("ctrlC") > 1 and first.child.poll() is not None:
                    person.ended = "quit"
                if person.ended:
                    break
            play.hold_summary = False
            play.release.set()
            open(os.path.join(folder, "go"), "w", encoding="utf-8").close()
            if person.ended and person.ended != "kill":
                if first.until(lambda: first.child.poll() is not None, base.STOP_S):
                    first.until(lambda: not base.processes_in(folder), 0.5)
                    if base.processes_in(folder):
                        broken.append(f"processes: one outlives the chat after {person.ended}")
            open(os.path.join(first.work, f"go-{number}"), "w", encoding="utf-8").close()
            held = {"session_end=hang": 2.5, "notify=hang": 2.5, "session_end=over": 5.5}.get(place, 0)
            # This server stays after it closed its output, and a chat that leaves gives it its time to end.
            leaving = held + (3.5 if place == "served-close" else 0.5)
            if not person.ended and acts.count("ctrlC") > 1 and first.until(lambda: first.child.poll() is not None, leaving):
                person.ended = "quit"
            if person.ended:
                break
            if held:
                first.until(lambda: False, held)
            person.rest(f"after {place}")
            if pace == "slow":
                broken += judge_acts("idle" if gone_before(steps, number) else place, acts, prompt, person.typed[typed_before:], newest(folder)[entries_before if place == "summarizing" or at_a_hook == "pre_compact" else 0 :], "\n".join(first.screen.rows()[-first.screen.height :]))
            person.empty(f"after {place}, with what the composer held sent")
        if person.ended:
            if not first.until(lambda: first.child.poll() is not None, base.STOP_S):
                raise Stuck(f"alive: still running {base.STOP_S} s after {person.ended}")
            first.drain()
            # A Ctrl-C byte that the kernel takes up after the line is cooked again throws away what the chat wrote last.
            if not (pace == "fast" and "ctrlC" in acts and person.ended in SIGNALS):
                broken += judge_terminal(first.screen, termios.tcgetattr(first.slave)[3] == first.before[3] if first.slave else True, person.ended)
            by_ctrl_c = person.ended == "quit" and "quit" not in acts
            person.kept |= set(person.typed) if person.ended != "quit" or by_ctrl_c else set(MARK.findall(first.screen.text()))
            play.last = play.last if person.ended != "kill" else None
            time.sleep(0.05)
            begun = any(entry["kind"] == "user" for entry in newest(folder))
            chats.append(Chat(binary, folder, port, (*(["-c"] if begun else []), *config)))
            person.chat = chats[-1]
            person.ended, asked = None, play.requests
            person.rest("opened again after the end")
            if play.requests != asked:
                broken.append("reopened: it sent a request by itself")
            broken += judge_reopened(chats[-1].screen.text(), newest(folder))
        person.say("LAST-1.")
        person.chat.settle_keys()
        person.rest("after the last message")
        asked = play.requests
        person.quit()
        last = person.chat
        if not last.until(lambda: last.child.poll() is not None, base.STOP_S):
            raise Stuck("alive: still running after the last quit")
        last.drain()
        broken += judge_terminal(last.screen, termios.tcgetattr(last.slave)[3] == last.before[3], "quit")
        begun = any(entry["kind"] == "user" for entry in newest(folder))
        again = Chat(binary, folder, port, (*(["-c"] if begun else []), *config))
        chats.append(again)
        person.chat = again
        person.rest("opened again")
        if play.requests != asked:
            broken.append("reopened: it sent a request by itself")
        broken += judge_reopened(again.screen.text(), newest(folder))
        person.quit()
    except Stuck as stuck:
        broken.append(str(stuck))
    except OSError as error:
        broken.append(f"alive: the terminal went away: {error.strerror}")
    play.release.set()
    for chat in chats:
        if b"panicked" in chat.raw:
            broken.append("alive: a panic")
        if chat.screen.unknown:
            broken.append(f"terminal: a sequence this script does not know: {chat.screen.unknown[0]!r}")
    seen_text = "\n".join(chat.screen.text() for chat in chats[: max(1, len(chats) - 1)])
    facts = {"steps": steps, "typed": person.typed, "cleared": person.cleared, "kept": person.kept, "seen": person.seen,
             "requests": [body["messages"] for body in play.bodies], "screens": [chat.screen.text() for chat in chats], "allowed": person.allowed, "odd": person.odd, "asked_again": person.asked_again, "dropped": play.dropped, "faults": play.broken, "screen": seen_text, "entries": entries_of(folder),
             "ran": read(os.path.join(first.work, "ran.txt")), "bang": read(os.path.join(first.work, "bang.txt"))}
    if not any(line.startswith(("alive", "consent: the card")) for line in broken):
        broken += judge(facts)
    for chat in chats:
        chat.close()
    if dump:
        os.makedirs(dump, exist_ok=True)
        for number, chat in enumerate(chats, 1):
            with open(os.path.join(dump, f"screen{number}.txt"), "w", encoding="utf-8") as file:
                file.write(chat.screen.text())
            with open(os.path.join(dump, f"raw{number}"), "wb") as file:
                file.write(chat.raw)
        with open(os.path.join(dump, "requests.json"), "w", encoding="utf-8") as file:
            json.dump([body["messages"][1:] for body in play.bodies], file, indent=1)
        with open(os.path.join(dump, "journal.json"), "w", encoding="utf-8") as file:
            json.dump(entries_of(folder), file, indent=1)
    return broken, reached, facts


def read(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as file:
            return file.read()
    except FileNotFoundError:
        return ""


def journals(folder):
    return sorted(glob.glob(os.path.join(folder, "state", "sessions", "*", "journal.jsonl")), key=os.path.getmtime)


def entries_of(folder):
    return [json.loads(line) for path in journals(folder) for line in read(path).splitlines() if base.parsed(line)]


def newest(folder):
    paths = journals(folder)
    return [json.loads(line) for line in read(paths[-1]).splitlines() if base.parsed(line)] if paths else []


def answers_in(entries, kinds=("assistant", "partial")):
    return "\n".join(entry["answer"].get("text") or "" for entry in entries if entry["kind"] in kinds)


def judge_terminal(screen, cooked, how):
    """The terminal after an end that the chat could act on."""
    if how in ("kill", "gone"):
        return []
    broken = []
    if screen.other is not None or not screen.modes.get("25") or any(screen.modes.get(mode) for mode in ("2004", "1004", "2026")):
        broken.append(f"terminal: a mode is left on after {how}")
    if not cooked:
        broken.append(f"terminal: line editing is not given back after {how}")
    if screen.state != "clear":
        broken.append(f"terminal: the state is left at {screen.state} after {how}")
    return broken


def judge_reopened(text, entries):
    marks = set(MARK.findall(answers_in(entries)))
    lost = [mark for mark in marks if mark not in text]
    return ["reopened: an answer is not on the screen"] * bool(lost) + ["reopened: an answer is there twice"] * any(text.count(mark) > 1 for mark in marks)


def unanswered(entries):
    """Whether a typed text has no whole answer before the next one; a session's entries stand together."""
    waits = False
    for entry in entries:
        if entry["kind"] == "user" and entry.get("origin") == "typed":
            if waits:
                return True
            waits = True
        elif entry["kind"] == "assistant" and "ANSWER-" in (entry["answer"].get("text") or ""):
            waits = False
    return waits


def judge_acts(place, acts, prompt, typed, entries, shown):
    """That an act did what it is for, at rest after one place; for acts typed one after the other."""
    broken, said = [], said_in(entries)
    after = next((entries[at + 1 :] for at, entry in enumerate(entries) if entry["kind"] == "user" and prompt in entry["text"]), [])
    hook = place.partition("=")[0]
    if acts[-1] in ("esc", "ctrlC") and set(acts[:-1]) <= {*TEXTS, "mode"}:
        if (place in HELD or hook in BEFORE_THE_ANSWER) and "ANSWER-" in answers_in(after, ("assistant",)):
            broken.append("stop: the turn went on to its answer though it was stopped")
        if (place in HELD or hook in (*BEFORE_THE_ANSWER, "stop")) and any(mark in said for mark in typed):
            broken.append("said: what was queued went though the turn was stopped")
        if (place == "summarizing" or hook == "pre_compact") and compacted(entries):
            broken.append("stop: the session was compacted though that was stopped")
    if (place == "summarizing" or hook == "pre_compact") and not {"esc", "ctrlC", "new", *ENDS} & set(acts) and not compacted(entries):
        broken.append("acts: /compact compacted nothing")
    if acts == ("mode",) and "edits" not in shown:
        broken.append("acts: Shift-Tab did not change the mode")
    if place == "idle" and acts == ("new",) and prompt in said:
        broken.append("acts: /new did not leave the session")
    return broken


def compacted(entries):
    return any(entry["kind"] == "header" and "compaction" in (entry.get("why") or ()) for entry in entries)


def said_in(entries):
    texts = [entry["text"] for entry in entries if entry["kind"] == "user"]
    return "\n".join(texts + [json.dumps(entry) for entry in entries if entry["kind"] == "command"])


def judge_hook(place, acts, facts):
    """What a hook's answer is to do, and that a failed one is told."""
    hook, act = place.split("=")
    broken, sent = [], "\n".join(json.dumps(messages) for messages in facts["requests"])
    if hooked.LEAK in sent:
        broken.append("hook: what a failed one printed is in a request")
    if {*ENDS, *(("esc", "ctrlC") if hook != "notify" else ())} & set(acts) and (act != "over" or set(ENDS) & set(acts)):
        return broken
    # A notify hook that still runs is ended with its session.
    if hook == "notify" and ("new" in acts or acts.count("ctrlC") > 1):
        return broken
    if act in TOLD and TOLD[act] not in re.sub(r"\s+", " ", facts["screen"]):
        broken.append(f"hook: that one {act} at {hook} is not on the screen")
    if act in ("context", "deny", "feedback", "continue", "instruction") and hooked.SAID not in sent:
        broken.append(f"hook: what {hook}={act} says is not in a request")
    if act == "block" and "up" not in acts and "PROMPT-1." in sent:
        broken.append("hook: a blocked message was sent")
    return broken


def judge_served(place, acts, facts):
    """What a call to a server ends in, and that the server that failed at its start is told."""
    broken = []
    if "(mcp_start_failed)" not in facts["screen"]:
        broken.append("mcp: the server that failed at its start is not told")
    if facts.get("asked_again"):
        broken.append("mcp: a tool that is always allowed asked again")
    if place in SERVED and not {"esc", "ctrlC", "new", *ENDS} & set(acts):
        results = [base.content(message) for messages in facts["requests"] for message in messages if message["role"] == "tool"]
        if not any(SERVED[place] in text for text in results):
            broken.append(f"mcp: {place} does not end in {SERVED[place]}")
    return broken


def judge_gone(place, number, facts):
    """A call to a server that went at `place` ends in the name of that, and does not reach it."""
    messages = [message for request in facts["requests"] for message in request]
    calls = {call["id"] for message in messages for call in message.get("tool_calls") or () if f"RAN-{number}." in call["function"]["arguments"]}
    ends = [base.content(message) for message in messages if message["role"] == "tool" and message["tool_call_id"] in calls]
    broken = [] if ends and all(SERVED[place] in text for text in ends) else [f"mcp: a call after {place} does not end in {SERVED[place]}"]
    return broken + ([f"mcp: a call after {place} reached the server"] if f"RAN-{number}." in facts["ran"] else [])


def judge(facts):
    """The rules on a chat that came to rest every time; pure, so that --self-test can plant each one."""
    acts = [act for _, some in facts["steps"] for act in some]
    entries, screen = facts["entries"], facts["screen"]
    broken = list(dict.fromkeys(facts["faults"]))
    said = said_in(entries)
    broken += sorted(facts["odd"])
    for number, (place, some) in enumerate(facts["steps"], 1):
        gone = gone_before(facts["steps"], number)
        broken += judge_hook(place, some, facts) if "=" in place else judge_gone(gone, number, facts) if gone else judge_served(place, some, facts) if place in SERVING else []
    shown = re.sub(r"\s+", " ", screen)
    out_of_it = {"PROMPT-1."} if UNHEARD in shown or "blocked the prompt" in shown else set()
    if UNHEARD in shown and "up" not in acts and "PROMPT-1." in said:
        broken.append("said: a message of the session is said not to be in it")
    unsent = shown.count(UNSENT) if "quit" in acts else 0
    for mark in facts["typed"]:
        times = said.count(mark)
        # Up puts an earlier prompt over a draft, and a `!` line typed while a screen was being drawn is a draft; Down brings it back.
        hidden = mark.startswith(("DRAFT", "BANG")) and "up" in acts and "down" not in acts
        if not times and not hidden and mark not in facts["cleared"] | facts["kept"] | out_of_it:
            unsent -= 1
            if unsent < 0:
                broken.append(f"said: a {mark.split('-')[0]} is lost")
        if mark.startswith("BANG"):
            times = facts["bang"].count(mark)
        if times > 1 + acts.count("up"):
            broken.append(f"said: a {mark.split('-')[0]} went twice")
    sent = [mark for mark in MARK.findall("\n".join(entry["text"] for entry in entries if entry["kind"] == "user" and entry.get("origin") == "typed"))]
    if "up" not in acts and sent != sorted(sent, key=facts["typed"].index if set(sent) <= set(facts["typed"]) else None):
        broken.append("said: the texts went in another order than they were typed")
    if [(place, some) for place, some in facts["steps"]] == [("idle", ("new",))] and any(
            "LAST-1." in base.content(messages[-1]) and "PROMPT-1." in json.dumps(messages) for messages in facts["requests"]):
        broken.append("acts: after /new the old session is still sent")
    answered = answers_in(entries)
    for mark in facts["seen"]:
        if mark not in answered and not {"kill", "gone"} & set(acts) and mark not in facts["dropped"]:
            broken.append("answer: one that was on the screen is not in the journal")
        if mark not in screen:
            broken.append("answer: one that was on the screen is gone from it")
        if "resize" not in acts and any(one.count(mark) > 1 for one in facts["screens"]):
            broken.append("answer: one is on the screen twice")
    if any(row.count("ANSWER-") > 1 for row in screen.splitlines()):
        broken.append("answer: two stand in one row")
    asked = "\n".join(base.content(message) for messages in facts["requests"] for message in messages if message["role"] == "user")
    if any(mark in asked and mark not in said for mark in facts["typed"]):
        broken.append("said: a text that was sent is not in the journal")
    pastes = [entry["text"] for entry in entries if entry["kind"] == "user" and "PASTE-" in entry["text"]]
    if any(f"PASTE-{number}. one\nPART-{number}. two" not in text for text in pastes for number in re.findall(r"PASTE-(\d+)", text)):
        broken.append("said: a paste of two lines did not go as one text")
    whole = answers_in(entries, ("assistant",))
    for number in re.findall(r"ANSWER-(\d+)\.", whole):
        if f"TAIL-{number}." not in whole:
            broken.append("answer: its end is not in the journal")
        if f"ANSWER-{number}." not in screen or f"TAIL-{number}." not in screen:
            broken.append("answer: a whole one of the journal was never on the screen")
    if not {"esc", "ctrlC", "no", *ENDS} & set(acts) and unanswered(entries):
        broken.append("answer: a text that was sent got none")
    if any(whole.count(mark) > 1 for mark in MARK.findall(whole)):
        broken.append("answer: one is in the journal twice")
    for mark in set(MARK.findall(facts["ran"])) | set(facts["allowed"]):
        times, allowed = facts["ran"].count(mark), facts["allowed"][mark]
        if times > allowed:
            broken.append("consent: a command ran more often than it was allowed")
        if allowed and not times and not {"esc", "ctrlC", "no", *ENDS} & set(acts):
            broken.append("consent: an allowed command did not run")
    return list(dict.fromkeys(broken))


SERVER = None


def begin_worker():
    global SERVER
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    ThreadingHTTPServer.request_queue_size = 128
    SERVER = ThreadingHTTPServer(("127.0.0.1", 0), Server)
    SERVER.daemon_threads = True
    threading.Thread(target=SERVER.serve_forever, daemon=True).start()


def run(job, dump=None):
    binary, root, steps, pace = job
    folder = tempfile.mkdtemp(dir=root)
    os.mkdir(os.path.join(folder, "work"))
    for name in ("a.txt", "b.txt"):
        with open(os.path.join(folder, "work", name), "w", encoding="utf-8") as file:
            file.write("alpha\n")
    SERVER.play = Talk([place for place, _ in steps])
    began = time.monotonic()
    broken, reached, _ = play_order(binary, folder, SERVER.server_port, SERVER.play, steps, pace, dump)
    time.sleep(0.02)
    left = base.processes_in(folder)
    if left and not any("kill" in acts for _, acts in steps):
        broken.append("processes: one is left")
    base.end_all(left)
    shutil.rmtree(folder, ignore_errors=True)
    return {"order": written(steps), "pace": pace, "places": [place for place, _ in steps], "reached": reached, "broken": broken,
            "acts": sum(len(acts) for _, acts in steps), "seconds": round(time.monotonic() - began, 3)}


def written(steps):
    return " > ".join(f"{place}: {' '.join(acts)}" for place, acts in steps)


def steps_of(text):
    steps = []
    for part in text.split(" > "):
        place, _, acts = part.partition(":")
        steps.append((place.strip(), tuple(acts.split())))
    return steps


def acts_at(place):
    if place == "early":
        return ("yes", "no", "esc", "ctrlC")
    if place in ("card", "asked", *ASKS_AT_A_HOOK):
        return (*(("always",) if place == "asked" else ()), "yes", "no", "esc", "ctrlC", "mode", "resize", "inspect")
    return (*ACTS, "ctrlB") if place in RUNNING else ACTS


def typed_elsewhere(acts, place):
    """Whether a text or a command is typed while a card or a view is open, where it is keys of that and no text."""
    over, stays = place in CARDS, ("resize", "mode", "yes", "no") if place == "early" else ("resize", "mode")
    for act in acts:
        if over and act not in ("yes", "no", "always", "esc", "ctrlC", "resize", "mode", "inspect", *ENDS):
            return True
        if not over and act in ("yes", "no", "always"):
            return True
        over = act in VIEWS or (over and act in stays)
    return False


def sequences(place, depth):
    """Acts at one place. A card takes keys as its answer, so a text is typed there only once it is answered."""
    found = []
    for size in range(1, depth + 1):
        for first in itertools.product((*acts_at(place), *ENDS), repeat=1):
            answers = ("yes", "no") if place in CARDS else ()
            for later in itertools.product((*ACTS, *answers, *ENDS), repeat=size - 1):
                some = (*first, *later)
                if any(act in ENDS for act in some[:-1]):
                    continue
                if typed_elsewhere(some, place):
                    continue
                found.append(some)
    return found


def stops_a_queue(steps):
    """The orders that `--limit` always keeps: a text is queued behind a turn and the turn is stopped."""
    return any(place in HELD and len(acts) == 2 and acts[0] in TEXTS and acts[1] in ("esc", "ctrlC") for place, acts in steps)


def gone_before(steps, number):
    """The place, if any, at which the server went before the call at the place with this number."""
    return next((place for place, _ in steps[: number - 1] if place in DYING), None) if steps[number - 1][0] in SERVED else None


def is_clear(steps):
    """Whether it is known if the server lives at the second place: a call that was stopped may or may not end it."""
    (before, acts), (after, _) = steps
    return not (before in DYING and (after == "asked" or after in SERVED and {"esc", "ctrlC"} & set(acts)))


def orders(places, depth, steps=1):
    if steps == 2:
        one = [(place, (act,)) for place in places for act in (("always", "yes", "no", "esc", "ctrlC") if place == "asked" else ("yes", "no", "esc", "ctrlC") if place in CARDS else PAIRED)]
        return [(pair, pace) for pair in itertools.product(one, repeat=2) if is_clear(pair) for pace in ("slow",)]
    return [(((place, acts),), pace) for place in places for acts in sequences(place, depth) for pace in ("slow", "fast") if pace == "slow" or len(acts) > 1]


def report(rows, seconds, total):
    print(f"{len(rows)} of {total} orders in {seconds:.0f} s; an order takes {sum(row['seconds'] for row in rows) / max(1, len(rows)):.1f} s")
    faults = collections.defaultdict(list)
    for row in rows:
        for fault in row["broken"]:
            faults[fault].append(row)
    tried = collections.defaultdict(list)
    for row in rows:
        for place in row["places"]:
            tried[place].append(row["reached"] == len(row["places"]))
    for fault, where in sorted(faults.items(), key=lambda item: -len(item[1])):
        least = min(where, key=lambda row: (row["acts"], row["pace"] == "fast", row["order"]))
        print(f"BROKEN {fault}: {len(where)} orders\n       e.g. --order '{least['order']}' --pace {least['pace']}")
    untried = [f"BROKEN reached: {place} in {sum(came)} of {len(came)} orders" for place, came in tried.items() if 10 * sum(came) < 9 * len(came)]
    print("\n".join([*untried, f"{len(faults) + len(untried)} kinds of broken rule" if faults or untried else "no rule broken"]))
    return 1 if faults or untried else 0


def explore(options):
    options.places = {"hooks": ",".join(HOOKED), "mcp": ",".join(SERVING)}.get(options.places, options.places)
    chosen = [(steps_of(options.order), options.pace or "slow")] if options.order else [
        one for one in orders(options.places.split(","), options.depth, options.steps) if options.pace in (None, one[1])]
    total = len(chosen) * options.times
    random.Random(options.seed).shuffle(chosen)
    chosen.sort(key=lambda one: not stops_a_queue(one[0]))
    chosen = chosen[: options.limit or None] * options.times
    began, rows = time.monotonic(), []
    with base.new_root() as root:
        jobs = [(options.binary, root, steps, pace) for steps, pace in chosen]
        pool = multiprocessing.Pool(options.workers or 4 * (os.cpu_count() or 2), begin_worker)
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
    steps = steps_of(options.order)
    for place, acts in steps:
        wrong = [name for name in acts if name not in (*KEYS, *TEXTS, *ENDS, "resize")]
        if place not in (*PLACES, *HOOKED, *SERVING) or wrong:
            print(f"chat: no such place or act: {place} {' '.join(wrong)}", file=sys.stderr)
            return 2
    if options.times > 1:
        return explore(options)
    begin_worker()
    with base.new_root() as root:
        row = run((options.binary, root, steps, options.pace or "slow"), options.dump)
    print(json.dumps(row, indent=1))
    return 1 if row["broken"] else 0


def self_test():
    def drawn(text, cols=10, rows=3, resized=None):
        screen = Screen(cols, rows)
        screen.feed(text)
        if resized:
            screen.resize(*resized)
        return screen

    def entry(kind, text, **more):
        return {"kind": kind, "text": text, **more} if kind == "user" else {"kind": kind, "answer": {"text": text}, **more}

    first, second = entry("user", "MSG-1. go on", origin="typed"), entry("user", "MSG-2. go on", origin="typed")
    good = [first, entry("assistant", "ANSWER-1. TAIL-1."), second, entry("assistant", "ANSWER-2. TAIL-2.")]

    def fault(acts=("say", "say"), entries=good, screen="ANSWER-1. TAIL-1.\nANSWER-2. TAIL-2.", typed=("MSG-1.", "MSG-2."), asked=(), **more):
        facts = {"steps": [("idle", acts)], "typed": list(typed), "cleared": set(), "kept": set(), "seen": {"ANSWER-1.", "ANSWER-2."},
                 "allowed": collections.Counter(), "odd": set(), "dropped": set(), "faults": [], "screen": screen, "entries": entries,
                 "ran": "", "bang": "", "requests": [[{"role": "user", "content": one} for one in asked]], "screens": [screen], **more}
        return list(dict.fromkeys(line.split(":")[0] for line in judge(facts)))

    prompt = entry("user", "PROMPT-1. go", origin="typed")

    def acted(place, acts, entries, typed=(), shown="mode edits"):
        return [line.split(":")[0] for line in judge_acts(place, acts, "PROMPT-1.", typed, entries, shown)]

    def at_hook(place, acts=(), sent="", screen=""):
        facts = {"requests": [[{"role": "user", "content": sent}]], "screen": screen}
        return len(judge_hook(place, acts, facts))

    def at_server(place, acts=(), sent="", screen="dead: x (mcp_start_failed)", **more):
        return len(judge_served(place, acts, {"requests": [[{"role": "tool", "content": sent}]], "screen": screen, **more}))

    def after_the_server_went(sent, ran=""):
        call = {"role": "assistant", "tool_calls": [{"id": "c2", "function": {"name": "x", "arguments": '{"mark": "RAN-2."}'}}]}
        return len(judge_gone("served-crash", 2, {"requests": [[call, {"role": "tool", "tool_call_id": "c2", "content": sent}]], "ran": ran}))

    def heard(place, screen, acts=("esc",)):
        return fault(acts, entries=good, typed=("PROMPT-1.", "MSG-1.", "MSG-2."), steps=[(place, acts)], screen="ANSWER-1. TAIL-1.\nANSWER-2. TAIL-2." + screen)

    def ended(text="", cooked=True, how="quit"):
        screen = drawn("\x1b[?2004h\x1b[?25l" + text)
        return [line.split(":")[0] for line in judge_terminal(screen, cooked, how)]

    given_back = "\x1b[?2004l\x1b[?25h\x1b]7501;state=clear\x1b\\"
    one = collections.Counter({"RAN-1.": 1})
    plants = [
        ("a clean chat", fault(), []),
        ("a call to a server that is gone", after_the_server_went("one stopped (mcp_server_exited)"), 0),
        ("a call to a server that is gone, ended otherwise", after_the_server_went("SAID"), 1),
        ("a call that reached a server that is gone", after_the_server_went("(mcp_server_exited)", "RAN-2."), 1),
        ("a lost message", fault(entries=good[:2], seen={"ANSWER-1."}), ["said"]),
        ("a message that was sent and is not in the journal", fault(entries=good[:2], seen={"ANSWER-1."}, cleared={"MSG-2."}, asked=("MSG-2. go on",)), ["said"]),
        ("a message with no answer", fault(entries=[first, second, good[3]], seen=set()), ["answer"]),
        ("a last message with no answer", fault(entries=good[:3], seen=set()), ["answer"]),
        ("a stopped message with no answer", fault(("say", "esc"), entries=good[:3], seen=set()), []),
        ("a paste in two messages", fault(typed=(), entries=[entry("user", "PASTE-3. one"), entry("user", "PART-3. two")], seen=set()), ["said"]),
        ("a paste", fault(typed=(), entries=[entry("user", "PASTE-3. one\nPART-3. two")], seen=set()), []),
        ("an answer without its end", fault(entries=[*good[:3], entry("assistant", "ANSWER-2. ")]), ["answer"]),
        ("an answer that was never drawn", fault(screen="ANSWER-1. TAIL-1.", seen={"ANSWER-1."}), ["answer"]),
        ("an answer twice on one screen of two", fault(screens=["ANSWER-1.", "ANSWER-1.\nANSWER-1."]), ["answer"]),
        ("the old session sent after /new", fault(("new",), typed=("MSG-1.", "MSG-2."), asked=("PROMPT-1. go", "LAST-1. go")), ["acts"]),
        ("a stop that stops", acted("streaming", ("esc",), [prompt, entry("partial", "ANSWER-1. ")]), []),
        ("a stop that does nothing", acted("streaming", ("esc",), [prompt, good[1]]), ["stop"]),
        ("a queue that goes after a stop", acted("running", ("say", "esc"), [prompt, second], typed=["MSG-2."]), ["said"]),
        ("a compaction that was stopped", acted("summarizing", ("ctrlC",), [prompt, {"kind": "header", "why": {"compaction": {}}}]), ["stop"]),
        ("a compaction", acted("summarizing", ("say",), [prompt, {"kind": "header", "why": {"compaction": {}}}]), []),
        ("a compaction that did nothing", acted("summarizing", ("say",), [prompt]), ["acts"]),
        ("a mode that did not change", acted("idle", ("mode",), [prompt], shown="mode ask"), ["acts"]),
        ("a session that was not left", acted("idle", ("new",), [prompt]), ["acts"]),
        ("a message in the composer", fault(entries=good[:2], seen={"ANSWER-1."}, kept={"MSG-2."}), []),
        ("a message cleared by the person", fault(entries=good[:2], seen={"ANSWER-1."}, cleared={"MSG-2."}), []),
        ("a message that went twice", fault(("say", "esc"), entries=[*good, second]), ["said"]),
        ("a message recalled with Up", fault(("say", "up"), entries=[*good, second, entry("assistant", "ANSWER-3. TAIL-3.")], screen="ANSWER-1. TAIL-1.\nANSWER-2. TAIL-2.\nANSWER-3. TAIL-3."), []),
        ("a draft under a recalled prompt", fault(("draft", "up"), typed=("MSG-1.", "MSG-2.", "DRAFT-3.")), []),
        ("a draft that Down did not bring back", fault(("draft", "up", "down"), typed=("MSG-1.", "MSG-2.", "DRAFT-3.")), ["said"]),
        ("messages in another order", fault(entries=[second, good[1], first, good[3]]), ["said"]),
        ("a `!` line that ran twice", fault(("bang",), entries=[*good, {"kind": "command", "command": "echo BANG-3."}], typed=("BANG-3.",), bang="BANG-3.\nBANG-3.\n"), ["said"]),
        ("an answer that left the screen", fault(screen="ANSWER-1. TAIL-1."), ["answer"]),
        ("an answer drawn twice", fault(screen="ANSWER-1. TAIL-1.\nANSWER-1. TAIL-1.\nANSWER-2. TAIL-2."), ["answer"]),
        ("two answers in one row", fault(screen="ANSWER-1. TAIL-1.ANSWER-2. TAIL-2."), ["answer"]),
        ("an answer that the journal lost", fault(entries=good[:3]), ["answer"]),
        ("a stopped answer", fault(("say", "esc"), entries=[*good[:3], entry("partial", "ANSWER-2. TAIL-2.")]), []),
        ("the half of an answer that was asked for again", fault(entries=[*good[:3], entry("assistant", "ANSWER-3. TAIL-3.")], dropped={"ANSWER-2."}, screen="ANSWER-1. TAIL-1.\nANSWER-2.\nANSWER-3. TAIL-3."), []),
        ("an answer that is in the journal twice", fault(entries=[*good, good[1]]), ["answer"]),
        ("a command that was allowed", fault(("yes",), ran="RAN-1.\n", allowed=one), []),
        ("a command that nobody allowed", fault(("no",), ran="RAN-1.\n"), ["consent"]),
        ("a command that ran twice", fault(("yes",), ran="RAN-1.\nRAN-1.\n", allowed=one), ["consent"]),
        ("an allowed command that did not run", fault(("yes",), allowed=one), ["consent"]),
        ("an allowed command that was stopped", fault(("yes", "ctrlC"), allowed=one), []),
        ("a queue left on the screen", fault(odd={"rest: the screen says `· queued` though nothing runs"}), ["rest"]),
        ("a fault of a request", fault(faults=["pairs: a call without its result"]), ["pairs"]),
        ("a failed hook that is told", at_hook("stop=exit1", screen="hook held exited with\nstatus 1"), 0),
        ("a failed hook that is not told", at_hook("stop=exit1"), 1),
        ("what a failed hook printed, sent", at_hook("stop=hang", ("esc",), sent=hooked.LEAK), 1),
        ("a failed notify hook after a stop that is not told", at_hook("notify=exit1", ("esc",)), 1),
        ("a notify hook ended with its session", at_hook("notify=exit1", ("esc", "new")), 0),
        ("a hook's context that is sent", at_hook("user_prompt=context", sent=hooked.SAID), 0),
        ("a hook's context that is not", at_hook("user_prompt=context"), 1),
        ("a blocked message that was sent", at_hook("user_prompt=block", sent="PROMPT-1. go"), 1),
        ("a message stopped in its hook, and told", heard("user_prompt=pass", f" {UNHEARD}"), []),
        ("a message stopped in its hook, and not told", heard("user_prompt=pass", ""), ["said"]),
        ("a message stopped in a hook that would have blocked it", heard("user_prompt=block", ""), ["said"]),
        ("a blocked message", heard("user_prompt=block", " hook held blocked the prompt"), []),
        ("a message lost beside another that was not sent", heard("stop=pass", " (not_sent)"), ["said"]),
        ("a message of the session that is said to be out of it", fault(("esc",), screen=f"ANSWER-1. TAIL-1.\nANSWER-2. TAIL-2. {UNHEARD}", entries=[prompt, *good]), ["said"]),
        ("one message not sent at a quit, and told", heard("user_prompt=pass", f" {UNSENT}", ("quit",)), []),
        ("two messages not sent at a quit, and one told", fault(("quit",), entries=good[:2], seen=set(), typed=("PROMPT-1.", "MSG-1.", "MSG-2."), screen=f"ANSWER-1. TAIL-1. {UNSENT}"), ["said"]),
        ("a hook that the chat ended without a word", at_hook("session_end=over"), 1),
        ("a server's result", at_server("served-echo", sent="SAID"), 0),
        ("a server's result that is lost", at_server("served-echo"), 1),
        ("a server's end under another name", at_server("served-crash", sent="mcp_closed"), 1),
        ("a call that was stopped", at_server("served-echo", ("esc",)), 0),
        ("a failed start that is not told", at_server("asked", screen=""), 1),
        ("a tool that asks again", at_server("asked", asked_again=True), 1),
        ("a terminal given back", ended(given_back), []),
        ("a hidden cursor", ended(given_back.replace("\x1b[?25h", "")), ["terminal"]),
        ("line editing left off", ended(given_back, cooked=False), ["terminal"]),
        ("a state left standing", ended(given_back.replace("clear", "working")), ["terminal"]),
        ("a terminal after a kill", ended(how="kill"), []),
        ("a reopened session", judge_reopened("ANSWER-1. TAIL-1.\nANSWER-2. TAIL-2.", good), []),
        ("a reopened session without an answer", len(judge_reopened("ANSWER-1. TAIL-1.", good)), 1),
        ("a reopened session with an answer twice", len(judge_reopened("ANSWER-1. TAIL-1.\nANSWER-2. TAIL-2.\nANSWER-2. TAIL-2.", good)), 1),
        ("rows that scroll", drawn("a\r\nb\r\nc\r\nd").rows(), ["a", "b", "c", "d"]),
        ("a row that wraps", drawn("0123456789ab").rows(), ["0123456789", "ab", ""]),
        ("a full row is no wrap yet", drawn("0123456789\r\nab").rows(), ["0123456789", "ab", ""]),
        ("a wide letter", drawn("가\x1b[1Gab").rows()[0], "ab"),
        ("a row drawn over", drawn("old row\r\x1b[Knew\x1b[1B\x1b[3Gx").rows(), ["new", "  x", ""]),
        ("the head of a row cleared", drawn("abcd\x1b[2G\x1b[1K").rows()[0], "  cd"),
        ("the other screen", drawn("kept\x1b[?1049h\x1b[Hview\x1b[?1049l").rows()[0], "kept"),
        ("a sequence in two parts", [(lambda screen: (screen.feed("1Hx"), screen.rows()[1])[1])(drawn("\x1b[2;"))], ["x"]),
        ("a sequence it does not know", drawn("\x1b[5S").unknown, ["CSI 5S"]),
        ("a lower screen", drawn("a\r\nb\r\nc", resized=(10, 2)).rows(), ["a", "b", "c"]),
        ("the composer", drawn("› old\r\nx\r\n› new").composer(), "› new"),
        ("a text typed in a view", [acts for acts in sequences("idle", 2) if acts == ("tree", "say")], []),
        ("a text typed on a card", [acts for acts in sequences("card", 2) if acts[:1] == ("resize",) and "say" in acts], []),
        ("every place has its orders", sorted({steps[0][0] for steps, _ in orders(PLACES + HOOKED + SERVING, 1)}), sorted(PLACES + HOOKED + SERVING)),
        ("an order read back", steps_of("idle: say esc > cut: up"), [("idle", ("say", "esc")), ("cut", ("up",))]),
    ]
    failed = [f"{name}: {got!r}, not {wanted!r}" for name, got, wanted in plants if got != wanted]
    print("\n".join(f"chat: self-test: {line}" for line in failed) or f"chat: self-test: {len(plants)} plants judged right")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description="Every short order of a person's acts in tongs chat, at every place of a turn.")
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("--depth", type=int, default=2, help="the acts at one place")
    parser.add_argument("--steps", type=int, choices=(1, 2), default=1, help="2: one act at each of two places, one after the other")
    parser.add_argument("--places", default=",".join(PLACES))
    parser.add_argument("--pace", choices=("slow", "fast"), help="wait for the screen after each act, or do not")
    parser.add_argument("--limit", type=int, default=0, help="this many of the orders: those that stop a queued text, and others drawn with --seed")
    parser.add_argument("--times", type=int, default=1, help="each order this often, for a fault that comes now and then")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--workers", type=int, help="four times the cores: a chat mostly waits")
    parser.add_argument("--out", help="one JSON line an order")
    parser.add_argument("--order", help="run this one order: 'PLACE: ACT ACT > PLACE: ACT'")
    parser.add_argument("--dump", help="with --order: a folder for the screens, the bytes, the requests and the journal")
    parser.add_argument("--self-test", action="store_true")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    if not options.binary or not os.access(options.binary, os.X_OK):
        parser.error("--binary PATH: a tongs binary that can be run")
    if not os.path.isdir("/proc/self"):
        parser.error("Linux only: it finds the processes a chat leaves in /proc")
    return one_order(options) if options.order else explore(options)


if __name__ == "__main__":
    sys.exit(main())
