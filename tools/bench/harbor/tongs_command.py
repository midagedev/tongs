#!/usr/bin/env python3
"""The command line a tongs trial runs in its task container, and the engine entry it may carry. No Harbor import:
tongs_harbor.py builds its command here, launch.sh and preflight.sh run this file on the host, and the self-test runs anywhere.

  tongs_command.py --check ENTRY [--tongs BINARY] [--key-env NAME]
      ENTRY is a JSON object or @FILE (a relative FILE is beside this script). Prints the entry as one line of JSON and exits 0, or
      names why it is refused and exits 65. With --tongs, BINARY's own `config` reads the config file a trial would be given, in a
      temporary folder: its refusal (an unknown key, a wrong value) is the refusal here, with its reason; a BINARY that cannot run
      on this host is `engine_entry_unchecked` on stderr and the exit stays 0. With --key-env, an entry that holds the content of
      the variable NAME anywhere is refused.
  tongs_command.py --self-test
      the command with no entry is the one tongs_harbor.py built itself before this file, byte for byte; the command with one;
      every refusal
"""

import json
import os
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

# WHY: the adapter writes the first three from Harbor's own arguments; `key` is no key of an engine, and is named so that the
# refusal says where a key goes. tongs's engine entry has no other key that carries a secret or a header (docs/config.md).
RESERVED = ("endpoint", "model", "key_env", "key")
# PIN(2026-12-17): the entry travels as one `sh -c` argument, which a Linux container refused with E2BIG above 128 KiB
# [m: the review of the change that added the option, one container, 2026-12-17]; an eighth of that
MAX_ENTRY_BYTES = 16384
MAX_ENTRY_DEPTH = 32
HERE = Path(__file__).resolve().parent


class EngineEntryError(ValueError):
    pass


def _unique(pairs: list) -> dict:
    seen = {}
    for name, inner in pairs:
        if name in seen:
            raise EngineEntryError(f"engine_entry_duplicate_key: {name!r} is written twice in one object; which one is meant is not guessed")
        seen[name] = inner
    return seen


def _strings(value):
    todo = [(value, 1)]
    while todo:
        here, depth = todo.pop()
        if depth > MAX_ENTRY_DEPTH:
            raise EngineEntryError(f"engine_entry_too_deep: the entry nests more than {MAX_ENTRY_DEPTH} levels")
        if isinstance(here, dict):
            for name, inner in here.items():
                yield str(name)
                todo.append((inner, depth + 1))
        elif isinstance(here, list):
            todo.extend((inner, depth + 1) for inner in here)
        elif isinstance(here, str):
            yield here


def engine_entry(given, secret: str | None = None) -> dict:
    """The extra keys of the engine's entry, from a JSON object, its text, or @FILE (a relative FILE is beside this script). A
    refusal is an EngineEntryError whose text starts with its name and never holds a value of the entry. `secret` is a key's own
    text, when the caller has it: an entry that holds it anywhere is refused."""
    value = given
    if isinstance(given, str):
        text = given
        if given.startswith("@"):
            path = HERE / given[1:]
            try:
                if path.stat().st_size > 4 * MAX_ENTRY_BYTES:
                    raise EngineEntryError(f"engine_entry_too_large: {path} is more than {4 * MAX_ENTRY_BYTES} bytes")
                text = path.read_text(encoding="utf-8")
            except (OSError, UnicodeError) as exc:
                raise EngineEntryError(f"engine_entry_unreadable: {path}: {type(exc).__name__}") from None
        if len(text) > 4 * MAX_ENTRY_BYTES:
            raise EngineEntryError(f"engine_entry_too_large: the entry's text is more than {4 * MAX_ENTRY_BYTES} characters")
        try:
            value = json.loads(text, object_pairs_hook=_unique)
        except RecursionError:
            raise EngineEntryError(f"engine_entry_too_deep: the entry nests more than {MAX_ENTRY_DEPTH} levels") from None
        except ValueError as exc:
            if isinstance(exc, EngineEntryError):
                raise
            raise EngineEntryError("engine_entry_not_json: the entry is not JSON; give a JSON object or @FILE") from None
    if not isinstance(value, dict):
        raise EngineEntryError(f"engine_entry_not_object: the entry is a JSON {type(value).__name__}, not an object")
    theirs = [name for name in RESERVED if name in value]
    if theirs:
        raise EngineEntryError(
            f"engine_entry_reserved_key: {', '.join(theirs)}: the adapter writes endpoint, model and key_env from Harbor's --base-url, -m and "
            "--api-key-name, and an entry holds no key: the key stays in the host's proxy (TB_KEY_ENV)"
        )
    texts = list(_strings(value))
    if secret and any(secret in text for text in texts):
        raise EngineEntryError("engine_entry_holds_key: the entry holds the key itself; it is recorded with the results and read by every task container")
    try:
        size = len(json.dumps(value, sort_keys=True, ensure_ascii=True, allow_nan=False))
    except (TypeError, ValueError, RecursionError):
        raise EngineEntryError("engine_entry_not_json: the entry holds a value JSON cannot write") from None
    if size > MAX_ENTRY_BYTES:
        raise EngineEntryError(f"engine_entry_too_large: the entry is {size} bytes as JSON, more than {MAX_ENTRY_BYTES}")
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


