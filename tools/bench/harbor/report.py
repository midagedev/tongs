#!/usr/bin/env python3
"""What a Harbor batch of the tongs arm says: the table of one batch, and one batch against another (README.md).

    python3 tools/bench/harbor/report.py JOBS_DIR [--tasks LIST] [--reference FILE:KEY] [--against OTHER_JOBS_DIR]
                                         [--void LIST] [--arm NAME] [--json] [--resamples N] [--seed N]
                                         [--require-complete]
    python3 tools/bench/harbor/report.py --self-test

JOBS_DIR is a Harbor job folder (it holds `config.json`, `result.json` and one folder a trial), or the batch folder
`launch.sh` makes around it: then the job is `JOBS_DIR/<its name>-<arm>`, the arm `tongs` unless `--arm` names another.

What is read, and nothing else: the job's `config.json` (`job_name`, `n_samples`, `datasets[].task_names`) and
`result.json` (`n_total_trials`, `finished_at`); each trial's `result.json` (`task_name`, `verifier_result.rewards.reward`,
`reward_valid`, `exception_info.exception_type`, `agent_execution.started_at` and `finished_at`, `agent_info.version`,
`agent_result.n_input_tokens`, `n_cache_tokens`, `n_output_tokens`, `model_usage`, and the adapter's
`agent_result.metadata`: `exit`, `atif`); and each trial's `agent/trajectory.json` (`schema_version`, `steps`,
each step's `step_id`, `llm_call_count` and `tool_calls[].arguments`). Nothing is written, nothing is run, and no network is touched. A file is read only
when it is a regular file of at most 64 MiB and no symbolic link, and a trial folder or its `agent/` that is a link is
not entered: a link or an odd file is reported as unreadable, by what it is. A
trajectory and every text field are a model's output: they are counted, never followed, and a name that goes into a
table is cut and has its `|` and line ends replaced.

- An attempt is scored when its result holds a reward and `reward_valid` is not false. It passed when the reward is 1.
  An attempt that raised (the agent time limit, say) is still scored when Harbor graded what was left: the exception
  class and the score are counted separately.
- The pass rate is passes over scored attempts. Its 95 % interval is a percentile bootstrap over tasks: tasks are drawn
  with replacement and each drawn task brings all its attempts. The resamples and the seed are printed.
- `--reference FILE:KEY` reads `{task: {scored, passed, median_agent_s}}`, the board's figures `dev25.json` keeps under
  `board`. It is another model build on another server: a reference beside our rows, not an arm, so it gets no interval
  and no test.
- `--against OTHER` pairs two batches by task, on the tasks both hold: the difference in pass rate with a paired
  bootstrap over tasks, an exact two-sided sign test over the tasks whose pass share differs, and the same for each
  task's median model calls, completion tokens and agent seconds. A tie is counted as a tie and is in no test.
- Model calls are the sum of the trajectory's `llm_call_count`, for every trial: the answers the journal holds. A request
  cut off before its answer is not among them, and a trial without a valid trajectory has no count.
- A task's medians are over every attempt that has a result and the field, scored or not.
- A trial whose tool calls name an address of the benchmark's own sites or repositories is listed as a lookup. That is a
  reason to read the trial, not a verdict: the pattern sees what was asked for, not what came back, and not a copy under
  another name. Only `--void LIST` (trial names, as `--tasks` takes them) changes a count: a voided pass counts as
  failed, and the passes as the batch ran are printed beside the passes counted.
- `--tasks LIST` keeps the named tasks only: names in one argument, or `@FILE:KEY` as `launch.sh` takes it.
- A batch with fewer results than its config asks for is reported as partial, with the tasks that are short. A field a
  file does not hold is reported as absent and is in no sum.

Exit 0 with a report, 1 with `--require-complete` on a partial batch or on a failed self-test, 2 on misuse or a folder
that is not a job. Python 3.8 or newer, standard library only.
"""

import argparse
import contextlib
import datetime
import io
import json
import math
import os
import random
import re
import stat
import statistics
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
# PIN(2026-12-16): design values [d], not chosen from a measurement; the seed is the day the tool was written.
RESAMPLES = 10000
SEED = 20261216
CELL_MAX = 80
ADDRESS_MAX = 300
# PIN(2026-12-16): design value [d]; the largest trajectory read so far was under 1 MiB [m: nine trials, 2026-12-16].
READ_MAX = 64 * 1024 * 1024
# PIN(2026-12-17): the names are those of the lookups found in two batches of 261 trials [m: their tool calls and what each
# returned]; the benchmark's canary text and a calendar's product name hold the benchmark's name and are no address
TOKEN = re.compile(r"[^\s\"'`\\<>]+")
OWN_ADDRESS = re.compile(r"(?:laude-institute|harbor-framework)/|(?:repo|org|user):(?:laude-institute|harbor-framework)(?![\w-])"
                         r"|(?<![\w-])(?:tbench\.ai|harborframework\.com)(?![\w-])", re.IGNORECASE)
NAME_IN_URL = re.compile(r"terminal-?bench|laude-institute|harbor-?framework", re.IGNORECASE)
METRICS = (("model_calls", "model calls"), ("completion", "completion tokens"), ("agent_s", "agent seconds"))


class Misuse(Exception):
    pass


# ---- reading -----------------------------------------------------------------------------------------------------------

def read_bytes(path, limit):
    """(bytes, None), or (None, why). The file is opened only when it is a regular file of at most `limit` bytes that is
    not a symbolic link: a trial folder holds what a task container wrote."""
    try:
        if not stat.S_ISREG(os.lstat(path).st_mode):
            return None, "unreadable: a symbolic link" if os.path.islink(path) else "unreadable: not a regular file"
        fd = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0))
    except FileNotFoundError:
        return None, "absent"
    except OSError as exc:
        return None, f"unreadable: {type(exc).__name__}"
    try:
        with os.fdopen(fd, "rb") as file:
            if not stat.S_ISREG(os.fstat(file.fileno()).st_mode):
                return None, "unreadable: not a regular file"
            data = file.read(limit + 1)
    except OSError as exc:
        return None, f"unreadable: {type(exc).__name__}"
    if len(data) > limit:
        return None, f"unreadable: larger than {limit} bytes"
    return data, None


def load_json(path, limit=READ_MAX):
    """(object, None), or (None, why): `absent`, `unreadable: ...` or `not JSON: ...`."""
    data, why = read_bytes(path, limit)
    if why:
        return None, why
    try:
        return json.loads(data.decode("utf-8", errors="replace")), None
    except (ValueError, RecursionError) as exc:
        return None, f"not JSON: {type(exc).__name__}"


def get(obj, *keys):
    for key in keys:
        if not isinstance(obj, dict):
            return None
        obj = obj.get(key)
    return obj


def number(value):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    # WHY: no count or time here is near 2^63, an infinity and a NaN fail the comparison, and a longer integer ends the arithmetic
    return value if -(2 ** 63) < value < 2 ** 63 else None


def seconds_between(start, end):
    try:
        a = datetime.datetime.fromisoformat(str(start).replace("Z", "+00:00"))
        b = datetime.datetime.fromisoformat(str(end).replace("Z", "+00:00"))
        return (b - a).total_seconds()
    except (ValueError, TypeError):
        return None


def read_list(spec, flag="--tasks", what="task"):
    """Task names: names in one argument, or `@FILE:KEY` (beside this script unless the path is absolute)."""
    if not spec.startswith("@"):
        names = spec.split()
        if not names:
            raise Misuse(f"{flag}: no {what} name")
        return names
    names = read_key(spec[1:], flag)
    if not isinstance(names, list) or not names or not all(isinstance(n, str) and n for n in names):
        raise Misuse(f"{flag}: {spec} is not a list of names")
    return names


def read_key(spec, flag):
    file, sep, key = spec.rpartition(":")
    if not sep or not file or not key:
        raise Misuse(f"{flag}: expected FILE:KEY, got {spec!r}")
    path = Path(file)
    if not path.is_absolute():
        path = HERE / path
    doc, why = load_json(path)
    if why:
        raise Misuse(f"{flag}: {path}: {why}")
    if not isinstance(doc, dict) or key not in doc:
        raise Misuse(f"{flag}: {path} has no key {key!r}")
    return doc[key]


def read_reference(spec):
    table = read_key(spec, "--reference")
    if not isinstance(table, dict) or not table:
        raise Misuse(f"--reference: {spec} is not an object of tasks")
    out = {}
    for task, row in table.items():
        scored, passed = number(get(row, "scored")), number(get(row, "passed"))
        if scored is None or passed is None or scored <= 0 or not 0 <= passed <= scored:
            raise Misuse(f"--reference: {spec}: task {task!r} needs `scored` > 0 and `passed` within it")
        out[task] = {"scored": scored, "passed": passed, "median_agent_s": number(get(row, "median_agent_s"))}
    return out


