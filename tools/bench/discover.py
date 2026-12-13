#!/usr/bin/env python3
"""DuoDiscover (arXiv:2610.17184) for tongs: a statistical fidelity engine and a bottom-up fleet orchestrator.

    python3 tools/bench/discover.py --self-test
    python3 tools/bench/discover.py check --ledger FILE [--min-states N] [--alpha F] [--tau-min F] [--json]
    python3 tools/bench/discover.py run --true-eval CMD --workers N --budget SECONDS --work DIR
                                      [--tongs BIN] [--config FILE] [--endpoint URL] [--model NAME] [--out DIR]
                                      [--case-study] [--max-concurrent-evals K]

The fidelity engine (Appendix A.1 and sections 2.2, 2.4 and 3 of the paper):

- `SnapshotHash`: SHA-256 over the sorted relative paths and the bytes of a tree, `.git` and `target` left out.
- `NoiseFloor`: the residuals of `log f` pooled over every snapshot evaluated twice or more with a positive score. The
  95 % upper confidence bound on sigma is `sqrt(SS / chi2_0.05(df))`, chi2 from an exact table to df 30 and the
  Wilson-Hilferty approximation beyond; the least separation two states can have is `max(2 sigma_hat, 1 %)`. Until a
  snapshot is evaluated twice the noise is `unmeasured` and no yardstick is validated.
- `restricted_kendall_tau`: Kendall's tau over the pairs of states the noise resolves and the yardstick does not tie,
  with one-sided permutation tests in both directions: exact to 7 resolved states, a seeded Monte Carlo beyond.
- `YardstickStatus`: `untested`, `validated` or `invalidated`, re-tested after every true evaluation.
- `select_winner`: the candidate with the highest Student-t 95 % lower confidence bound; its median is reported.

The orchestrator runs `tongs run --inbox --outbox` workers, each in its own git worktree, and does the five
coordinator actions of Table 5: spawn/terminate, allocate_by_progress, brief (`tongs send`, which leaves the worker's
prompt prefix whole), transfer and combine. A worker reports with `tell`: `TARGET <id> <kind> <w_T> <desc>`,
`YARDSTICK <id> <cmd>` and `CANDIDATE <yardstick_id> <yardstick_score> <summary>`. Every event is appended to
`ledger.jsonl` under `--out`, which `check` replays; `summary.json` holds the final state.

A true evaluation is `--true-eval CMD`, run by `sh -c` with a snapshot's folder as its working folder. It prints one
number, the last token of its output, and a larger number is better. A yardstick command is chosen by a model and runs
the same way, with the rights of this process: `--sandbox` and the work folder hold the worker's own calls, not these.
Python 3 standard library only; nothing here reaches a network except the workers' own model server.
"""

import argparse
import dataclasses
import hashlib
import itertools
import json
import math
import os
import random
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from enum import Enum
from pathlib import Path
from statistics import NormalDist

TAU_MIN = 0.5
ALPHA = 0.05
MIN_STATES = 6
MIN_STATES_CASE_STUDY = 2
EXACT_MAX_STATES = 7
MC_SAMPLES = 2000
MC_SEED = 20261213
MIN_SEPARATION = 0.01
ORCHESTRATOR = "orchestrator"
BRIEF_YARDSTICKS = 6

# chi2_0.05(df): the value a chi-square variable with df degrees of freedom is under with probability 0.05 [d: the
# standard table]. df 31 and beyond use the Wilson-Hilferty approximation below.
CHI2_LOWER_05 = {
    1: 0.0039321, 2: 0.102587, 3: 0.351846, 4: 0.710721, 5: 1.145476, 6: 1.63539, 7: 2.16735, 8: 2.73264,
    9: 3.32511, 10: 3.94030, 11: 4.57481, 12: 5.22635, 13: 5.89186, 14: 6.57063, 15: 7.26094, 16: 7.96165,
    17: 8.67176, 18: 9.39046, 19: 10.1170, 20: 10.8508, 21: 11.5913, 22: 12.3380, 23: 13.0905, 24: 13.8484,
    25: 14.6114, 26: 15.3792, 27: 16.1514, 28: 16.9279, 29: 17.7084, 30: 18.4927,
}

# t_0.95(df): the value Student's t with df degrees of freedom is under with probability 0.95 [d: the standard
# table]. df 31 and beyond use the Cornish-Fisher expansion below.
T_LOWER_05 = {
    1: 6.314, 2: 2.920, 3: 2.353, 4: 2.132, 5: 2.015, 6: 1.943, 7: 1.895, 8: 1.860, 9: 1.833, 10: 1.812,
    11: 1.796, 12: 1.782, 13: 1.771, 14: 1.761, 15: 1.753, 16: 1.746, 17: 1.740, 18: 1.734, 19: 1.729, 20: 1.725,
    21: 1.721, 22: 1.717, 23: 1.714, 24: 1.711, 25: 1.708, 26: 1.706, 27: 1.703, 28: 1.701, 29: 1.699, 30: 1.697,
}


def chi2_lower_05(df):
    """The 5 % quantile of chi-square with `df` degrees of freedom: the table, else Wilson-Hilferty."""
    if df in CHI2_LOWER_05:
        return CHI2_LOWER_05[df]
    z = NormalDist().inv_cdf(ALPHA)
    return df * (1.0 - 2.0 / (9.0 * df) + z * math.sqrt(2.0 / (9.0 * df))) ** 3


def t_lower_05(df):
    """The 95 % quantile of Student's t with `df` degrees of freedom: the table, else Cornish-Fisher."""
    if df in T_LOWER_05:
        return T_LOWER_05[df]
    z, nu = NormalDist().inv_cdf(0.95), float(df)
    z2, z3, z5, z7 = z * z, z ** 3, z ** 5, z ** 7
    return (z + (z3 + z) / (4.0 * nu) + (5.0 * z5 + 16.0 * z3 + 3.0 * z) / (96.0 * nu * nu)
            + (3.0 * z7 + 19.0 * z5 + 17.0 * z3 - 15.0 * z) / (384.0 * nu ** 3))


def usable_score(value):
    """A true or yardstick score the engine takes: finite and positive."""
    return value is not None and math.isfinite(value) and value > 0.0


def as_dict(value):
    """A dataclass as a JSON-ready dict; a `YardstickStatus` as its word."""
    if dataclasses.is_dataclass(value):
        return {f.name: as_dict(getattr(value, f.name)) for f in dataclasses.fields(value)}
    if isinstance(value, Enum):
        return value.value
    return value


# ---- the fidelity engine ---------------------------------------------------------------------------------------------


@dataclass(frozen=True)
class SnapshotHash:
    """SHA-256 over the sorted relative paths and the bytes of a tree; `.git` and `target` are left out at any depth."""

    digest: str
    files: int
    size: int

    IGNORED = (".git", "target")

    @classmethod
    def of(cls, path, files=None):
        """The hash of the folder `path`, or of the files `files` names, each a path relative to `path`."""
        root = Path(path)
        names = []
        if files is not None:
            names = sorted(os.path.normpath(name) for name in files)
        else:
            for folder, dirs, leaves in os.walk(root):
                dirs[:] = sorted(d for d in dirs if d not in cls.IGNORED)
                names += [os.path.relpath(os.path.join(folder, name), root) for name in sorted(leaves)
                          if name not in cls.IGNORED]
        sha, size = hashlib.sha256(), 0
        for name in names:
            sha.update(os.path.normpath(name).encode("utf-8", "surrogateescape") + b"\0")
            full = root / name
            if not full.is_file():
                sha.update(b"\0")
                continue
            with open(full, "rb") as handle:
                while chunk := handle.read(1 << 20):
                    sha.update(chunk)
                    size += len(chunk)
            sha.update(b"\0")
        return cls(sha.hexdigest(), len(names), size)


class BadShare(ValueError):
    """Amdahl's share outside `[0, 1)`: the ceiling has no meaning there."""


@dataclass(frozen=True)
class AmdahlShare:
    """A target's share `w` of the task's cost, and the ceiling it puts on the whole-task gain `1 / (1 - w)`."""

    w: float

    def __post_init__(self):
        if not (math.isfinite(self.w) and 0.0 <= self.w < 1.0):
            raise BadShare(f"amdahl_share: w must satisfy 0.0 <= w < 1.0, got {self.w}")

    @property
    def ceiling(self):
        return 1.0 / (1.0 - self.w)


@dataclass(frozen=True)
class SpeedRatio:
    """How many times faster a yardstick is than the true evaluation: `r = c_f / c_g` from wall-clock seconds."""

    c_f: float
    c_g: float

    def __post_init__(self):
        if not (self.c_f > 0.0 and self.c_g > 0.0):
            raise ValueError(f"speed_ratio: both durations must be positive, got c_f={self.c_f}, c_g={self.c_g}")

    @property
    def r(self):
        return self.c_f / self.c_g


@dataclass(frozen=True)
class NoiseFloor:
    """The relative noise of the true evaluation, measured from the snapshots evaluated twice or more."""

    status: str
    sigma_hat: float | None
    effective_sep: float
    df: int
    snapshots: int
    ss: float

    @classmethod
    def of(cls, evals):
        """`evals`: snapshot hash to its positive true scores. The residuals of `log f` are pooled over every snapshot
        with two or more; sigma's 95 % upper bound is `sqrt(SS / chi2_0.05(df))`; the separation is at least 1 %."""
        ss, df, snapshots = 0.0, 0, 0
        for scores in evals.values():
            if len(scores) < 2:
                continue
            logs = [math.log(s) for s in scores]
            mean = sum(logs) / len(logs)
            ss += sum((log - mean) ** 2 for log in logs)
            df += len(scores) - 1
            snapshots += 1
        if df == 0:
            return cls("unmeasured", None, MIN_SEPARATION, 0, 0, 0.0)
        sigma = math.sqrt(ss / chi2_lower_05(df))
        return cls("measured", sigma, max(2.0 * sigma, MIN_SEPARATION), df, snapshots, ss)

    def as_dict(self):
        return as_dict(self)


