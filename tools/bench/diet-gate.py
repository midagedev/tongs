#!/usr/bin/env python3
"""Release-binary E2E + size + speed regression gate for the tongs diet & performance rounds.

    python3 tools/bench/diet-gate.py [--skip-build] [--skip-e2e] [--skip-bench] [--baseline PATH] [--save-baseline PATH]

What it checks on the exact standalone `target/release/tongs` binary:
1. Build (`cargo build --release --locked -p tongs-cli`) and size gate (`tools/check-size.sh`).
2. Section breakdown (`size -m` on macOS, `size -A` on Linux).
3. Full CLI + PTY E2E suite against the standalone release binary (`TONGS_TEST_BIN=<release> cargo test -p tongs-cli --tests`).
4. Core release-mode micro-benchmarks (`tree_overhead`, `loop_overhead`, `overhead`) and CLI path timings (`ab.py`).
"""

import argparse
import json
import os
import platform
import re
import subprocess
import sys
import time
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parents[2]
RELEASE_BIN = REPO_ROOT / "target" / "release" / "tongs"


def run(cmd, *, env=None, capture=False, check=True):
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    return subprocess.run(
        cmd,
        cwd=REPO_ROOT,
        env=merged_env,
        text=True,
        capture_output=capture,
        check=check,
    )


def measure_sections(binary: Path) -> dict:
    sections = {}
    if platform.system() == "Darwin":
        out = run(["size", "-m", str(binary)], capture=True).stdout
        seg = None
        for line in out.splitlines():
            m_seg = re.match(r"^Segment\s+(\S+):\s+(\d+)", line)
            if m_seg:
                seg = m_seg.group(1)
                sections[f"segment:{seg}"] = int(m_seg.group(2))
                continue
            m_sec = re.match(r"^\s+Section\s+(\S+):\s+(\d+)", line)
            if m_sec and seg:
                sections[f"{seg}.{m_sec.group(1)}"] = int(m_sec.group(2))
    else:
        out = run(["size", "-A", str(binary)], capture=True).stdout
        for line in out.splitlines():
            m = re.match(r"^(\.\S+)\s+(\d+)\s+", line)
            if m:
                sections[m.group(1)] = int(m.group(2))
    return sections


def parse_core_budgets() -> dict:
    metrics = {}
    commands = [
        ("tree_overhead", ["cargo", "test", "--release", "-p", "tongs-core", "--test", "tree_overhead", "--", "--ignored", "--nocapture"]),
        ("loop_overhead", ["cargo", "test", "--release", "-p", "tongs-core", "--test", "loop_overhead", "--", "--ignored", "--nocapture"]),
        ("overhead", ["cargo", "test", "--release", "-p", "tongs-core", "--test", "overhead", "--", "--ignored", "--nocapture"]),
    ]
    for label, cmd in commands:
        out = run(cmd, capture=True).stdout
        for line in out.splitlines():
            if "tree overhead:" in line and "p50" in line:
                m = re.search(r"tree overhead:\s+(.+?):\s+p50\s+([0-9.]+)\s+ms\s+p99\s+([0-9.]+)\s+ms", line)
                if m:
                    key = m.group(1).strip().split()[0].replace("::", "_")
                    metrics[f"tree.{key}.p50_ms"] = float(m.group(2))
                    metrics[f"tree.{key}.p99_ms"] = float(m.group(3))
            elif "overhead (loop with tools):" in line:
                m = re.search(r"per run p50\s+([0-9.]+)\s+ms\s+p99\s+([0-9.]+)\s+ms", line)
                if m:
                    metrics["loop.run.p50_ms"] = float(m.group(1))
                    metrics["loop.run.p99_ms"] = float(m.group(2))
            elif "overhead (run API):" in line:
                m = re.search(r"whole turn p50\s+([0-9.]+)\s+ms\s+p99\s+([0-9.]+)\s+ms", line)
                if m:
                    metrics["turn.run_api.p50_ms"] = float(m.group(1))
                    metrics["turn.run_api.p99_ms"] = float(m.group(2))
            elif "overhead:" in line and "DirStore synced append" in line:
                m = re.search(r"request p50\s+([0-9.]+)\s+ms.*whole turn p50\s+([0-9.]+)\s+ms.*DirStore synced append p50\s+([0-9.]+)\s+ms", line)
                if m:
                    metrics["turn.request.p50_ms"] = float(m.group(1))
                    metrics["turn.journal.p50_ms"] = float(m.group(2))
                    metrics["store.synced_append.p50_ms"] = float(m.group(3))
    return metrics