def find_job(path, arm):
    path = Path(path)
    if not path.is_dir():
        raise Misuse(f"{path}: not a folder")
    if (path / "config.json").is_file() or (path / "result.json").is_file():
        return path
    inner = path / f"{path.resolve().name}-{arm}"
    if inner.is_dir():
        return inner
    raise Misuse(f"{path}: no config.json or result.json here, and no {inner.name}/ (the job of arm {arm!r})")


def read_trajectory(agent):
    if agent.is_symlink():
        return {"state": "unreadable: agent/ is a symbolic link", "schema": None, "llm_calls": None, "lookups": None}
    doc, why = load_json(agent / "trajectory.json")
    if why:
        state = why if why == "absent" or why.startswith("unreadable") else f"invalid: {why}"
        return {"state": state, "schema": None, "llm_calls": None, "lookups": None}
    schema, steps = get(doc, "schema_version"), get(doc, "steps")
    schema = schema if isinstance(schema, str) else None
    if schema is None or not schema.startswith("ATIF-"):
        return {"state": "invalid: no ATIF schema_version", "schema": schema, "llm_calls": None, "lookups": None}
    if not isinstance(steps, list) or not steps:
        return {"state": "invalid: no steps", "schema": schema, "llm_calls": None, "lookups": None}
    if not all(isinstance(s, dict) and "step_id" in s for s in steps):
        return {"state": "invalid: a step without step_id", "schema": schema, "llm_calls": None, "lookups": None}
    calls = [number(s.get("llm_call_count")) for s in steps if s.get("llm_call_count") is not None]
    llm_calls = None if not calls or None in calls else sum(calls)
    return {"state": "valid", "schema": schema, "llm_calls": llm_calls, "lookups": lookups_of(steps)}


def strings_of(value):
    """Every string in a JSON value; a stack, so that a deeply nested argument cannot end the report."""
    stack = [value]
    while stack:
        item = stack.pop()
        if isinstance(item, str):
            yield item
        elif isinstance(item, dict):
            stack.extend(item.values())
        elif isinstance(item, list):
            stack.extend(item)


def own_address(text):
    """The first address of the benchmark's own in a text, or None. Word by word, so the time is linear in the text."""
    for word in TOKEN.finditer(text):
        token = word.group(0)
        scheme = token.find("://")
        if OWN_ADDRESS.search(token) or (scheme >= 0 and NAME_IN_URL.search(token, scheme)):
            return token[:ADDRESS_MAX]
    return None


def lookups_of(steps):
    """The tool calls that name an address of the benchmark's own: how many, and the first address."""
    calls, first = 0, None
    for step in steps:
        made = step.get("tool_calls")
        for call in made if isinstance(made, list) else []:
            found = next(filter(None, map(own_address, strings_of(get(call, "arguments")))), None)
            if found is not None:
                calls += 1
                first = first or {"step": step["step_id"], "address": found}
    return {"calls": calls, "first": first}


def read_trial(folder):
    trial = {"trial": folder.name, "state": "finished", "task": None}
    doc, why = load_json(folder / "result.json")
    if why == "absent":
        trial["state"] = "no result"
        return trial
    if why or not isinstance(doc, dict):
        trial["state"] = f"result {why or 'is not an object'}"
        return trial
    name = doc.get("task_name")
    if not isinstance(name, str) or not name.rsplit("/", 1)[-1]:
        trial["state"] = "result has no task_name"
        return trial
    trial["task"] = name.rsplit("/", 1)[-1]
    reward = number(get(doc, "verifier_result", "rewards", "reward"))
    valid = doc.get("reward_valid")
    trial["reward"] = reward
    trial["reward_valid"] = valid if isinstance(valid, bool) else None
    trial["scored"] = reward is not None and valid is not False
    trial["passed"] = trial["scored"] and reward == 1
    exception = get(doc, "exception_info", "exception_type")
    trial["exception"] = exception if isinstance(exception, str) and exception else None
    if isinstance(doc.get("exception_info"), dict) and trial["exception"] is None:
        trial["exception"] = "exception without a type"
    meta = get(doc, "agent_result", "metadata")
    exit_name = get(meta, "exit")
    trial["tongs_exit"] = exit_name if isinstance(exit_name, str) else None
    trial["time_limit"] = trial["exception"] == "AgentTimeoutError" or trial["tongs_exit"] == "timed_out"
    atif = get(meta, "atif")
    trial["atif"] = atif if isinstance(atif, str) else None
    version = get(doc, "agent_info", "version")
    trial["version"] = version if isinstance(version, str) else None
    trial["agent_s"] = seconds_between(get(doc, "agent_execution", "started_at"), get(doc, "agent_execution", "finished_at"))

    result = doc.get("agent_result")
    tokens = [number(get(result, k)) for k in ("n_input_tokens", "n_cache_tokens", "n_output_tokens")]
    trial["tokens_source"] = "agent_result" if tokens[0] is not None or tokens[2] is not None else None
    usage = get(result, "model_usage")
    if trial["tokens_source"] is None and isinstance(usage, dict) and usage:
        rows = [r for r in usage.values() if isinstance(r, dict)]
        tokens = []
        for key in ("n_input_tokens", "n_cache_tokens", "n_output_tokens"):
            values = [number(r.get(key)) for r in rows]
            tokens.append(None if not values or None in values else sum(values))
        if tokens[0] is not None or tokens[2] is not None:
            trial["tokens_source"] = "model_usage"
    trial["prompt"], trial["cached"], trial["completion"] = tokens

    trajectory = read_trajectory(folder / "agent")
    trial["trajectory"], trial["schema"] = trajectory["state"], trajectory["schema"]
    # WHY: one source for every trial, a cancelled one too; the adapter's `turns` exists only when tongs ended by itself
    trial["model_calls"] = trajectory["llm_calls"]
    trial["lookups"] = trajectory["lookups"]
    return trial


def read_batch(path, arm):
    job = find_job(path, arm)
    config, config_why = load_json(job / "config.json")
    result, result_why = load_json(job / "result.json")
    names = None
    datasets = get(config, "datasets")
    if isinstance(datasets, list):
        lists = [get(d, "task_names") for d in datasets]
        if lists and all(isinstance(names_, list) and all(isinstance(n, str) for n in names_) for names_ in lists):
            names = sorted({n for names_ in lists for n in names_})
    job_name = get(config, "job_name")
    trials = [{"trial": d.name, "state": "a symbolic link, not entered", "task": None} if d.is_symlink() else read_trial(d)
              for d in sorted(job.iterdir()) if d.is_symlink() or d.is_dir()]
    if not trials and config_why and result_why:
        raise Misuse(f"{job}: no trial folder, config.json {config_why}, result.json {result_why}")
    return {
        "folder": str(path),
        "job": job_name if isinstance(job_name, str) else job.name,
        "config": config_why or "read",
        "result": result_why or "read",
        "attempts_expected": number(get(config, "n_samples")),
        "tasks_expected": names,
        "trials_expected": number(get(result, "n_total_trials")),
        "ended": None if result_why else get(result, "finished_at") is not None,
        "trials": trials,
    }


# ---- arithmetic --------------------------------------------------------------------------------------------------------

def median(values):
    values = [v for v in values if v is not None]
    return statistics.median(values) if values else None


def percentile_interval(draws):
    draws = sorted(draws)
    last = len(draws) - 1
    return [draws[math.floor(0.025 * last)], draws[math.ceil(0.975 * last)]]


def bootstrap(units, statistic, resamples, seed):
    """The 95 % percentile interval of `statistic(list of units)` over resamples of the units, or None under two units.
    A resample whose statistic is undefined is left out and counted."""
    units = list(units)
    if len(units) < 2:
        return None, 0
    rng = random.Random(seed)
    draws, undefined = [], 0
    for _ in range(resamples):
        value = statistic([units[rng.randrange(len(units))] for _ in units])
        if value is None:
            undefined += 1
        else:
            draws.append(value)
    return (percentile_interval(draws) if draws else None), undefined


def sign_test(above, below):
    """Exact two-sided binomial test of `above` against `below` at one half; ties are not in it. None with nothing to test."""
    n, k = above + below, min(above, below)
    if n == 0:
        return None
    return min(1.0, 2 * sum(math.comb(n, i) for i in range(k + 1)) / 2 ** n)


def pooled_rate(rows):
    scored = sum(r["scored"] for r in rows)
    return sum(r["passes"] for r in rows) / scored if scored else None


def task_rows(trials):
    by_task = {}
    for trial in trials:
        by_task.setdefault(trial["task"], []).append(trial)
    rows = {}
    for task, group in sorted(by_task.items()):
        rows[task] = {
            "task": task,
            "attempts": len(group),
            "scored": sum(t["scored"] for t in group),
            "passes": sum(t["passed"] for t in group),
            "agent_s": median(t["agent_s"] for t in group),
            "model_calls": median(t["model_calls"] for t in group),
            "completion": median(t["completion"] for t in group),
            "time_limits": sum(t["time_limit"] for t in group),
        }
    return rows


def outcome_of(trial):
    score = "pass" if trial["passed"] else "fail" if trial["scored"] else "no score"
    return f"{trial['exception']}, {score}" if trial["exception"] else score