class YardstickKind(Enum):
    """The four kinds of yardstick a worker may propose (section 2.2 of the paper)."""

    REDUCED_INPUTS = "reduced_inputs"
    PROFILING_HARNESS = "profiling_harness"
    FILTERED_TEST_SUBSUITE = "filtered_test_subsuite"
    STATIC_COST_MODEL = "static_cost_model"

    @classmethod
    def parse(cls, text):
        for kind in cls:
            if kind.value == text:
                return kind
        return None


class YardstickStatus(Enum):
    """What the evidence says about a yardstick; every yardstick starts `UNTESTED`."""

    UNTESTED = "untested"
    VALIDATED = "validated"
    INVALIDATED = "invalidated"


def resolved_pairs(pairs, sep):
    """The pairs `(i, j, sign)` of states the noise separates, `|f_i - f_j| > sep * (f_i + f_j) / 2`, `sign` that of
    `f_i - f_j`. Tau and the permutation tests share this list."""
    out = []
    for i, j in itertools.combinations(range(len(pairs)), 2):
        f_i, f_j = pairs[i][0], pairs[j][0]
        if abs(f_i - f_j) > sep * ((f_i + f_j) / 2.0):
            out.append((i, j, 1 if f_i > f_j else -1))
    return out


def restricted_kendall_tau(pairs, sep):
    """Kendall's tau over the pairs of states the noise resolves, the pairs the yardstick ties excluded.

    `pairs` holds `(f, g_T)` a state, `f` the median of its true evaluations. Returns `(tau, n_c, n_d,
    resolved_states, resolved_pairs)`; tau is 0.0 when no pair is left.
    """
    states, n_c, n_d = set(), 0, 0
    for i, j, sign in resolved_pairs(pairs, sep):
        states.update((i, j))
        g_i, g_j = pairs[i][1], pairs[j][1]
        if g_i == g_j:
            continue
        if (g_i - g_j) * sign > 0:
            n_c += 1
        else:
            n_d += 1
    total = n_c + n_d
    return ((n_c - n_d) / total if total else 0.0), n_c, n_d, len(states), total


def permutation_tests(pairs, sep, tau_obs, samples=MC_SAMPLES, seed=MC_SEED):
    """One-sided permutation tests of tau over the resolved states: `(p_pos, p_neg)`, `p_pos` for `tau_perm >= tau_obs`
    and `p_neg` for `tau_perm <= tau_obs`. Exact over every permutation to 7 states, else `samples` shuffles of
    `random.Random(seed)`, counted as `(1 + count) / (1 + samples)`."""
    resolved = resolved_pairs(pairs, sep)
    if not resolved:
        return 1.0, 1.0
    states = sorted({s for i, j, _ in resolved for s in (i, j)})
    place = {state: k for k, state in enumerate(states)}
    g = [pairs[state][1] for state in states]
    table = [(place[i], place[j], sign) for i, j, sign in resolved]

    def tau_of(order):
        n_c = n_d = 0
        for a, b, sign in table:
            delta = (g[order[a]] - g[order[b]]) * sign
            if delta > 0:
                n_c += 1
            elif delta < 0:
                n_d += 1
        total = n_c + n_d
        return (n_c - n_d) / total if total else 0.0

    above = below = total = 0
    if len(states) <= EXACT_MAX_STATES:
        for order in itertools.permutations(range(len(states))):
            tau = tau_of(order)
            total += 1
            above += tau >= tau_obs - 1e-12
            below += tau <= tau_obs + 1e-12
        return above / total, below / total
    rng = random.Random(seed)
    for _ in range(samples):
        order = list(range(len(states)))
        rng.shuffle(order)
        tau = tau_of(order)
        above += tau >= tau_obs - 1e-12
        below += tau <= tau_obs + 1e-12
    return (1 + above) / (1 + samples), (1 + below) / (1 + samples)


@dataclass
class Fidelity:
    """The verdict on one yardstick at one moment."""

    yardstick: str
    status: YardstickStatus
    tau: float
    n_c: int
    n_d: int
    resolved_states: int
    resolved_pairs: int
    states: int
    p_pos: float
    p_neg: float
    cause: str | None
    must_switch_kind: bool
    evidence_needed: str | None
    transition: str | None = None

    def as_dict(self):
        return as_dict(self)


def fidelity_of(yid, evals, yard_scores, noise, min_states, alpha, tau_min, seed=MC_SEED):
    """The verdict on yardstick `yid` from the true scores (`evals`) and its own (`yard_scores`), under the noise
    `noise`."""
    hashes = sorted(h for h in evals if (h, yid) in yard_scores)
    pairs = [(statistics.median(evals[h]), statistics.median(yard_scores[(h, yid)])) for h in hashes]
    tau, n_c, n_d, resolved_states, resolved_pairs = restricted_kendall_tau(pairs, noise.effective_sep)
    common = dict(yardstick=yid, tau=tau, n_c=n_c, n_d=n_d, resolved_states=resolved_states,
                  resolved_pairs=resolved_pairs, states=len(pairs), p_pos=1.0, p_neg=1.0, cause=None,
                  must_switch_kind=False)
    if noise.status != "measured":
        return Fidelity(status=YardstickStatus.UNTESTED, evidence_needed="noise_unmeasured: evaluate one snapshot twice",
                        **common)
    if resolved_states < min_states:
        return Fidelity(status=YardstickStatus.UNTESTED,
                        evidence_needed=f"states: {resolved_states} noise-resolved states, {min_states} needed: report "
                                        "more candidates so more snapshots get a true evaluation", **common)
    if resolved_pairs == 0:
        return Fidelity(status=YardstickStatus.UNTESTED,
                        evidence_needed="pairs: the yardstick ties every resolved pair: make it finer", **common)
    p_pos, p_neg = permutation_tests(pairs, noise.effective_sep, tau, seed=seed)
    common.update(p_pos=p_pos, p_neg=p_neg)
    if tau < 0 and p_neg <= alpha:
        common.update(cause="significantly_negative", must_switch_kind=True)
        return Fidelity(status=YardstickStatus.INVALIDATED, evidence_needed=None, **common)
    if tau >= tau_min and p_pos <= alpha:
        return Fidelity(status=YardstickStatus.VALIDATED, evidence_needed=None, **common)
    common.update(cause="low_correlation")
    return Fidelity(status=YardstickStatus.INVALIDATED, evidence_needed=None, **common)


def candidate_stats(scores):
    """Median, sample mean, sample standard deviation and the one-sided Student-t 95 % lower confidence bound of a
    candidate's positive true scores; `lcb` is None for fewer than two."""
    mean = sum(scores) / len(scores)
    std = statistics.stdev(scores) if len(scores) >= 2 else 0.0
    lcb = None
    if len(scores) >= 2:
        lcb = mean - t_lower_05(len(scores) - 1) * std / math.sqrt(len(scores))
    return {"median": statistics.median(scores), "mean": mean, "std": std, "n": len(scores), "lcb": lcb}


def select_winner(candidates, min_evals=2):
    """The candidate with the highest LCB, and its median, never a lucky peak.

    `candidates` names a candidate to its true scores. Those with `min_evals` or more positive scores are ranked by
    LCB; when none has, the best single evaluation is taken and tagged `single_eval_fallback`.
    """
    board = []
    for name, scores in sorted(candidates.items()):
        scores = [s for s in scores if usable_score(s)]
        if scores:
            board.append({"id": name, **candidate_stats(scores), "single_eval_fallback": False})
    ranked = [row for row in board if row["n"] >= min_evals]
    fallback = not ranked
    if fallback:
        ranked = board
    if not ranked:
        return {"winner": None, "single_eval_fallback": False, "board": []}
    best = dict(max(ranked, key=(lambda row: row["median"]) if fallback else (lambda row: row["lcb"])))
    best["single_eval_fallback"] = fallback
    board.sort(key=lambda row: (row["lcb"] is None, -(row["lcb"] if row["lcb"] is not None else row["median"])))
    return {"winner": best, "single_eval_fallback": fallback, "board": board}


# ---- the ledger -------------------------------------------------------------------------------------------------------

@dataclass
class State:
    """What the ledger says: the snapshots, their true scores, the yardsticks and their scores."""

    evals: dict = field(default_factory=dict)
    eval_seconds: dict = field(default_factory=dict)
    yards: dict = field(default_factory=dict)
    yard_scores: dict = field(default_factory=dict)
    yard_seconds: dict = field(default_factory=dict)
    targets: dict = field(default_factory=dict)
    snapshots: dict = field(default_factory=dict)
    noise: NoiseFloor | None = None
    fidelity: dict = field(default_factory=dict)

    def add_true_eval(self, hash_, score, seconds):
        if usable_score(score):
            self.evals.setdefault(hash_, []).append(score)
            self.eval_seconds.setdefault(hash_, []).append(seconds)

    def add_yard_eval(self, hash_, yid, score, seconds):
        if usable_score(score):
            self.yard_scores.setdefault((hash_, yid), []).append(score)
            self.yard_seconds.setdefault((hash_, yid), []).append(seconds)

    def apply(self, event):
        """Fold one ledger event in."""
        kind = event.get("event")
        if kind == "true_eval":
            self.add_true_eval(event["hash"], event.get("score"), event.get("seconds", 0.0))
        elif kind == "yardstick_eval":
            self.add_yard_eval(event["hash"], event["yardstick"], event.get("score"), event.get("seconds", 0.0))
        elif kind == "yardstick":
            self.yards[event["id"]] = {k: event.get(k) for k in ("kind", "cmd", "target", "worker")}
        elif kind == "target":
            self.targets[event["id"]] = {k: event.get(k) for k in ("kind", "w_T", "desc", "worker", "ceiling")}
        elif kind == "snapshot":
            self.snapshots[event["hash"]] = {k: event.get(k) for k in ("worker", "yardstick", "yardstick_score")}