def tongs_reads(binary: str, entry: dict) -> tuple[str, str]:
    """(`read`, ""), (`refused`, tongs's reason) or (`unchecked`, why BINARY's `config` gave no verdict). It asks no server."""
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / CONFIG_NAME
        path.write_text(config_text(endpoint="http://127.0.0.1:9/v1", model="model", key_env="LOCAL_KEY", entry=entry) + "\n")
        try:
            done = subprocess.run([binary, "config", "--config", str(path), "--engine", ENGINE], cwd=folder, stdin=subprocess.DEVNULL, capture_output=True, timeout=20, check=False)
        except (OSError, subprocess.TimeoutExpired) as exc:
            return "unchecked", f"{binary} did not run on this host ({type(exc).__name__}: {exc})"
        said = done.stderr.decode(errors="replace").strip().replace(str(path), CONFIG_NAME)[-600:]
        if done.returncode == 0:
            return "read", ""
        # WHY: 78 is the exit of tongs's own refusal of a config file; any other end (a signal, a loader's error) is no verdict
        if done.returncode == 78 and said:
            return "refused", said
        return "unchecked", f"{binary} config ended {done.returncode} with no verdict on the file ({said or 'it said nothing'})"


_BEFORE = (
    "mkdir -p /logs/agent/tongs-state; "
    'SE=""; for n in $(env | sed -n "s/^\\([A-Za-z_][A-Za-z0-9_]*\\)=.*/\\1/p"); do '
    'case " PATH HOME LANG LC_ALL TERM TMPDIR USER PWD OLDPWD SHLVL _ HOSTNAME LOCAL_KEY " in *" $n "*) ;; *) SE="$SE --shell-env $n";; esac; done; '
    "/usr/local/bin/tongs run - --endpoint http://host.docker.internal:18201/v1 --model qwen4 --key-env LOCAL_KEY "
    "--state-dir /logs/agent/tongs-state --mode all --sandbox off --json --json-deltas off --effort high --timeout 880  $SE "
    "< /tmp/tongs-instruction-0.txt > /logs/agent/tongs.jsonl 2> /logs/agent/tongs.stderr; echo $? > /logs/agent/tongs.rc"
)


_QUOTED = (
    "mkdir -p /logs/agent/tongs-state; "
    """printf '%s\\n' '{"engines": {"bench": {"budget_field": "reasoning.max_tokens", "endpoint": "http://host.docker.internal:18201/v1", """
    """"extra_body": {"prompt_cache_key": "a", "provider": {"only": ["it'"'"'s caf\\u00e9"]}}, "key_env": "LOCAL_KEY", "model": "vendor/qwen4 35b", "vision": true}}}' """
    "> /logs/agent/tongs-config.json; "
    'SE=""; for n in $(env | sed -n "s/^\\([A-Za-z_][A-Za-z0-9_]*\\)=.*/\\1/p"); do '
    'case " PATH HOME LANG LC_ALL TERM TMPDIR USER PWD OLDPWD SHLVL _ HOSTNAME LOCAL_KEY " in *" $n "*) ;; *) SE="$SE --shell-env $n";; esac; done; '
    "/usr/local/bin/tongs run - --config /logs/agent/tongs-config.json --engine bench "
    "--state-dir /logs/agent/tongs-state --mode all --sandbox off --json --json-deltas off --max-turns 7 --no-memory $SE "
    """< '/tmp/it'"'"'s here/\uc9c0\uc2dc.txt' > /logs/agent/tongs.jsonl 2> /logs/agent/tongs.stderr; echo $? > /logs/agent/tongs.rc"""
)


