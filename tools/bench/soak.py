#!/usr/bin/env python3
"""Does tongs leak memory over hours of use? A soak harness: drive, sample, judge. Standard library only.

    python3 tools/bench/soak.py --binary PATH --out DIR [--hours 12] [--arms ABCD]     # run (or resume) a soak
    python3 tools/bench/soak.py --report --out DIR [--warmup-min 30]                  # the verdict of each arm
    python3 tools/bench/soak.py --selftest [--out DIR]                                # the verdict on synthetic data

Each arm is its own tongs process with its own scripted model server (`soak_server.py`), all at the same time:

    A  chat in a pseudo-terminal (120x40), one long session, never reset
    B  the same, with a new session (`/new`) every --reset-every turns
    C  chat, started and left alone at its composer
    D  `tongs run PROMPT --inbox FILE`: one headless process that goes on turn after turn (the server appends the next
       prompt to the inbox just before it ends a turn)

A and B answer no approval card: after the start they type `/mode all` (the chat is started with `--allow-all`), so
every call runs and the sandbox and the work-folder rule are what refuse the writes outside the folder.

Every --interval seconds a row per arm goes to `OUT/<arm>/samples.csv`: the process's RSS, high-water mark, anonymous
RSS, data size, threads, open fds and CPU seconds, the same summed over the process tree (the commands the model
ran), the turns and compactions the server counted, and the bytes of the session files. A stopped arm is restarted
(`-c` goes on in the same session) and the restart is a marker row, never hidden. Rerun with the same --out to resume.
`OUT/progress.log` gets a line a minute. The memory columns read /proc, so they are Linux only; elsewhere the driver
runs with RSS and CPU from `ps`, enough to try it.
"""

import argparse
import csv
import fcntl
import http.client
import json
import math
import os
import random
import re
import select
import signal
import statistics
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

sys.dont_write_bytecode = True  # importing soak_server must not leave a __pycache__ in the repository
HERE = os.path.dirname(os.path.abspath(__file__))
SERVER = os.path.join(HERE, "soak_server.py")
sys.path.insert(0, HERE)
import soak_server  # noqa: E402  (the prompts and the scenario count come from the server's own file)

ARM_TEXT = {
    "A": "chat, one long session, never reset",
    "B": "chat, a new session every N turns",
    "C": "chat, idle at the composer",
    "D": "one headless run fed through --inbox",
}
# PIN(2026-12-13): a second job took 25 GB of a 28 GB machine in the 13th minute of the first attempt
PRESSURE_AVAIL_KB = 4 * 1048576
PRESSURE_PSI = 1.0
COLUMNS = [
    "time", "elapsed_s", "epoch", "event", "pid", "rss_kb", "hwm_kb", "anon_kb", "vmdata_kb", "threads", "fds",
    "cpu_s", "tree_procs", "tree_rss_kb", "tree_threads", "tree_fds", "tree_cpu_s", "turns", "prompts",
    "compactions", "sessions", "refusals", "tool_calls", "session_bytes", "session_cur_bytes", "srv_requests",
    "srv_bytes_in", "srv_bytes_out", "pty_bytes", "max_prompt_tokens", "over_window",
    "swap_kb", "mem_avail_kb", "psi_mem_some10", "load1",
]
HELPER = "import os,sys,fcntl,termios;os.setsid();fcntl.ioctl(0,termios.TIOCSCTTY,0);os.execv(sys.argv[1],sys.argv[1:])"
ANSI = re.compile(r"\x1b\[[0-9;?<>=]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][A-Z0-9]|\x1b[=>78]")
CLK = os.sysconf("SC_CLK_TCK") if hasattr(os, "sysconf") else 100
LINUX = os.path.isdir("/proc/self")

# The rule is written here, before the first sample of any run, and copied to OUT/PREREGISTER.txt at the start.
RULE = """\
What a leak is (written before the data; adjust a number only with a reason written before the data).

Warm-up is the first 30 minutes of a process. After it, fit the memory of the tongs process against time. Memory is
RssAnon + VmSwap (the anonymous pages the process holds, resident or swapped out), not VmRSS: VmRSS also counts the
pages of the binary, which a machine under another job's load takes back and gives again with no change in the
process (written after the first 12-hour attempt, whose idle arm fell from 10.4 to 4.7 MiB of VmRSS when a 25 GB
model server started on the same machine in the 13th minute; the attempt was stopped and restarted). VmRSS and its
slope are printed beside. The slope is the Theil-Sen estimate over medians of bins of 1/120 of the time after warm-up
(5.75 minutes in a 12-hour run, never under 30 seconds or over 10), in MiB per hour. The second hour is minutes 60 to
120 of the process, the last hour is its final 60 minutes (a run under 3 hours has no such pair: the first and the last
third of the time after warm-up stand in, and the verdict says "short"). The longest unbroken process of an arm is
the one judged; the others are listed.

B (new session every 50 turns) and C (idle):
  leak suspected   slope above 1 MiB/hour AND the last hour's median more than 10 % above the second hour's.
                   Also when the open fds or the threads of the process grew (last-hour median above the second
                   hour's by more than 2, or 5 %, whichever is larger).
  flat             otherwise.
A (one session, never reset) and D (one headless run):
  flat                 not leak-suspected by the rule above.
  grows with history   it is, and the growth is explained by what the session keeps: RSS against the session file's
                       bytes is linear (R^2 >= 0.9 over the bin medians), the growth is at most 8 bytes of memory per
                       byte of session file, and B (when run) is flat.
  leak suspected       it is, and not explained that way.
Deviation from the assignment, and why (written before the run): the assignment's discriminator for A is the RSS right
after each compaction. tongs keeps the whole transcript across a compaction (docs/commands.md: "the transcript keeps
every row"), so RSS that still rises after a compaction is what keeping the transcript costs, and cannot by itself be
told from a leak. The discriminators used instead are (1) B: it runs the same turns and compactions with the history
dropped every 50 turns, so a leak per turn or per compaction shows there as growth over time, and (2) the cap of 8 bytes
of memory per byte of session file, since R^2 against the file's bytes alone passes any steady growth. The memory after
each compaction, and its slope in MiB/hour, are printed beside the verdict so the assignment's reading can be made from
the same numbers.
A run in which the model server saw a request over its window, or in which turns went on while compactions stopped
(markers over_window, compaction_stalled), is not a compacting run from then on: the report says so beside the verdict.
Every sample also records the machine's MemAvailable, memory pressure (PSI some avg10) and load, and the process's swap.
A sample is under pressure when MemAvailable is below 4 GiB or PSI some10 is above 1 %; when 10 % of the samples after
warm-up are, the report says so beside the verdict. The verdict itself does not change: a leak shows in anonymous memory
+ swap whether or not the machine is busy.
These numbers are provisional [PIN(2026-12-13)]: the 1 MiB/hour and 10 % are the assignment's; the 8 bytes per byte and
R^2 0.9 are the author's guess at what a transcript and its layout cost, never measured before this run.
"""