class Ledger:
    """An append-only JSONL file: one event a line, written whole."""

    def __init__(self, path):
        self.path = Path(path)

    def append(self, event):
        with open(self.path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(dict(event, at=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())),
                                   sort_keys=True) + "\n")

    def events(self):
        if not self.path.exists():
            return []
        with open(self.path, encoding="utf-8") as handle:
            return [json.loads(line) for line in handle if line.strip()]


def retest(state, min_states, alpha, tau_min, seed=MC_SEED):
    """Measure the noise and judge every yardstick the state knows. Returns `(noise, {yid: Fidelity})`, each with its
    `transition` set when its status changed from the one the state held."""
    noise = NoiseFloor.of(state.evals)
    state.noise = noise
    verdicts = {}
    for yid in sorted(state.yards):
        verdict = fidelity_of(yid, state.evals, state.yard_scores, noise, min_states, alpha, tau_min, seed)
        before = state.fidelity.get(yid)
        if before is not None and before.status != verdict.status:
            verdict.transition = f"{before.status.value}->{verdict.status.value}"
        verdicts[yid] = verdict
    state.fidelity = verdicts
    return noise, verdicts


def leaderboard(state):
    """The Student-t LCB board over every snapshot with a true evaluation, each tagged with its target."""
    board = select_winner(state.evals)
    for row in board["board"]:
        snap = state.snapshots.get(row["id"], {})
        row["target"] = (state.yards.get(snap.get("yardstick")) or {}).get("target")
        row["worker"] = snap.get("worker")
    return board


def replay(path, min_states=MIN_STATES, alpha=ALPHA, tau_min=TAU_MIN, seed=MC_SEED):
    """Read a ledger and compute what it says now."""
    events = Ledger(path).events()
    state = State()
    for event in events:
        state.apply(event)
    noise, verdicts = retest(state, min_states, alpha, tau_min, seed)
    durations = {}
    for (hash_, yid), seconds in state.yard_seconds.items():
        if state.eval_seconds.get(hash_):
            durations.setdefault(yid, []).append((statistics.median(state.eval_seconds[hash_]),
                                                  statistics.median(seconds)))
    speeds = {yid: SpeedRatio(statistics.median([c_f for c_f, _ in rows]),
                              statistics.median([c_g for _, c_g in rows])).r for yid, rows in durations.items()}
    return {"noise": noise.as_dict(), "yardsticks": {y: v.as_dict() for y, v in verdicts.items()},
            "kinds": {y: state.yards[y].get("kind") for y in state.yards}, "speed_ratios": speeds,
            "leaderboard": leaderboard(state), "events": len(events)}


def print_report(report, out=sys.stdout):
    noise = report["noise"]
    if noise["status"] == "measured":
        print(f"noise: measured, sigma_hat {noise['sigma_hat']:.4f} (95 % upper bound, df {noise['df']}), separation "
              f"{noise['effective_sep']:.4f}, over {noise['snapshots']} snapshot(s) evaluated twice or more", file=out)
    else:
        print("noise: unmeasured (no snapshot evaluated twice): no yardstick can be validated", file=out)
    print("\n| yardstick | kind | status | tau | p_pos | p_neg | states | pairs | cause | evidence needed |", file=out)
    print("|---|---|---|---|---|---|---|---|---|---|", file=out)
    for yid, verdict in report["yardsticks"].items():
        speed = f", {report['speed_ratios'][yid]:.1f}x faster" if yid in report["speed_ratios"] else ""
        print(f"| {yid} | {report['kinds'].get(yid) or '-'}{speed} | {verdict['status']} | {verdict['tau']:.3f} | "
              f"{verdict['p_pos']:.4f} | {verdict['p_neg']:.4f} | {verdict['resolved_states']} | "
              f"{verdict['resolved_pairs']} | {verdict['cause'] or '-'} | {verdict['evidence_needed'] or '-'} |", file=out)
    board = report["leaderboard"]
    print(f"\nleaderboard, Student-t 95 % LCB"
          + (" (single-evaluation fallback)" if board["single_eval_fallback"] else "") + ":", file=out)
    print("\n| snapshot | target | n | median | mean | std | LCB |", file=out)
    print("|---|---|---|---|---|---|---|", file=out)
    for row in board["board"]:
        lcb = f"{row['lcb']:.4f}" if row["lcb"] is not None else "-"
        print(f"| {row['id'][:12]} | {row['target'] or '-'} | {row['n']} | {row['median']:.4f} | {row['mean']:.4f} | "
              f"{row['std']:.4f} | {lcb} |", file=out)
    winner = board["winner"]
    if winner:
        bound = f" (LCB {winner['lcb']:.4f}, n {winner['n']})" if winner["lcb"] is not None else " (one evaluation)"
        print(f"\nwinner: {winner['id'][:12]}, median {winner['median']:.4f}{bound}", file=out)
    else:
        print("\nwinner: none", file=out)


# ---- the orchestrator -------------------------------------------------------------------------------------------------

WORKER_BRIEF = """You are worker {wid} of a bottom-up discovery fleet (DuoDiscover), {role} in this git worktree.
Goal: make `{true_eval}` score higher; the orchestrator runs it, you never do. Report with the `tell` tool, one
message one line, in this order:
1. TARGET <id> <kind> <w_T> <one-line description>: one target T and its share w_T of the cost as a decimal in
   [0,1); kind is one of reduced_inputs, profiling_harness, filtered_test_subsuite, static_cost_model.
2. YARDSTICK <id> <shell command, run from the worktree root, that prints one number; higher is better>: a cheap
   yardstick for your target, of that kind. {extra_hint}
3. CANDIDATE <yardstick_id> <yardstick_score> <summary>: every edit your yardstick calls a gain.
Leave your edits in the worktree; the orchestrator true-evaluates each candidate and confirms every gain.
Messages from "{sender}" carry fleet summaries and fidelity verdicts. A yardstick marked invalidated must be
replaced by one of another kind (switch_kind).{extra}"""


@dataclass
class Worker:
    """One `tongs run` and what it has told."""

    id: str
    role: str
    worktree: str
    inbox: str
    outbox: str
    proc: object
    seq: int
    started: float
    target: str | None = None
    targets: list = field(default_factory=list)
    yardsticks: list = field(default_factory=list)
    candidates: int = 0
    read: int = 0
    last_heard: float = 0.0
    briefed: tuple = ()
    retired: bool = False


class RealBackend:
    """git, `tongs` and `sh` as the orchestrator runs them."""

    def __init__(self, work, tongs="tongs"):
        self.work, self.tongs = str(work), tongs
        self.index = os.path.join(tempfile.gettempdir(), f"discover-index-{os.getpid()}")

    def worktree_add(self, path, commit):
        subprocess.run(["git", "-C", self.work, "worktree", "add", "--detach", path, commit], check=True,
                       capture_output=True, text=True)

    def worktree_remove(self, path):
        subprocess.run(["git", "-C", self.work, "worktree", "remove", "--force", path], capture_output=True)
        subprocess.run(["git", "-C", self.work, "worktree", "prune"], capture_output=True)

    def patch_of(self, worktree):
        """`git diff HEAD` over the tracked and the new files, through a private index so the worker's own is not
        touched; empty when nothing changed."""
        env = dict(os.environ, GIT_INDEX_FILE=self.index)
        try:
            subprocess.run(["git", "-C", worktree, "read-tree", "HEAD"], env=env, check=True, capture_output=True)
            subprocess.run(["git", "-C", worktree, "add", "-A"], env=env, check=True, capture_output=True)
            done = subprocess.run(["git", "-C", worktree, "diff", "--cached", "HEAD"], env=env, check=True,
                                  capture_output=True, text=True)
            return done.stdout
        finally:
            if os.path.exists(self.index):
                os.remove(self.index)

    def apply(self, worktree, patch):
        if not patch.strip():
            return True
        for extra in ([], ["--3way"]):
            done = subprocess.run(["git", "-C", worktree, "apply", *extra, "-"], input=patch, capture_output=True,
                                  text=True)
            if done.returncode == 0:
                return True
        return False

    def send(self, inbox, text):
        done = subprocess.run([self.tongs, "send", "--inbox", inbox, "--from", ORCHESTRATOR, text],
                              capture_output=True, text=True)
        return done.returncode == 0, (done.stderr or done.stdout).strip()[:200]

    def launch(self, cmd, cwd, log):
        return subprocess.Popen(cmd, cwd=cwd, stdin=subprocess.DEVNULL, stdout=open(log, "ab"),
                                stderr=subprocess.STDOUT)

    def start_eval(self, cmd, cwd, log):
        proc = subprocess.Popen(["sh", "-c", cmd], cwd=cwd, stdin=subprocess.DEVNULL, stdout=open(log, "ab"),
                                stderr=subprocess.STDOUT)
        return {"proc": proc, "log": str(log), "started": time.perf_counter()}

    def poll(self, job):
        """`None` while the evaluation runs; else `(score, seconds, exit)`, the score the last token of the output."""
        if job["proc"].poll() is None:
            return None
        score = None
        try:
            with open(job["log"], encoding="utf-8", errors="replace") as handle:
                lines = [line for line in handle.read().split() if line.strip()]
            score = float(lines[-1].rstrip(";,")) if lines else None
        except (OSError, ValueError, IndexError):
            score = None
        return score, time.perf_counter() - job["started"], job["proc"].returncode

    def wait(self, job):
        job["proc"].wait()
        return self.poll(job)

    def stop(self, job):
        if job["proc"].poll() is None:
            job["proc"].kill()


