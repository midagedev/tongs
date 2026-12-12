#!/usr/bin/env python3
"""Two `tongs` binaries against each other on what a person feels, interleaved, each also against a copy of itself.

    python3 tools/bench/ab.py --base PATH --alt PATH [--rounds N] [--only NAME,...] [--tree DIR] [--cpus LIST]

The size rules of docs/size.md ("The gate") take a cut only if no measured path got slower by more than its ruler and
more than 3 %. This is how the paths are measured, so the next cut is judged the same way:

- version, help: `tongs --version` and `tongs --help`, the start of the process.
- grep: `tongs run PROMPT` with the chat's tools over a large folder (`--tree`, default the cargo registry's sources),
  against a scripted server that answers with one `grep` call and then a text.
- read8, edit8: the same with `read` and `edit` on a file of 8,000,000 bytes (the file tools refuse more than 8 MiB),
  made fresh for each run.
- https: `tongs run -p` against the same server behind TLS (a certificate made here, given to the process as
  `SSL_CERT_FILE`, which is where the platform verifier looks on Linux), so the handshake and its cryptography run.

Before a scenario is timed it is run once with `--json`, and the script stops unless the tool call it scripts finished
(a refused call is a run that measures nothing: the file tools' limit was found that way).

Each round runs the arms in turn (base, alt and base-copy, a copy of the base file), the first seat changing every
round. A run is one process; the wall time is this script's clock around it and the CPU time the process's own (rusage
of `os.wait4`, all its threads). The table gives median (minimum-maximum) a measurement, and the ratios alt/base and
copy/base: the second is the ruler, what the machine does to two copies of one binary. A difference inside the ruler
is not a difference. The scripted server is in this file and answers on loopback; it is no model, and nothing here
reaches a network. Linux and macOS, Python 3 standard library only.
"""

import argparse
import json
import os
import shutil
import ssl
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BIG = 8_000_000


def scenario_call(name, tree, big):
    """The one tool call the scripted server makes for a scenario."""
    if name == "grep":
        return "grep", {"pattern": r"unsafe_op_in_unsafe_fn", "glob": "*.rs"}
    if name == "read8":
        return "read", {"path": big}
    if name == "edit8":
        return "edit", {"path": big, "old_text": "line 4999 of the file", "new_text": "line 4999, edited"}
    raise SystemExit(f"ab: no scenario {name}")