# ---------------------------------------------------------------- reading the machine


def iso(moment):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(moment))


def read_stat(pid):
    """One process from /proc/PID/stat: parent, CPU seconds (own and with the children it reaped), threads."""
    try:
        with open(f"/proc/{pid}/stat", "rb") as handle:
            raw = handle.read().decode("utf-8", "replace")
        rest = raw[raw.rindex(")") + 2:].split()
        own = (int(rest[11]) + int(rest[12])) / CLK
        return {"ppid": int(rest[1]), "own_cpu": own, "cpu": own + (int(rest[13]) + int(rest[14])) / CLK,
                "threads": int(rest[17])}
    except (OSError, ValueError, IndexError):
        return None


def read_status(pid):
    out = {}
    try:
        with open(f"/proc/{pid}/status", encoding="utf-8", errors="replace") as handle:
            for line in handle:
                key, _, value = line.partition(":")
                if key in ("VmRSS", "VmHWM", "RssAnon", "VmData", "VmSwap"):
                    out[key] = int(value.split()[0])
    except (OSError, ValueError):
        pass
    return out


def read_host():
    """Memory and load of the whole machine, once per tick: a shared machine can take pages from an idle process."""
    out = {}
    if not LINUX:
        return out
    try:
        with open("/proc/meminfo", encoding="utf-8") as handle:
            for line in handle:
                if line.startswith("MemAvailable:"):
                    out["mem_avail_kb"] = int(line.split()[1])
                    break
    except (OSError, ValueError, IndexError):
        pass
    try:
        with open("/proc/pressure/memory", encoding="utf-8") as handle:
            out["psi_mem_some10"] = float(handle.readline().split()[1].split("=")[1])
    except (OSError, ValueError, IndexError):
        pass
    try:
        with open("/proc/loadavg", encoding="utf-8") as handle:
            out["load1"] = float(handle.read().split()[0])
    except (OSError, ValueError, IndexError):
        pass
    return out


def count_fds(pid):
    try:
        return len(os.listdir(f"/proc/{pid}/fd"))
    except OSError:
        return 0


def scan_table():
    """pid -> info for every process; one scan serves every arm."""
    table = {}
    if LINUX:
        for name in os.listdir("/proc"):
            if name.isdigit():
                info = read_stat(int(name))
                if info:
                    table[int(name)] = info
        return table
    out = subprocess.run(["ps", "-axo", "pid=,ppid=,rss=,time="], capture_output=True, text=True).stdout
    for line in out.splitlines():
        parts = line.split()
        if len(parts) < 4:
            continue
        seconds = 0.0
        for piece in parts[3].replace("-", ":").split(":"):
            seconds = seconds * 60 + float(piece)
        table[int(parts[0])] = {"ppid": int(parts[1]), "cpu": seconds, "own_cpu": seconds, "threads": 0,
                                "rss_kb": int(parts[2])}
    return table


def descendants(root, table):
    members, grew = {root}, True
    while grew:
        grew = False
        for pid, info in table.items():
            if info["ppid"] in members and pid not in members:
                members.add(pid)
                grew = True
    return members


def process_row(pid, table):
    """The columns of one sample: the process and the tree under it."""
    if pid not in table:
        return {}
    members = descendants(pid, table)
    row = {"pid": pid, "cpu_s": round(table[pid]["own_cpu"], 2), "tree_procs": len(members),
           "tree_cpu_s": round(sum(table[m]["cpu"] for m in members), 2)}
    if LINUX:
        status = {m: read_status(m) for m in members}
        row.update(rss_kb=status[pid].get("VmRSS", ""), hwm_kb=status[pid].get("VmHWM", ""),
                   anon_kb=status[pid].get("RssAnon", ""), vmdata_kb=status[pid].get("VmData", ""),
                   swap_kb=status[pid].get("VmSwap", ""),
                   threads=table[pid]["threads"], fds=count_fds(pid),
                   tree_rss_kb=sum(s.get("VmRSS", 0) for s in status.values()),
                   tree_threads=sum(table[m]["threads"] for m in members),
                   tree_fds=sum(count_fds(m) for m in members))
    else:
        row.update(rss_kb=table[pid]["rss_kb"], tree_rss_kb=sum(table[m]["rss_kb"] for m in members))
    return row


def tree_bytes(path):
    """(bytes of every journal under `path`, bytes of the newest one, how many)."""
    total, newest, newest_time, count = 0, 0, -1.0, 0
    for base, _, names in os.walk(path):
        for name in names:
            if name == "journal.jsonl":
                try:
                    info = os.stat(os.path.join(base, name))
                except OSError:
                    continue
                total += info.st_size
                count += 1
                if info.st_mtime > newest_time:
                    newest, newest_time = info.st_size, info.st_mtime
    return total, newest, count


# ---------------------------------------------------------------- one arm


class Settings:
    def __init__(self, args, created):
        self.binary = os.path.abspath(args.binary) if args.binary else None
        self.out = os.path.abspath(args.out)
        self.window = args.window
        self.compact_at = args.compact_at
        self.pause = args.pause
        self.reset_every = args.reset_every
        self.delay_ms = args.server_delay_ms
        self.turn_timeout = args.turn_timeout
        self.created = created