def copy_tree(source, target):
    """A snapshot of a worktree: every file but `.git` and `target`."""
    shutil.copytree(source, target, symlinks=True, ignore=shutil.ignore_patterns(".git", "target"))


class Coordinator:
    """The five actions of Table 5 over a fleet of `tongs run` workers, and the ledger of what it did."""

    def __init__(self, args, backend, out, clock=time.monotonic):
        self.args, self.backend, self.clock = args, backend, clock
        self.out = Path(out)
        self.ledger = Ledger(self.out / "ledger.jsonl")
        self.state = State()
        self.workers, self.pending, self.running = [], [], {}
        self.seen, self.confirmed, self.combined = set(), {}, set()
        self.eval_dirs = {}
        self.min_states = MIN_STATES_CASE_STUDY if getattr(args, "case_study", False) else MIN_STATES
        self.stall = getattr(args, "stall_seconds", 600.0)
        self.max_concurrent = max(1, getattr(args, "max_concurrent_evals", 1))
        self.started = clock()
        self.next_id, self.next_seq = 0, 0
        self.base_hash, self.base_f = None, None
        self.action_counts = {}
        self.last_noise, self.last_verdicts = None, {}

    # -- bookkeeping

    def action(self, name, worker=None, reason=None, **detail):
        detail = detail.get("detail") or detail
        self.ledger.append({"event": "coordinator", "action": name, "worker": worker, "reason": reason, "detail": detail})
        self.action_counts[name] = self.action_counts.get(name, 0) + 1
        print(f"discover: {name} {worker or ''} {reason or ''} {detail if detail else ''}".rstrip(), flush=True)

    def live(self):
        return [w for w in self.workers if not w.retired and w.proc.poll() is None]

    # -- what the workers tell

    def collect(self):
        """Read the lines the workers have told since last time."""
        for w in self.workers:
            if w.retired:
                continue
            lines = Path(w.outbox).read_text(encoding="utf-8").splitlines() if os.path.exists(w.outbox) else []
            fresh, w.read = lines[w.read:], len(lines)
            for line in fresh:
                try:
                    text = json.loads(line).get("text", "")
                except (ValueError, AttributeError):
                    continue
                for part in text.splitlines():
                    self.hear(w, part)
            if fresh:
                w.last_heard = self.clock()

    def hear(self, w, part):
        words = part.split()
        if len(words) < 2:
            return
        head = words[0].upper()
        try:
            if head == "TARGET" and len(words) >= 4:
                kind, share = YardstickKind.parse(words[2]), float(words[3])
                if kind is None or not 0.0 <= share < 1.0:
                    raise ValueError(f"kind {words[2]} or share {words[3]}")
                w.target, w.targets = words[1], [words[1]]
                desc = " ".join(words[4:])
                self.state.targets[words[1]] = {"kind": kind.value, "w_T": share, "desc": desc, "worker": w.id,
                                                "ceiling": AmdahlShare(share).ceiling}
                self.ledger.append({"event": "target", "id": words[1], "kind": kind.value, "w_T": share, "desc": desc,
                                    "worker": w.id, "ceiling": AmdahlShare(share).ceiling})
            elif head == "YARDSTICK" and len(words) >= 3:
                yid, cmd = words[1], " ".join(words[2:])
                if yid not in w.yardsticks:
                    w.yardsticks.append(yid)
                kind = (self.state.targets.get(w.target) or {}).get("kind")
                self.state.yards[yid] = {"kind": kind, "cmd": cmd, "target": w.target, "worker": w.id}
                self.ledger.append({"event": "yardstick", "id": yid, "cmd": cmd, "target": w.target, "worker": w.id,
                                    "kind": kind})
            elif head == "CANDIDATE" and len(words) >= 3:
                self.snapshot_candidate(w, words[1], float(words[2]), " ".join(words[3:]))
            else:
                self.ledger.append({"event": "message_unparsed", "worker": w.id, "text": part[:200]})
        except ValueError as error:
            self.ledger.append({"event": "message_rejected", "worker": w.id, "text": part[:200], "why": str(error)})

    def snapshot_candidate(self, w, yid, score, summary):
        """Copy the worktree as it is now; a snapshot the fleet already has is not taken twice."""
        snap = SnapshotHash.of(w.worktree)
        if snap.digest in self.seen or snap.digest == self.base_hash:
            return
        self.seen.add(snap.digest)
        target = self.out / "snapshots" / snap.digest
        if not target.exists():
            copy_tree(w.worktree, target)
        patch = self.backend.patch_of(w.worktree)
        (self.out / "snapshots" / f"{snap.digest}.patch").write_text(patch, encoding="utf-8")
        self.eval_dirs[snap.digest] = str(target)
        self.state.snapshots[snap.digest] = {"worker": w.id, "yardstick": yid, "yardstick_score": score}
        self.next_seq += 1
        self.pending.append({"hash": snap.digest, "dir": str(target), "worker": w.id, "targets": list(w.targets),
                             "yid": yid, "patch": patch, "seq": self.next_seq, "base": False})
        w.candidates += 1
        self.ledger.append({"event": "snapshot", "hash": snap.digest, "worker": w.id, "yardstick": yid,
                            "yardstick_score": score, "summary": summary, "files": snap.files, "bytes": snap.size})
        print(f"discover: candidate {snap.digest[:12]} from {w.id} (yardstick {yid} {score})", flush=True)

    def queue_base(self):
        """The tree as the fleet found it: what a gain is measured against."""
        snap = SnapshotHash.of(self.args.work)
        target = self.out / "snapshots" / snap.digest
        copy_tree(self.args.work, target)
        self.base_hash, self.eval_dirs[snap.digest] = snap.digest, str(target)
        self.seen.add(snap.digest)
        self.next_seq += 1
        self.pending.append({"hash": snap.digest, "dir": str(target), "worker": None, "targets": [], "yid": None,
                             "patch": "", "seq": self.next_seq, "base": True})
        self.ledger.append({"event": "snapshot", "hash": snap.digest, "worker": None, "base": True,
                            "files": snap.files, "bytes": snap.size})

    # -- true evaluations and fidelity

    def allocate_by_progress(self):
        """Action 2: the true-evaluation slots go first to candidates whose yardstick is validated and whose target
        has the largest confirmed gain, the rest in the order they came."""
        slots = self.max_concurrent - len(self.running)
        if slots <= 0 or not self.pending:
            return

        def priority(snap):
            verdict = self.state.fidelity.get(snap["yid"])
            validated = verdict is not None and verdict.status is YardstickStatus.VALIDATED
            gain = max((c["f"] for t, c in self.confirmed.items() if t in snap["targets"]), default=0.0)
            return (0 if validated else 1, -gain, snap["seq"])

        order = sorted(self.pending, key=priority)
        started = order[:slots]
        for snap in started:
            self.pending.remove(snap)
            job = self.backend.start_eval(self.args.true_eval, snap["dir"], self.out / "evals" / f"{snap['hash']}.log")
            self.running[id(job)] = (job, snap)
        self.action("allocate_by_progress", detail={"queue": [f"{s['hash'][:12]}:{s['yid']}" for s in order[:8]],
                                                    "started": [s["hash"][:12] for s in started]})

    def poll_evals(self):
        """Take the true evaluations that finished, write them to the ledger, confirm gains, re-test every yardstick."""
        finished = False
        for key, (job, snap) in list(self.running.items()):
            result = self.backend.poll(job)
            if result is None:
                continue
            del self.running[key]
            score, seconds, code = result
            finished = True
            ok = usable_score(score) and code == 0
            self.ledger.append({"event": "true_eval", "hash": snap["hash"], "worker": snap["worker"],
                                "yardstick": snap["yid"], "score": score, "seconds": seconds, "exit": code,
                                "usable": ok, "base": snap["base"]})
            if not ok:
                print(f"discover: true_eval {snap['hash'][:12]} unusable (exit {code}, score {score})", flush=True)
                continue
            self.state.add_true_eval(snap["hash"], score, seconds)
            if snap["base"]:
                self.base_f = score
            else:
                self.confirm(snap, score)
        if finished or set(self.state.yards) != set(self.state.fidelity):
            self.retest()

    def confirm(self, snap, score):
        """A snapshot above the base by more than the noise is its target's best confirmed gain."""
        if self.base_f is None or score <= self.base_f:
            return
        sep = self.state.noise.effective_sep if self.state.noise else MIN_SEPARATION
        if abs(score - self.base_f) <= sep * ((score + self.base_f) / 2.0):
            return
        for target in snap["targets"] or [f"untagged:{snap['yid']}"]:
            best = self.confirmed.get(target)
            if best is None or score > best["f"]:
                self.confirmed[target] = {"hash": snap["hash"], "f": score, "patch": snap["patch"]}

    def retest(self):
        """The noise and every yardstick's verdict after each true evaluation; a yardstick the fleet has not yet run on
        a truly evaluated snapshot is run there, so every yardstick shares the pooled evaluations."""
        for yid, yard in list(self.state.yards.items()):
            for hash_ in list(self.state.evals):
                if (hash_, yid) in self.state.yard_scores or hash_ not in self.eval_dirs:
                    continue
                job = self.backend.start_eval(yard["cmd"], self.eval_dirs[hash_],
                                              self.out / "evals" / f"{hash_}-{yid}.yard.log")
                score, seconds, code = self.backend.wait(job)
                self.state.add_yard_eval(hash_, yid, score, seconds)
                self.ledger.append({"event": "yardstick_eval", "hash": hash_, "yardstick": yid, "score": score,
                                    "seconds": seconds, "exit": code, "usable": usable_score(score) and code == 0})
        noise, verdicts = retest(self.state, self.min_states, self.args.alpha, self.args.tau_min)
        for yid, verdict in verdicts.items():
            if self.last_verdicts.get(yid) != (verdict.status, verdict.cause):
                self.ledger.append({"event": "fidelity", **verdict.as_dict(), "noise": noise.as_dict(),
                                    "kind": (self.state.yards.get(yid) or {}).get("kind")})
                note = f" ({verdict.transition})" if verdict.transition else ""
                cause = f", {verdict.cause}" if verdict.cause else ""
                print(f"discover: yardstick {yid} {verdict.status.value}{note}: tau {verdict.tau:.3f}, "
                      f"p_pos {verdict.p_pos:.4f}, p_neg {verdict.p_neg:.4f}, {verdict.resolved_states} states, "
                      f"{verdict.resolved_pairs} pairs{cause}", flush=True)
        self.last_verdicts = {yid: (v.status, v.cause) for yid, v in verdicts.items()}
        self.last_noise = noise

    # -- the five actions

    def spawn(self, role="discovery", targets=(), patches=(), from_hashes=(), hint=""):
        """Action 1: a worker in a worktree of its own. With patches, action 4 too: the worktree starts from them."""
        self.next_id += 1
        wid = f"w{self.next_id}"
        worktree = str(self.out / "worktrees" / wid)
        self.backend.worktree_add(worktree, getattr(self.args, "commit", "HEAD"))
        applied = [self.backend.apply(worktree, patch) for patch in patches]
        inbox, outbox = str(self.out / "mail" / f"{wid}.inbox"), str(self.out / "mail" / f"{wid}.outbox")
        state_dir = str(self.out / "state" / wid)
        os.makedirs(state_dir, exist_ok=True)
        cmd = self.worker_command(wid, worktree, inbox, outbox, state_dir, role, targets, hint)
        proc = self.backend.launch(cmd, worktree, self.out / "workers" / f"{wid}.log")
        self.workers.append(Worker(wid, role, worktree, inbox, outbox, proc, self.next_id, self.clock(),
                                   targets=list(targets), last_heard=self.clock()))
        self.action("spawn", wid, detail={"role": role, "targets": list(targets), "hint": hint})
        if patches:
            self.action("transfer", wid, detail={"from": [h[:12] for h in from_hashes], "applied": applied,
                                                 "targets": list(targets)})
        return self.workers[-1]

    def worker_command(self, wid, worktree, inbox, outbox, state_dir, role, targets, hint):
        args = self.args
        extra_hint, extra = "", f"\nTake a target no worker covers: {hint}." if hint else ""
        if role == "combine":
            extra = ("\nThe worktree already holds the confirmed gains of targets " + ", ".join(targets)
                     + "; keep both, reconcile them where they overlap, and report candidates against their yardsticks.")
        brief = WORKER_BRIEF.format(wid=wid, role=role, true_eval=args.true_eval, sender=ORCHESTRATOR,
                                    extra_hint=extra_hint, extra=extra)
        cmd = [args.tongs, "run", brief, "--mode", "all", "--json", "--work", worktree, "--inbox", inbox,
               "--outbox", outbox, "--state-dir", state_dir, "--max-turns", str(args.max_turns)]
        for flag, value in (("--config", args.config), ("--endpoint", args.endpoint), ("--model", args.model)):
            if value:
                cmd += [flag, value]
        return cmd

    def terminate(self, worker, reason):
        """Action 1: stop a worker; its worktree goes with the fleet's at exit."""
        worker.retired = True
        try:
            worker.proc.terminate()
            worker.proc.wait(timeout=10)
        except (OSError, subprocess.TimeoutExpired):
            worker.proc.kill()
        self.action("terminate", worker.id, reason, target=worker.target)

    def reap_and_spawn(self):
        """Action 1: a target two workers share keeps the worker with the most candidates; a stalled or finished
        worker is replaced on a target nobody covers."""
        by_target = {}
        for w in self.live():
            if w.target:
                by_target.setdefault(w.target, []).append(w)
        replaced = 0
        for group in by_target.values():
            keep = max(group, key=lambda w: (w.candidates, -w.seq))
            for w in group:
                if w is not keep:
                    self.terminate(w, "duplicate_target")
                    replaced += 1
        now = self.clock()
        for w in self.live():
            if w.role == "discovery" and now - w.last_heard > self.stall and now - w.started > self.stall:
                self.terminate(w, "stalled")
                replaced += 1
        for w in self.workers:
            if not w.retired and w.proc.poll() is not None:
                w.retired = True
                self.action("exit", w.id, f"exit {w.proc.poll()}", target=w.target)
                replaced += 1
        if replaced:
            self.spawn(hint=self.uncovered_hint())

    def uncovered_hint(self):
        known = set(self.state.targets)
        covered = {w.target for w in self.live() if w.target}
        free = sorted(known - covered)
        if free:
            return f"one of {', '.join(free)} (taken: {', '.join(sorted(covered)) or 'none'})"
        fresh = f"t{len(known) + 1}"
        while fresh in known:
            fresh += "'"
        return f"{fresh} (taken: {', '.join(sorted(covered)) or 'none'})"

    def brief(self):
        """Action 3: a short fleet summary and the fidelity verdicts, sent to a worker when they changed. `tongs send`
        appends to the conversation, so the worker's prompt prefix stays whole and cached."""
        live = self.live()
        noise = self.last_noise
        noise_text = f"noise {noise.sigma_hat:.4f}" if noise and noise.status == "measured" else "noise unmeasured"
        verdicts = []
        for yid, verdict in sorted(self.state.fidelity.items()):
            if verdict.status is YardstickStatus.VALIDATED:
                verdicts.append(f"{yid} validated (tau {verdict.tau:.2f})")
            elif verdict.status is YardstickStatus.INVALIDATED:
                switch = " -> switch_kind" if verdict.must_switch_kind else ""
                verdicts.append(f"{yid} invalidated: {verdict.cause}{switch}")
            else:
                verdicts.append(f"{yid} untested ({verdict.evidence_needed.split(':')[0]})")
        gains = sorted((t, c["f"]) for t, c in self.confirmed.items())
        signature = (len(live), tuple(gains), tuple(verdicts))
        base = "none" if self.base_f is None else f"{self.base_f:.3f}"
        text = (f"FLEET {len(live)} workers; confirmed gains "
                + (", ".join(f"{t} {f:.3f}" for t, f in gains) or "none") + f"; base {base}; {noise_text}.")
        if verdicts:
            text += " Yardsticks: " + "; ".join(verdicts[:BRIEF_YARDSTICKS]) + "."
        for w in live:
            if w.briefed == signature:
                continue
            ok, why = self.backend.send(w.inbox, text)
            w.briefed = signature
            self.action("brief", w.id, None if ok else f"not sent: {why}", text=text)

    def combine(self):
        """Action 5: two targets with confirmed gains get a worker seeded with both patches; its candidates go
        through the true evaluation like any other."""
        singles = sorted((t for t in self.confirmed if "+" not in t), key=lambda t: -self.confirmed[t]["f"])
        for a, b in itertools.combinations(singles, 2):
            if frozenset((a, b)) in self.combined:
                continue
            self.combined.add(frozenset((a, b)))
            name = f"{a}+{b}"
            self.state.targets[name] = {"kind": "combined", "w_T": None, "desc": f"combine of {a} and {b}", "worker": None}
            worker = self.spawn(role="combine", targets=[a, b], hint=name,
                                patches=[self.confirmed[a]["patch"], self.confirmed[b]["patch"]],
                                from_hashes=[self.confirmed[a]["hash"], self.confirmed[b]["hash"]])
            worker.targets.append(name)
            self.action("combine", worker.id, detail={"targets": [a, b], "hashes": [self.confirmed[a]["hash"][:12],
                                                                           self.confirmed[b]["hash"][:12]]})
            return

    def tick(self):
        self.collect()
        self.poll_evals()
        self.reap_and_spawn()
        self.allocate_by_progress()
        self.brief()
        self.combine()

    def summary(self):
        noise = self.last_noise or NoiseFloor("unmeasured", None, MIN_SEPARATION, 0, 0, 0.0)
        return {"budget_seconds": self.args.budget, "elapsed_seconds": round(self.clock() - self.started, 3),
                "min_states": self.min_states, "alpha": self.args.alpha, "tau_min": self.args.tau_min,
                "noise": noise.as_dict(), "base": {"hash": self.base_hash, "score": self.base_f},
                "yardsticks": {y: v.as_dict() for y, v in self.state.fidelity.items()},
                "confirmed_gains": {t: c["hash"] for t, c in self.confirmed.items()},
                "leaderboard": leaderboard(self.state),
                "workers": [{"id": w.id, "role": w.role, "target": w.target, "candidates": w.candidates}
                            for w in self.workers],
                "actions": self.action_counts, "pending_evals": len(self.pending), "running_evals": len(self.running)}

    def finish(self):
        """Stop the fleet and its evaluations, drop the worktrees, write `summary.json`."""
        for w in self.live():
            w.retired = True
            try:
                w.proc.terminate()
            except OSError:
                pass
        for job, _ in self.running.values():
            self.backend.stop(job)
        for w in self.workers:
            self.backend.worktree_remove(w.worktree)
        (self.out / "summary.json").write_text(json.dumps(self.summary(), indent=2, sort_keys=True) + "\n",
                                               encoding="utf-8")


