#!/usr/bin/env python3
"""The command line a tongs trial runs in its task container, and the engine entry it may carry. No Harbor import:
tongs_harbor.py builds its command here, launch.sh and preflight.sh run this file on the host, and the self-test runs anywhere.

  tongs_command.py --check ENTRY [--tongs BINARY]   ENTRY is a JSON object or @FILE. Prints the entry as one line of JSON and exits 0,
                                                    or names why it is refused and exits 65. With --tongs, BINARY (a tongs that runs
                                                    on this host) also reads the config file a trial would be given, in a temporary
                                                    folder, and its refusal (an unknown key, a wrong value) is the refusal here.
  tongs_command.py --self-test                      the command with no entry is the one tongs_harbor.py built itself before this file, byte for byte; the
                                                    command with one; every refusal
"""

import json
import re
import shlex
import subprocess
import sys
import tempfile
from pathlib import Path

BIN = "/usr/local/bin/tongs"
# WHY: Harbor's agent log mount: whatever lands here is in <trial>/agent on the host
LOGS = "/logs/agent"
OUT = "tongs.jsonl"
ERR = "tongs.stderr"
RC = "tongs.rc"
STATE_NAME = "tongs-state"
STATE = f"{LOGS}/{STATE_NAME}"
CONFIG_NAME = "tongs-config.json"
CONFIG = f"{LOGS}/{CONFIG_NAME}"
ENGINE = "bench"
# WHY: names tongs's shell already receives, or that must never reach it
SKIP_ENV = "PATH HOME LANG LC_ALL TERM TMPDIR USER PWD OLDPWD SHLVL _ HOSTNAME"

# WHY: the adapter writes these three from Harbor's own arguments, and `key` would be a credential in a file a container holds
RESERVED = ("endpoint", "model", "key_env", "key")
_SECRET_NAME = re.compile(
    r"(?i)(.*[_-])?(key|api[_-]?key|apikey|secret|password|passwd|authorization|bearer|credentials?)|(.*[_-])?(access|auth|bearer|refresh|api|id|session)[_-]?token|token"
)
_SECRET_VALUE = re.compile(
    r"sk-[A-Za-z0-9_-]{8,}|gh[pousr]_[A-Za-z0-9]{8,}|github_pat_|AKIA[0-9A-Z]{12,}|xox[abprs]-|-----BEGIN [A-Z ]*PRIVATE KEY|(?i:bearer\s+\S)|eyJ[A-Za-z0-9_-]{10,}\."
)
# WHY: a long run of letters and digits, both in it, is how a key looks when no prefix names it; a model id or an address has
# a `-`, `.` or `/` before 32 of them
_OPAQUE = re.compile(r"[A-Za-z0-9+=]{32,}")


class EngineEntryError(ValueError):
    pass


def _credential_at(value, path: str) -> str | None:
    if isinstance(value, dict):
        for name, inner in value.items():
            here = f"{path}.{name}"
            if _SECRET_NAME.fullmatch(name):
                return f"{here} is named as a credential is"
            found = _credential_at(inner, here)
            if found:
                return found
    elif isinstance(value, list):
        for index, inner in enumerate(value):
            found = _credential_at(inner, f"{path}[{index}]")
            if found:
                return found
    elif isinstance(value, str):
        if _SECRET_VALUE.search(value):
            return f"the value at {path} is shaped like a credential"
        for run in _OPAQUE.findall(value):
            if re.search(r"[A-Za-z]", run) and re.search(r"[0-9]", run):
                return f"the value at {path} holds {len(run)} characters shaped like a key"
    return None


def engine_entry(given) -> dict:
    """The extra keys of the engine's entry, from a JSON object, its text, or @FILE. A refusal is an EngineEntryError whose text
    starts with its name and never holds a value of the entry."""
    value = given
    if isinstance(given, str):
        text = given
        if given.startswith("@"):
            try:
                text = Path(given[1:]).read_text()
            except (OSError, UnicodeError) as exc:
                raise EngineEntryError(f"engine_entry_unreadable: {given[1:]}: {type(exc).__name__}") from None
        try:
            value = json.loads(text)
        except (ValueError, RecursionError):
            raise EngineEntryError("engine_entry_not_json: the entry is not JSON; give a JSON object or @FILE") from None
    if not isinstance(value, dict):
        raise EngineEntryError(f"engine_entry_not_object: the entry is a JSON {type(value).__name__}, not an object")
    theirs = [name for name in RESERVED if name in value]
    if theirs:
        raise EngineEntryError(
            f"engine_entry_reserved_key: {', '.join(theirs)}: the adapter writes endpoint, model and key_env from Harbor's --base-url, -m and "
            "--api-key-name, and an entry holds no key"
        )
    found = _credential_at(value, "engine_entry")
    if found:
        raise EngineEntryError(f"engine_entry_credential: {found}; a container reads this file, and a key belongs in the host's proxy")
    try:
        json.dumps(value, allow_nan=False)
    except (TypeError, ValueError):
        raise EngineEntryError("engine_entry_not_json: the entry holds a value JSON cannot write") from None
    return value