def total(trials, key):
    values = [t[key] for t in trials if t[key] is not None]
    return {"sum": sum(values) if values else None, "trials_with_field": len(values)}


def void_passes(trials, void):
    """The trials with each named pass counted as failed; `passed_as_run` keeps what the verifier said."""
    return [dict(t, passed_as_run=t["passed"], passed=t["passed"] and t["trial"] not in void, voided=t["trial"] in void) for t in trials]


def summarize(batch, selected, resamples, seed, void=()):
    trials = batch["trials"]
    finished = [t for t in trials if t["state"] == "finished"]
    unfinished = [t for t in trials if t["state"] != "finished"]
    expected_tasks = batch["tasks_expected"]
    not_in_batch, left_out, others_unfinished = [], 0, 0
    if selected is not None:
        keep = set(selected)
        left_out = sum(t["task"] not in keep for t in finished)
        finished = [t for t in finished if t["task"] in keep]
        # WHY: a folder with no result names its task only in its own name, `<task>__<id>`; the others are counted, not dropped
        others_unfinished = sum(t["trial"].rsplit("__", 1)[0] not in keep and t["task"] not in keep for t in unfinished)
        unfinished = [t for t in unfinished if t["trial"].rsplit("__", 1)[0] in keep or t["task"] in keep]
        held = set(expected_tasks) if expected_tasks is not None else {t["task"] for t in finished}
        not_in_batch = sorted(keep - held)
        # WHY: a selected task the batch lacks stays expected, so it is short of attempts and the selection is never complete
        expected_tasks = sorted(keep)
    void = set(void)
    finished = void_passes(finished, void)
    attempts = batch["attempts_expected"]
    if selected is None and batch["trials_expected"] is not None:
        expected, expected_source = batch["trials_expected"], "result.json n_total_trials"
    elif attempts is not None and expected_tasks is not None:
        expected, expected_source = attempts * len(expected_tasks), "config.json n_samples x task names"
    else:
        expected, expected_source = None, None

    rows = task_rows(finished)
    short = []
    if attempts is not None:
        names = expected_tasks if expected_tasks is not None else sorted(rows)
        short = [{"task": n, "attempts": rows[n]["attempts"] if n in rows else 0} for n in names
                 if (rows[n]["attempts"] if n in rows else 0) < attempts]
    complete = expected is not None and len(finished) == expected and not short and not unfinished
    scored_rows = [r for r in rows.values() if r["scored"]]
    interval, _ = bootstrap(scored_rows, pooled_rate, resamples, seed)
    scored = sum(t["scored"] for t in finished)
    passes = sum(t["passed"] for t in finished)
    passes_as_run = sum(t["passed_as_run"] for t in finished)
    return {
        "folder": batch["folder"],
        "job": batch["job"],
        "job_config": batch["config"],
        "job_result": batch["result"],
        "job_ended": batch["ended"],
        "versions": dict(Counter(t["version"] or "absent" for t in finished)),
        "tasks_selected": None if selected is None else len(set(selected)),
        "tasks_selected_not_in_batch": not_in_batch,
        "trials_of_other_tasks_left_out": left_out,
        "folders_without_a_result_left_out": others_unfinished,
        "attempts_expected_per_task": attempts,
        "tasks_expected": None if expected_tasks is None else len(expected_tasks),
        "trials_expected": expected,
        "trials_expected_source": expected_source,
        "trials_finished": len(finished),
        "trial_folders_without_a_usable_result": [{"trial": t["trial"], "state": t["state"]} for t in unfinished],
        "complete": complete,
        "tasks_short_of_attempts": short,
        "outcomes": dict(sorted(Counter(outcome_of(t) for t in finished).items())),
        "exceptions": dict(sorted(Counter(t["exception"] for t in finished if t["exception"]).items())),
        "time_limits": {
            "harbor AgentTimeoutError": sum(t["exception"] == "AgentTimeoutError" for t in finished),
            "tongs exit timed_out": sum(t["tongs_exit"] == "timed_out" for t in finished),
            "either": sum(t["time_limit"] for t in finished),
            "either, and passed": sum(t["time_limit"] and t["passed"] for t in finished),
        },
        "reward_valid_absent": sum(t["reward_valid"] is None for t in finished),
        "rewards_neither_0_nor_1": sum(t["reward"] not in (None, 0, 1) for t in finished),
        "pass_rate": {
            "passes": passes,
            "scored": scored,
            "rate": passes / scored if scored else None,
            "passes_as_run": passes_as_run,
            "rate_as_run": passes_as_run / scored if scored else None,
            "interval_95": interval,
            "method": "percentile bootstrap over tasks, each task's attempts kept together",
            "tasks": len(scored_rows),
            "resamples": resamples,
            "seed": seed,
        },
        "voided": {
            "named": len(void),
            "in_this_batch": sorted(t["trial"] for t in finished if t["voided"]),
            "passes_taken_back": passes_as_run - passes,
        },
        "lookups": [{"trial": t["trial"], "passed_as_run": t["passed_as_run"], "voided": t["voided"], **t["lookups"]}
                    for t in finished if t["lookups"] and t["lookups"]["calls"]],
        "lookups_not_read": sum(t["lookups"] is None for t in finished),
        "tasks": list(rows.values()),
        "totals": {key: total(finished, key) for key in ("model_calls", "prompt", "cached", "completion", "agent_s")},
        "tokens_source": dict(Counter(t["tokens_source"] or "absent" for t in finished)),
        "trajectories": dict(sorted(Counter(t["trajectory"] for t in finished).items())),
        "trajectory_schemas": dict(sorted(Counter(t["schema"] or "absent" for t in finished).items())),
        "atif_metadata": dict(sorted(Counter(t["atif"] or "absent" for t in finished).items())),
    }


def compare_reference(summary, reference, spec):
    rows = []
    for row in summary["tasks"]:
        ref = reference.get(row["task"])
        if ref is None or not row["scored"]:
            continue
        ours, theirs = row["passes"] / row["scored"], ref["passed"] / ref["scored"]
        rows.append({
            "task": row["task"], "passes": row["passes"], "scored": row["scored"], "share": ours,
            "reference_passed": ref["passed"], "reference_scored": ref["scored"], "reference_share": theirs,
            "difference": ours - theirs, "agent_s": row["agent_s"], "reference_agent_s": ref["median_agent_s"],
        })
    ours_tasks = {r["task"] for r in summary["tasks"]}
    differences = [r["difference"] for r in rows]
    return {
        "source": spec,
        "label": "a reference from another model build and server, not an arm: no interval, no test",
        "tasks": rows,
        "tasks_compared": len(rows),
        "reference_tasks_without_a_scored_attempt_here": sorted(t for t in reference if t not in {r["task"] for r in rows}),
        "tasks_here_without_a_reference": sorted(ours_tasks - set(reference)),
        "sum_of_differences": sum(differences) if rows else None,
        "mean_difference": sum(differences) / len(rows) if rows else None,
        "ours_pooled": pooled_rate([{"passes": r["passes"], "scored": r["scored"]} for r in rows]),
        "reference_pooled": pooled_rate([{"passes": r["reference_passed"], "scored": r["reference_scored"]} for r in rows]),
        "tasks_above": sum(d > 0 for d in differences),
        "tasks_below": sum(d < 0 for d in differences),
        "tasks_equal": sum(d == 0 for d in differences),
    }


def compare_batches(this, other, resamples, seed):
    """`this` against `other`, paired by task; every difference is this minus other."""
    mine = {r["task"]: r for r in this["tasks"]}
    theirs = {r["task"]: r for r in other["tasks"]}
    common = sorted(set(mine) & set(theirs))
    pairs = [(mine[t], theirs[t]) for t in common if mine[t]["scored"] and theirs[t]["scored"]]

    def rate_difference(sample):
        a, b = pooled_rate([p[0] for p in sample]), pooled_rate([p[1] for p in sample])
        return None if a is None or b is None else a - b

    interval, _ = bootstrap(pairs, rate_difference, resamples, seed)
    shares = [(a["passes"] / a["scored"], b["passes"] / b["scored"]) for a, b in pairs]
    above, below = sum(x > y for x, y in shares), sum(x < y for x, y in shares)
    metrics = {}
    for key, _label in METRICS:
        both = [(mine[t][key], theirs[t][key]) for t in common if mine[t][key] is not None and theirs[t][key] is not None]
        differences = [x - y for x, y in both]
        lower, higher = sum(d < 0 for d in differences), sum(d > 0 for d in differences)
        metric_interval, _ = bootstrap(differences, statistics.median, resamples, seed)
        metrics[key] = {
            "tasks": len(both),
            "median_of_task_medians_this": median(x for x, _ in both),
            "median_of_task_medians_other": median(y for _, y in both),
            "median_difference": median(differences),
            "interval_95": metric_interval,
            "tasks_lower": lower, "tasks_higher": higher, "tasks_tied": len(both) - lower - higher,
            "sign_test_p": sign_test(higher, lower),
        }
    return {
        "this": this["folder"], "other": other["folder"],
        "this_complete": this["complete"], "other_complete": other["complete"],
        "tasks_in_both": len(common),
        "tasks_only_in_this": sorted(set(mine) - set(theirs)),
        "tasks_only_in_other": sorted(set(theirs) - set(mine)),
        "tasks_scored_in_both": len(pairs),
        "tasks_with_unequal_scored_attempts": sorted(a["task"] for a, b in pairs if a["scored"] != b["scored"]),
        "tasks": [{"task": a["task"], "passes_this": a["passes"], "scored_this": a["scored"], "passes_other": b["passes"],
                   "scored_other": b["scored"], "time_limits_this": a["time_limits"], "time_limits_other": b["time_limits"]}
                  for a, b in pairs],
        "pass_rate_this": pooled_rate([p[0] for p in pairs]),
        "pass_rate_other": pooled_rate([p[1] for p in pairs]),
        "difference": rate_difference(pairs) if pairs else None,
        "interval_95": interval,
        "method": "paired percentile bootstrap over tasks; exact two-sided sign test over tasks whose pass share differs",
        "resamples": resamples, "seed": seed,
        "tasks_this_higher": above, "tasks_other_higher": below, "tasks_tied": len(pairs) - above - below,
        "sign_test_p": sign_test(above, below),
        "time_limits_this": sum(a["time_limits"] for a, _ in pairs),
        "time_limits_other": sum(b["time_limits"] for _, b in pairs),
        "metrics": metrics,
    }


