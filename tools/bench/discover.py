#!/usr/bin/env python3
"""DuoDiscover (arXiv:2610.17184) for tongs: a statistical fidelity engine and a bottom-up fleet orchestrator.

    python3 tools/bench/discover.py --self-test
    python3 tools/bench/discover.py check --ledger FILE [--min-states N] [--alpha F] [--tau-min F] [--json]
    python3 tools/bench/discover.py run --true-eval CMD --workers N --budget SECONDS --work DIR
                                      [--tongs BIN] [--config FILE] [--endpoint URL] [--model NAME] [--out DIR]
                                      [--case-study] [--max-concurrent-evals K] [--max-kv-tokens N]
                                      [--initial-kv-estimate N] [--with-skills]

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

Two things the live multi-worker audit added. With `--max-kv-tokens N` a spawn is admitted only while the latest prompt
count of every running worker plus a newcomer's estimate fit in N (`KvAdmissionBudget`): a refusal is a
`kv_admission_deferred` event and the spawn waits for a tick on which a worker has finished. And a worker's exit is read
(`classify_worker_exit`): 80 is a completion with refusals, 79 at `slip_limit` with a saved session is resumed once in
that session (`--session`, the warm prefix sent again), anything else stops the worker.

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

# Standalone zero-dependency stdlib mirror of `tongs-core::fidelity` (`arXiv:2610.17184`) so `discover.py` runs
# anywhere without compiling Rust or installing packages. Statistical tables match `crates/tongs-core/src/fidelity/stats.rs`.
# PIN(2026-12-14): fidelity thresholds from DuoDiscover [r: arXiv:2610.17184, §2.4, Appendix A.1, Appendix D].
TAU_MIN = 0.5
ALPHA = 0.05
MIN_STATES = 6
MIN_STATES_CASE_STUDY = 2
MIN_SEPARATION = 0.01
# PIN(2026-12-14): design values [d]; 7! = 5,040 exact permutations, 2,000 seeded MC shuffles beyond.
EXACT_MAX_STATES = 7
MC_SAMPLES = 2000
MC_SEED = 20261213
# PIN(2026-12-14): fleet defaults [d]; exit codes mirror `docs/cli.md` (0 ok, 79 incomplete, 80 refused).
ORCHESTRATOR = "orchestrator"
BRIEF_YARDSTICKS = 6
INITIAL_KV_ESTIMATE = 4096
MAX_SLIP_RESUMES = 1
DEFAULT_STALL_SECONDS = 600.0
DEFAULT_POLL_SECONDS = 2.0
DEFAULT_MAX_TURNS = 200
EXIT_OK = 0
EXIT_INCOMPLETE = 79
EXIT_REFUSED = 80

# chi2_0.05(df): the value a chi-square variable with df degrees of freedom is under with probability 0.05
# [r: NIST / Abramowitz & Stegun §26.4]. df 31 and beyond use the Wilson-Hilferty approximation below.
CHI2_LOWER_05 = {
    1: 0.00393214, 2: 0.10258659, 3: 0.35184632, 4: 0.71072302, 5: 1.14547623, 6: 1.63538289,
    7: 2.16734991, 8: 2.73263679, 9: 3.32511284, 10: 3.94029914, 11: 4.57481308, 12: 5.22602949,
    13: 5.89186434, 14: 6.57063138, 15: 7.26094393, 16: 7.96164557, 17: 8.67176020, 18: 9.39045508,
    19: 10.11701306, 20: 10.85081139, 21: 11.59130521, 22: 12.33801458, 23: 13.09051419, 24: 13.84842503,
    25: 14.61140764, 26: 15.37915658, 27: 16.15139589, 28: 16.92787753, 29: 17.70836618, 30: 18.49266098,
}

# t_0.95(df): the value Student's t with df degrees of freedom is under with probability 0.95
# [r: NIST / Abramowitz & Stegun §26.7]. df 31 and beyond use the Cornish-Fisher expansion below.
T_LOWER_05 = {
    1: 6.31375151, 2: 2.91998558, 3: 2.35336343, 4: 2.13184679, 5: 2.01504837, 6: 1.94318028,
    7: 1.89457861, 8: 1.85954804, 9: 1.83311293, 10: 1.81246112, 11: 1.79588482, 12: 1.78228756,
    13: 1.77093340, 14: 1.76131014, 15: 1.75305036, 16: 1.74588368, 17: 1.73960673, 18: 1.73406361,
    19: 1.72913281, 20: 1.72471824, 21: 1.72074290, 22: 1.71714437, 23: 1.71387153, 24: 1.71088208,
    25: 1.70814076, 26: 1.70561792, 27: 1.70328845, 28: 1.70113093, 29: 1.69912703, 30: 1.69726089,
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


def as_int(value):
    """`value` when it is a count as JSON writes one (a non-negative int, never a bool), else None."""
    if isinstance(value, int) and not isinstance(value, bool) and value >= 0:
        return value
    return None


def dig(event, *keys):
    """`event[keys[0]][keys[1]]...` through objects only: None where a key is missing or a value is not an object."""
    for key in keys:
        if not isinstance(event, dict):
            return None
        event = event.get(key)
    return event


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
        """Fold one ledger event in, skipping failed or unusable evaluation records (R4)."""
        kind = event.get("event")
        if kind == "true_eval":
            if event.get("usable", True) and event.get("exit", 0) == 0:
                self.add_true_eval(event["hash"], event.get("score"), event.get("seconds", 0.0))
        elif kind == "yardstick_eval":
            if event.get("usable", True) and event.get("exit", 0) == 0:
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
        eval_pos = [s for s in state.eval_seconds.get(hash_, ()) if isinstance(s, (int, float)) and not isinstance(s, bool) and s > 0.0]
        yard_pos = [s for s in seconds if isinstance(s, (int, float)) and not isinstance(s, bool) and s > 0.0]
        if eval_pos and yard_pos:
            durations.setdefault(yid, []).append((statistics.median(eval_pos), statistics.median(yard_pos)))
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

RESUME_PROMPT = ("The last run stopped at slip_limit: twice in a row your tool calls could not be used. Go on with the "
                 "task from where you were, one well-formed tool call a turn (read, list, grep, edit, shell, tell), and "
                 "keep reporting TARGET, YARDSTICK and CANDIDATE with `tell`.")


class WorkerPhase(Enum):
    """Explicit lifecycle phase of a fleet worker so running, waiting-to-resume, and retired states cannot overlap (R40)."""

    RUNNING = "running"
    RESUME_PENDING = "resume_pending"
    RETIRED = "retired"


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
    log: str = ""
    target: str | None = None
    targets: list = field(default_factory=list)
    yardsticks: list = field(default_factory=list)
    candidates: int = 0
    read: int = 0
    last_heard: float = 0.0
    briefed: tuple = ()
    phase: WorkerPhase = WorkerPhase.RUNNING
    kv_tokens: int | None = None
    result: dict | None = None
    log_read: int = 0
    resumes: int = 0
    resume_session: str | None = None
    deferred: bool = False

    @property
    def retired(self):
        return self.phase is WorkerPhase.RETIRED

    @property
    def resume_pending(self):
        return self.phase is WorkerPhase.RESUME_PENDING

    def retire(self):
        self.phase = WorkerPhase.RETIRED
        self.resume_session = None
        self.deferred = False

    def queue_resume(self, session):
        self.phase = WorkerPhase.RESUME_PENDING
        self.resume_session = session

    def mark_resumed(self):
        self.phase = WorkerPhase.RUNNING
        self.resume_session = None
        self.deferred = False


@dataclass
class SpawnRequest:
    """A spawn asked for: run at once when the KV budget admits it, else kept for a later tick."""

    role: str = "discovery"
    targets: tuple = ()
    patches: tuple = ()
    from_hashes: tuple = ()
    hint: str = ""
    combine: bool = False
    deferred: bool = False
    started_worker: Worker | None = None

    @property
    def label(self):
        """What a refusal names as the pending target: the hint, else the first target, else the role."""
        return self.hint or (self.targets[0] if self.targets else self.role)


@dataclass(frozen=True)
class Admission:
    """A spawn's verdict: whether it may start now, the tokens the running workers hold, and a refusal's name."""

    admitted: bool
    active_kv_tokens: int
    reason: str | None = None


class KvAdmissionBudget:
    """Admission over the server's KV memory pool. A burst of sessions whose prefixes no longer fit together evicts
    and re-reads more than the concurrency saves (Bursts That Outlast Themselves, Nov 2026), so a worker may start only
    while the latest prompt count of every running worker, plus what the newcomer will hold, stays within `limit`
    tokens. `limit` 0 turns it off, and a fleet with nothing running is always admitted: one huge session never
    deadlocks the fleet."""

    def __init__(self, limit=0, initial_estimate=INITIAL_KV_ESTIMATE):
        self.limit, self.initial_estimate = limit, initial_estimate

    def demand_of(self, kv_tokens):
        """What a worker is counted at: its latest prompt count, else the estimate for one that has not reported."""
        return self.initial_estimate if kv_tokens is None else kv_tokens

    def active_kv_tokens(self, demands):
        """The tokens the running workers hold: `demands` each one's latest prompt count, None for one not yet
        reported (counted at the estimate)."""
        return sum(self.demand_of(demand) for demand in demands)

    def admit(self, demands, incoming=None):
        """May a worker start now? Always when the limit is off or nothing runs; else only while the active tokens
        plus the newcomer's demand do not overrun the limit: `incoming` is a resumed session's latest count, None for
        a new worker. A refusal is named `kv_admission_deferred`."""
        active = self.active_kv_tokens(demands)
        if self.limit <= 0 or not demands:
            return Admission(True, active)
        if active + self.demand_of(incoming) > self.limit:
            return Admission(False, active, "kv_admission_deferred")
        return Admission(True, active)


class ExitClass(Enum):
    """What a `tongs run` worker's exit means to the fleet."""

    OK = "ok"
    COMPLETED_WITH_REFUSALS = "completed_with_refusals"
    RESUME = "resume"
    TURN_LIMITED = "turn_limited"
    INCOMPLETE = "incomplete"
    FAILED = "failed"