def config_text(*, endpoint: str, model: str, key_env: str, entry: dict) -> str:
    engine = {**entry, "endpoint": endpoint, "model": model, "key_env": key_env}
    return json.dumps({"engines": {ENGINE: engine}}, sort_keys=True, ensure_ascii=True, allow_nan=False)


def run_command(*, endpoint: str, model: str, key_env: str, mode: str, sandbox: str, cli: str, extra: str, instruction_path: str, entry: dict | None = None) -> str:
    if entry is None:
        engine = ["--endpoint", endpoint, "--model", model, "--key-env", key_env]
        write_config = ""
    else:
        engine = ["--config", CONFIG, "--engine", ENGINE]
        text = config_text(endpoint=endpoint, model=model, key_env=key_env, entry=entry)
        write_config = f"printf '%s\\n' {shlex.quote(text)} > {CONFIG}; "
    # WHY: the state folder is per trial, under the log mount, so no notes leak between trials
    flags = ["run", "-", *engine, "--state-dir", STATE, "--mode", mode, "--sandbox", sandbox, "--json", "--json-deltas", "off"]
    head = " ".join(shlex.quote(f) for f in flags)
    # WHY: the task image's own ENV (PYTHONPATH, DEBIAN_FRONTEND, JAVA_HOME ...) reaches the model's commands under docker exec
    # for every other harness; tongs starts `shell` with PATH HOME LANG LC_ALL TERM TMPDIR USER only. Pass every other name.
    pass_env = (
        f'SE=""; for n in $(env | sed -n "s/^\\([A-Za-z_][A-Za-z0-9_]*\\)=.*/\\1/p"); do '
        f'case " {SKIP_ENV} {key_env} " in *" $n "*) ;; *) SE="$SE --shell-env $n";; esac; done; '
    )
    return (
        f"mkdir -p {STATE}; {write_config}{pass_env}"
        f"{BIN} {head} {cli} {extra} $SE < {shlex.quote(instruction_path)} "
        f"> {LOGS}/{OUT} 2> {LOGS}/{ERR}; echo $? > {LOGS}/{RC}"
    )


def tongs_reads(binary: str, entry: dict) -> str | None:
    """None when BINARY's `config` reads the file a trial would be given, else why not. It asks no server."""
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / CONFIG_NAME
        path.write_text(config_text(endpoint="http://127.0.0.1:9/v1", model="model", key_env="LOCAL_KEY", entry=entry) + "\n")
        try:
            done = subprocess.run([binary, "config", "--config", str(path), "--engine", ENGINE], cwd=folder, stdin=subprocess.DEVNULL, capture_output=True, timeout=20, check=False)
        except (OSError, subprocess.TimeoutExpired) as exc:
            return f"engine_entry_unchecked: {binary} did not run ({type(exc).__name__})"
        if done.returncode != 0:
            said = done.stderr.decode(errors="replace").strip().replace(str(path), CONFIG_NAME)
            return f"engine_entry_refused: tongs config exits {done.returncode}: {said[-600:]}"
    return None


_BEFORE = (
    "mkdir -p /logs/agent/tongs-state; "
    'SE=""; for n in $(env | sed -n "s/^\\([A-Za-z_][A-Za-z0-9_]*\\)=.*/\\1/p"); do '
    'case " PATH HOME LANG LC_ALL TERM TMPDIR USER PWD OLDPWD SHLVL _ HOSTNAME LOCAL_KEY " in *" $n "*) ;; *) SE="$SE --shell-env $n";; esac; done; '
    "/usr/local/bin/tongs run - --endpoint http://host.docker.internal:18201/v1 --model qwen4 --key-env LOCAL_KEY "
    "--state-dir /logs/agent/tongs-state --mode all --sandbox off --json --json-deltas off --effort high --timeout 880  $SE "
    "< /tmp/tongs-instruction-0.txt > /logs/agent/tongs.jsonl 2> /logs/agent/tongs.stderr; echo $? > /logs/agent/tongs.rc"
)