def cmd_run(args):
    out = Path(args.out)
    for part in ("mail", "state", "workers", "evals", "worktrees", "snapshots"):
        (out / part).mkdir(parents=True, exist_ok=True)
    args.tongs, args.commit = shutil.which(args.tongs) or args.tongs, "HEAD"
    coordinator = Coordinator(args, RealBackend(args.work, args.tongs), out)
    stopping = []

    def stop(signum, frame):
        if not stopping:
            stopping.append(signum)
            print(f"discover: signal {signum}, stopping the fleet", flush=True)

    for name in ("SIGINT", "SIGTERM"):
        signal.signal(getattr(signal, name), stop)
    print(f"discover: {args.workers} workers, budget {args.budget}s, true eval `{args.true_eval}`, out {out}", flush=True)
    try:
        coordinator.queue_base()
        for _ in range(args.workers):
            coordinator.spawn()
        while not stopping and coordinator.clock() - coordinator.started < args.budget:
            coordinator.tick()
            time.sleep(args.poll_seconds)
    finally:
        coordinator.tick()
        coordinator.finish()
    report = json.loads((out / "summary.json").read_text(encoding="utf-8"))
    print(f"discover: done in {report['elapsed_seconds']}s; ledger {out / 'ledger.jsonl'}, summary {out / 'summary.json'}")
    return 0