def parse_ab_self(binary: Path, rounds: int) -> dict:
    scenarios = "version,help,grep,read8,edit8"
    if platform.system() == "Linux":
        scenarios += ",https"
    tree = Path.home() / ".cargo" / "registry" / "src"
    if not tree.exists():
        tree = REPO_ROOT / "crates"
    out = run(
        [
            sys.executable,
            "tools/bench/ab.py",
            "--base",
            str(binary),
            "--alt",
            str(binary),
            "--rounds",
            str(rounds),
            "--only",
            scenarios,
            "--tree",
            str(tree),
        ],
        capture=True,
    ).stdout
    metrics = {}
    current = None
    for line in out.splitlines():
        m_scen = re.match(r"^([a-z0-9]+):\s+\d+\s+runs", line)
        if m_scen:
            current = m_scen.group(1)
            continue
        m_row = re.match(r"^\|\s+(wall|cpu)\s+\|\s+([0-9.]+)\s+\(", line)
        if m_row and current:
            metrics[f"cli.{current}.{m_row.group(1)}_ms"] = float(m_row.group(2))
    return metrics


def print_comparison(current: dict, baseline: dict | None):
    print("\n=== SIZE ===")
    cur_bytes = current["binary_bytes"]
    if baseline:
        base_bytes = baseline["binary_bytes"]
        diff = cur_bytes - base_bytes
        pct = (diff / base_bytes) * 100.0 if base_bytes else 0.0
        print(f"binary: {cur_bytes:,} bytes (baseline {base_bytes:,}, delta {diff:+,} bytes / {pct:+.2f}%)")
    else:
        print(f"binary: {cur_bytes:,} bytes")

    for key in sorted(current["sections"]):
        if key.startswith("segment:") or key in ("__TEXT.__text", "__TEXT.__const", "__TEXT.__unwind_info", "__TEXT.__eh_frame", "__DATA_CONST.__const", ".text", ".rodata", ".eh_frame", ".rela.dyn"):
            val = current["sections"][key]
            base_val = baseline["sections"].get(key) if baseline else None
            if base_val is not None:
                diff = val - base_val
                pct = (diff / base_val) * 100.0 if base_val else 0.0
                print(f"  {key:26s} {val:10,d}  ({diff:+10,d} / {pct:+.2f}%)")
            else:
                print(f"  {key:26s} {val:10,d}")

    if current["metrics"]:
        print("\n=== PERFORMANCE ===")
        for key in sorted(current["metrics"]):
            val = current["metrics"][key]
            base_val = baseline["metrics"].get(key) if baseline else None
            if base_val is not None and val > 0:
                speedup = base_val / val
                pct = ((val - base_val) / base_val) * 100.0
                print(f"  {key:30s} {val:8.3f} ms  (base {base_val:8.3f} ms, {pct:+6.1f}%, {speedup:.2f}x)")
            else:
                print(f"  {key:30s} {val:8.3f} ms")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--skip-build", action="store_true")
    ap.add_argument("--skip-e2e", action="store_true")
    ap.add_argument("--skip-bench", action="store_true")
    ap.add_argument("--rounds", type=int, default=12)
    ap.add_argument("--baseline", type=Path)
    ap.add_argument("--save-baseline", type=Path)
    args = ap.parse_args()

    started = time.perf_counter()
    if not args.skip_build:
        print("[1/4] Building standalone release binary...")
        run(["cargo", "build", "--release", "--locked", "-p", "tongs-cli"])

    if not RELEASE_BIN.exists():
        sys.exit(f"missing release binary at {RELEASE_BIN}")

    print("[2/4] Checking binary size & sections...")
    run(["tools/check-size.sh", str(RELEASE_BIN)])
    binary_bytes = RELEASE_BIN.stat().st_size
    sections = measure_sections(RELEASE_BIN)

    if not args.skip_e2e:
        print("[3/4] Running full CLI + PTY E2E suite against standalone release binary...")
        run(
            ["cargo", "test", "-p", "tongs-cli", "--tests"],
            env={"TONGS_TEST_BIN": str(RELEASE_BIN)},
        )

    metrics = {}
    if not args.skip_bench:
        print("[4/4] Measuring core budgets and CLI benchmarks...")
        metrics.update(parse_core_budgets())
        metrics.update(parse_ab_self(RELEASE_BIN, args.rounds))

    git_res = run(["git", "rev-parse", "--short", "HEAD"], capture=True, check=False)
    record = {
        "git_sha": git_res.stdout.strip() if git_res.returncode == 0 else "nogit",
        "platform": f"{platform.system()}-{platform.machine()}",
        "binary_bytes": binary_bytes,
        "sections": sections,
        "metrics": metrics,
        "elapsed_s": round(time.perf_counter() - started, 1),
    }

    baseline = json.loads(args.baseline.read_text()) if args.baseline and args.baseline.exists() else None
    print_comparison(record, baseline)

    if args.save_baseline:
        args.save_baseline.parent.mkdir(parents=True, exist_ok=True)
        args.save_baseline.write_text(json.dumps(record, indent=2) + "\n")
        print(f"\nSaved record to {args.save_baseline}")


if __name__ == "__main__":
    main()