@dataclass(frozen=True)
class WorkerExit:
    """A worker's exit, classified: the class, the code, and what the `result` object said."""

    cls: ExitClass
    code: int
    stop: str | None
    session: str | None
    refusals: int | None


def prompt_tokens_of(event):
    """The prompt count a `--json` line carries: `usage.prompt` of a `turn_ended` (that request's own count, what the
    session holds of the KV pool) or `tokens.prompt` of a `result` (the run's sum, read only when no turn was seen);
    None for any other line and when the counts were not reported."""
    kind = event.get("event")
    if kind == "turn_ended":
        return as_int(dig(event, "usage", "prompt"))
    if kind == "result":
        return as_int(dig(event, "tokens", "prompt"))
    return None


def classify_worker_exit(code, result=None, resumes=0):
    """What a worker's exit means, from the live multi-worker audit. 0 is `ok`. 80 is `completed_with_refusals` when
    the model ended its turn: the answer is whole and the edits stand, only a call was refused (`refusals` is the
    count the result reports); the exit is given for a whole answer alone, so it counts without a result too. 79 at
    `slip_limit` with a saved session is `resume` while the worker has resumes left (`resumes` is how many it had, the
    limit `MAX_SLIP_RESUMES`), else `incomplete`: never a second. 79 at `turn_limit` is `turn_limited`, not resumed:
    the bound is the orchestrator's `--max-turns`, so a resumed run would stop the same way. Any other 79 is
    `incomplete`; every other code `failed`. `result` is the run's `result` object, None when the log holds none."""
    stop, session = dig(result, "stop"), dig(result, "session") or None
    refusals = as_int(dig(result, "refusals", "total"))
    if code == EXIT_OK:
        cls = ExitClass.OK
    elif code == EXIT_REFUSED and stop in (None, "end_turn"):
        cls = ExitClass.COMPLETED_WITH_REFUSALS
    elif code == EXIT_INCOMPLETE and stop == "slip_limit" and session:
        cls = ExitClass.RESUME if resumes < MAX_SLIP_RESUMES else ExitClass.INCOMPLETE
    elif code == EXIT_INCOMPLETE and stop == "turn_limit":
        cls = ExitClass.TURN_LIMITED
    elif code == EXIT_INCOMPLETE:
        cls = ExitClass.INCOMPLETE
    else:
        cls = ExitClass.FAILED
    return WorkerExit(cls, code, stop, session, refusals)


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
        with open(log, "ab") as handle:
            return subprocess.Popen(cmd, cwd=cwd, stdin=subprocess.DEVNULL, stdout=handle, stderr=subprocess.STDOUT)

    def start_eval(self, cmd, cwd, log):
        with open(log, "ab") as handle:
            proc = subprocess.Popen(["sh", "-c", cmd], cwd=cwd, stdin=subprocess.DEVNULL, stdout=handle,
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


def read_lines(path, pos):
    """The whole lines of the file `path` from byte `pos`, and the offset after them: a last line not yet ended waits
    for the next read. `([], pos)` when the file is not there yet."""
    try:
        with open(path, "rb") as handle:
            handle.seek(pos)
            data = handle.read()
    except OSError:
        return [], pos
    cut = data.rfind(b"\n") + 1
    return data[:cut].decode("utf-8", "replace").splitlines(), pos + cut


class Coordinator:
    """The five actions of Table 5 over a fleet of `tongs run` workers, and the ledger of what it did."""

    def __init__(self, args, backend, out, clock=time.monotonic):
        self.args, self.backend, self.clock = args, backend, clock
        self.out = Path(out)
        self.ledger = Ledger(self.out / "ledger.jsonl")
        self.state = State()
        self.workers, self.pending, self.running = [], [], {}
        self.seen, self.confirmed, self.combined = set(), {}, set()
        self.eval_dirs, self.tried_yards = {}, set()
        self.pending_spawns = []
        self.kv = KvAdmissionBudget(getattr(args, "max_kv_tokens", 0),
                                    getattr(args, "initial_kv_estimate", INITIAL_KV_ESTIMATE))
        self.kv_deferrals = 0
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

    def poll_evals(self, run_yards=True):
        """Take the true evaluations that finished, write them to the ledger, confirm gains, re-test every yardstick
        (skipping new yardstick subprocesses during shutdown when `run_yards=False`)."""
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
            self.retest(run_yards=run_yards)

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

    def retest(self, run_yards=True):
        """The noise and every yardstick's verdict after each true evaluation; a yardstick the fleet has not yet run on
        a truly evaluated snapshot is run there (once per `(hash, yid)` even if it fails), so every yardstick shares
        the pooled evaluations. During shutdown (`run_yards=False`), verdicts are recomputed without launching commands."""
        if run_yards:
            for yid, yard in list(self.state.yards.items()):
                for hash_ in list(self.state.evals):
                    if (hash_, yid) in self.state.yard_scores or (hash_, yid) in self.tried_yards or hash_ not in self.eval_dirs:
                        continue
                    self.tried_yards.add((hash_, yid))
                    job = self.backend.start_eval(yard["cmd"], self.eval_dirs[hash_],
                                                  self.out / "evals" / f"{hash_}-{yid}.yard.log")
                    score, seconds, code = self.backend.wait(job)
                    usable = usable_score(score) and code == 0
                    if usable:
                        self.state.add_yard_eval(hash_, yid, score, seconds)
                    self.ledger.append({"event": "yardstick_eval", "hash": hash_, "yardstick": yid, "score": score,
                                        "seconds": seconds, "exit": code, "usable": usable})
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

    def request_spawn(self, role="discovery", targets=(), patches=(), from_hashes=(), hint="", combine=False):
        """Action 1, through the KV budget: a worker in a worktree of its own starts now when the server's pool has
        room, else the request waits for a tick on which a finished worker has freed its tokens. With patches, action 4
        too: the worktree starts from them; `combine` makes it action 5's worker. Returns the worker when it started
        now, None when it waits."""
        request = SpawnRequest(role, tuple(targets), tuple(patches), tuple(from_hashes), hint, combine)
        self.pending_spawns.append(request)
        self.admit_waiting()
        return request.started_worker

    def admit_waiting(self):
        """The resumes first (their session is warm, and a server's prefix cache will not hold it for long), then the
        spawns in order: each the budget admits now starts. A refusal ends the round: the next newcomer is estimated
        the same, so it would be refused too."""
        for w in self.workers:
            if w.resume_pending:
                self.admit_resume(w)
        if any(w.resume_pending for w in self.workers):
            return
        while self.pending_spawns:
            request = self.pending_spawns[0]
            verdict = self.kv.admit([w.kv_tokens for w in self.live()])
            if not verdict.admitted:
                self.note_deferral(request, request.label, self.kv.initial_estimate, verdict)
                return
            self.pending_spawns.pop(0)
            self.start(request)

    def note_deferral(self, pending, label, estimate, verdict):
        """Ledger a refused admission once a wait, not once a tick: `pending.deferred` says whether this wait was
        already written. The event holds the pool as it was at the first refusal."""
        if pending.deferred:
            return
        pending.deferred = True
        self.kv_deferrals += 1
        self.ledger.append({"event": "kv_admission_deferred", "active_kv_tokens": verdict.active_kv_tokens,
                            "limit": self.kv.limit, "pending_target": label, "estimate": estimate})
        print(f"discover: kv_admission_deferred {label} (active {verdict.active_kv_tokens} + {estimate} > "
              f"{self.kv.limit} tokens)", flush=True)

    def start(self, request):
        """Run a spawn the budget admitted: a worktree of its own, the brief as its prompt, and the ledger's actions."""
        self.next_id += 1
        wid = f"w{self.next_id}"
        worktree = str(self.out / "worktrees" / wid)
        self.backend.worktree_add(worktree, getattr(self.args, "commit", "HEAD"))
        applied = [self.backend.apply(worktree, patch) for patch in request.patches]
        inbox, outbox = str(self.out / "mail" / f"{wid}.inbox"), str(self.out / "mail" / f"{wid}.outbox")
        state_dir = str(self.out / "state" / wid)
        os.makedirs(state_dir, exist_ok=True)
        log = str(self.out / "workers" / f"{wid}.log")
        prompt = self.brief_of(wid, request.role, request.targets, request.hint)
        proc = self.backend.launch(self.worker_command(prompt, worktree, inbox, outbox, state_dir), worktree, log)
        self.workers.append(Worker(wid, request.role, worktree, inbox, outbox, proc, self.next_id, self.clock(), log,
                                   targets=list(request.targets), last_heard=self.clock()))
        self.action("spawn", wid, detail={"role": request.role, "targets": list(request.targets), "hint": request.hint})
        if request.patches:
            self.action("transfer", wid, detail={"from": [h[:12] for h in request.from_hashes], "applied": applied,
                                                 "targets": list(request.targets)})
        if request.combine:
            self.workers[-1].targets.append(request.hint)
            self.action("combine", wid, detail={"targets": list(request.targets),
                                                "hashes": [h[:12] for h in request.from_hashes]})
        request.started_worker = self.workers[-1]
        return self.workers[-1]

    def brief_of(self, wid, role, targets, hint):
        """A worker's prompt: the brief, with what its role adds."""
        extra_hint, extra = "", f"\nTake a target no worker covers: {hint}." if hint else ""
        if role == "combine":
            extra = ("\nThe worktree already holds the confirmed gains of targets " + ", ".join(targets)
                     + "; keep both, reconcile them where they overlap, and report candidates against their yardsticks.")
        return WORKER_BRIEF.format(wid=wid, role=role, true_eval=self.args.true_eval, sender=ORCHESTRATOR,
                                   extra_hint=extra_hint, extra=extra)

    def worker_command(self, prompt, worktree, inbox, outbox, state_dir, session=None):
        """The `tongs run` of a worker. `--json-deltas off`: a finished block of text a line, not a piece, so a long
        run's log is thousands of lines shorter. `--no-skills` unless `--with-skills`: a stray skill folder would
        shift the system prompt, and with it the prefix of every worker. `--session`: the run goes on in a saved one."""
        args = self.args
        cmd = [args.tongs, "run", prompt, "--mode", "all", "--json", "--json-deltas", "off", "--work", worktree,
               "--inbox", inbox, "--outbox", outbox, "--state-dir", state_dir, "--max-turns", str(args.max_turns)]
        if session:
            cmd += ["--session", session]
        if not getattr(args, "with_skills", False):
            cmd += ["--no-skills"]
        for flag, value in (("--config", args.config), ("--endpoint", args.endpoint), ("--model", args.model)):
            if value:
                cmd += [flag, value]
        return cmd

    def watch(self, w=None):
        """Read the `--json` lines a worker wrote since last time (every worker not retired when `w` is None): a
        `turn_ended` gives its latest prompt count, what its session holds of the server's KV pool, and a `result` how
        its run ended. The lines that are not JSON (a refusal's line on stderr) are skipped."""
        for worker in self.workers if w is None else (w,):
            if worker.retired or not worker.log:
                continue
            lines, worker.log_read = read_lines(worker.log, worker.log_read)
            for line in lines:
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                if not isinstance(event, dict):
                    continue
                prompt = prompt_tokens_of(event)
                if event.get("event") == "turn_ended":
                    if prompt is not None:
                        worker.kv_tokens = prompt
                elif event.get("event") == "result":
                    worker.result = event
                    if worker.kv_tokens is None:
                        worker.kv_tokens = prompt

    def settle(self, w):
        """A worker whose process ended. The exit is classified from its `result`: at `slip_limit` with a saved
        session the worker is resumed once in that session, through the KV budget with its warm prefix as its demand;
        anything else retires it. Returns whether it was, so it is replaced."""
        self.watch(w)
        outcome = classify_worker_exit(w.proc.poll(), w.result, w.resumes)
        if outcome.cls is ExitClass.RESUME:
            w.queue_resume(outcome.session)
            self.admit_resume(w)
            return False
        w.retire()
        self.action("exit", w.id, f"exit {outcome.code} {outcome.cls.value}", target=w.target,
                    detail={"stop": outcome.stop, "session": outcome.session, "refusals": outcome.refusals,
                            "resumes": w.resumes, "kv_tokens": w.kv_tokens})
        return True

    def admit_resume(self, w):
        """Start a worker again in its saved session when the budget admits it; else it waits, `RESUME_PENDING`, for
        the next tick. Its demand is its latest prompt count: the prefix the resumed run sends again."""
        verdict = self.kv.admit([o.kv_tokens for o in self.live() if o is not w], w.kv_tokens)
        if not verdict.admitted:
            self.note_deferral(w, w.target or w.id, self.kv.demand_of(w.kv_tokens), verdict)
            return
        self.relaunch(w)

    def relaunch(self, w):
        """The one resume: the same worktree, mail, state and log, the prompt a correction that names the stop, so the
        request carries the warm prefix of the session."""
        session = w.resume_session
        state_dir = str(self.out / "state" / w.id)
        cmd = self.worker_command(RESUME_PROMPT, w.worktree, w.inbox, w.outbox, state_dir, session=session)
        w.proc = self.backend.launch(cmd, w.worktree, w.log)
        w.resumes, w.started, w.result = w.resumes + 1, self.clock(), None
        w.mark_resumed()
        self.action("resume", w.id, "exit 79 slip_limit", target=w.target,
                    detail={"session": session, "resumes": w.resumes, "kv_tokens": w.kv_tokens})

    def terminate(self, worker, reason):
        """Action 1: stop a worker; its worktree goes with the fleet's at exit."""
        worker.retire()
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
            if w.retired or w.resume_pending or w.proc.poll() is None:
                continue
            if self.settle(w):
                replaced += 1
        if replaced:
            self.request_spawn(hint=self.uncovered_hint())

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
            self.request_spawn(role="combine", targets=[a, b], hint=name,
                               patches=[self.confirmed[a]["patch"], self.confirmed[b]["patch"]],
                               from_hashes=[self.confirmed[a]["hash"], self.confirmed[b]["hash"]], combine=True)
            return

    def tick(self):
        self.collect()
        self.watch()
        self.poll_evals()
        self.reap_and_spawn()
        self.admit_waiting()
        self.allocate_by_progress()
        self.brief()
        self.combine()

    def drain(self):
        """Final shutdown pass: fold completed worker mail, logs, and evaluations without spawning or launching (R40)."""
        self.collect()
        self.watch()
        self.poll_evals(run_yards=False)

    def summary(self):
        noise = self.last_noise or NoiseFloor("unmeasured", None, MIN_SEPARATION, 0, 0, 0.0)
        return {"budget_seconds": self.args.budget, "elapsed_seconds": round(self.clock() - self.started, 3),
                "min_states": self.min_states, "alpha": self.args.alpha, "tau_min": self.args.tau_min,
                "noise": noise.as_dict(), "base": {"hash": self.base_hash, "score": self.base_f},
                "yardsticks": {y: v.as_dict() for y, v in self.state.fidelity.items()},
                "confirmed_gains": {t: c["hash"] for t, c in self.confirmed.items()},
                "leaderboard": leaderboard(self.state),
                "kv": {"limit": self.kv.limit, "initial_estimate": self.kv.initial_estimate,
                       "active_kv_tokens": self.kv.active_kv_tokens([w.kv_tokens for w in self.live()]),
                       "pending_spawns": len(self.pending_spawns), "deferrals": self.kv_deferrals},
                "workers": [{"id": w.id, "role": w.role, "target": w.target, "candidates": w.candidates,
                             "kv_tokens": w.kv_tokens, "resumes": w.resumes, "stop": dig(w.result, "stop")}
                            for w in self.workers],
                "actions": self.action_counts, "pending_evals": len(self.pending), "running_evals": len(self.running)}

    def finish(self):
        """Stop the fleet and its evaluations, drop the worktrees, write `summary.json` (the state as it was just
        before the stop: the pool as the last workers held it, not an empty fleet)."""
        summary = self.summary()
        for w in self.live():
            w.retire()
            try:
                w.proc.terminate()
            except OSError:
                pass
        for job, _ in self.running.values():
            self.backend.stop(job)
        for w in self.workers:
            self.backend.worktree_remove(w.worktree)
        (self.out / "summary.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n",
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
            coordinator.request_spawn()
        while not stopping and coordinator.clock() - coordinator.started < args.budget:
            coordinator.tick()
            time.sleep(args.poll_seconds)
    finally:
        coordinator.drain()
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
    expect(abs(t_lower_05(30) - 1.69726089) < 1e-12 and abs(t_lower_05(31) - 1.6955) < 1e-3,
           "Cornish-Fisher continues the table")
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
                                  stall_seconds=1000.0, alpha=ALPHA, tau_min=TAU_MIN, max_turns=50, commit="HEAD",
                                  max_kv_tokens=0, initial_kv_estimate=INITIAL_KV_ESTIMATE, with_skills=False)
        now, backend = [0.0], MockBackend()
        fleet = Coordinator(args, backend, out, clock=lambda: now[0])
        fleet.queue_base()
        first, second = fleet.request_spawn(), fleet.request_spawn()
        launches = [c for c in backend.calls if c[0] == "launch"]
        expect(len(launches) == 2 and launches[0][1][:3] == ["tongs", "run", launches[0][1][2]]
               and "--inbox" in launches[0][1] and "--outbox" in launches[0][1] and "--json" in launches[0][1]
               and "TARGET <id> <kind> <w_T>" in launches[0][1][2], f"workers run under tongs run: {launches[0][1][:3]}")
        command = launches[0][1]
        expect(command[command.index("--json-deltas") + 1] == "off" and "--no-skills" in command
               and "--session" not in command, f"a worker's command keeps its log short and its prefix fixed: {command}")
        args.with_skills = True
        opt_in = fleet.worker_command("go", first.worktree, first.inbox, first.outbox, "st", session="s1")
        args.with_skills = False
        expect("--no-skills" not in opt_in and opt_in[opt_in.index("--session") + 1] == "s1" and opt_in[2] == "go"
               and opt_in[opt_in.index("--json-deltas") + 1] == "off" and "--max-turns" in opt_in,
               f"--with-skills leaves the skills on, --session goes on in a saved one: {opt_in}")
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


def log_event(worker, record=None, **fields):
    """What a worker's `tongs run --json` appends to its log."""
    payload = dict(record) if record is not None else {}
    payload.update(fields)
    with open(worker.log, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(payload) + "\n")


def test_kv_admission():
    kv = KvAdmissionBudget(100_000, 4096)
    empty = kv.admit([])
    expect(empty.admitted and empty.active_kv_tokens == 0 and empty.reason is None, "the first worker is always admitted")
    expect(KvAdmissionBudget(1).admit([], 10 ** 9).admitted, "nothing running: one huge session never deadlocks the fleet")
    first = kv.admit([None])
    expect(first.admitted and first.active_kv_tokens == 4096, "a worker that has not reported counts at the estimate")
    room = kv.admit([60_000], 30_000)
    expect(room.admitted and room.active_kv_tokens == 60_000, "under the limit: admitted")
    over = kv.admit([60_000, None], 40_000)
    expect(not over.admitted and over.active_kv_tokens == 64_096 and over.reason == "kv_admission_deferred",
           f"over the limit: deferred, {over}")
    expect(kv.admit([60_000, None], 35_904).admitted, "exactly at the limit is admitted")
    freed = kv.admit([30_000], 40_000)
    expect(freed.admitted, "a finished worker frees its tokens: the deferred worker is admitted")
    off = KvAdmissionBudget().admit([10 ** 9, 10 ** 9], 10 ** 9)
    expect(off.admitted and off.reason is None, "limit 0 turns the budget off")
    resumed = kv.admit([60_000, None], 35_904)
    expect(resumed.admitted and not kv.admit([60_000, None], 35_905).admitted,
           "a resumed session is counted at its warm prefix, to the token")


def test_worker_exit():
    ok = classify_worker_exit(EXIT_OK, {"stop": "end_turn", "session": "s1", "refusals": {"total": 0}})
    expect(ok.cls is ExitClass.OK and ok.stop == "end_turn" and ok.refusals == 0, "exit 0 is ok")
    expect(classify_worker_exit(EXIT_OK).cls is ExitClass.OK, "exit 0 without a result is ok")
    refused = classify_worker_exit(EXIT_REFUSED, {"stop": "end_turn", "session": "s1",
                                                  "refusals": {"needs_approval": 2, "rejected_before": 1, "total": 3}})
    expect(refused.cls is ExitClass.COMPLETED_WITH_REFUSALS and refused.refusals == 3 and refused.session == "s1",
           "exit 80 at end_turn is a completion, with its refusal count")
    bare = classify_worker_exit(EXIT_REFUSED)
    expect(bare.cls is ExitClass.COMPLETED_WITH_REFUSALS and bare.refusals is None,
           "exit 80 is given for a whole answer alone: it counts without a result")
    slip = {"stop": "slip_limit", "session": "s2", "code": EXIT_INCOMPLETE}
    first = classify_worker_exit(EXIT_INCOMPLETE, slip, resumes=0)
    expect(first.cls is ExitClass.RESUME and first.session == "s2", "slip_limit with a session is resumed")
    expect(classify_worker_exit(EXIT_INCOMPLETE, slip, resumes=1).cls is ExitClass.INCOMPLETE
           and classify_worker_exit(EXIT_INCOMPLETE, slip, resumes=MAX_SLIP_RESUMES).cls is ExitClass.INCOMPLETE,
           "never a second resume")
    for session in (None, ""):
        expect(classify_worker_exit(EXIT_INCOMPLETE, {"stop": "slip_limit", "session": session}).cls is ExitClass.INCOMPLETE,
               "slip_limit without a session cannot be resumed")
    turn = classify_worker_exit(EXIT_INCOMPLETE, {"stop": "turn_limit", "session": "s2"}, resumes=0)
    expect(turn.cls is ExitClass.TURN_LIMITED, "turn_limit is turn-limited: no slip auto-resume")
    for stop in ("repeat_limit", "length", "cancelled", "failed", "not_started"):
        expect(classify_worker_exit(EXIT_INCOMPLETE, {"stop": stop, "session": "s2"}).cls is ExitClass.INCOMPLETE,
               f"{stop} is incomplete")
    expect(classify_worker_exit(EXIT_INCOMPLETE).cls is ExitClass.INCOMPLETE, "79 without a result is incomplete")
    for code in (1, 64, 69, 75, 78, 81, 130, 143):
        expect(classify_worker_exit(code, {"stop": "end_turn"}).cls is ExitClass.FAILED, f"exit {code} failed")
    expect(prompt_tokens_of({"event": "turn_ended", "turn": 1, "usage": {"prompt": 1200, "cached": 1100, "completion": 12}}) == 1200
           and prompt_tokens_of({"event": "result", "tokens": {"prompt": 4800}}) == 4800
           and prompt_tokens_of({"event": "turn_ended", "usage": {"completion": 5}}) is None
           and prompt_tokens_of({"event": "turn_ended"}) is None
           and prompt_tokens_of({"event": "text_delta", "text": "x"}) is None
           and prompt_tokens_of({"event": "result", "tokens": {"prompt": True}}) is None,
           "the prompt count of a turn_ended or of a result, None when it was not reported")


def test_coordinator_kv_and_resume():
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "out"
        for part in ("mail", "state", "workers", "evals", "worktrees", "snapshots"):
            (out / part).mkdir(parents=True)
        path = os.path.join(tmp, "log")
        expect(read_lines(path, 0) == ([], 0), "a log not yet written reads empty")
        with open(path, "wb") as handle:
            handle.write(b"a\nb\npar")
        lines, pos = read_lines(path, 0)
        expect(lines == ["a", "b"] and pos == 4, f"the whole lines and the offset after them: {lines} {pos}")
        with open(path, "ab") as handle:
            handle.write(b"tial\n")
        expect(read_lines(path, pos) == (["partial"], 12), "a line not yet ended waits for the next read")

        args = argparse.Namespace(work=tmp, true_eval="cat score.txt", workers=3, budget=600, tongs="tongs", config=None,
                                  endpoint=None, model=None, case_study=False, max_concurrent_evals=1, stall_seconds=1000.0,
                                  alpha=ALPHA, tau_min=TAU_MIN, max_turns=50, commit="HEAD", max_kv_tokens=15_000,
                                  initial_kv_estimate=4096, with_skills=False)
        now, backend = [0.0], MockBackend()
        fleet = Coordinator(args, backend, out, clock=lambda: now[0])

        # 1. Under the budget the fleet fills; a fourth worker waits, written once.
        for _ in range(3):
            fleet.request_spawn()
        first, second, third = fleet.live()
        expect(len(fleet.live()) == 3 and fleet.kv.active_kv_tokens([w.kv_tokens for w in fleet.live()]) == 12_288,
               "three workers, each counted at the estimate until its first turn reports")
        fleet.request_spawn()
        deferred = [e for e in fleet.ledger.events() if e["event"] == "kv_admission_deferred"]
        expect(len(fleet.live()) == 3 and len(fleet.pending_spawns) == 1 and len(deferred) == 1
               and deferred[0]["active_kv_tokens"] == 12_288 and deferred[0]["limit"] == 15_000
               and deferred[0]["pending_target"] == "discovery" and deferred[0]["estimate"] == 4096,
               f"the fourth waits for the pool: {deferred}")
        fleet.tick()
        expect(len([e for e in fleet.ledger.events() if e["event"] == "kv_admission_deferred"]) == 1,
               "a wait still refused is written once, not once a tick")

        # 2. A turn reports its prompt; a finished worker frees its tokens and the waiting one runs.
        log_event(first, event="turn_ended", turn=1, usage={"prompt": 6000, "cached": 5900, "completion": 12})
        with open(first.log, "a", encoding="utf-8") as handle:
            handle.write("tongs: needs_approval: a call would ask\n")
        fleet.tick()
        expect(first.kv_tokens == 6000 and len(fleet.pending_spawns) == 1, "the latest prompt count is read; still no room")
        second.proc.code = EXIT_OK
        log_event(second, event="result", stop="end_turn", code=EXIT_OK, session="s2", refusals={"total": 0},
                  tokens={"prompt": 3000})
        fleet.tick()
        expect(second.retired and len(fleet.live()) == 3 and fleet.workers[-1].id == "w4" and len(fleet.pending_spawns) == 1,
               f"a finished worker is replaced by the one that waited: {[w.id for w in fleet.live()]}")

        # 3. slip_limit with a saved session: one resume in that session, through the budget with its warm prefix.
        third.proc.code = EXIT_INCOMPLETE
        log_event(third, event="result", stop="slip_limit", code=EXIT_INCOMPLETE, session="sess-3", refusals={"total": 0},
                  tokens={"prompt": 3000})
        fleet.tick()
        relaunched = [c[1] for c in backend.calls if c[0] == "launch"][-1]
        resumed = [e for e in fleet.ledger.events() if e.get("action") == "resume"]
        expect(third.resumes == 1 and not third.retired and third.kv_tokens == 3000 and relaunched[2] == RESUME_PROMPT
               and relaunched[relaunched.index("--session") + 1] == "sess-3" and "slip_limit" in relaunched[2]
               and relaunched[relaunched.index("--work") + 1] == third.worktree,
               f"resumed in its session, its worktree and a correction naming the stop: {relaunched[:4]}")
        expect(len(resumed) == 1 and resumed[0]["detail"] == {"session": "sess-3", "resumes": 1, "kv_tokens": 3000},
               f"the resume is ledgered: {resumed}")
        third.proc.code = EXIT_INCOMPLETE
        log_event(third, event="result", stop="slip_limit", code=EXIT_INCOMPLETE, session="sess-3", tokens={"prompt": 3200})
        fleet.tick()
        expect(third.retired and third.resumes == 1
               and len([c for c in backend.calls if c[0] == "launch" and "--session" in c[1]]) == 1,
               "a second slip_limit stops the worker: never a second resume")

        # 4. Exit 80 at end_turn: a completion with its refusals, replaced like any finished worker.
        first.proc.code = EXIT_REFUSED
        log_event(first, event="result", stop="end_turn", code=EXIT_REFUSED, session="s1",
                  refusals={"needs_approval": 2, "rejected_before": 1, "total": 3})
        fleet.tick()
        exits = {e["worker"]: e for e in fleet.ledger.events() if e.get("action") == "exit"}
        expect(first.retired and exits["w1"]["reason"] == "exit 80 completed_with_refusals"
               and exits["w1"]["detail"]["refusals"] == 3 and exits["w2"]["reason"] == "exit 0 ok"
               and exits["w3"]["reason"] == "exit 79 incomplete" and exits["w3"]["detail"]["resumes"] == 1,
               f"the exits as classified: {exits}")
        deferred = [e for e in fleet.ledger.events() if e["event"] == "kv_admission_deferred"]
        expect([e["pending_target"] for e in deferred] == ["discovery", "t1 (taken: none)", "t1 (taken: none)", "t1 (taken: none)"]
               and fleet.action_counts["spawn"] == 6, f"each wait is written once: {deferred}")
        fleet.finish()
        summary = json.loads((out / "summary.json").read_text(encoding="utf-8"))
        expect(summary["kv"] == {"limit": 15_000, "initial_estimate": 4096, "active_kv_tokens": 12_288,
                                 "pending_spawns": 1, "deferrals": 4}
               and [w["resumes"] for w in summary["workers"] if w["id"] == "w3"] == [1],
               f"summary.json holds the pool and the resumes: {summary['kv']}")


def test_replay_and_shutdown_guards():
    with tempfile.TemporaryDirectory() as tmp:
        ledger_path = Path(tmp) / "ledger.jsonl"
        ledger = Ledger(ledger_path)
        ledger.append({"event": "target", "id": "t1", "kind": "reduced_inputs", "w_T": 0.5, "desc": "hot", "worker": "w1", "ceiling": 2.0})
        ledger.append({"event": "yardstick", "id": "y1", "kind": "reduced_inputs", "cmd": "cat y", "target": "t1", "worker": "w1"})
        # Usable record with omitted/zero seconds must not crash replay SpeedRatio.
        ledger.append({"event": "true_eval", "hash": "h1", "score": 2.0, "seconds": 0.0, "exit": 0, "usable": True})
        ledger.append({"event": "yardstick_eval", "hash": "h1", "yardstick": "y1", "score": 2.0, "exit": 0, "usable": True})
        # Failed record carrying a numeric score must NOT be pooled during replay (R4).
        ledger.append({"event": "true_eval", "hash": "h2", "score": 99.0, "seconds": 1.0, "exit": 1, "usable": False})
        ledger.append({"event": "yardstick_eval", "hash": "h2", "yardstick": "y1", "score": 99.0, "seconds": 0.1, "exit": 1, "usable": False})
        report = replay(ledger_path)
        expect(report["leaderboard"]["winner"]["id"] == "h1" and len(report["leaderboard"]["board"]) == 1,
               f"failed true_eval must be excluded on replay: {report['leaderboard']}")
        expect(report["speed_ratios"] == {}, f"zero-duration records omit speed_ratio instead of crashing: {report['speed_ratios']}")

        # Queued second request_spawn behind an already-deferred spawn returns None (never an older worker),
        # and drain() folds completed state without spawning replacements.
        out = Path(tmp) / "out"
        for part in ("mail", "state", "workers", "evals", "worktrees", "snapshots"):
            (out / part).mkdir(parents=True)
        args = argparse.Namespace(work=tmp, true_eval="cat score.txt", workers=1, budget=60, tongs="tongs", config=None,
                                  endpoint=None, model=None, case_study=False, max_concurrent_evals=1, stall_seconds=1000.0,
                                  alpha=ALPHA, tau_min=TAU_MIN, max_turns=50, commit="HEAD", max_kv_tokens=5000,
                                  initial_kv_estimate=4096, with_skills=False)
        fleet = Coordinator(args, MockBackend(), out, clock=lambda: 0.0)
        w1 = fleet.request_spawn()
        expect(w1 is not None and w1.id == "w1", "first worker admitted")
        w2 = fleet.request_spawn(hint="second")
        w3 = fleet.request_spawn(hint="third")
        expect(w2 is None and w3 is None and len(fleet.pending_spawns) == 2,
               f"both queued spawns return None when waiting behind the KV limit: {w2}, {w3}")
        w1.proc.code = EXIT_OK
        log_event(w1, event="result", stop="end_turn", code=EXIT_OK, session="s1", refusals={"total": 0}, tokens={"prompt": 1000})
        fleet.drain()
        expect(len(fleet.workers) == 1 and w1.result is not None and w1.kv_tokens == 1000,
               "drain() reads logs without spawning new workers during shutdown")
        fleet.finish()


def run_self_tests():
    tests = (test_noise_floor, test_tau_and_permutation, test_drift_lifecycle, test_amdahl, test_lcb_winner,
             test_ledger_roundtrip, test_coordinator, test_kv_admission, test_worker_exit,
             test_coordinator_kv_and_resume, test_replay_and_shutdown_guards)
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
    run.add_argument("--max-turns", type=int, default=DEFAULT_MAX_TURNS)
    run.add_argument("--stall-seconds", type=float, default=DEFAULT_STALL_SECONDS, help="a worker silent this long is terminated and replaced")
    run.add_argument("--poll-seconds", type=float, default=DEFAULT_POLL_SECONDS)
    run.add_argument("--alpha", type=float, default=ALPHA)
    run.add_argument("--tau-min", type=float, default=TAU_MIN)
    run.add_argument("--max-kv-tokens", type=int, default=0,
                     help="admit a worker only while the running workers' latest prompt tokens plus a newcomer's "
                          "estimate stay within N (0: off); a refused spawn waits as kv_admission_deferred")
    run.add_argument("--initial-kv-estimate", type=int, default=INITIAL_KV_ESTIMATE,
                     help="the tokens a worker counts at until its first turn reports its prompt")
    run.add_argument("--with-skills", action="store_true",
                     help="let the workers load Agent Skills (off by default: a stray skill folder shifts the system prompt)")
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
        if args.max_kv_tokens < 0 or args.initial_kv_estimate < 1:
            ap.error("--max-kv-tokens must be 0 or more and --initial-kv-estimate at least 1")
        return cmd_run(args)
    if args.verb == "check":
        return cmd_check(args)
    ap.print_help()
    return 2


if __name__ == "__main__":
    sys.exit(main())