def self_test() -> int:
    failed: list[str] = []

    def check(name: str, held: bool) -> None:
        if not held:
            failed.append(name)

    def refused(name: str, given, secret: str | None = None) -> None:
        try:
            engine_entry(given, secret)
            check(f"refused {name}: {str(given)[:60]!r}", False)
        except EngineEntryError as exc:
            said = str(exc)
            check(f"refused {name}: {str(given)[:60]!r} (said {said.split(':', 1)[0]})", said.startswith(f"{name}: "))
            check(f"the refusal {name} holds no value of the entry", "hunter2hunter2" not in said)

    trial = dict(endpoint="http://host.docker.internal:18201/v1", model="qwen4", key_env="LOCAL_KEY", mode="all", sandbox="off", cli="--effort high --timeout 880", extra="", instruction_path="/tmp/tongs-instruction-0.txt")
    check("no entry: the command of before the option", run_command(**trial) == _BEFORE)
    check("no entry: an explicit None is the same", run_command(**trial, entry=None) == _BEFORE)

    quoted = dict(trial, model="vendor/qwen4 35b", instruction_path="/tmp/it's here/\uc9c0\uc2dc.txt", cli="--max-turns 7", extra="--no-memory")
    entry = engine_entry('{"vision": true, "extra_body": {"provider": {"only": ["it\'s caf\u00e9"]}, "prompt_cache_key": "a"}, "budget_field": "reasoning.max_tokens"}')
    with_entry = run_command(**quoted, entry=entry)
    check("entry: the command with an instruction path and an entry that need quoting, byte for byte", with_entry == _QUOTED)
    written = with_entry.split("mkdir -p /logs/agent/tongs-state; ", 1)[1].split(" > /logs/agent/tongs-config.json; ", 1)[0]
    try:
        printed = subprocess.run(["sh", "-c", written], capture_output=True, timeout=20, check=False).stdout.decode()
        engine = json.loads(printed)["engines"]["bench"]
    except (OSError, ValueError, KeyError, subprocess.TimeoutExpired):
        printed, engine = "", {}
    check("entry: sh prints one line of ASCII JSON", printed.endswith("}\n") and printed.count("\n") == 1 and printed.isascii())
    check("entry: the three keys are the adapter's", (engine.get("endpoint"), engine.get("model"), engine.get("key_env")) == (trial["endpoint"], "vendor/qwen4 35b", "LOCAL_KEY"))
    check("entry: the given keys are in it", engine.get("vision") is True and engine.get("extra_body") == {"provider": {"only": ["it's caf\u00e9"]}, "prompt_cache_key": "a"} and engine.get("budget_field") == "reasoning.max_tokens")
    theirs = json.loads(config_text(endpoint="E", model="M", key_env="K", entry={"endpoint": "x", "model": "x", "key_env": "x", "vision": True}))["engines"]["bench"]
    check("entry: a key of the adapter's is the adapter's even in an entry nothing refused", theirs == {"endpoint": "E", "model": "M", "key_env": "K", "vision": True})
    check("entry: an object is taken as its text is", engine_entry({"vision": True}) == engine_entry('{"vision":true}') == {"vision": True})
    check("entry: an empty object is an entry", "--engine bench" in run_command(**trial, entry=engine_entry("{}")))

    refused("engine_entry_not_json", "{vision: true}")
    refused("engine_entry_not_json", "")
    refused("engine_entry_not_json", '{"context": NaN}')
    refused("engine_entry_not_json", {"context": float("nan")})
    refused("engine_entry_not_object", "[1]")
    refused("engine_entry_not_object", "true")
    refused("engine_entry_not_object", ["vision"])
    refused("engine_entry_reserved_key", '{"endpoint": "http://127.0.0.1:9"}')
    refused("engine_entry_reserved_key", '{"model": "m"}')
    refused("engine_entry_reserved_key", '{"key_env": "NAME"}')
    refused("engine_entry_reserved_key", '{"key": "x"}')
    refused("engine_entry_duplicate_key", '{"vision": true, "vision": false}')
    refused("engine_entry_duplicate_key", '{"extra_body": {"a": 1, "a": 2}}')
    refused("engine_entry_too_deep", '{"extra_body": ' + "[" * (MAX_ENTRY_DEPTH + 1) + "]" * (MAX_ENTRY_DEPTH + 1) + "}")
    refused("engine_entry_too_deep", '{"extra_body": ' + "[" * 5000 + "]" * 5000 + "}")
    refused("engine_entry_too_large", {"extra_body": {"grammar": "a" * MAX_ENTRY_BYTES}})
    refused("engine_entry_too_large", '{"vision": true}' + " " * 4 * MAX_ENTRY_BYTES)
    refused("engine_entry_holds_key", {"extra_body": {"user": "hunter2hunter2"}}, "hunter2hunter2")
    refused("engine_entry_holds_key", {"extra_body": {"a": [{"b": "Bearer hunter2hunter2"}]}}, "hunter2hunter2")
    refused("engine_entry_holds_key", {"extra_body": {"hunter2hunter2": 1}}, "hunter2hunter2")
    refused("engine_entry_unreadable", "@/nonexistent/entry.json")
    refused("engine_entry_unreadable", "@no-such-entry-beside-this-script.json")
    names_only = {"extra_body": {"prompt_cache_key": "a", "sort_key": "b", "response_format": {"json_schema": {"properties": {"api_key": {"type": "string"}}}}, "pin": "0123456789abcdef" * 4, "url": "https://host.example/a/long/path/of/forty/characters/000"}}
    for fine, secret in (
        (names_only, None),
        (names_only, "hunter2hunter2"),
        ({"extra_body": {"reasoning": {"max_tokens": 16384}}, "effort_budgets": {"low": 1024, "max": -1}}, None),
        ('{"extra_body": ' + "[" * (MAX_ENTRY_DEPTH - 1) + "]" * (MAX_ENTRY_DEPTH - 1) + "}", None),
        ({"extra_body": {"grammar": "a" * (MAX_ENTRY_BYTES - 64)}}, None),
    ):
        try:
            engine_entry(fine, secret)
        except EngineEntryError as exc:
            check(f"taken: {str(fine)[:60]!r} ({exc})", False)
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "entry.json"
        path.write_text('{"vision": true}\n')
        check("@FILE with a whole path is read", engine_entry(f"@{path}") == {"vision": True})
        for script, verdict in (("exit 0", "read"), ("echo 'tongs: config_unknown_key: no' >&2; exit 78", "refused"), ("exit 78", "unchecked"), ("kill -SEGV $$", "unchecked"), ("exit 126", "unchecked")):
            stand_in = Path(folder) / "tongs"
            stand_in.write_text(f"#!/bin/sh\n{script}\n")
            stand_in.chmod(0o755)
            got, why = tongs_reads(str(stand_in), {"vision": True})
            check(f"a tongs that does `{script}` is {verdict} (got {got}: {why})", got == verdict and (got == "read") == (why == ""))
        got, why = tongs_reads(str(path), {"vision": True})
        check(f"a file that is no program is unchecked, with a reason (got {got}: {why})", got == "unchecked" and "Error" in why)
        got, why = tongs_reads(str(Path(folder) / "absent"), {"vision": True})
        check(f"no binary is unchecked, with a reason (got {got}: {why})", got == "unchecked" and "FileNotFoundError" in why)

    for name in failed:
        print(f"tongs_command.py: self-test failed: {name}", file=sys.stderr)
    if not failed:
        print("tongs_command.py: self-test ok")
    return 1 if failed else 0