def cmd_check(args):
    report = replay(args.ledger, args.min_states, args.alpha, args.tau_min)
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        print_report(report)
    return 0


# ---- the deterministic self-test suite --------------------------------------------------------------------------------


def expect(condition, what):
    if not condition:
        raise AssertionError(what)


class MockProc:
    def __init__(self):
        self.code = None

    def poll(self):
        return self.code

    def terminate(self):
        self.code = 0

    def kill(self):
        self.code = 9

    def wait(self, timeout=None):
        return self.code


class MockBackend:
    """The orchestrator's calls, recorded. A true evaluation reads `score.txt` of its folder; a yardstick reads the
    file its command names after `cat`; neither blocks."""

    def __init__(self):
        self.calls, self.removed, self.seconds = [], [], 0.0

    def worktree_add(self, path, commit):
        os.makedirs(path, exist_ok=True)
        self.calls.append(("worktree_add", path))

    def worktree_remove(self, path):
        self.removed.append(path)

    def patch_of(self, worktree):
        return f"patch of {os.path.basename(worktree)}\n"

    def apply(self, worktree, patch):
        self.calls.append(("apply", worktree, patch))
        return True

    def send(self, inbox, text):
        self.calls.append(("send", inbox, text))
        return True, ""

    def launch(self, cmd, cwd, log):
        self.calls.append(("launch", cmd))
        return MockProc()

    def start_eval(self, cmd, cwd, log):
        name = cmd.split()[1] if cmd.startswith("cat ") else "score.txt"
        try:
            with open(os.path.join(cwd, name), encoding="utf-8") as handle:
                score = float(handle.read().strip())
        except (OSError, ValueError):
            score = None
        self.seconds += 60.0
        return {"proc": MockProc(), "score": score, "seconds": self.seconds if score else 3.0}

    def poll(self, job):
        return job["score"], job["seconds"], 0

    def wait(self, job):
        return self.poll(job)

    def stop(self, job):
        pass


def write_state(folder, score, yards):
    """A mock worktree: its true score and what each yardstick file says."""
    os.makedirs(folder, exist_ok=True)
    with open(os.path.join(folder, "score.txt"), "w", encoding="utf-8") as handle:
        handle.write(f"{score}\n")
    for name, value in yards.items():
        with open(os.path.join(folder, name), "w", encoding="utf-8") as handle:
            handle.write(f"{value}\n")


def tell(worker, *lines):
    """What a worker's `tell` appends to its outbox."""
    with open(worker.outbox, "a", encoding="utf-8") as handle:
        handle.write("".join(json.dumps({"at": "t", "session": "s", "turn": 1, "text": line}) + "\n" for line in lines))


def test_noise_floor():
    empty = NoiseFloor.of({})
    expect(empty.status == "unmeasured" and empty.effective_sep == MIN_SEPARATION, "no repeats: unmeasured, 1 % floor")
    expect(NoiseFloor.of({"a": [1.0], "b": [2.0]}).status == "unmeasured", "one evaluation each is still unmeasured")
    # One snapshot twice, 1.00 and 1.01: SS is 2 (log 1.01 / 2)^2, df 1, and chi2_0.05(1) is the exact table's.
    noise = NoiseFloor.of({"a": [1.00, 1.01], "b": [2.0]})
    half = math.log(1.01) / 2.0
    expect(abs(noise.ss - 2 * half * half) < 1e-15 and noise.df == 1 and noise.snapshots == 1, "SS over log f residuals")
    sigma = math.sqrt(noise.ss / CHI2_LOWER_05[1])
    expect(abs(noise.sigma_hat - sigma) < 1e-12 and noise.status == "measured", "sigma_hat = sqrt(SS / chi2_0.05(df))")
    expect(abs(noise.effective_sep - 2 * sigma) < 1e-12, "separation is 2 sigma_hat")
    expect(NoiseFloor.of({"a": [1.000001, 1.000002]}).effective_sep == MIN_SEPARATION, "the 1 % minimum floor")
    wide = NoiseFloor.of({f"s{i}": [1.0 + 0.01 * i, 1.5 + 0.01 * i] for i in range(20)})
    expect(wide.df == 20 and wide.snapshots == 20 and wide.sigma_hat > 0.1, "every repeat pools: df 20")
    many = NoiseFloor.of({f"s{i}": [1.0, 1.001 * (i + 1)] for i in range(40)})
    expect(many.df == 40 and many.status == "measured", "df 40 takes the Wilson-Hilferty tail")
    wilson = 30 * (1 - 2 / 270 + NormalDist().inv_cdf(0.05) * math.sqrt(2 / 270)) ** 3
    expect(abs(wilson - CHI2_LOWER_05[30]) < 0.01 and chi2_lower_05(31) > chi2_lower_05(30),
           "Wilson-Hilferty continues the table")
    expect(usable_score(0.0) is False and usable_score(float("inf")) is False and usable_score(-1.0) is False,
           "zero, infinite and negative scores are not pooled")