class Script(BaseHTTPRequestHandler):
    """An OpenAI-compatible chat endpoint that plays one tool call, then says it is done. Answers `SCEN:<name>`."""

    plans = {}

    def log_message(self, *args):
        pass

    def reply(self, code, body, kind="application/json"):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path.rstrip("/") == "/v1/models":
            return self.reply(200, {"object": "list", "data": [{"id": "script", "object": "model"}]})
        self.reply(404, {"error": {"message": "not here"}})

    def chunk(self, delta, finish=None):
        return b"data: " + json.dumps({"id": "c1", "object": "chat.completion.chunk", "model": "script",
                                       "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}).encode() + b"\n\n"

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
        messages = request.get("messages", [])
        # The harness puts notes of its own before the prompt as user messages, so the scenario is found by its mark.
        marks = [m["content"].split("SCEN:", 1)[1].split()[0] for m in messages
                 if m.get("role") == "user" and isinstance(m.get("content"), str) and "SCEN:" in m["content"]]
        done = any(m.get("role") == "tool" for m in messages)
        out = [self.chunk({"role": "assistant", "content": None})]
        if done or not marks:
            out += [self.chunk({"content": "done"}), self.chunk({}, "stop")]
        else:
            name, args = self.plans[marks[0]]
            out += [self.chunk({"tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                                                "function": {"name": name, "arguments": json.dumps(args)}}]}),
                    self.chunk({}, "tool_calls")]
        out.append(b'data: {"id":"c1","object":"chat.completion.chunk","model":"script","choices":[],'
                   b'"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}\n\ndata: [DONE]\n\n')
        self.reply(200, b"".join(out), "text/event-stream")


def run_once(binary, argv, env, cwd, cpus):
    cmd = ([ "taskset", "-c", cpus] if cpus else []) + [binary] + argv
    started = time.perf_counter()
    child = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                             env=env, cwd=cwd)
    _, status, usage = os.wait4(child.pid, 0)
    wall = time.perf_counter() - started
    return wall * 1000, (usage.ru_utime + usage.ru_stime) * 1000, os.waitstatus_to_exitcode(status)


def make_certificate(directory):
    """A certificate authority and a leaf for 127.0.0.1 (the openssl command line); returns the authority's certificate
    (what `SSL_CERT_FILE` names: a self-signed leaf is refused as an authority used as an end entity), the leaf and its
    key."""
    path = lambda name: os.path.join(directory, name)
    curve = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"]
    with open(path("leaf.ext"), "w") as handle:
        handle.write("subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n")
    for command in (
        ["openssl", "req", "-x509", *curve, "-keyout", path("ca.key"), "-out", path("ca.pem"), "-days", "2",
         "-subj", "/CN=ab-authority", "-addext", "basicConstraints=critical,CA:TRUE"],
        ["openssl", "req", *curve, "-keyout", path("key.pem"), "-out", path("leaf.csr"), "-subj", "/CN=127.0.0.1"],
        ["openssl", "x509", "-req", "-in", path("leaf.csr"), "-CA", path("ca.pem"), "-CAkey", path("ca.key"),
         "-CAcreateserial", "-out", path("cert.pem"), "-days", "2", "-extfile", path("leaf.ext")],
    ):
        subprocess.run(command, check=True, capture_output=True)
    return path("ca.pem"), path("cert.pem"), path("key.pem")


def verify(binary, argv, env, cwd, name, wants_call):
    """One untimed run with --json: it must exit 0, and a scripted tool call must have finished without failing."""
    if "-p" in argv:  # a prompt with no tools: the answer must have come through the endpoint
        done = subprocess.run([binary] + argv, env=env, cwd=cwd, text=True, stdin=subprocess.DEVNULL, capture_output=True)
        if done.returncode != 0 or "done" not in done.stdout:
            sys.exit(f"ab: {name}: the checking run exit {done.returncode}, stdout {done.stdout[:100]!r}, stderr: {done.stderr[:300]}")
        return
    done = subprocess.run([binary] + [a for a in argv if a != "--quiet"] + ["--json", "--json-deltas", "off"], env=env,
                          cwd=cwd, text=True, stdin=subprocess.DEVNULL, capture_output=True)
    events = [json.loads(line) for line in done.stdout.splitlines() if line.startswith("{")]
    finished = [e for e in events if e.get("event") == "call_finished"]
    failed = [e for e in finished if e["outcome"].get("kind") == "failed"]
    if done.returncode != 0 or failed or (wants_call and not finished):
        sys.exit(f"ab: {name}: the checking run exit {done.returncode}, calls finished {len(finished)}, "
                 f"failed {[e['outcome'].get('refusal') for e in failed]}; stderr: {done.stderr[:300]}")


def fmt(values):
    return f"{statistics.median(values):.2f} ({min(values):.2f}-{max(values):.2f})"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--base", required=True)
    ap.add_argument("--alt", required=True)
    ap.add_argument("--rounds", type=int, default=40)
    ap.add_argument("--only", default="version,help,grep,read8,edit8,https")
    ap.add_argument("--tree", default=os.path.expanduser("~/.cargo/registry/src"))
    ap.add_argument("--cpus", default="", help="a taskset -c list, to pin every run to one kind of core")
    args = ap.parse_args()
    scratch = tempfile.mkdtemp(prefix="tongs-ab.")
    # Every arm runs from a file of its own in the scratch folder: two files of one build in two folders were found to
    # start at different speeds (10 % on --version), so the arms are copies made the same way.
    arms = []
    for arm, source in (("base", args.base), ("alt", args.alt), ("copy", args.base)):
        arms.append((arm, os.path.join(scratch, f"arm-{arm}")))
        shutil.copyfile(source, arms[-1][1])
        os.chmod(arms[-1][1], 0o755)
    args.base = arms[0][1]
    big = os.path.join(scratch, "work", "big.txt")
    os.makedirs(os.path.dirname(big))
    Script.plans = {name: scenario_call(name, args.tree, big) for name in ("grep", "read8", "edit8")}
    server = ThreadingHTTPServer(("127.0.0.1", 0), Script)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    endpoint = f"http://127.0.0.1:{server.server_address[1]}"
    home = os.path.join(scratch, "home")
    os.makedirs(home)
    env = {"PATH": os.environ.get("PATH", ""), "HOME": home, "TMPDIR": scratch}
    secure = None
    if "https" in args.only.split(","):
        authority, cert, key = make_certificate(scratch)
        secure = ThreadingHTTPServer(("127.0.0.1", 0), Script)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cert, key)
        secure.socket = context.wrap_socket(secure.socket, server_side=True)
        threading.Thread(target=secure.serve_forever, daemon=True).start()
    print(f"ab: base {os.path.getsize(args.base)} bytes, alt {os.path.getsize(args.alt)} bytes, {args.rounds} rounds, "
          f"machine {os.uname().machine}, cpus {args.cpus or 'any'}")
    for name in args.only.split(","):
        run_env = env
        if name in ("version", "help"):
            argv, cwd = (["--version"] if name == "version" else ["--help"]), scratch
            rounds, prep = args.rounds * 8, None
        elif name == "https":
            argv = ["run", "-p", "hello", "--endpoint", f"https://127.0.0.1:{secure.server_address[1]}",
                    "--state-dir", os.path.join(scratch, "state")]
            cwd, rounds = scratch, args.rounds * 4
            run_env = dict(env, SSL_CERT_FILE=authority)
            prep = lambda: shutil.rmtree(os.path.join(scratch, "state"), ignore_errors=True)
        else:
            work = os.path.join(scratch, "work") if name != "grep" else args.tree
            argv = ["run", f"SCEN:{name}", "--endpoint", endpoint, "--mode", "all", "--work", work, "--no-mcp",
                    "--no-memory", "--no-page-check", "--no-project-file", "--sandbox", "off", "--quiet",
                    "--state-dir", os.path.join(scratch, "state")]
            cwd, rounds = scratch, args.rounds

            def prep(name=name):
                shutil.rmtree(os.path.join(scratch, "state"), ignore_errors=True)
                if name != "grep":
                    with open(big, "w") as handle:
                        line = "line {} of the file, some filler text to make the line a normal length\n"
                        handle.write("".join(line.format(i) for i in range(BIG // 70 + 1))[:BIG])
        if prep:
            prep()
        if name not in ("version", "help"):
            verify(args.base, argv, run_env, cwd, name, name in ("grep", "read8", "edit8"))
        samples = {arm: ([], []) for arm, _ in arms}
        for index in range(-1, rounds):
            order = arms[index % 3:] + arms[:index % 3]
            for arm, binary in order:
                if prep:
                    prep()
                wall, cpu, code = run_once(binary, argv, run_env, cwd, args.cpus)
                if code != 0:
                    sys.exit(f"ab: {name}: {arm} exited {code}; run it by hand: {binary} {' '.join(argv)}")
                if index >= 0:
                    samples[arm][0].append(wall)
                    samples[arm][1].append(cpu)
        print(f"\n{name}: {rounds} runs an arm, ms: median (min-max)")
        print("| metric | base | alt | alt / base | copy / base |")
        print("|---|---|---|---|---|")
        for metric, at in (("wall", 0), ("cpu", 1)):
            med = {arm: statistics.median(samples[arm][at]) for arm, _ in arms}
            print(f"| {metric} | {fmt(samples['base'][at])} | {fmt(samples['alt'][at])} | "
                  f"{med['alt'] / med['base']:.3f} | {med['copy'] / med['base']:.3f} |")
    shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    main()