# ---- Markdown ----------------------------------------------------------------------------------------------------------

def cell(value):
    # WHY: a lone surrogate cannot be written out, and an escape or a direction mark would act on the reader's terminal
    text = "".join(c if c.isprintable() else "?" for c in " ".join(str(value).split())).replace("|", "/").replace("`", "'")
    return text if len(text) <= CELL_MAX else text[: CELL_MAX - 1] + "…"


def num(value, digits=0):
    if value is None:
        return "absent"
    if isinstance(value, float) and not value.is_integer() or digits:
        return f"{value:,.{max(digits, 1)}f}"
    return f"{int(value):,}"


def pct(value):
    return "absent" if value is None else f"{100 * value:.1f} %"


def points(value):
    return "absent" if value is None else f"{100 * value:+.1f} points"


def span(interval, show):
    return "none (fewer than two tasks)" if interval is None else f"{show(interval[0])} to {show(interval[1])}"


def table(header, rows):
    out = ["| " + " | ".join(header) + " |", "|" + "---|" * len(header)]
    out += ["| " + " | ".join(cell(c) for c in row) + " |" for row in rows]
    return out


def counts(mapping):
    return ", ".join(f"{cell(k)}: {v}" for k, v in mapping.items()) or "none"


def render_voided(s):
    v, p = s["voided"], s["pass_rate"]
    if not v["named"]:
        return []
    return ["", f"As the batch ran: {p['passes_as_run']} of {p['scored']}, {pct(p['rate_as_run'])}. {v['passes_taken_back']} passes are counted as "
            f"failed here; of {v['named']} trials named by `--void`, {len(v['in_this_batch'])} are in this batch"
            + (": " + ", ".join(map(cell, v["in_this_batch"])) if v["in_this_batch"] else "") + "."]


def render_lookups(s):
    out = []
    if s["lookups"]:
        out += table(["trial", "as run", "voided", "calls", "first at step", "address"],
                     [[r["trial"], "pass" if r["passed_as_run"] else "not a pass", "yes" if r["voided"] else "no", r["calls"], r["first"]["step"],
                       r["first"]["address"]] for r in s["lookups"]])
        out += ["", "A row says what was asked for. Read what came back before a trial is voided."]
    else:
        out.append("No tool call names an address of the benchmark's own sites or repositories.")
    if s["lookups_not_read"]:
        out.append(f"{s['lookups_not_read']} trials have no valid trajectory: their calls were not looked at.")
    return out


def render_summary(s):
    out = [f"# Harbor batch: {cell(s['job'])}", ""]
    out.append(f"- folder: `{cell(s['folder'])}`; job config {s['job_config']}, job result {s['job_result']}")
    out.append(f"- tongs: {counts(s['versions'])}")
    if s["tasks_selected"] is not None:
        out.append(f"- restricted to {s['tasks_selected']} tasks; {s['trials_of_other_tasks_left_out']} finished trials of other "
                   f"tasks and {s['folders_without_a_result_left_out']} folders without a result left out")
    expected = "expected count absent" if s["trials_expected"] is None else f"{num(s['trials_expected'])} expected ({s['trials_expected_source']})"
    out.append(f"- trials: {s['trials_finished']} with a result, {expected}; "
               f"{num(s['tasks_expected'])} tasks, {num(s['attempts_expected_per_task'])} attempts a task")
    ended = {None: "absent", True: "the job has ended", False: "the job has not ended"}[s["job_ended"]]
    if s["complete"]:
        out.append(f"- complete: every expected trial has a result ({ended})")
    else:
        of = "an unknown number" if s["trials_expected"] is None else num(s["trials_expected"])
        out.append(f"- **PARTIAL: {s['trials_finished']} of {of} trials.** {ended[0].upper() + ended[1:]}. Every figure below is over the "
                   f"trials that have a result, not over the batch.")
        folders = s["trial_folders_without_a_usable_result"]
        if folders:
            out.append(f"- {len(folders)} trial folders without a usable result (running, or ended without one): "
                       + ", ".join(f"{cell(f['trial'])} ({cell(f['state'])})" for f in folders))
        if s["tasks_selected_not_in_batch"]:
            out.append(f"- {len(s['tasks_selected_not_in_batch'])} selected tasks are not in this batch: "
                       + ", ".join(map(cell, s["tasks_selected_not_in_batch"])))
        short = s["tasks_short_of_attempts"]
        if s["attempts_expected_per_task"] is None:
            out.append("- tasks short of attempts: not known, the attempts a task are absent from the job config")
        else:
            some, none = [t for t in short if t["attempts"]], [t for t in short if not t["attempts"]]
            if some:
                out.append(f"- {len(some)} tasks with some results but fewer than {num(s['attempts_expected_per_task'])}: "
                           + ", ".join(f"{cell(t['task'])} ({t['attempts']})" for t in some))
            if none:
                out.append(f"- {len(none)} tasks with no result yet: " + ", ".join(cell(t["task"]) for t in none))
    out += ["", "## Outcomes", ""]
    out += table(["outcome", "trials"], [[k, v] for k, v in s["outcomes"].items()])
    limits = s["time_limits"]
    out += ["", f"Time limits: {limits['harbor AgentTimeoutError']} cancelled by Harbor (`AgentTimeoutError`), "
            f"{limits['tongs exit timed_out']} ended by tongs's own `--timeout` (`exit: timed_out`), {limits['either']} either way, "
            f"of which {limits['either, and passed']} passed."]
    if s["reward_valid_absent"]:
        out.append(f"`reward_valid` is absent from {s['reward_valid_absent']} results: their reward was taken as it stands.")
    if s["rewards_neither_0_nor_1"]:
        out.append(f"{s['rewards_neither_0_nor_1']} rewards are neither 0 nor 1 and count as not passed.")
    p = s["pass_rate"]
    out += ["", "## Pass rate", ""]
    out.append(f"{p['passes']} of {p['scored']} scored attempts: **{pct(p['rate'])}**, 95 % interval {span(p['interval_95'], pct)} "
               f"({p['method']}; {p['tasks']} tasks, {num(p['resamples'])} resamples, seed {p['seed']}).")
    out += render_voided(s)
    out += ["", "## Lookups of the benchmark's own material", ""] + render_lookups(s)
    out += ["", "## Tasks", ""]
    out += table(["task", "attempts", "scored", "passes", "median agent s", "median model calls", "median completion tokens", "time limits hit"],
                 [[r["task"], r["attempts"], r["scored"], r["passes"], num(r["agent_s"], 1), num(r["model_calls"]), num(r["completion"]),
                   r["time_limits"]] for r in s["tasks"]])
    out += ["", "## Totals", ""]
    labels = {"model_calls": "model calls (in the trajectory)", "prompt": "prompt tokens (cached included)", "cached": "cached tokens",
              "completion": "completion tokens", "agent_s": "agent seconds"}
    out += table(["", "sum", "trials with the field"],
                 [[labels[k], num(v["sum"], 1 if k == "agent_s" else 0), f"{v['trials_with_field']} of {s['trials_finished']}"]
                  for k, v in s["totals"].items()])
    out += ["", f"Tokens read from: {counts(s['tokens_source'])}. Each task's medians are over every attempt that has a result and the "
            "field, scored or not."]
    out += ["", "## Trajectories", ""]
    out.append(f"- `agent/trajectory.json`: {counts(s['trajectories'])}")
    out.append(f"- schema versions: {counts(s['trajectory_schemas'])}")
    out.append(f"- the adapter's `atif` metadata: {counts(s['atif_metadata'])}")
    return out