def test_tau_and_permutation():
    sep = NoiseFloor.of({"s0": [1.0, 1.01]}).effective_sep
    f = [2.0 ** k for k in range(7)]
    concordant = list(zip(f, f))
    expect(restricted_kendall_tau(concordant, sep) == (1.0, 21, 0, 7, 21), "concordant pairs give tau 1")
    expect(permutation_tests(concordant, sep, 1.0) == (1 / 5040, 1.0), "exact test to 7 states")
    low = list(zip(f, [f[3], f[4], f[5], f[0], f[1], f[2], f[6]]))
    tau, n_c, n_d, states, pairs = restricted_kendall_tau(low, sep)
    expect((n_c, n_d, states, pairs) == (12, 9, 7, 21) and 0 < tau < TAU_MIN, f"a shuffled yardstick: {(tau, n_c, n_d)}")
    anti = list(zip(f, f[::-1]))
    tau_neg = restricted_kendall_tau(anti, sep)[0]
    expect(tau_neg == -1.0 and permutation_tests(anti, sep, tau_neg) == (1.0, 1 / 5040), "both directions are tested")
    big = [(2.0 ** k, 3.0 ** k) for k in range(9)]
    tau9, _, _, states, _ = restricted_kendall_tau(big, sep)
    first = permutation_tests(big, sep, tau9)
    expect(first == permutation_tests(big, sep, tau9), "Monte Carlo is deterministic in the seed")
    expect(first == (1 / (1 + MC_SAMPLES), 1.0) and states == 9, f"Monte Carlo beyond 7 states: {first}")
    noise = NoiseFloor("measured", 0.02, 0.05, 1, 1, 0.0)
    evals = {f"s{i}": [f[i]] for i in range(7)}
    evals["s0"] = [1.0, 2.0]
    good = fidelity_of("y", evals, {("s0", "y"): [1.0], **{(f"s{i}", "y"): [f[i]] for i in range(1, 7)}}, noise, 6, ALPHA, TAU_MIN)
    expect(good.status is YardstickStatus.VALIDATED and good.transition is None, "a concordant yardstick validates")
    weak = fidelity_of("y", evals, {("s0", "y"): [low[0][1]], **{(f"s{i}", "y"): [low[i][1]] for i in range(1, 7)}},
                       noise, 6, ALPHA, TAU_MIN)
    expect(weak.status is YardstickStatus.INVALIDATED and weak.cause == "low_correlation" and not weak.must_switch_kind,
           f"a noisy yardstick: {weak.status} {weak.cause}")
    wrong = fidelity_of("y", evals, {("s0", "y"): [f[6]], **{(f"s{i}", "y"): [f[6 - i]] for i in range(1, 7)}},
                        noise, 6, ALPHA, TAU_MIN)
    expect(wrong.status is YardstickStatus.INVALIDATED and wrong.cause == "significantly_negative"
           and wrong.must_switch_kind, f"an anti-correlated yardstick: {wrong.status} {wrong.cause}")
    expect(restricted_kendall_tau([(1.0, 5.0), (1.04, 2.0), (2.0, 1.0)], 0.05) == (-1.0, 0, 2, 3, 2),
           "a pair under the noise is ignored")
    expect(restricted_kendall_tau([(1.0, 5.0), (2.0, 5.0), (4.0, 1.0)], 0.05) == (-1.0, 0, 2, 3, 2),
           "a pair the yardstick ties is excluded")
    unmeasured = NoiseFloor("unmeasured", None, MIN_SEPARATION, 0, 0, 0.0)
    blind = fidelity_of("y", evals, {("s0", "y"): [1.0], **{(f"s{i}", "y"): [f[i]] for i in range(1, 7)}}, unmeasured,
                        6, ALPHA, TAU_MIN)
    expect(blind.status is YardstickStatus.UNTESTED and "noise_unmeasured" in blind.evidence_needed,
           "noise unmeasured: nothing is validated")
    few = fidelity_of("y", {f"s{i}": [f[i]] for i in range(4)}, {(f"s{i}", "y"): [f[i]] for i in range(4)}, noise, 6, ALPHA, TAU_MIN)
    expect(few.status is YardstickStatus.UNTESTED and few.evidence_needed.startswith("states:"), "too few states")
    study = fidelity_of("y", {f"s{i}": [f[i]] for i in range(4)}, {(f"s{i}", "y"): [f[i]] for i in range(4)}, noise,
                        MIN_STATES_CASE_STUDY, ALPHA, TAU_MIN)
    expect(study.status is YardstickStatus.VALIDATED and study.p_pos == 1 / 24, "a case study validates on fewer states")
    tied = fidelity_of("y", {f"s{i}": [f[i]] for i in range(7)}, {(f"s{i}", "y"): [1.0] for i in range(7)}, noise, 6, ALPHA, TAU_MIN)
    expect(tied.status is YardstickStatus.UNTESTED and tied.evidence_needed.startswith("pairs:"), "all pairs tied")
    expect(abs(AmdahlShare(0.5).ceiling - 2.0) < 1e-12 and SpeedRatio(60.0, 3.0).r == 20.0, "the ceiling and the ratio")


def test_drift_lifecycle():
    state = State()
    for i in range(7):
        state.add_true_eval(f"s{i}", 2.0 ** i, 60.0)
        state.add_yard_eval(f"s{i}", "y", 2.0 ** i, 3.0)
    state.add_true_eval("s0", 1.01, 60.0)  # one repeat: the noise is measured before anything is judged
    state.yards["y"] = {"kind": "filtered_test_subsuite", "cmd": "cargo test -p a", "target": "t1", "worker": "w1"}
    noise, verdicts = retest(state, 6, ALPHA, TAU_MIN)
    expect(noise.status == "measured" and verdicts["y"].status is YardstickStatus.VALIDATED
           and verdicts["y"].transition is None, "validated first")
    # Later edits: the subsuite no longer sees what the true score sees on the new snapshots.
    for i in range(7, 10):
        state.add_true_eval(f"s{i}", 2.0 ** i, 60.0)
        state.add_yard_eval(f"s{i}", "y", 1.0, 3.0)
    _, verdicts = retest(state, 6, ALPHA, TAU_MIN)
    drifted = verdicts["y"]
    expect(drifted.status is YardstickStatus.INVALIDATED and drifted.transition == "validated->invalidated",
           f"the drift: {drifted.status} {drifted.transition}")
    _, verdicts = retest(state, 6, ALPHA, TAU_MIN)
    expect(verdicts["y"].transition is None, "a steady verdict has no transition")


def test_amdahl():
    expect(abs(AmdahlShare(0.2).ceiling - 1.25) < 1e-12, "w = 0.2 gives 1.25x")
    expect(AmdahlShare(0.0).ceiling == 1.0 and abs(AmdahlShare(0.75).ceiling - 4.0) < 1e-12, "the ends of [0, 1)")
    for bad in (1.0, 1.5, -0.1, float("nan")):
        try:
            AmdahlShare(bad)
        except BadShare:
            continue
        raise AssertionError(f"w = {bad} is refused")
    try:
        SpeedRatio(1.0, 0.0)
    except ValueError:
        pass
    else:
        raise AssertionError("a zero yardstick duration is refused")


def test_lcb_winner():
    picked = select_winner({"steady": [1.30, 1.31, 1.29], "lucky": [1.60, 1.02, 1.03], "single": [1.90]})
    expect(picked["winner"]["id"] == "steady" and not picked["single_eval_fallback"], f"LCB over a peak: {picked['winner']}")
    expect(abs(picked["winner"]["median"] - 1.30) < 1e-12 and picked["winner"]["lcb"] > 1.2, "the median is reported")
    expect(picked["board"][0]["id"] == "steady" and candidate_stats([1.60, 1.02, 1.03])["lcb"] < 1.0,
           "a wide spread lowers the bound")
    pair = candidate_stats([1.0, 2.0])
    expect(abs(pair["std"] - math.sqrt(0.5)) < 1e-12, "the sample standard deviation")
    expect(abs(pair["lcb"] - (1.5 - T_LOWER_05[1] * math.sqrt(0.5) / math.sqrt(2))) < 1e-12, "mean - t_0.95(df) * se")
    expect(abs(t_lower_05(30) - 1.697) < 1e-12 and abs(t_lower_05(31) - 1.696) < 1e-3, "Cornish-Fisher continues the table")
    expect(candidate_stats([1.0 + 0.01 * (i % 3) for i in range(40)])["lcb"] < 1.01, "df 39 takes the Cornish-Fisher tail")
    fallback = select_winner({"a": [1.1], "b": [1.2]})
    expect(fallback["single_eval_fallback"] and fallback["winner"]["id"] == "b"
           and fallback["winner"]["single_eval_fallback"], "one evaluation each: an explicit fallback")
    expect(select_winner({})["winner"] is None, "nothing to pick")


def test_ledger_roundtrip():
    with tempfile.TemporaryDirectory() as tmp:
        ledger = Ledger(os.path.join(tmp, "ledger.jsonl"))
        ledger.append({"event": "yardstick", "id": "y1", "kind": "static_cost_model", "cmd": "cat y", "target": "t1", "worker": "w1"})
        for i in range(7):
            ledger.append({"event": "true_eval", "hash": f"s{i}", "score": 2.0 ** i, "seconds": 60.0, "usable": True})
            ledger.append({"event": "yardstick_eval", "hash": f"s{i}", "yardstick": "y1", "score": 2.0 ** i, "seconds": 3.0})
            ledger.append({"event": "snapshot", "hash": f"s{i}", "worker": "w1", "yardstick": "y1"})
        for score in (64.0, 63.0):
            ledger.append({"event": "true_eval", "hash": "s6", "score": score, "seconds": 60.0, "usable": True})
        live = State()
        for event in ledger.events():
            live.apply(event)
        live_noise, live_verdicts = retest(live, 6, ALPHA, TAU_MIN)
        report = replay(ledger.path)
        expect(report["yardsticks"]["y1"]["status"] == live_verdicts["y1"].status.value == "validated",
               "the replay judges as the live run did")
        expect(report["noise"]["status"] == live_noise.status == "measured" and report["noise"]["df"] == 2,
               "the noise replays")
        expect(report["leaderboard"]["winner"]["id"] == "s6" and report["speed_ratios"]["y1"] == 20.0
               and report["events"] == 24, f"the board, r and the count of events: {report["events"]} {report["speed_ratios"]}")
        script = [sys.executable, os.path.abspath(__file__), "check", "--ledger", ledger.path]
        done = subprocess.run(script + ["--json"], capture_output=True, text=True)
        expect(done.returncode == 0, f"check --json exits 0: {done.stderr[-300:]}")
        shown = json.loads(done.stdout)
        expect(shown["yardsticks"]["y1"]["resolved_pairs"] == 21 and shown["leaderboard"]["winner"]["median"] == 64.0,
               "check prints the fidelity and the board as JSON")
        text = subprocess.run(script, capture_output=True, text=True).stdout
        expect("noise: measured" in text and "| y1 | static_cost_model" in text and "| validated |" in text
               and "winner: s6, median 64.0000" in text, f"check prints the report: {text[-300:]}")
        strict = subprocess.run(script + ["--min-states", "9"], capture_output=True, text=True).stdout
        expect("| untested |" in strict, "--min-states is honoured by the replay")
        expect(Ledger(os.path.join(tmp, "none.jsonl")).events() == [], "a ledger not yet written reads empty")