def self_test() -> int:
    failed: list[str] = []

    def check(name: str, held: bool) -> None:
        if not held:
            failed.append(name)

    trial = dict(endpoint="http://host.docker.internal:18201/v1", model="qwen4", key_env="LOCAL_KEY", mode="all", sandbox="off", cli="--effort high --timeout 880", extra="", instruction_path="/tmp/tongs-instruction-0.txt")
    check("no entry: the command of before the option", run_command(**trial) == _BEFORE)
    check("no entry: an explicit None is the same", run_command(**trial, entry=None) == _BEFORE)

    entry = engine_entry('{"vision": true, "extra_body": {"provider": {"only": ["it\'s one"]}}, "budget_field": "reasoning.max_tokens"}')
    with_entry = run_command(**trial, entry=entry)
    words = shlex.split(with_entry.split(f"{BIN} ", 1)[1].split(" $SE", 1)[0])
    check("entry: --config and --engine", words[:6] == ["run", "-", "--config", CONFIG, "--engine", ENGINE])
    check("entry: no --endpoint, --model or --key-env", not {"--endpoint", "--model", "--key-env"} & set(words))
    check("entry: the rest of the flags as before", words[6:] == shlex.split(_BEFORE.split("--key-env LOCAL_KEY ", 1)[1].split(" $SE", 1)[0]))
    check("entry: the key's name still stays out of --shell-env", " HOSTNAME LOCAL_KEY " in with_entry)
    written = with_entry.split("mkdir -p /logs/agent/tongs-state; ", 1)[1].split(f" > {CONFIG}; ", 1)[0]
    try:
        printed = subprocess.run(["sh", "-c", written], capture_output=True, timeout=20, check=False).stdout.decode()
        engine = json.loads(printed)["engines"][ENGINE]
    except (OSError, ValueError, KeyError, subprocess.TimeoutExpired):
        printed, engine = "", {}
    check("entry: sh prints one line of JSON", printed.endswith("}\n") and printed.count("\n") == 1)
    check("entry: the three keys are the adapter's", (engine.get("endpoint"), engine.get("model"), engine.get("key_env")) == (trial["endpoint"], "qwen4", "LOCAL_KEY"))
    check("entry: the given keys are in it", engine.get("vision") is True and engine.get("extra_body") == {"provider": {"only": ["it's one"]}} and engine.get("budget_field") == "reasoning.max_tokens")
    check("entry: an object is taken as its text is", engine_entry({"vision": True}) == engine_entry('{"vision":true}') == {"vision": True})
    check("entry: an empty object is an entry", "--engine" in run_command(**trial, entry=engine_entry("{}")))

    prefixed = "s" + "k-" + "a1b2c3d4e5f6"
    opaque = "a1B2" * 9
    refusals = [
        ("engine_entry_not_json", "{vision: true}"),
        ("engine_entry_not_json", ""),
        ("engine_entry_not_object", "[1]"),
        ("engine_entry_not_object", "true"),
        ("engine_entry_not_object", ["vision"]),
        ("engine_entry_reserved_key", '{"endpoint": "http://127.0.0.1:9"}'),
        ("engine_entry_reserved_key", '{"model": "m"}'),
        ("engine_entry_reserved_key", '{"key_env": "NAME"}'),
        ("engine_entry_reserved_key", '{"key": "x"}'),
        ("engine_entry_credential", {"extra_body": {"api_key": "x"}}),
        ("engine_entry_credential", {"extra_body": {"headers": {"Authorization": "x"}}}),
        ("engine_entry_credential", {"extra_body": {"access_token": "x"}}),
        ("engine_entry_credential", {"extra_body": {"user": prefixed}}),
        ("engine_entry_credential", {"extra_body": {"user": ["Bearer " + "abc"]}}),
        ("engine_entry_credential", {"extra_body": {"user": opaque}}),
        ("engine_entry_unreadable", "@/nonexistent/entry.json"),
    ]
    for name, given in refusals:
        try:
            engine_entry(given)
            check(f"refused {name}: {given!r}", False)
        except EngineEntryError as exc:
            said = str(exc)
            check(f"refused {name}: {given!r} (said {said.split(':', 1)[0]})", said.startswith(f"{name}: "))
            check(f"refusal of {name} holds no value", prefixed not in said and opaque not in said)
    for fine in ({"extra_body": {"reasoning": {"max_tokens": 16384}}}, {"effort_budgets": {"low": 1024, "max": -1}}, {"budget_field": "reasoning_budget_tokens"}, {"extra_body": {"provider": {"only": ["a-provider/fp8"], "allow_fallbacks": False}}}):
        try:
            engine_entry(fine)
        except EngineEntryError as exc:
            check(f"taken: {fine!r} ({exc})", False)
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "entry.json"
        path.write_text('{"vision": true}\n')
        check("@FILE is read", engine_entry(f"@{path}") == {"vision": True})

    for name in failed:
        print(f"tongs_command.py: self-test failed: {name}", file=sys.stderr)
    if not failed:
        print("tongs_command.py: self-test ok")
    return 1 if failed else 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if len(argv) in (2, 4) and argv[0] == "--check" and (len(argv) == 2 or argv[2] == "--tongs"):
        try:
            entry = engine_entry(argv[1])
        except EngineEntryError as exc:
            print(f"tongs_command.py: {exc}", file=sys.stderr)
            return 65
        why = tongs_reads(argv[3], entry) if len(argv) == 4 else None
        if why:
            print(f"tongs_command.py: {why}", file=sys.stderr)
            return 65
        print(json.dumps(entry, sort_keys=True, ensure_ascii=True, separators=(",", ":")))
        return 0
    print("usage: tongs_command.py --check ENTRY [--tongs BINARY] | --self-test", file=sys.stderr)
    return 64


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