class Arm:
    def __init__(self, name, settings, log):
        self.name, self.cfg, self.log = name, settings, log
        self.dir = os.path.join(settings.out, name)
        self.csv_path = os.path.join(self.dir, "samples.csv")
        self.proc = self.server = self.master = None
        self.port = None
        self.epoch = 0
        self.prompts = 0
        self.pty_bytes = 0
        self.last_output = time.monotonic()
        self.ring = bytearray()
        self.stats = {}
        self.last_row = {}
        self.stopping = threading.Event()
        self.generation = 0
        self.use_continue = False
        self.started_at = 0.0
        self.restarts = []
        self.next_turn = 1
        self.inbox = None
        self.cmp_mark = (0, 0)
        self.stalled = self.overrun = False
        os.makedirs(self.dir, exist_ok=True)
        self.epoch = self.last_epoch()

    # --- files

    def last_epoch(self):
        epoch = 0
        if os.path.exists(self.csv_path):
            with open(self.csv_path, newline="", encoding="utf-8") as handle:
                reader = csv.DictReader(handle)
                if reader.fieldnames != COLUMNS:
                    raise SystemExit(f"{self.csv_path} has the columns of another version of soak.py: "
                                     f"start a new --out directory")
                for row in reader:
                    epoch = max(epoch, int(row.get("epoch") or 0))
        return epoch

    def append(self, row):
        fresh = not os.path.exists(self.csv_path) or os.path.getsize(self.csv_path) == 0
        with open(self.csv_path, "a", newline="", encoding="utf-8") as handle:
            writer = csv.DictWriter(handle, fieldnames=COLUMNS)
            if fresh:
                writer.writeheader()
            writer.writerow({c: row.get(c, "") for c in COLUMNS})

    def mark(self, event, detail=""):
        now = time.time()
        self.append({"time": iso(now), "elapsed_s": f"{now - self.cfg.created:.1f}", "epoch": self.epoch,
                     "event": event})
        self.log(f"{self.name}: {event} {detail}".rstrip())

    def screen_tail(self, size=1500):
        text = ANSI.sub("", bytes(self.ring).decode("utf-8", "replace"))
        text = re.sub(r"[ \t]+\n", "\n", text)
        return re.sub(r"\n{3,}", "\n\n", text)[-size:]

    # --- the server

    def start_server(self):
        portfile = os.path.join(self.dir, "server.port")
        if os.path.exists(portfile):
            os.unlink(portfile)
        for sub in ("outside", "tmp", "state", "work", "home"):
            os.makedirs(os.path.join(self.dir, sub), exist_ok=True)
        argv = [sys.executable, SERVER, "--port", "0", "--port-file", portfile, "--window", str(self.cfg.window),
                "--outside", os.path.join(self.dir, "outside"), "--delay-ms", str(self.cfg.delay_ms),
                "--trace", os.path.join(self.dir, "requests.csv")]
        if self.name == "D":
            # One inbox file for each epoch: a new run's journal starts at offset 0 and would read an old file again.
            self.inbox = os.path.join(self.dir, f"inbox-e{self.epoch}.jsonl")
            open(self.inbox, "a").close()
            argv += ["--inbox", self.inbox]
        errors = open(os.path.join(self.dir, "server.log"), "ab")
        self.server = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=errors,
                                       start_new_session=True)
        errors.close()
        deadline = time.time() + 15
        while time.time() < deadline:
            if os.path.exists(portfile):
                with open(portfile, encoding="utf-8") as handle:
                    text = handle.read().strip()
                if text:
                    self.port = int(text)
                    return
            if self.server.poll() is not None:
                break
            time.sleep(0.1)
        raise RuntimeError(f"arm {self.name}: the server did not start")

    def fetch_stats(self):
        try:
            conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=3)
            conn.request("GET", "/_soak/stats")
            self.stats = json.loads(conn.getresponse().read())
            conn.close()
        except (OSError, ValueError, http.client.HTTPException):
            return None
        return self.stats

    # --- tongs

    def environment(self):
        return {"HOME": os.path.join(self.dir, "home"), "TMPDIR": os.path.join(self.dir, "tmp"),
                "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "TERM": "xterm-256color", "COLORTERM": "truecolor",
                "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8"}

    def write_config(self):
        config = {"default": "soak", "engines": {"soak": {
            "endpoint": f"http://127.0.0.1:{self.port}", "reuse": "live-append:1", "exclusive": True}}}
        if self.cfg.compact_at is not None:  # tongs takes a share only beside a window the file names
            config["engines"]["soak"].update(context=self.cfg.window, compact_at=self.cfg.compact_at)
        with open(os.path.join(self.dir, "config.json"), "w", encoding="utf-8") as handle:
            json.dump(config, handle, indent=2)

    def common(self):
        return ["--engine", "soak", "--config", os.path.join(self.dir, "config.json"),
                "--state-dir", os.path.join(self.dir, "state"), "--work", os.path.join(self.dir, "work")]

    def start(self, reason):
        """Start the server and tongs for a new epoch of this arm."""
        self.generation += 1
        self.epoch += 1
        self.stopping.clear()
        self.start_server()
        self.write_config()
        self.stats = {}
        self.cmp_mark = (0, 0)
        self.stalled = self.overrun = False
        self.started_at = time.time()
        self.ring = bytearray()
        have_session = tree_bytes(os.path.join(self.dir, "state"))[2] > 0
        resume = self.use_continue and have_session and self.name in ("A", "B")
        self.mark(f"start:{reason}" + (":continue" if resume else ""))
        if self.name == "D":
            self.spawn_run()
        else:
            self.spawn_chat(resume)
            if self.name in ("A", "B"):
                threading.Thread(target=self.drive, args=(self.generation,), daemon=True).start()

    def spawn_chat(self, resume):
        master, slave = os.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        argv = [self.cfg.binary, "chat", *self.common(), "--allow-all"] + (["-c"] if resume else [])
        self.proc = subprocess.Popen([sys.executable, "-I", "-c", HELPER, *argv], stdin=slave, stdout=slave,
                                     stderr=slave, cwd=os.path.join(self.dir, "work"), env=self.environment(),
                                     close_fds=True)
        os.close(slave)
        self.master = master
        threading.Thread(target=self.pump, args=(master, self.generation), daemon=True).start()

    def spawn_run(self):
        self.fetch_stats()
        first = max(self.next_turn, int(self.stats.get("last_turn", 0)) + 1)
        prompt = soak_server.next_prompt(first, random.Random(first))
        self.next_turn = first + 1
        argv = [self.cfg.binary, "run", *self.common(), "--mode", "all", "--inbox", self.inbox,
                "--max-turns", "2000000000", prompt]
        out = open(os.path.join(self.dir, "stdout.log"), "ab")
        err = open(os.path.join(self.dir, "stderr.log"), "ab")
        self.proc = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=out, stderr=err, cwd=self.dir + "/work",
                                     env=self.environment(), start_new_session=True)
        out.close()
        err.close()

    def pump(self, master, generation):
        """Read everything tongs draws, always: a full pseudo-terminal would stop it. Answer the terminal's queries."""
        while generation == self.generation:
            try:
                ready, _, _ = select.select([master], [], [], 1.0)
                if not ready:
                    continue
                data = os.read(master, 65536)
            except OSError:
                break
            if not data:
                break
            self.pty_bytes += len(data)
            self.last_output = time.monotonic()
            self.ring += data
            del self.ring[:-16384]
            reply = b""
            if b"\x1b[6n" in data:
                reply += b"\x1b[1;1R"
            if re.search(rb"\x1b\[0?c", data):
                reply += b"\x1b[?62;c"
            if reply:
                try:
                    os.write(master, reply)
                except OSError:
                    break
        try:
            os.close(master)
        except OSError:
            pass

    def type(self, text):
        data = text.encode()
        for begin in range(0, len(data), 24):
            os.write(self.master, data[begin:begin + 24])
            time.sleep(0.004)

    def wait_quiet(self, quiet, limit, generation):
        end = time.monotonic() + limit
        while time.monotonic() < end and generation == self.generation and not self.stopping.is_set():
            if time.monotonic() - self.last_output >= quiet:
                return True
            time.sleep(0.1)
        return False

    def wait_server_idle(self, generation, quiet=1.0, limit=60.0):
        """Wait until the server has no request in flight and has heard nothing for `quiet` seconds: the turn and the
        compaction behind it are over, so the composer is free."""
        end = time.time() + limit
        while time.time() < end and generation == self.generation and not self.stopping.is_set():
            stats = self.fetch_stats()
            if stats and stats["inflight"] == 0 and stats["idle_s"] >= quiet:
                return True
            time.sleep(0.2)
        return False

    def drive(self, generation):
        try:
            self.drive_turns(generation)
        except OSError as error:  # the terminal went away: the process ended or the arm is being restarted
            self.log(f"{self.name}: the driver ended: {error!r}")

    def drive_turns(self, generation):
        """A and B: a prompt, wait for the server's count to say the turn ended, a short pause, the next."""
        rng = random.Random(generation)
        self.wait_quiet(1.5, 40, generation)
        self.type("/mode all\r")
        time.sleep(1.5)
        in_session, stuck, expect_new = 0, 0, None
        while generation == self.generation and not self.stopping.is_set():
            if self.proc.poll() is not None:
                return
            if self.name == "B" and in_session >= self.cfg.reset_every:
                expect_new = (self.fetch_stats() or self.stats).get("sessions", 0)
                self.type("/new\r")
                self.wait_quiet(1.0, 30, generation)
                time.sleep(1.0)
                in_session = 0
            turn = self.next_turn
            self.next_turn += 1
            done = int((self.fetch_stats() or self.stats).get("turns", 0))
            self.type(soak_server.next_prompt(turn, rng) + "\r")
            self.prompts += 1
            end = time.time() + self.cfg.turn_timeout
            finished = False
            while time.time() < end and generation == self.generation and not self.stopping.is_set():
                time.sleep(0.25)
                now = self.fetch_stats()
                if now and int(now.get("turns", 0)) > done:
                    finished = True
                    break
                if self.proc.poll() is not None:
                    return
            if generation != self.generation or self.stopping.is_set():
                return
            if not finished:
                stuck += 1
                self.mark("stuck_turn", f"turn {turn}\n{self.screen_tail()}")
                self.type("\x1b")
                time.sleep(0.5)
                self.type("\x15")
                if stuck >= 3:
                    self.mark("stuck_restart")
                    self.kill_tongs()
                    return
                continue
            stuck = 0
            in_session += 1
            self.wait_server_idle(generation)
            if expect_new is not None:
                if (self.fetch_stats() or {}).get("sessions", 0) <= expect_new:
                    self.mark("new_session_unconfirmed", f"turn {turn}: the server saw no new session")
                expect_new = None
            time.sleep(self.cfg.pause * rng.uniform(0.5, 1.5))

    # --- sampling and keeping alive

    def sample(self, table, now, host):
        row = {"time": iso(now), "elapsed_s": f"{now - self.cfg.created:.1f}", "epoch": self.epoch,
               "prompts": self.prompts, "pty_bytes": self.pty_bytes, **host}
        if self.proc is not None and self.proc.poll() is None:
            row.update(process_row(self.proc.pid, table))
        stats = self.fetch_stats()
        if stats:
            row.update(turns=stats["turns"], compactions=stats["summary_requests"], sessions=stats["sessions"],
                       refusals=stats["results_refused"], tool_calls=stats["tool_calls"],
                       srv_requests=stats["requests"], srv_bytes_in=stats["bytes_in"],
                       srv_bytes_out=stats["bytes_out"], max_prompt_tokens=stats["max_prompt_tokens"],
                       over_window=stats["over_window"])
        total, newest, _ = tree_bytes(os.path.join(self.dir, "state"))
        row.update(session_bytes=total, session_cur_bytes=newest)
        self.last_row = row
        self.append(row)
        if stats and self.name != "C":
            if stats["summary_requests"] > self.cmp_mark[1]:
                self.cmp_mark, self.stalled = (stats["turns"], stats["summary_requests"]), False
            elif stats["turns"] - self.cmp_mark[0] > 400 and not self.stalled:
                self.stalled = True
                self.mark("compaction_stalled", f"{stats['turns'] - self.cmp_mark[0]} turns with no compaction")
            if stats["over_window"] and not self.overrun:
                self.overrun = True
                self.mark("over_window", f"{stats['over_window']} requests over the window, largest "
                                         f"{stats['max_prompt_tokens']} tokens")

    def check(self):
        """Restart what died: the marker row says why."""
        if self.proc is None:  # the last start failed
            self.restart("start-failed")
            return
        if self.proc.poll() is None:
            if self.server is not None and self.server.poll() is not None:
                self.mark("server_exited", f"rc={self.server.returncode}")
                self.restart("server-exit")
            return
        rc = self.proc.returncode
        lived = time.time() - self.started_at
        self.mark("tongs_exited", f"rc={rc} after {lived:.0f}s\n{self.screen_tail()}")
        if self.use_continue and lived < 15:
            self.use_continue = False
        self.restart("tongs-exit")

    def restart(self, reason):
        recent = [t for t in self.restarts if time.time() - t < 600]
        self.restarts = recent + [time.time()]
        self.stop_processes()
        if len(recent) >= 5:
            self.mark("restart_backoff", "five restarts in ten minutes: waiting a minute")
            time.sleep(60)
        self.use_continue = True
        self.start(reason)

    def kill_tongs(self):
        if self.proc is not None and self.proc.poll() is None:
            try:
                os.killpg(self.proc.pid, signal.SIGKILL)
            except OSError:
                pass

    def stop_processes(self):
        self.stopping.set()
        self.generation += 1
        for proc in (self.proc, self.server):
            if proc is None or proc.poll() is not None:
                continue
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except OSError:
                pass
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except OSError:
                    pass
                proc.wait()

    def pids(self):
        return {"tongs": self.proc.pid if self.proc else None, "server": self.server.pid if self.server else None}