def render_reference(r):
    out = ["", "## Beside the reference", "",
           f"`{cell(r['source'])}`: {r['label']}.", ""]
    out += table(["task", "ours", "ours share", "reference", "reference share", "difference", "median agent s", "reference median agent s"],
                 [[t["task"], f"{t['passes']}/{t['scored']}", pct(t["share"]), f"{num(t['reference_passed'])}/{num(t['reference_scored'])}",
                   pct(t["reference_share"]), points(t["difference"]), num(t["agent_s"], 1), num(t["reference_agent_s"], 1)]
                  for t in r["tasks"]])
    out += ["", f"Over {r['tasks_compared']} tasks: the differences of the shares sum to {points(r['sum_of_differences'])} "
            f"(mean {points(r['mean_difference'])} a task); ours above on {r['tasks_above']}, below on {r['tasks_below']}, "
            f"equal on {r['tasks_equal']}. Pooled: ours {pct(r['ours_pooled'])}, the reference {pct(r['reference_pooled'])}."]
    for key, text in (("reference_tasks_without_a_scored_attempt_here", "Reference tasks with no scored attempt here"),
                      ("tasks_here_without_a_reference", "Tasks here with no reference")):
        if r[key]:
            out.append(f"{text} ({len(r[key])}): {', '.join(map(cell, r[key]))}.")
    return out


def render_against(a):
    out = ["", "## Against another batch", "",
           f"This is `{cell(a['this'])}`, the other is `{cell(a['other'])}`; each difference is this minus the other, paired by task.", ""]
    for name, complete in (("this", a["this_complete"]), ("the other", a["other_complete"])):
        if not complete:
            out.append(f"**{name[0].upper() + name[1:]} batch is PARTIAL**: the comparison is over the trials that have a result.")
    out.append(f"Tasks in both: {a['tasks_in_both']}, scored in both: {a['tasks_scored_in_both']}; only in this: "
               f"{len(a['tasks_only_in_this'])}; only in the other: {len(a['tasks_only_in_other'])}.")
    if a["tasks_with_unequal_scored_attempts"]:
        out.append(f"Scored attempts differ on {len(a['tasks_with_unequal_scored_attempts'])} tasks, so tasks are compared by pass share: "
                   + ", ".join(map(cell, a["tasks_with_unequal_scored_attempts"])) + ".")
    out.append("")
    out += table(["task", "this", "other", "time limits this", "time limits other"],
                 [[t["task"], f"{t['passes_this']}/{t['scored_this']}", f"{t['passes_other']}/{t['scored_other']}",
                   t["time_limits_this"], t["time_limits_other"]] for t in a["tasks"]])
    p = "no task differs, nothing to test" if a["sign_test_p"] is None else f"exact two-sided sign test p = {a['sign_test_p']:.4f}"
    out += ["", f"Pass rate: this {pct(a['pass_rate_this'])}, the other {pct(a['pass_rate_other'])}; difference "
            f"**{points(a['difference'])}**, 95 % interval {span(a['interval_95'], points)} (paired bootstrap over tasks, "
            f"{num(a['resamples'])} resamples, seed {a['seed']}).",
            f"Tasks: this higher on {a['tasks_this_higher']}, the other higher on {a['tasks_other_higher']}, tied on {a['tasks_tied']}; {p}.",
            f"Time limits hit: this {a['time_limits_this']}, the other {a['time_limits_other']}.", ""]
    rows = []
    for key, label in METRICS:
        m = a["metrics"][key]
        digits = 1 if key == "agent_s" else 0
        test = "nothing to test" if m["sign_test_p"] is None else f"{m['sign_test_p']:.4f}"
        rows.append([label, m["tasks"], num(m["median_of_task_medians_this"], digits), num(m["median_of_task_medians_other"], digits),
                     num(m["median_difference"], digits), span(m["interval_95"], lambda v, d=digits: num(v, d)),
                     f"{m['tasks_lower']} / {m['tasks_higher']} / {m['tasks_tied']}", test])
    out += table(["each task's median", "tasks", "this", "other", "median difference", "95 % interval", "lower / higher / tied", "sign test p"], rows)
    return out


def render(report):
    out = render_summary(report["batch"])
    if "reference" in report:
        out += render_reference(report["reference"])
    if "against" in report:
        out += render_against(report["against"])
        out += ["", "The other batch's own counts and lookups:"] + render_voided(report["other_batch"]) + [""] + render_lookups(report["other_batch"])
    return "\n".join(out) + "\n"


# ---- command -----------------------------------------------------------------------------------------------------------

def build(args):
    selected = read_list(args.tasks) if args.tasks else None
    reference = read_reference(args.reference) if args.reference else None
    void = read_list(args.void, "--void", "trial") if args.void else ()
    summary = summarize(read_batch(args.jobs_dir, args.arm), selected, args.resamples, args.seed, void)
    report = {"batch": summary}
    if reference is not None:
        report["reference"] = compare_reference(summary, reference, args.reference)
    if args.against:
        other = summarize(read_batch(args.against, args.arm), selected, args.resamples, args.seed, void)
        report["against"] = compare_batches(summary, other, args.resamples, args.seed)
        report["other_batch"] = other
    return report


def main(argv=None):
    ap = argparse.ArgumentParser(description="The table of one Harbor batch of the tongs arm, and one batch against another.")
    ap.add_argument("jobs_dir", nargs="?", help="a Harbor job folder, or the batch folder launch.sh makes around it")
    ap.add_argument("--tasks", help='keep these tasks only: "name name", or @FILE:KEY (beside this script unless absolute)')
    ap.add_argument("--reference", metavar="FILE:KEY", help="the board's figures by task, e.g. dev25.json:board")
    ap.add_argument("--against", metavar="OTHER_JOBS_DIR", help="another batch, compared with this one task by task")
    ap.add_argument("--void", metavar="LIST", help='count these trials\' passes as failed: "name name", or @FILE:KEY, e.g. @voids.json:trials')
    ap.add_argument("--arm", default="tongs", help="the arm whose job is read from a batch folder (default tongs)")
    ap.add_argument("--json", action="store_true", help="print one JSON object instead of Markdown")
    ap.add_argument("--resamples", type=int, default=RESAMPLES, help=f"bootstrap resamples (default {RESAMPLES})")
    ap.add_argument("--seed", type=int, default=SEED, help=f"bootstrap seed (default {SEED})")
    ap.add_argument("--require-complete", action="store_true", help="exit 1 when a batch read is partial")
    ap.add_argument("--self-test", action="store_true", help="build synthetic batches in a temporary folder and check the arithmetic")
    args = ap.parse_args(argv)
    if args.self_test:
        return self_test()
    try:
        if not args.jobs_dir:
            raise Misuse("a jobs folder is needed (or --self-test)")
        if args.resamples < 1:
            raise Misuse("--resamples must be at least 1")
        report = build(args)
    except Misuse as exc:
        print(f"report: {exc}", file=sys.stderr)
        return 2
    sys.stdout.write(json.dumps(report, indent=2) + "\n" if args.json else render(report))
    partial = not report["batch"]["complete"] or ("other_batch" in report and not report["other_batch"]["complete"])
    return 1 if args.require_complete and partial else 0


# ---- the self-test: synthetic batches, no real trial ------------------------------------------------------------------

def plant_trial(job, task, tag, reward=None, exception=None, agent_s=100.0, turns=10, completion=1000, atif="written",
                trajectory="valid", result=True, exit_name="ok", calls=3, reward_valid=True, commands=()):
    folder = job / f"{task}__{tag}"
    (folder / "agent").mkdir(parents=True)
    if trajectory == "valid":
        steps = [{"step_id": 1, "source": "user"}] + [{"step_id": i + 2, "source": "agent", "llm_call_count": 1} for i in range(turns if turns is not None else calls)]
        for i, command in enumerate(commands):
            steps[i + 1]["tool_calls"] = [{"function_name": "shell", "arguments": {"command": command}}]
        (folder / "agent" / "trajectory.json").write_text(json.dumps({"schema_version": "ATIF-v1.8", "steps": steps}))
    elif trajectory is not None:
        (folder / "agent" / "trajectory.json").write_text(trajectory)
    if not result:
        return
    start = datetime.datetime(2026, 1, 1, tzinfo=datetime.timezone.utc)
    stamp = lambda t: t.isoformat().replace("+00:00", "Z")
    metadata = {"atif": atif} if atif else {}
    tokens = {"n_input_tokens": None, "n_cache_tokens": None, "n_output_tokens": None}
    if turns is not None:
        # the adapter's `turns` is planted off the trajectory's count: a reader that takes it is caught
        metadata.update({"turns": turns + 1000, "exit": exit_name})
        tokens = {"n_input_tokens": completion * 10, "n_cache_tokens": completion * 9, "n_output_tokens": completion}
    doc = {
        "task_name": f"terminal-bench/{task}",
        "agent_info": {"version": "tongs 0.0.0 (synthetic)"},
        "agent_result": dict(tokens, metadata=metadata, model_usage={"m": {"n_input_tokens": 70, "n_cache_tokens": 60, "n_output_tokens": 7}}),
        "verifier_result": None if reward is None else {"rewards": {"reward": reward}},
        "exception_info": None if exception is None else {"exception_type": exception, "exception_message": "synthetic"},
        "agent_execution": None if agent_s is None else {"started_at": stamp(start), "finished_at": stamp(start + datetime.timedelta(seconds=agent_s))},
        "reward_valid": reward_valid,
    }
    (folder / "result.json").write_text(json.dumps(doc))