def check(argv: list[str]) -> int:
    given, binary, key_env = argv[0], None, None
    rest = argv[1:]
    while rest:
        if len(rest) < 2 or rest[0] not in ("--tongs", "--key-env"):
            return usage()
        binary, key_env = (rest[1], key_env) if rest[0] == "--tongs" else (binary, rest[1])
        rest = rest[2:]
    try:
        entry = engine_entry(given, os.environ.get(key_env) if key_env else None)
    except EngineEntryError as exc:
        print(f"tongs_command.py: {exc}", file=sys.stderr)
        return 65
    if binary is not None:
        verdict, why = tongs_reads(binary, entry)
        if verdict == "refused":
            print(f"tongs_command.py: engine_entry_refused: {why}", file=sys.stderr)
            return 65
        if verdict == "unchecked":
            print(f"tongs_command.py: engine_entry_unchecked: tongs did not read the entry's keys here, so a key it does not know fails each trial with exit 78: {why}", file=sys.stderr)
    print(json.dumps(entry, sort_keys=True, ensure_ascii=True, separators=(",", ":")))
    return 0


def usage() -> int:
    print("usage: tongs_command.py --check ENTRY [--tongs BINARY] [--key-env NAME] | --self-test", file=sys.stderr)
    return 64


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if len(argv) >= 2 and argv[0] == "--check":
        return check(argv[1:])
    return usage()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