# ---------------------------------------------------------------- the run


def pid_is(pid, needle):
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as handle:
            return needle.encode() in handle.read()
    except OSError:
        return False


def clear_old(out, log):
    """Stop what an earlier supervisor of this OUT left running: only the pids it wrote down, and only if they are
    still the programs it started."""
    path = os.path.join(out, "pids.json")
    if not os.path.exists(path):
        return
    try:
        with open(path, encoding="utf-8") as handle:
            old = json.load(handle)
    except ValueError:
        return
    for arm, pids in old.get("arms", {}).items():
        for kind, pid in pids.items():
            needle = "soak_server.py" if kind == "server" else os.path.join(out, arm)
            if pid and LINUX and pid_is(pid, needle):
                log(f"stopping a leftover {kind} of arm {arm}: pid {pid}")
                try:
                    os.killpg(pid, signal.SIGKILL)
                except OSError:
                    pass


def run(args):
    out = os.path.abspath(args.out)
    os.makedirs(out, exist_ok=True)
    progress = open(os.path.join(out, "progress.log"), "a", buffering=1, encoding="utf-8")
    events = open(os.path.join(out, "events.log"), "a", buffering=1, encoding="utf-8")

    def log(text):
        events.write(f"{iso(time.time())} {text}\n")

    state_path = os.path.join(out, "soak.json")
    if os.path.exists(state_path):
        with open(state_path, encoding="utf-8") as handle:
            state = json.load(handle)
        args.binary = args.binary or state["binary"]
        args.window = state.get("window", args.window)
        args.compact_at = state.get("compact_at", args.compact_at)
        hours = args.hours if args.hours is not None else state["hours"]
        resumed = True
    else:
        if not args.binary:
            sys.exit("soak: --binary is required for a new run")
        hours = args.hours if args.hours is not None else 12.0
        state = {"created": time.time(), "arms": args.arms, "window": args.window, "compact_at": args.compact_at}
        resumed = False
    state.update(binary=os.path.abspath(args.binary), hours=hours)
    with open(state_path, "w", encoding="utf-8") as handle:
        json.dump(state, handle, indent=2)
    if not resumed:
        with open(os.path.join(out, "PREREGISTER.txt"), "w", encoding="utf-8") as handle:
            handle.write(f"written {iso(time.time())}, before the first sample\n\n{RULE}")
    pidfile = os.path.join(out, "supervisor.pid")
    if os.path.exists(pidfile):
        with open(pidfile, encoding="utf-8") as handle:
            other = int(handle.read().strip() or 0)
        if other and other != os.getpid() and LINUX and pid_is(other, "soak.py"):
            sys.exit(f"soak: pid {other} is already running this out directory")
    with open(pidfile, "w", encoding="utf-8") as handle:
        handle.write(f"{os.getpid()}\n")
    clear_old(out, log)

    settings = Settings(args, state["created"])
    arms = [Arm(name, settings, log) for name in state["arms"]]
    deadline = state["created"] + hours * 3600
    stop = threading.Event()

    def on_signal(number, _frame):
        log(f"signal {number}: stopping")
        stop.set()

    signal.signal(signal.SIGTERM, on_signal)
    signal.signal(signal.SIGINT, on_signal)
    signal.signal(signal.SIGHUP, signal.SIG_IGN)

    def write_pids():
        with open(os.path.join(out, "pids.json"), "w", encoding="utf-8") as handle:
            json.dump({"supervisor": os.getpid(), "arms": {arm.name: arm.pids() for arm in arms}}, handle)

    log(f"supervisor {os.getpid()} {'resumed' if resumed else 'started'}: arms {state['arms']}, "
        f"{hours} h, binary {settings.binary}")
    for arm in arms:
        arm.use_continue = resumed
        try:
            arm.start("resume" if resumed else "initial")
        except Exception as error:  # a failed start is a marker, and the loop below tries again
            arm.mark("start_failed", repr(error))
            arm.proc = None
    write_pids()
    next_sample = time.time()
    next_progress = time.time() + 60
    while not stop.is_set() and time.time() < deadline:
        now = time.time()
        if now >= next_sample:
            try:
                table = scan_table()
            except OSError as error:
                table = {}
                log(f"scan failed: {error!r}")
            host = read_host()
            for arm in arms:
                try:
                    arm.sample(table, now, host)
                except Exception as error:  # one bad sample must not end the run
                    log(f"arm {arm.name}: sample failed: {error!r}")
            next_sample += args.interval
            if next_sample < now:
                next_sample = now + args.interval
        if now >= next_progress:
            next_progress += 60
            cells = []
            for arm in arms:
                row = arm.last_row
                rss = f"{int(row['rss_kb']) / 1024:.1f}MiB" if row.get("rss_kb") not in ("", None) else "-"
                cells.append(f"{arm.name} rss {rss} turns {row.get('turns', '-')} cmp {row.get('compactions', '-')} "
                             f"e{arm.epoch}")
            spent = now - state["created"]
            host = read_host()
            if "mem_avail_kb" in host:
                cells.append(f"host avail {host['mem_avail_kb'] / 1048576:.1f}GiB load {host.get('load1', 0):.2f}")
            line = f"{iso(now)} elapsed {int(spent) // 3600:02d}:{int(spent) % 3600 // 60:02d} of {hours:g} h | " \
                   + " | ".join(cells)
            progress.write(line + "\n")
            print(line, flush=True)
        for arm in arms:
            try:
                before = arm.pids()
                arm.check()
                if arm.pids() != before:
                    write_pids()
            except Exception as error:
                log(f"arm {arm.name}: check failed: {error!r}")
        stop.wait(1.0)
    reason = "finished" if time.time() >= deadline else "stopped"
    for arm in arms:
        arm.stop_processes()
        arm.mark(reason)
    log(f"supervisor {reason}")
    try:
        os.unlink(os.path.join(out, "pids.json"))
        os.unlink(pidfile)
    except OSError:
        pass
    return 0


