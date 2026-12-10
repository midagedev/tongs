#!/usr/bin/env python3
"""Size on disk and start-up cost of tongs beside the agent harnesses installed on this machine.

    python3 tools/bench/startup.py [--runs N] [--tongs PATH]

For each harness found on PATH it prints, as one markdown table:

- size: the bytes on disk of what a person installs to run it. A native binary is its one file. A harness that
  runs on Node or Python is its package folder plus the runtime it needs, and the row says so.
- start-up: `<harness> --version`, run N times after one unrecorded run, each as a child of this script with a
  scratch HOME and an empty working folder. Wall time is this script's clock around the child; CPU time and peak
  memory are the child's own rusage (os.wait4), so nothing is timed by hand.

The numbers are warm: macOS cannot drop its file cache without root, so no run here is a cold start. A harness is
named by its command and version only; no path is printed.
"""

import argparse
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

# name, command, how its installed size is found
HARNESSES = [
    ("tongs", "tongs", "binary"),
    ("codex", "codex", "release"),
    ("crush", "crush", "binary"),
    ("opencode", "opencode", "binary"),
    ("grok", "grok", "binary"),
    ("agy", "agy", "binary"),
    ("claude", "claude", "binary"),
    ("gemini", "gemini", "node"),
    ("pi", "pi", "node"),
    ("aider", "aider", "python"),
]


def tree_bytes(path):
    """Bytes of a file or of every file under a folder, each inode once, links not followed."""
    if os.path.isfile(path):
        return os.path.getsize(path)
    seen, total = set(), 0
    for root, _dirs, files in os.walk(path):
        for name in files:
            try:
                st = os.lstat(os.path.join(root, name))
            except OSError:
                continue
            if (st.st_dev, st.st_ino) in seen:
                continue
            seen.add((st.st_dev, st.st_ino))
            total += st.st_size
    return total


def up_to(path, name):
    """The nearest ancestor of `path` called `name`, or None."""
    while path != os.path.dirname(path):
        if os.path.basename(path) == name:
            return path
        path = os.path.dirname(path)
    return None


def installed(kind, real):
    """(bytes, what was counted) for a harness whose command resolves to `real`."""
    if kind == "binary":
        return tree_bytes(real), "one binary"
    if kind == "release":
        # A release folder: the binary and what ships beside it.
        return tree_bytes(os.path.dirname(os.path.dirname(real))), "release folder"
    if kind == "node":
        package = up_to(real, "node_modules")
        node = shutil.which("node")
        size = tree_bytes(package) if package else tree_bytes(real)
        if node:
            size += tree_bytes(os.path.realpath(node))
        return size, "packages + node"
    if kind == "python":
        # The launcher lives in <env>/bin; the env's interpreter is a link to the runtime's.
        env = os.path.dirname(os.path.dirname(real))
        size = tree_bytes(env)
        python = os.path.realpath(os.path.join(env, "bin", "python"))
        runtime = os.path.dirname(os.path.dirname(python))
        if os.path.isdir(runtime) and not runtime.startswith(env):
            size += tree_bytes(runtime)
        return size, "packages + python"
    raise ValueError(kind)


def version(path, env, cwd):
    try:
        out = subprocess.run([path, "--version"], env=env, cwd=cwd, capture_output=True, text=True, timeout=60)
    except (OSError, subprocess.TimeoutExpired):
        return "?"
    lines = [line.strip() for line in (out.stdout + out.stderr).splitlines() if line.strip()]
    return lines[0][:40] if lines else "?"


def one_run(path, env, cwd):
    """(wall seconds, cpu seconds, peak bytes, exit status) of one `--version`."""
    null = os.open(os.devnull, os.O_RDWR)
    start = time.perf_counter()
    pid = os.posix_spawn(path, [path, "--version"], env,
                         file_actions=[(os.POSIX_SPAWN_DUP2, null, 0), (os.POSIX_SPAWN_DUP2, null, 1),
                                       (os.POSIX_SPAWN_DUP2, null, 2)])
    _, status, usage = os.wait4(pid, 0)
    wall = time.perf_counter() - start
    os.close(null)
    # ru_maxrss is bytes on macOS and kilobytes on Linux.
    peak = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    return wall, usage.ru_utime + usage.ru_stime, peak, status


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--runs", type=int, default=20)
    parser.add_argument("--tongs", default=None, help="the tongs binary to measure (default: the one on PATH)")
    args = parser.parse_args()

    scratch = tempfile.mkdtemp(prefix="tongs-bench-")
    home, cwd = os.path.join(scratch, "home"), os.path.join(scratch, "cwd")
    os.makedirs(home)
    os.makedirs(cwd)
    # PATH is kept so a harness finds its runtime; nothing else of the caller's environment is.
    env = {"HOME": home, "PATH": os.environ.get("PATH", ""), "TERM": "xterm-256color", "LANG": "en_US.UTF-8",
           "NO_COLOR": "1", "CI": "1"}

    rows = []
    for name, command, kind in HARNESSES:
        found = args.tongs if name == "tongs" and args.tongs else shutil.which(command)
        if not found:
            continue
        found = os.path.abspath(found)
        real = os.path.realpath(found)
        size, counted = installed(kind, real)
        before = version(found, env, cwd)
        one_run(found, env, cwd)
        runs = [one_run(found, env, cwd) for _ in range(args.runs)]
        after = version(found, env, cwd)
        ok = all(status == 0 for *_, status in runs)
        rows.append({
            "name": name, "version": before if before == after else f"{before} -> {after}", "size": size,
            "counted": counted,
            "wall": statistics.median(r[0] for r in runs) * 1000,
            "wall_max": max(r[0] for r in runs) * 1000,
            "cpu": statistics.median(r[1] for r in runs) * 1000,
            "peak": statistics.median(r[2] for r in runs),
            "ok": ok,
        })
    shutil.rmtree(scratch, ignore_errors=True)

    commit = subprocess.run(["git", "rev-parse", "--short", "HEAD"], capture_output=True, text=True,
                            cwd=os.path.dirname(os.path.abspath(__file__))).stdout.strip()
    chip = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip()
    print(f"tongs {commit} · {chip or platform.processor()} · {platform.system()} {platform.release()} · "
          f"`--version`, median of {args.runs} warm runs (max in brackets)\n")
    print("| harness | version | installed | counted | wall | CPU | peak memory |")
    print("|---|---|---:|---|---:|---:|---:|")
    for row in sorted(rows, key=lambda row: (not row["ok"], row["wall"])):
        if not row["ok"]:
            # A harness that does not run here has a size and no timing.
            print(f"| {row['name']} | does not start here | {row['size'] / 1e6:.1f} MB | {row['counted']} | | | |")
            continue
        mark = ""
        print(f"| {row['name']} | {row['version']}{mark} | {row['size'] / 1e6:.1f} MB | {row['counted']} | "
              f"{row['wall']:.1f} ms [{row['wall_max']:.0f}] | {row['cpu']:.1f} ms | {row['peak'] / 1e6:.1f} MB |")


if __name__ == "__main__":
    main()
