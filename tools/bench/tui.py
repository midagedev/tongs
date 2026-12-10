#!/usr/bin/env python3
"""The first screen and the idle cost of tongs beside the agent harnesses installed on this machine.

    python3 tools/bench/tui.py [--idle SECONDS] [--tongs PATH]

Each harness is started in a pseudo-terminal of 100 by 30 with a scratch HOME and an empty working folder, so it
shows whatever it shows a person on a fresh machine: for most that is a sign-in or first-run screen, not the screen
they work in, and the table says "first screen" for that reason. tongs has no sign-in; it is pointed at a server on
this machine that answers only the model list, and shows its chat.

- first output: from the spawn to the first byte the harness writes.
- first screen drawn: from the spawn to the last byte of the first burst of output (the burst ends when the terminal
  has been quiet for half a second).
- idle: for SECONDS after that, nothing is typed. Memory is the resident size of the harness and every process it
  started, read from ps at the end. CPU is the processor time that tree used over the window, and "drawn" is the
  bytes it wrote to the terminal meanwhile.

Terminal queries a harness sends (cursor position, colours) are not answered, as in a plain pipe-backed terminal.
"""

import argparse
import http.server
import json
import os
import platform
import pty
import select
import shutil
import statistics
import signal
import struct
import subprocess
import tempfile
import termios
import threading
import time
import fcntl

HARNESSES = [
    ("tongs", "tongs"),
    ("codex", "codex"),
    ("crush", "crush"),
    ("grok", "grok"),
    ("agy", "agy"),
    ("claude", "claude"),
    ("gemini", "gemini"),
    ("pi", "pi"),
    ("aider", "aider"),
]
QUIET = 0.5
FIRST_LIMIT = 30.0


class Models(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/v1/models":
            body = json.dumps({"object": "list", "data": [{"id": "bench", "object": "model"}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
        else:
            body = b'{"error":{"message":"no route"}}'
            self.send_response(404)
            self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def tree(root):
    """`root` and every process under it: pid -> (resident bytes, cpu seconds so far)."""
    out = subprocess.run(["ps", "-axo", "pid=,ppid=,rss=,time="], capture_output=True, text=True).stdout
    procs = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) < 4:
            continue
        pid, ppid, rss, cpu = int(parts[0]), int(parts[1]), int(parts[2]), parts[3]
        seconds = 0.0
        for piece in cpu.replace("-", ":").split(":"):
            seconds = seconds * 60 + float(piece)
        procs[pid] = (ppid, rss * 1024, seconds)
    members, grew = {root}, True
    while grew:
        grew = False
        for pid, (ppid, _, _) in procs.items():
            if ppid in members and pid not in members:
                members.add(pid)
                grew = True
    return {pid: (procs[pid][1], procs[pid][2]) for pid in members if pid in procs}


def measure(argv, env, cwd, idle):
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execve(argv[0], argv, env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
    start = time.perf_counter()
    last, total, first, byte_one = None, 0, None, None
    while True:
        now = time.perf_counter()
        if last is not None and now - last >= QUIET:
            first = last - start
            break
        if now - start > FIRST_LIMIT:
            break
        ready, _, _ = select.select([fd], [], [], 0.05)
        if ready:
            try:
                data = os.read(fd, 65536)
            except OSError:
                break
            if not data:
                break
            total += len(data)
            last = time.perf_counter()
            if byte_one is None:
                byte_one = last - start
    alive = os.waitpid(pid, os.WNOHANG) == (0, 0)
    result = {"first": first, "byte_one": byte_one, "first_bytes": total, "alive": alive}
    if alive and first is not None:
        before = tree(pid)
        drawn, end = 0, time.perf_counter() + idle
        while time.perf_counter() < end:
            ready, _, _ = select.select([fd], [], [], 0.2)
            if ready:
                try:
                    drawn += len(os.read(fd, 65536))
                except OSError:
                    break
        after = tree(pid)
        # A process that started inside the window counts from zero; one that ended inside it is not counted.
        cpu = sum(spent - before.get(member, (0, 0.0))[1] for member, (_, spent) in after.items())
        result.update({"rss": sum(size for size, _ in after.values()), "cpu": cpu, "drawn": drawn,
                       "procs": len(after)})
    try:
        os.killpg(os.getpgid(pid), signal.SIGKILL)
    except OSError:
        pass
    try:
        os.waitpid(pid, 0)
    except OSError:
        pass
    os.close(fd)
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--idle", type=float, default=20.0)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--tongs", default=None)
    args = parser.parse_args()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Models)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    endpoint = f"http://127.0.0.1:{server.server_address[1]}"

    print_rows = []
    for name, command in HARNESSES:
        found = args.tongs if name == "tongs" and args.tongs else shutil.which(command)
        if not found:
            continue
        found = os.path.abspath(found)
        scratch = tempfile.mkdtemp(prefix="tongs-bench-")
        home, cwd = os.path.join(scratch, "home"), os.path.join(scratch, "cwd")
        os.makedirs(home)
        os.makedirs(cwd)
        env = {"HOME": home, "PATH": os.environ.get("PATH", ""), "TERM": "xterm-256color",
               "LANG": "en_US.UTF-8", "COLORTERM": "truecolor"}
        argv = [found]
        if name == "tongs":
            argv += ["chat", "--endpoint", endpoint, "--state-dir", os.path.join(home, "state")]
        runs = [measure(argv, env, cwd, args.idle) for _ in range(args.runs)]
        good = [run for run in runs if run.get("rss") is not None]
        if len(good) == len(runs):
            result = {key: statistics.median(run[key] for run in runs)
                      for key in ("first", "byte_one", "rss", "cpu", "drawn", "procs")}
        else:
            result = dict(runs[0], rss=None)
        result["name"] = name
        print_rows.append(result)
        shutil.rmtree(scratch, ignore_errors=True)
    server.shutdown()

    commit = subprocess.run(["git", "rev-parse", "--short", "HEAD"], capture_output=True, text=True,
                            cwd=os.path.dirname(os.path.abspath(__file__))).stdout.strip()
    chip = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip()
    print(f"tongs {commit} · {chip or platform.processor()} · {platform.system()} {platform.release()} · "
          f"100x30 pseudo-terminal, scratch HOME, {args.idle:.0f} s idle, median of {args.runs} runs\n")
    print("| harness | first output | first screen drawn | idle memory | processes | idle CPU | drawn while idle |")
    print("|---|---:|---:|---:|---:|---:|---:|")
    for row in print_rows:
        if row.get("rss") is None:
            why = "exited" if not row["alive"] else "never went quiet"
            print(f"| {row['name']} | {why} ({row['first_bytes']} bytes) | | | | | |")
            continue
        print(f"| {row['name']} | {row['byte_one'] * 1000:.0f} ms | {row['first'] * 1000:.0f} ms | "
              f"{row['rss'] / 1e6:.1f} MB | {row['procs']:.0f} | {row['cpu'] * 1000:.0f} ms | "
              f"{row['drawn']:.0f} bytes |")


if __name__ == "__main__":
    main()