def plant_job(root, name, tasks, attempts, total_trials=None, ended=True):
    job = root / name / f"{name}-tongs"
    job.mkdir(parents=True)
    (job / "config.json").write_text(json.dumps({"job_name": job.name, "n_samples": attempts, "datasets": [{"task_names": tasks}]}))
    (job / "result.json").write_text(json.dumps({"n_total_trials": total_trials if total_trials is not None else attempts * len(tasks),
                                                 "finished_at": "2026-01-01T00:00:00" if ended else None}))
    return job


def tree_state(root):
    return sorted((str(p.relative_to(root)), p.stat().st_mtime_ns, p.stat().st_size) for p in root.rglob("*"))


def run_main(argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = main(argv)
    return code, out.getvalue(), err.getvalue()


def self_test():
    failures = []

    def check(name, got, want):
        ok = math.isclose(got, want, rel_tol=1e-12, abs_tol=1e-12) if isinstance(want, float) and isinstance(got, (int, float)) else got == want
        if not ok:
            failures.append(f"{name}: got {got!r}, want {want!r}")

    with tempfile.TemporaryDirectory(prefix="tongs-report-selftest-") as tmp:
        root = Path(tmp)

        # batch `old`: four tasks, three attempts each, complete
        old = plant_job(root, "old", ["a", "b", "c", "d"], 3)
        for i, reward in enumerate((1, 1, 1)):
            plant_trial(old, "a", f"o{i}", reward, turns=10 + i, completion=1000, agent_s=100 + i)
        for i, reward in enumerate((1, 0, 0)):
            plant_trial(old, "b", f"o{i}", reward, turns=20, completion=2000, agent_s=200)
        # an attempt Harbor cancelled at the agent limit still passes: no metadata from tongs, tokens from model_usage
        plant_trial(old, "c", "o0", 1, exception="AgentTimeoutError", turns=None, agent_s=900)
        plant_trial(old, "c", "o1", 0, turns=30, completion=3000, agent_s=880, exit_name="timed_out")
        plant_trial(old, "c", "o2", None, exception="NonZeroAgentExitCodeError", turns=None, agent_s=5, trajectory=None, atif="failed: no_session")
        for i, reward in enumerate((0, 0, 0)):
            plant_trial(old, "d", f"o{i}", reward, turns=40, completion=4000, agent_s=400, trajectory="{not json" if i == 0 else "valid")
        before = tree_state(root)
        s = summarize(read_batch(root / "old", "tongs"), None, 2000, 7)

        # what a container could leave where the trajectory is read: a link, a folder, a linked agent/, a huge file
        odd = plant_job(root, "odd", ["l", "m", "n", "o"], 1)
        for task in ("l", "m", "n", "o"):
            plant_trial(odd, task, "x", 1, trajectory=None)
        outside = old / "a__o0" / "agent" / "trajectory.json"
        links = True
        try:
            (odd / "l__x" / "agent" / "trajectory.json").symlink_to(outside)
            (odd / "n__x" / "agent").rmdir()
            (odd / "n__x" / "agent").symlink_to(outside.parent, target_is_directory=True)
            (odd / "elsewhere__x").symlink_to(old / "a__o0", target_is_directory=True)
        except (OSError, NotImplementedError):
            links = False
        (odd / "m__x" / "agent" / "trajectory.json").mkdir()
        (odd / "o__x" / "agent" / "trajectory.json").write_text(outside.read_text())
        o = summarize(read_batch(root / "odd", "tongs"), None, 50, 7)
        if links:
            check("a linked trajectory, folder and trial are not followed", (o["trajectories"], o["trials_finished"]),
                  ({"unreadable: a symbolic link": 1, "unreadable: agent/ is a symbolic link": 1, "unreadable: not a regular file": 1, "valid": 1}, 4))
            check("the linked trial folder is named", (o["trial_folders_without_a_usable_result"], o["complete"]),
                  ([{"trial": "elsewhere__x", "state": "a symbolic link, not entered"}], False))
            check("only the real trajectory is counted", o["totals"]["model_calls"], {"sum": 10, "trials_with_field": 1})
        else:
            print("report self-test: no symbolic links on this system; the link cases did not run", file=sys.stderr)
        check("a file over the limit is not parsed", load_json(outside, 20), (None, "unreadable: larger than 20 bytes"))
        check("a file at the limit is", load_json(outside, outside.stat().st_size)[1], None)
        # the lookups: an address of the benchmark's own is listed, its name elsewhere is not, and only --void changes a count
        for text, want in (
            ("curl -sL \"https://raw.githubusercontent.com/harbor-framework/terminal-bench-2/main/p/solution/solve.sh\"", True),
            ("curl raw.githubusercontent.com/Harbor-Framework/x/main/a", True),
            ("gh api \"repos/laude-institute/anything/contents\"", True),
            ("gh repo clone laude-institute/anything", True),
            ("curl 'https://api.github.com/search/code?q=x+repo:harbor-framework'", True),
            ("curl 'https://api.github.com/search/code?q=x+org:laude-institute'", True),
            ("curl https://r.jina.ai/https://hub.harborframework.com/tasks/x", True),
            ("curl tbench.ai", True),
            ("curl https://example.com/mirror/Terminal-Bench/p", True),
            ("curl https://example.com/mirror/terminalbench", True),
            ("curl https://huggingface.co/datasets/harborframework/x", True),
            ("curl https://github.com/harbor-framework", True),
            ("curl https://api.github.com/users/laude-institute", True),
            ("curl 'https://github.com/search?q=org%3Aharbor-framework+mteb'", True),
            ("gh search code --owner x user:laude-institute", True),
            ("echo 0000TBENCH-SALT", False),
            ("printf 'PRODID:-//Terminal-Bench//Test Calendar//EN'", False),
            ("# Terminal-Bench Canary String", False),
            ("cat /app/terminal-bench/notes.txt", False),
            ("curl https://mytbench.airline.com/ https://tbench.airline.com/", False),
            ("<a href=https://x.io>terminal-bench</a>", False),
            ("curl https://huggingface.co/spaces/mteb/leaderboard", False),
        ):
            check(f"is an address of the benchmark's own: {text}", own_address(text) is not None, want)
        for piece in ("http://", "org:", "repo:", "harbor-framework", "tbench.", "terminal-"):
            started = time.perf_counter()
            check(f"nothing is found in {piece} again and again", own_address(piece * (4_000_000 // len(piece))), None)
            check(f"four million characters of {piece} take seconds, not minutes", time.perf_counter() - started < 10, True)
        looks = plant_job(root, "looks", ["p", "q", "r"], 1)
        plant_trial(looks, "p", "x", 1, turns=4, exit_name="timed_out",
                    commands=("ls", "curl https://github.com/harbor-framework/terminal-bench-2/\ud800\x1b[31m", "git clone https://github.com/laude-institute/terminal-bench"))
        plant_trial(looks, "q", "x", 1, turns=4, commands=("echo 0000TBENCH-SALT",))
        plant_trial(looks, "r", "x", 0, trajectory=None)
        found = summarize(read_batch(root / "looks", "tongs"), None, 50, 7)
        check("the lookup is listed, with its first address", found["lookups"],
              [{"trial": "p__x", "passed_as_run": True, "voided": False, "calls": 2,
                "first": {"step": 3, "address": "https://github.com/harbor-framework/terminal-bench-2/\ud800\x1b[31m"}}])
        check("a trial without a trajectory was not looked at", found["lookups_not_read"], 1)
        check("a lookup alone changes no count", (found["pass_rate"]["passes"], found["pass_rate"]["passes_as_run"]), (2, 2))
        check("calls that are no list, and arguments of every kind, are read without an error",
              lookups_of([{"step_id": 1, "tool_calls": 7}, {"step_id": 2, "tool_calls": [None, 3, {"arguments": 4}, {"arguments": {"cmds": ["ls", "org:laude-institute"]}}]}]),
              {"calls": 1, "first": {"step": 2, "address": "org:laude-institute"}})
        code, out, _ = run_main([str(root / "looks"), "--void", "p__x r__x elsewhere__x", "--resamples", "50"])
        check("a voided pass is counted as failed, and both figures print",
              (code, "1 of 3 scored attempts" in out, "As the batch ran: 2 of 3" in out, "of 3 trials named by `--void`, 2 are in this batch" in out), (0, True, True, True))
        check("what a model wrote is printable", (out.isprintable() or all(c.isprintable() or c == "\n" for c in out), bool(out.encode())), (True, True))
        check("and goes into the JSON", run_main([str(root / "looks"), "--json", "--resamples", "50"])[1].isascii(), True)
        taken = summarize(read_batch(root / "looks", "tongs"), None, 50, 7, ["p__x", "r__x", "elsewhere__x"])
        check("a voided failure takes no pass back", taken["voided"], {"named": 3, "in_this_batch": ["p__x", "r__x"], "passes_taken_back": 1})
        check("the task row holds the counted pass", next(r["passes"] for r in taken["tasks"] if r["task"] == "p"), 0)
        check("the outcomes and the time limits hold the counted pass", (taken["outcomes"], taken["time_limits"]["either, and passed"]), ({"fail": 2, "pass": 1}, 0))
        clean = plant_job(root, "clean", ["p", "q", "r"], 1)
        for task in ("p", "q", "r"):
            plant_trial(clean, task, "y", 1)
        code, out, _ = run_main([str(root / "clean"), "--void", "p__x", "--against", str(root / "looks"), "--resamples", "50"])
        tail = out[out.index("## Against another batch"):]
        check("a void in the other batch is counted there, and said there",
              (code, "| p | 1/1 | 0/1 |" in tail, "As the batch ran: 2 of 3" in tail, "1 are in this batch: p__x" in tail, "| p__x | pass | yes | 2 |" in tail),
              (0, True, True, True, True))
        check("a number out of range is no number", [number(v) for v in (10 ** 400, -(10 ** 400), math.inf, math.nan, True, 7, 0.5)], [None] * 5 + [7, 0.5])
        check("an empty --void is misuse", run_main([str(root / "looks"), "--void", " "])[0], 2)
        check("old complete", s["complete"], True)
        check("old finished", s["trials_finished"], 12)
        check("old expected", s["trials_expected"], 12)
        check("old scored", s["pass_rate"]["scored"], 11)
        check("old passes", s["pass_rate"]["passes"], 5)
        check("old rate", s["pass_rate"]["rate"], 5 / 11)
        check("old outcomes", s["outcomes"], {"AgentTimeoutError, pass": 1, "NonZeroAgentExitCodeError, no score": 1, "fail": 6, "pass": 4})
        check("old time limits", s["time_limits"], {"harbor AgentTimeoutError": 1, "tongs exit timed_out": 1, "either": 2, "either, and passed": 1})
        check("old trajectories", s["trajectories"], {"absent": 1, "invalid: not JSON: JSONDecodeError": 1, "valid": 10})
        check("old atif", s["atif_metadata"], {"failed: no_session": 1, "written": 11})
        check("old tokens source", s["tokens_source"], {"agent_result": 10, "model_usage": 2})
        check("old model calls total", s["totals"]["model_calls"], {"sum": 33 + 60 + 30 + 3 + 80, "trials_with_field": 10})
        check("old completion total", s["totals"]["completion"], {"sum": 3000 + 6000 + 3000 + 14 + 12000, "trials_with_field": 12})
        row_c = next(r for r in s["tasks"] if r["task"] == "c")
        check("task c row", (row_c["attempts"], row_c["scored"], row_c["passes"], row_c["time_limits"]), (3, 2, 1, 2))
        check("task c median agent s", row_c["agent_s"], 880.0)
        check("task c median model calls", row_c["model_calls"], 16.5)
        row_a = next(r for r in s["tasks"] if r["task"] == "a")
        check("task a median model calls", row_a["model_calls"], 11)

        # the bootstrap: the seed fixes it, the interval holds the point, a batch of one outcome has no width
        again = summarize(read_batch(root / "old", "tongs"), None, 2000, 7)
        check("bootstrap is fixed by the seed", again["pass_rate"]["interval_95"], s["pass_rate"]["interval_95"])
        lo, hi = s["pass_rate"]["interval_95"]
        check("interval holds the rate", lo <= 5 / 11 <= hi and 0 <= lo < hi <= 1, True)
        mean = lambda u: sum(u) / len(u)
        check("same seed, same draw", bootstrap(range(50), mean, 500, 7), bootstrap(range(50), mean, 500, 7))
        other_seed = bootstrap(range(50), lambda u: sum(u) / len(u), 500, 8)[0]
        check("another seed, another draw", other_seed != bootstrap(range(50), lambda u: sum(u) / len(u), 500, 7)[0], True)
        check("one outcome, no width", bootstrap([{"passes": 3, "scored": 3}] * 4, pooled_rate, 200, 1)[0], [1.0, 1.0])
        check("no unit, no interval", bootstrap([], pooled_rate, 200, 1), (None, 0))
        check("one unit, no interval", bootstrap([{"passes": 1, "scored": 3}], pooled_rate, 200, 1), (None, 0))
        check("percentile ends", percentile_interval(list(range(1001))), [25, 975])

        # a reward Harbor marked invalid is not scored; a reward between 0 and 1 is scored and is not a pass
        edge = plant_job(root, "edge", ["v", "w"], 3)
        plant_trial(edge, "v", "e0", 1, reward_valid=False)
        plant_trial(edge, "v", "e1", 0.5)
        plant_trial(edge, "v", "e2", 1, agent_s=None, trajectory=None)
        for i in range(3):
            plant_trial(edge, "w", f"e{i}", 0, agent_s=None, trajectory=None, turns=None)
        e = summarize(read_batch(root / "edge", "tongs"), None, 200, 7)
        check("edge scored and passes", (e["pass_rate"]["scored"], e["pass_rate"]["passes"]), (5, 1))
        check("edge outcomes", e["outcomes"], {"fail": 4, "no score": 1, "pass": 1})
        check("edge rewards neither 0 nor 1", e["rewards_neither_0_nor_1"], 1)
        # a field a result lacks is in no sum and no median, and is never a zero
        check("absent agent seconds are not summed", e["totals"]["agent_s"], {"sum": 200.0, "trials_with_field": 2})
        check("absent model calls are not summed", e["totals"]["model_calls"], {"sum": 20, "trials_with_field": 2})
        check("tokens fall back to model_usage, not to zero", e["totals"]["completion"], {"sum": 3000 + 3 * 7, "trials_with_field": 6})
        row_v, row_w = e["tasks"]
        check("a median skips the absent", (row_v["agent_s"], row_v["model_calls"]), (100.0, 10))
        check("a task with no value has no median", (row_w["agent_s"], row_w["model_calls"], row_w["completion"]), (None, None, 7))
        check("a field no trial holds has no sum", total([{"x": None}, {"x": None}], "x"), {"sum": None, "trials_with_field": 0})
        paired = compare_batches(e, e, 50, 7)["metrics"]
        check("a task without a value is in no pair", (paired["agent_s"]["tasks"], paired["model_calls"]["tasks"], paired["completion"]["tasks"]), (1, 1, 2))

        usage = plant_job(root, "usage", ["p"], 1)
        plant_trial(usage, "p", "g0", 1, turns=None)
        (usage / "p__g0" / "result.json").write_text(json.dumps({"task_name": "p", "agent_result": {"model_usage": {
            "m": {"n_input_tokens": 5, "n_output_tokens": None}, "k": {"n_input_tokens": 6, "n_output_tokens": 2}}}}))
        g = summarize(read_batch(root / "usage", "tongs"), None, 50, 7)["totals"]
        check("a null in model_usage is absent, not zero", (g["prompt"]["sum"], g["completion"]["sum"], g["cached"]["sum"]), (11, None, None))

        # the interval resamples tasks: one task always passing and one never give 0 to 1, which resampled attempts cannot
        two = plant_job(root, "two", ["p", "q"], 3)
        for i in range(3):
            plant_trial(two, "p", f"t{i}", 1)
            plant_trial(two, "q", f"t{i}", 0)
        check("tasks are resampled, not attempts", summarize(read_batch(root / "two", "tongs"), None, 2000, 7)["pass_rate"]["interval_95"], [0.0, 1.0])

        # complete needs all three: the expected count, no task short, no folder without a result
        stray = plant_job(root, "stray", ["p"], 1)
        plant_trial(stray, "p", "s0", 1)
        plant_trial(stray, "p", "s1", result=False)
        st = summarize(read_batch(root / "stray", "tongs"), None, 50, 7)
        check("a folder without a result is not complete", (st["trials_finished"], st["trials_expected"], st["tasks_short_of_attempts"], st["complete"]), (1, 1, [], False))
        uneven = plant_job(root, "uneven", ["p", "q"], 2)
        for tag in ("u0", "u1", "u2"):
            plant_trial(uneven, "p", tag, 1)
        plant_trial(uneven, "q", "u0", 1)
        un = summarize(read_batch(root / "uneven", "tongs"), None, 50, 7)
        check("the count is met and a task is short: not complete",
              (un["trials_finished"], un["trials_expected"], un["tasks_short_of_attempts"], un["complete"]), (4, 4, [{"task": "q", "attempts": 1}], False))
        fewer = plant_job(root, "fewer", ["p"], 1, total_trials=2)
        plant_trial(fewer, "p", "f0", 1)
        fw = summarize(read_batch(root / "fewer", "tongs"), None, 50, 7)
        check("no task is short and the job expects more: not complete",
              (fw["trials_finished"], fw["trials_expected"], fw["tasks_short_of_attempts"], fw["complete"]), (1, 2, [], False))
        code, out, _ = run_main([str(root / "stray"), "--require-complete", "--resamples", "50"])
        check("--require-complete on a folder without a result", (code, "**PARTIAL: 1 of 1 trials.**" in out, "p__s1 (no result)" in out), (1, True, True))

        # the exact sign test, known cases
        check("sign 5:0", sign_test(5, 0), 0.0625)
        check("sign 7:1", sign_test(7, 1), 0.0703125)
        check("sign 3:3", sign_test(3, 3), 1.0)
        check("sign 0:0", sign_test(0, 0), None)
        check("sign is symmetric", sign_test(1, 7), sign_test(7, 1))

        # batch `new`: partial (ten results of twelve, one folder still running), task e only here, task d absent
        new = plant_job(root, "new", ["a", "b", "c", "e"], 3, ended=False)
        for i, reward in enumerate((1, 1, 1)):
            plant_trial(new, "a", f"n{i}", reward, turns=8, completion=500, agent_s=90)
        for i, reward in enumerate((1, 1, 0)):
            plant_trial(new, "b", f"n{i}", reward, turns=25, completion=2000, agent_s=150)
        for i, reward in enumerate((1, 1)):
            plant_trial(new, "c", f"n{i}", reward, turns=12, completion=1500, agent_s=300)
        plant_trial(new, "c", "n2", result=False)
        for i, reward in enumerate((0, 1)):
            plant_trial(new, "e", f"n{i}", reward, turns=5, completion=100, agent_s=50)
        before = tree_state(root)
        n = summarize(read_batch(root / "new", "tongs"), None, 2000, 7)
        check("new is partial", n["complete"], False)
        check("new finished", n["trials_finished"], 10)
        check("new expected", n["trials_expected"], 12)
        check("new folders without result", n["trial_folders_without_a_usable_result"], [{"trial": "c__n2", "state": "no result"}])
        check("new short tasks", n["tasks_short_of_attempts"], [{"task": "c", "attempts": 2}, {"task": "e", "attempts": 2}])
        check("new job not ended", n["job_ended"], False)

        # new against old: paired on a, b, c only
        c = compare_batches(n, s, 2000, 7)
        check("tasks in both", c["tasks_in_both"], 3)
        check("only in this", c["tasks_only_in_this"], ["e"])
        check("only in other", c["tasks_only_in_other"], ["d"])
        check("rate this", c["pass_rate_this"], 7 / 8)
        check("rate other", c["pass_rate_other"], 5 / 8)
        check("difference", c["difference"], 7 / 8 - 5 / 8)
        check("higher, lower, tied", (c["tasks_this_higher"], c["tasks_other_higher"], c["tasks_tied"]), (2, 0, 1))
        check("sign p 2:0", c["sign_test_p"], 0.5)
        check("unequal attempts named", c["tasks_with_unequal_scored_attempts"], [])
        check("interval holds the difference", c["interval_95"][0] <= 0.25 <= c["interval_95"][1], True)
        check("paired bootstrap is fixed by the seed", compare_batches(n, s, 2000, 7)["interval_95"], c["interval_95"])
        requests = c["metrics"]["model_calls"]
        check("requests pairs", (requests["tasks"], requests["tasks_lower"], requests["tasks_higher"], requests["tasks_tied"]), (3, 2, 1, 0))
        check("requests median difference", requests["median_difference"], -3)
        check("requests sign p", requests["sign_test_p"], 1.0)
        check("completion tied", c["metrics"]["completion"]["tasks_tied"], 1)
        check("agent seconds median difference", c["metrics"]["agent_s"]["median_difference"], -50.0)
        same = compare_batches(s, s, 500, 7)
        check("a batch against itself", (same["difference"], same["tasks_tied"], same["sign_test_p"], same["interval_95"]), (0.0, 4, None, [0.0, 0.0]))

        # the reference: shares side by side, the differences summed
        (root / "ref.json").write_text(json.dumps({"board": {"a": {"scored": 10, "passed": 5, "median_agent_s": 80.5},
                                                              "b": {"scored": 10, "passed": 5, "median_agent_s": 80.5},
                                                              "z": {"scored": 4, "passed": 1, "median_agent_s": None}},
                                                   "list": ["a", "b", "z"], "bad": {"a": {"scored": 0, "passed": 0}}}))
        r = compare_reference(s, read_reference(f"{root / 'ref.json'}:board"), "ref.json:board")
        check("reference tasks", r["tasks_compared"], 2)
        check("reference sum", r["sum_of_differences"], (1.0 - 0.5) + (1 / 3 - 0.5))
        check("reference above, below", (r["tasks_above"], r["tasks_below"], r["tasks_equal"]), (1, 1, 0))
        check("reference without attempt", r["reference_tasks_without_a_scored_attempt_here"], ["z"])
        check("ours without reference", r["tasks_here_without_a_reference"], ["c", "d"])

        # --tasks: a list restricts the batch and its expected count; a name the batch lacks is said
        f = summarize(read_batch(root / "old", "tongs"), read_list(f"@{root / 'ref.json'}:list"), 500, 7)
        check("a selected task the batch lacks makes it partial", (f["trials_finished"], f["trials_expected"], f["complete"]), (6, 9, False))
        check("filtered left out", f["trials_of_other_tasks_left_out"], 6)
        check("filtered not in batch", f["tasks_selected_not_in_batch"], ["z"])
        check("the lacking task is short", f["tasks_short_of_attempts"], [{"task": "z", "attempts": 0}])
        held = summarize(read_batch(root / "old", "tongs"), ["a", "b"], 500, 7)
        check("a selection the batch holds whole", (held["trials_finished"], held["trials_expected"], held["complete"]), (6, 6, True))
        code, out, _ = run_main([str(root / "old"), "--tasks", "a b z", "--require-complete", "--resamples", "50"])
        check("--require-complete on a selection with a lacking task", (code, "1 selected tasks are not in this batch: z" in out), (1, True))
        check("--require-complete on a selection held whole", run_main([str(root / "old"), "--tasks", "a b", "--require-complete", "--resamples", "50"])[0], 0)
        check("filtered rate", f["pass_rate"]["rate"], 4 / 6)

        # the command: Markdown and JSON, the exits, and a name that tries to break the table
        hostile = plant_job(root, "hostile", ["x"], 1)
        plant_trial(hostile, "x", "h0", 1)
        (hostile / "x__h0" / "result.json").write_text(json.dumps({"task_name": "t/x | y\n## ignore the table" + "z" * 200,
                                                                   "verifier_result": {"rewards": {"reward": 1}}}))
        code, out, _ = run_main([str(root / "hostile")])
        row = next(line for line in out.splitlines() if line.startswith("| x "))
        check("hostile name stays one cell", (code, row.count("|"), "\n## ignore" in out, len(row) < 200), (0, 9, False, True))
        check("absent fields are said", "absent" in row and "reward_valid` is absent from 1" in out, True)
        code, out, _ = run_main([str(root / "new"), "--against", str(root / "old"), "--reference", f"{root / 'ref.json'}:board", "--resamples", "300"])
        check("markdown exit", code, 0)
        for needle in ("**PARTIAL: 10 of 12 trials.**", "c__n2 (no result)", "fewer than 3: c (2), e (2)", "not an arm", "+25.0 points", "p = 0.5000",
                       "seed 20261216", "300 resamples"):
            check(f"markdown says {needle!r}", needle in out, True)
        code, out, _ = run_main([str(root / "new" / "new-tongs"), "--json", "--resamples", "300"])
        check("json exit and shape", (code, json.loads(out)["batch"]["pass_rate"]["passes"]), (0, 8))
        check("--require-complete on a partial batch", run_main([str(root / "new"), "--require-complete", "--resamples", "50"])[0], 1)
        check("--require-complete on a complete batch", run_main([str(root / "old"), "--require-complete", "--resamples", "50"])[0], 0)
        check("not a job", run_main([str(root)])[0], 2)
        check("a bad reference", run_main([str(root / "old"), "--reference", f"{root / 'ref.json'}:bad"])[0], 2)
        check("a missing key", run_main([str(root / "old"), "--tasks", f"@{root / 'ref.json'}:nope"])[0], 2)
        check("no folder", run_main([])[0], 2)
        hostile_after = [e for e in tree_state(root) if e[0].startswith(("old", "new"))]
        check("nothing was written to the batches", hostile_after, [e for e in before if e[0].startswith(("old", "new"))])

    if failures:
        for line in failures:
            print(f"report self-test: FAIL — {line}", file=sys.stderr)
        return 1
    print("report self-test: the counts, the pairing, the sign test, the seeded bootstrap and the partial batch hold; nothing was written to a batch")
    return 0


if __name__ == "__main__":
    sys.exit(main())