# ---------------------------------------------------------------- judging


def median(values):
    return statistics.median(values) if values else float("nan")


def theil_sen(xs, ys):
    slopes = [(ys[j] - ys[i]) / (xs[j] - xs[i]) for i in range(len(xs)) for j in range(i + 1, len(xs))
              if xs[j] != xs[i]]
    return median(slopes)


def ols(xs, ys):
    """(slope, R^2)."""
    n = len(xs)
    if n < 3:
        return float("nan"), float("nan")
    mx, my = sum(xs) / n, sum(ys) / n
    sxx = sum((x - mx) ** 2 for x in xs)
    syy = sum((y - my) ** 2 for y in ys)
    sxy = sum((x - mx) * (y - my) for x, y in zip(xs, ys))
    if sxx == 0:
        return float("nan"), float("nan")
    return sxy / sxx, (sxy * sxy / (sxx * syy) if syy > 0 else 1.0)


def binned(points, width):
    """[(x, y, ...)] -> one point a bin: the median of each column."""
    bins = {}
    for point in points:
        bins.setdefault(int(point[0] // width), []).append(point)
    return [tuple(median([p[k] for p in group]) for k in range(len(group[0]))) for _, group in sorted(bins.items())]


NUMERIC = ("max_prompt_tokens", "over_window", "elapsed_s", "epoch", "rss_kb", "hwm_kb", "anon_kb", "threads", "fds",
           "tree_cpu_s", "tree_rss_kb", "swap_kb", "mem_avail_kb", "psi_mem_some10", "load1",
           "turns", "compactions", "session_bytes", "session_cur_bytes", "refusals", "tool_calls", "sessions")


def load_arm(path):
    """(sample rows of the longest process, marker rows, [(epoch, hours, rows)] of every process)."""
    by_epoch, markers = {}, []
    with open(path, newline="", encoding="utf-8") as handle:
        for raw in csv.DictReader(handle):
            if raw["event"]:
                markers.append(raw)
                continue
            if raw["rss_kb"] == "":
                continue
            row = {k: float(raw.get(k) or "nan") for k in NUMERIC}
            # What the process itself holds: anonymous pages, resident or swapped out. VmRSS also counts file pages
            # (the binary), which a busy machine takes back and gives again without any change in the process.
            row["mem_kb"] = (row["anon_kb"] + (0.0 if math.isnan(row["swap_kb"]) else row["swap_kb"])
                             if not math.isnan(row["anon_kb"]) else row["rss_kb"])
            by_epoch.setdefault(int(row["epoch"]), []).append(row)
    spans = [(epoch, (rows[-1]["elapsed_s"] - rows[0]["elapsed_s"]) / 3600.0, len(rows))
             for epoch, rows in sorted(by_epoch.items())]
    longest = max(by_epoch, key=lambda e: by_epoch[e][-1]["elapsed_s"] - by_epoch[e][0]["elapsed_s"]) if by_epoch else 0
    return by_epoch.get(longest, []), markers, spans


def windows(rows, total_h, warm_h):
    """(second window, last window, whether the 3-hour pair was possible) as lists of rows."""
    if total_h >= 3.0:
        second = [r for r in rows if 1.0 <= r["t"] < 2.0]
        last = [r for r in rows if r["t"] >= total_h - 1.0]
        return second, last, True
    span = total_h - warm_h
    first = [r for r in rows if warm_h <= r["t"] < warm_h + span / 3]
    last = [r for r in rows if r["t"] >= total_h - span / 3]
    return first, last, False


def judge(name, rows, warmup_min, b_flat=None, stopped=False):
    """The numbers and the verdict of one arm. `b_flat` is B's verdict (True/False/None) for the A rule."""
    result = {"arm": name, "verdict": "no data", "numbers": []}
    if len(rows) < 5:
        return result
    start = rows[0]["elapsed_s"]
    for r in rows:
        r["t"] = (r["elapsed_s"] - start) / 3600.0
    total_h = rows[-1]["t"]
    warm_h = warmup_min / 60.0
    post = [r for r in rows if r["t"] >= warm_h]
    if len(post) < 10:
        result["verdict"] = f"no data after the {warmup_min:g}-minute warm-up ({total_h * 60:.1f} min recorded)"
        return result
    span = total_h - warm_h
    width = min(max(span / 120.0, 30 / 3600), 600 / 3600)
    mib = lambda kb: kb / 1024.0  # noqa: E731
    points = binned([(r["t"], mib(r["mem_kb"])) for r in post], width)
    slope = theil_sen([p[0] for p in points], [p[1] for p in points])
    rss_points = binned([(r["t"], mib(r["rss_kb"])) for r in post], width)
    rss_slope = theil_sen([p[0] for p in rss_points], [p[1] for p in rss_points])
    second, last, full = windows(rows, total_h, warm_h)
    m2, m1 = median([mib(r["mem_kb"]) for r in second]), median([mib(r["mem_kb"]) for r in last])
    ratio = m1 / m2 if m2 else math.nan
    growing = slope > 1.0 and ratio > 1.10
    grown = {}
    for key, label in (("fds", "fds"), ("threads", "threads")):
        a = median([r[key] for r in second if not math.isnan(r[key])])
        b = median([r[key] for r in last if not math.isnan(r[key])])
        grown[label] = (a, b, b - a > max(2.0, 0.05 * a) if not (math.isnan(a) or math.isnan(b)) else False)
    cpu = (post[-1]["tree_cpu_s"] - post[0]["tree_cpu_s"]) / max(span * 60, 1e-9)
    highwater = max((r["hwm_kb"] for r in rows if not math.isnan(r["hwm_kb"])), default=0)
    numbers = [
        f"process time {total_h:.2f} h, {span * 60:.0f} min after warm-up ({len(post)} samples, bins of "
        f"{width * 3600:.0f} s)",
        f"RSS start {mib(rows[0]['rss_kb']):.1f} MiB" + (f", high-water {mib(highwater):.1f}" if highwater else "")
        + f"; memory (anonymous pages + swap) start {mib(rows[0]['mem_kb']):.1f}, "
        f"last {mib(rows[-1]['mem_kb']):.1f} MiB",
        f"memory slope after warm-up {slope:+.3f} MiB/h (Theil-Sen; VmRSS alone {rss_slope:+.3f})",
        f"{'second hour' if full else 'first third'} median {m2:.2f} MiB, {'last hour' if full else 'last third'} "
        f"median {m1:.2f} MiB, ratio {ratio:.3f}",
        f"fds {grown['fds'][0]:.0f} -> {grown['fds'][1]:.0f}, threads {grown['threads'][0]:.0f} -> "
        f"{grown['threads'][1]:.0f}, tree CPU {cpu:.2f} s/min",
        f"turns {rows[-1]['turns']:.0f}, compactions {rows[-1]['compactions']:.0f}, sessions seen "
        f"{rows[-1]['sessions']:.0f}, session files {rows[-1]['session_bytes'] / 1024:.0f} KiB",
    ]
    avail = [r["mem_avail_kb"] for r in post if not math.isnan(r["mem_avail_kb"])]
    pressed = share = 0
    if avail:
        pressed = sum(1 for r in post if r["mem_avail_kb"] < PRESSURE_AVAIL_KB or r["psi_mem_some10"] > PRESSURE_PSI)
        share = 100.0 * pressed / len(post)
        swap = [r["swap_kb"] for r in post if not math.isnan(r["swap_kb"])]
        numbers.append(f"host: MemAvailable min {min(avail) / 1048576:.1f} GiB (first {avail[0] / 1048576:.1f}), "
                       f"load median {median([r['load1'] for r in post if not math.isnan(r['load1'])]):.2f}; "
                       f"process swap max {mib(max(swap, default=0)):.1f} MiB")
        numbers.append(f"under memory pressure (PSI above {PRESSURE_PSI:g} % or under "
                       f"{PRESSURE_AVAIL_KB / 1048576:g} GiB free): {share:.0f} % of the samples")
    result.update(numbers=numbers, slope=slope, ratio=ratio, growing=growing)
    handles = [label for label, value in grown.items() if value[2]]
    if name in ("B", "C"):
        leak = growing or bool(handles)
        verdict = "leak suspected" if leak else "flat"
        if handles:
            numbers.append("grew: " + ", ".join(handles))
        result["flat"] = not leak
    else:
        if not growing and not handles:
            verdict = "flat"
        else:
            kib = [(r["t"], r["session_bytes"] / 1024.0, mib(r["mem_kb"])) for r in post]
            bins = binned(kib, width)
            per_kib, r2 = ols([p[1] for p in bins], [p[2] for p in bins])
            turns = binned([(r["t"], r["turns"], mib(r["mem_kb"])) for r in post], width)
            per_turn = theil_sen([p[1] for p in turns], [p[2] for p in turns])
            bytes_per_byte = per_kib * 1024.0 if not math.isnan(per_kib) else math.nan
            after = compaction_points(post)
            numbers.append(f"growth {per_turn:+.5f} MiB/turn, {per_kib:+.6f} MiB per KiB of session file "
                           f"({bytes_per_byte:.2f} bytes of memory per byte), R^2 {r2:.3f}")
            if len(after) >= 3:
                numbers.append(f"memory right after each compaction: {len(after)} points, first "
                               f"{after[0][1]:.1f}, last {after[-1][1]:.1f} MiB, slope "
                               f"{theil_sen([p[0] for p in after], [p[1] for p in after]):+.3f} MiB/h (the "
                               f"assignment's discriminator; see the deviation in RULE)")
            explained = r2 >= 0.9 and bytes_per_byte <= 8.0 and b_flat is not False
            verdict = "grows with history" if explained and not handles else "leak suspected"
            if handles:
                numbers.append("grew: " + ", ".join(handles))
    if share >= 10:
        verdict += (f" [the host was short of memory in {share:.0f} % of the samples: the verdict is on anonymous "
                    f"memory + swap, not VmRSS]")
    if not full:
        verdict += f" [short: {total_h * 60:.0f} min of process time; the rule needs 3 h]"
    if stopped and name != "C":
        verdict += " [compaction stopped during this run: not a clean verdict]"
    result["verdict"] = verdict
    return result


def compaction_points(post):
    """(hours, memory in MiB) of the first sample after each increase of the compaction count."""
    points, previous = [], post[0]["compactions"]
    for index, r in enumerate(post[1:], start=1):
        if r["compactions"] > previous and index + 1 < len(post):
            points.append((post[index + 1]["t"], post[index + 1]["mem_kb"] / 1024.0))
        previous = r["compactions"]
    return points


def report(out, warmup_min):
    out = os.path.abspath(out)
    print(f"soak report: {out}")
    state_path = os.path.join(out, "soak.json")
    if os.path.exists(state_path):
        with open(state_path, encoding="utf-8") as handle:
            state = json.load(handle)
        print(f"started {iso(state['created'])}, {state['hours']:g} h planned, arms {state['arms']}, window "
              f"{state.get('window', '?')} tokens, compact_at {state.get('compact_at') or 'tongs default'}")
    loaded = {}
    for name in "ABCD":
        path = os.path.join(out, name, "samples.csv")
        if os.path.exists(path):
            loaded[name] = load_arm(path)

    def stopped(markers):
        return any(m["event"] in ("compaction_stalled", "over_window") for m in markers)

    b_flat = None
    if "B" in loaded:
        b_flat = judge("B", loaded["B"][0], warmup_min, stopped=stopped(loaded["B"][1])).get("flat")
    verdicts = {}
    for name, (rows, markers, spans) in loaded.items():
        result = judge(name, rows, warmup_min, b_flat, stopped(markers))
        print(f"\n== {name}: {ARM_TEXT[name]}")
        for line in result["numbers"]:
            print(f"   {line}")
        problems = sorted({m["event"] for m in markers if m["event"] in (
            "stuck_turn", "stuck_restart", "tongs_exited", "server_exited", "start_failed", "compaction_stalled",
            "over_window", "new_session_unconfirmed")})
        print("   processes: " + ", ".join(f"e{e} {h:.2f} h ({n} samples)" for e, h, n in spans)
              + f"; marker rows {len(markers)}" + (f"; problems: {', '.join(problems)}" if problems else ""))
        print(f"   verdict {name}: {result['verdict']}")
        verdicts[name] = result["verdict"]
    return verdicts


# ---------------------------------------------------------------- the check of the check


def synthetic(path, arm, hours, slope_mib_h=0.0, fd_growth=0.0, history_kib_per_h=0.0, seed=1, swap_from_h=None,
              evict_from_h=None):
    """A CSV of what an arm would write, with a known slope. Memory is 30 MiB of anonymous pages, a 6 MiB warm-up,
    0.15 MiB of noise, and 4 MiB of file pages on top for VmRSS. From `swap_from_h` every MiB the process grows goes
    to swap, so VmRSS stays where it was; from `evict_from_h` the file pages and 3 MiB of anonymous pages are gone
    from VmRSS (the pages of an idle process taken by another job), the 3 MiB being in swap."""
    rng = random.Random(seed)
    os.makedirs(os.path.join(path, arm), exist_ok=True)
    with open(os.path.join(path, arm, "samples.csv"), "w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=COLUMNS)
        writer.writeheader()
        for step in range(int(hours * 360)):
            t = step * 10.0
            h = t / 3600.0
            anon = 30.0 + 6.0 * (1 - math.exp(-t / 600.0)) + slope_mib_h * h + rng.gauss(0, 0.15)
            swapped, files = 0.0, 4.0
            if swap_from_h is not None and h > swap_from_h:
                swapped = slope_mib_h * (h - swap_from_h)
            if evict_from_h is not None and h > evict_from_h:
                swapped, files = swapped + 3.0, 0.0
            rss = anon - swapped + files
            writer.writerow({"time": iso(1.8e9 + t), "elapsed_s": t, "epoch": 1, "rss_kb": int(rss * 1024),
                             "anon_kb": int((anon - swapped) * 1024), "swap_kb": int(swapped * 1024),
                             "mem_avail_kb": 26 * 1048576 if evict_from_h is None or h <= evict_from_h
                             else 3 * 1048576, "psi_mem_some10": 0.0, "load1": 1.0,
                             "hwm_kb": int((rss + 1) * 1024), "threads": 9, "fds": 24 + int(fd_growth * h),
                             "tree_cpu_s": t * 0.001, "turns": int(h * 1500), "compactions": int(h * 200),
                             "sessions": 1, "session_bytes": int(h * history_kib_per_h * 1024),
                             "session_cur_bytes": int(h * history_kib_per_h * 1024)})


def selftest(out):
    """Write synthetic runs and read each back through `report`, the path a person uses."""
    import contextlib
    import io

    out = os.path.abspath(out or tempfile.mkdtemp(prefix="soak-selftest-"))
    cases = [
        ("flat-C", "C", dict(slope_mib_h=0.0), "flat"),
        ("leak5-C", "C", dict(slope_mib_h=5.0), "leak suspected"),
        ("leak-just-above-C", "C", dict(slope_mib_h=1.5), "leak suspected"),
        ("below-C", "C", dict(slope_mib_h=0.5), "flat"),
        ("fds-C", "C", dict(fd_growth=3.0), "leak suspected"),
        ("evicted-C", "C", dict(evict_from_h=3.0), "flat"),
        ("leak5-swapped-C", "C", dict(slope_mib_h=5.0, swap_from_h=2.0), "leak suspected"),
        ("flat-B", "B", dict(), "flat"),
        ("leak5-B", "B", dict(slope_mib_h=5.0), "leak suspected"),
        ("history-A", "A", dict(slope_mib_h=3.0, history_kib_per_h=3.0 * 1024 / 4), "grows with history"),
        ("flat-A", "A", dict(), "flat"),
        ("leak-A", "A", dict(slope_mib_h=30.0, history_kib_per_h=300.0), "leak suspected"),
    ]
    failed = 0
    for label, arm, kwargs, expected in cases:
        path = os.path.join(out, label)
        synthetic(path, arm, 12, **kwargs)
        with contextlib.redirect_stdout(io.StringIO()):
            got = report(path, 30)[arm]
        ok = got.split(" [")[0] == expected
        if label == "evicted-C":  # the pressure note is part of what this case checks
            ok = ok and "short of memory" in got
        failed += not ok
        print(f"{'PASS' if ok else 'FAIL'} {label}: expected {expected!r}, got {got!r}")
    print(f"synthetic runs are under {out}; read one with: soak.py --report --out {out}/leak5-C")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--out", help="the run's directory; the same one resumes")
    parser.add_argument("--binary", help="the tongs binary under test (a new run needs it)")
    parser.add_argument("--hours", type=float, default=None, help="how long, from the run's first start (default 12)")
    parser.add_argument("--arms", default="ABCD", help="which arms, as letters (default ABCD)")
    parser.add_argument("--interval", type=float, default=10.0, help="seconds between samples")
    parser.add_argument("--window", type=int, default=32768, help="the context window the servers declare, in tokens")
    parser.add_argument("--compact-at", type=int, default=None,
                        help="percent of the window at which tongs compacts (default: tongs's own 75, the window "
                             "from /props)")
    parser.add_argument("--pause", type=float, default=1.0, help="seconds between a turn's end and the next prompt")
    parser.add_argument("--reset-every", type=int, default=50, help="B: turns between new sessions")
    parser.add_argument("--server-delay-ms", type=float, default=3.0, help="the servers' pause between streamed pieces")
    parser.add_argument("--turn-timeout", type=float, default=150.0, help="seconds before a turn counts as stuck")
    parser.add_argument("--warmup-min", type=float, default=30.0, help="with --report: minutes of warm-up to skip")
    parser.add_argument("--report", action="store_true", help="print the verdict of each arm of --out")
    parser.add_argument("--selftest", action="store_true", help="check the verdict rule on synthetic data")
    args = parser.parse_args()
    if args.selftest:
        return selftest(args.out)
    if not args.out:
        parser.error("--out is required")
    if args.report:
        report(args.out, args.warmup_min)
        return 0
    return run(args)


if __name__ == "__main__":
    sys.exit(main())