def test_coordinator():
    with tempfile.TemporaryDirectory() as tmp:
        out, work = Path(tmp) / "out", Path(tmp) / "work"
        for part in ("mail", "state", "workers", "evals", "worktrees", "snapshots"):
            (out / part).mkdir(parents=True)
        write_state(work, 1.0, {})
        args = argparse.Namespace(work=str(work), true_eval="cat score.txt", workers=2, budget=600, tongs="tongs",
                                  config=None, endpoint=None, model=None, case_study=False, max_concurrent_evals=1,
                                  stall_seconds=1000.0, alpha=ALPHA, tau_min=TAU_MIN, max_turns=50, commit="HEAD")
        now, backend = [0.0], MockBackend()
        fleet = Coordinator(args, backend, out, clock=lambda: now[0])
        fleet.queue_base()
        first, second = fleet.spawn(), fleet.spawn()
        launches = [c for c in backend.calls if c[0] == "launch"]
        expect(len(launches) == 2 and launches[0][1][:3] == ["tongs", "run", launches[0][1][2]]
               and "--inbox" in launches[0][1] and "--outbox" in launches[0][1] and "--json" in launches[0][1]
               and "TARGET <id> <kind> <w_T>" in launches[0][1][2], f"workers run under tongs run: {launches[0][1][:3]}")
        expect(first.outbox.startswith(str(out / "mail")) and not first.outbox.startswith(first.worktree),
               "the mail lives outside the work folder")

        # 1. Both workers take one target; the first also offers a candidate.
        write_state(first.worktree, 1.3, {"yard.txt": 1.5})
        write_state(second.worktree, 1.0, {"yard.txt": 1.5})
        tell(first, "TARGET t1 static_cost_model 0.3 parse cost", "YARDSTICK y1 cat yard.txt", "CANDIDATE y1 1.5 faster parsing")
        tell(second, "TARGET t1 profiling_harness 0.3 the same target", "YARDSTICK y2 cat yard.txt")
        fleet.tick()
        expect(second.retired and fleet.action_counts["terminate"] == 1, "a duplicate target is terminated")
        third = fleet.workers[-1]
        spawned = [e for e in fleet.ledger.events() if e.get("action") == "spawn"]
        expect(third is not second and fleet.action_counts["spawn"] == 3 and spawned[-1]["detail"]["hint"] == "t2 (taken: t1)",
               f"a replacement is spawned on an uncovered target: {spawned[-1]['detail']}")
        expect(fleet.state.targets["t1"]["ceiling"] == 1 / 0.7 and [s["base"] for _, s in fleet.running.values()] == [True],
               "Amdahl ceiling recorded; the base takes the first true-evaluation slot")
        expect(any(c[0] == "send" and c[1] == first.inbox for c in backend.calls), "the fleet is briefed through the inbox")
        brief = next(c[2] for c in backend.calls if c[0] == "send")
        expect(brief.startswith("FLEET") and "y1 untested (noise_unmeasured)" in brief and "y2 invalidated" not in brief, f"the brief: {brief}")
        fleet.tick()
        expect(fleet.base_f == 1.0 and fleet.base_hash in fleet.state.evals, "the base is true-evaluated first")
        fleet.tick()
        expect("t1" in fleet.confirmed and fleet.confirmed["t1"]["f"] == 1.3, "a gain over the base is confirmed")
        expect(fleet.state.noise.status == "unmeasured" and fleet.state.fidelity["y1"].status is YardstickStatus.UNTESTED,
               "every yardstick is re-tested after each true evaluation")

        # 2. A second target and a second candidate for the first: the slot goes to the target with a confirmed gain.
        write_state(third.worktree, 1.2, {"yard.txt": 2.0})
        tell(third, "TARGET t3 reduced_inputs 0.4 smaller corpus", "YARDSTICK y3 cat yard.txt", "CANDIDATE y3 2.0 fewer inputs")
        write_state(first.worktree, 1.4, {"yard.txt": 1.6})
        tell(first, "CANDIDATE y1 1.6 more speed")
        fleet.tick()
        allocation = next(e for e in reversed(fleet.ledger.events()) if e.get("action") == "allocate_by_progress")
        queue = allocation["detail"]["queue"]
        expect(len(queue) == 2 and queue[0].endswith(":y1") and queue[1].endswith(":y3")
               and allocation["detail"]["started"] == [queue[0].split(":")[0]],
               f"allocate_by_progress puts the target with a confirmed gain first: {allocation['detail']}")
        fleet.tick()
        expect(fleet.confirmed["t1"]["f"] == 1.4, "the better snapshot of a target replaces its confirmed gain")
        fleet.tick()
        expect("t3" in fleet.confirmed and fleet.action_counts["combine"] == 1, f"two targets confirmed: {sorted(fleet.confirmed)}")
        combined = fleet.workers[-1]
        expect(combined.role == "combine" and combined.targets[:3] == ["t1", "t3", "t1+t3"], f"the combine worker: {combined.targets}")
        expect(fleet.action_counts["transfer"] == 1, "the combine worker is seeded by a transfer")
        applied = [c for c in backend.calls if c[0] == "apply" and c[1] == combined.worktree]
        expect([c[2] for c in applied] == [fleet.confirmed["t1"]["patch"], fleet.confirmed["t3"]["patch"]],
               "both confirmed patches are applied to the new worktree")

        # 3. The combination is confirmed by a true evaluation; a silent worker is replaced.
        write_state(combined.worktree, 1.6, {"yard.txt": 1.8})
        tell(combined, "CANDIDATE y1 1.8 both")
        fleet.tick()
        fleet.tick()
        expect("t1+t3" in fleet.confirmed and fleet.confirmed["t1+t3"]["f"] == 1.6, "the combination is confirmed")
        now[0] = 5000.0
        fleet.tick()
        stalled = [e for e in fleet.ledger.events() if e.get("reason") == "stalled"]
        expect(first.retired and third.retired and stalled, "a stalled worker is terminated")
        expect(all(a in fleet.action_counts for a in ("spawn", "terminate", "allocate_by_progress", "brief", "transfer", "combine")),
               f"all five Table 5 actions ran: {sorted(fleet.action_counts)}")
        events = fleet.ledger.events()
        expect(sum(e["event"] == "coordinator" for e in events) == sum(fleet.action_counts.values()), "every action is ledgered")
        expect(sum(e["event"] == "true_eval" for e in events) == 5 and sum(e["event"] == "fidelity" for e in events) >= 3
               and sum(e["event"] == "yardstick_eval" for e in events) >= 5,
               "true evaluations, yardstick evaluations and verdicts are ledgered")
        fleet.finish()
        expect(len(backend.removed) == len(fleet.workers), "every worktree is removed at exit")
        summary = json.loads((out / "summary.json").read_text(encoding="utf-8"))
        expect(summary["leaderboard"]["winner"]["id"] == fleet.confirmed["t1+t3"]["hash"], "summary.json holds the board")
        report = replay(fleet.ledger.path)
        expect(set(report["yardsticks"]) == {"y1", "y2", "y3"} and report["noise"]["status"] == "unmeasured"
               and all(v["status"] == "untested" for v in report["yardsticks"].values()),
               f"the ledger replays: {sorted(report['yardsticks'])}")


def run_self_tests():
    tests = (test_noise_floor, test_tau_and_permutation, test_drift_lifecycle, test_amdahl, test_lcb_winner,
             test_ledger_roundtrip, test_coordinator)
    failed, started = 0, time.perf_counter()
    for test in tests:
        try:
            test()
            print(f"ok   {test.__name__}")
        except AssertionError as error:
            failed += 1
            print(f"FAIL {test.__name__}: {error}")
    print(f"discover: self-test {len(tests) - failed}/{len(tests)} passed in {time.perf_counter() - started:.2f}s")
    return 1 if failed else 0


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--self-test", action="store_true", help="run the offline deterministic test suite and exit")
    sub = ap.add_subparsers(dest="verb")
    run = sub.add_parser("run", help="run a fleet of tongs workers")
    run.add_argument("--true-eval", required=True, help="a shell command run in a snapshot's folder; prints one number, higher is better")
    run.add_argument("--workers", type=int, default=3)
    run.add_argument("--budget", type=float, required=True, help="seconds before the fleet is stopped")
    run.add_argument("--work", required=True, help="the git repository the worktrees are made from")
    run.add_argument("--tongs", default="tongs")
    run.add_argument("--config")
    run.add_argument("--endpoint")
    run.add_argument("--model")
    run.add_argument("--out", default=os.path.join("out", f"discover-{time.strftime('%Y%m%d-%H%M%S')}"))
    run.add_argument("--case-study", action="store_true", help=f"m = {MIN_STATES_CASE_STUDY} states (long evaluations) instead of {MIN_STATES}")
    run.add_argument("--max-concurrent-evals", type=int, default=1)
    run.add_argument("--max-turns", type=int, default=200)
    run.add_argument("--stall-seconds", type=float, default=600.0, help="a worker silent this long is terminated and replaced")
    run.add_argument("--poll-seconds", type=float, default=2.0)
    run.add_argument("--alpha", type=float, default=ALPHA)
    run.add_argument("--tau-min", type=float, default=TAU_MIN)
    check = sub.add_parser("check", help="replay a ledger and print the fidelity report")
    check.add_argument("--ledger", required=True)
    check.add_argument("--min-states", type=int, default=MIN_STATES)
    check.add_argument("--alpha", type=float, default=ALPHA)
    check.add_argument("--tau-min", type=float, default=TAU_MIN)
    check.add_argument("--json", action="store_true")
    args = ap.parse_args()
    if args.self_test:
        return run_self_tests()
    if args.verb == "run":
        if args.workers < 1 or args.budget <= 0 or not Path(args.work).is_dir():
            ap.error("--workers must be at least 1, --budget positive and --work a folder")
        return cmd_run(args)
    if args.verb == "check":
        return cmd_check(args)
    ap.print_help()
    return 2


if __name__ == "__main__":
    sys.exit(main())
