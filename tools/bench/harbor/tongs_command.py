#!/usr/bin/env python3
"""The command line a tongs trial runs in its task container. No Harbor import: tongs_harbor.py builds its command here, and the
self-test runs anywhere.

  tongs_command.py --self-test    the command is the one tongs_harbor.py built itself before this file, byte for byte
"""

import shlex
import sys

BIN = "/usr/local/bin/tongs"
# WHY: Harbor's agent log mount: whatever lands here is in <trial>/agent on the host
LOGS = "/logs/agent"
OUT = "tongs.jsonl"
ERR = "tongs.stderr"
RC = "tongs.rc"
STATE_NAME = "tongs-state"
STATE = f"{LOGS}/{STATE_NAME}"
# WHY: names tongs's shell already receives, or that must never reach it
SKIP_ENV = "PATH HOME LANG LC_ALL TERM TMPDIR USER PWD OLDPWD SHLVL _ HOSTNAME"


def run_command(*, endpoint: str, model: str, key_env: str, mode: str, sandbox: str, cli: str, extra: str, instruction_path: str) -> str:
    engine = ["--endpoint", endpoint, "--model", model, "--key-env", key_env]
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
        f"mkdir -p {STATE}; {pass_env}"
        f"{BIN} {head} {cli} {extra} $SE < {shlex.quote(instruction_path)} "
        f"> {LOGS}/{OUT} 2> {LOGS}/{ERR}; echo $? > {LOGS}/{RC}"
    )


_BEFORE = (
    "mkdir -p /logs/agent/tongs-state; "
    'SE=""; for n in $(env | sed -n "s/^\\([A-Za-z_][A-Za-z0-9_]*\\)=.*/\\1/p"); do '
    'case " PATH HOME LANG LC_ALL TERM TMPDIR USER PWD OLDPWD SHLVL _ HOSTNAME LOCAL_KEY " in *" $n "*) ;; *) SE="$SE --shell-env $n";; esac; done; '
    "/usr/local/bin/tongs run - --endpoint http://host.docker.internal:18201/v1 --model qwen4 --key-env LOCAL_KEY "
    "--state-dir /logs/agent/tongs-state --mode all --sandbox off --json --json-deltas off --effort high --timeout 880  $SE "
    "< /tmp/tongs-instruction-0.txt > /logs/agent/tongs.jsonl 2> /logs/agent/tongs.stderr; echo $? > /logs/agent/tongs.rc"
)


def self_test() -> int:
    trial = dict(endpoint="http://host.docker.internal:18201/v1", model="qwen4", key_env="LOCAL_KEY", mode="all", sandbox="off", cli="--effort high --timeout 880", extra="", instruction_path="/tmp/tongs-instruction-0.txt")
    if run_command(**trial) != _BEFORE:
        print("tongs_command.py: self-test failed: the command of before this file", file=sys.stderr)
        return 1
    print("tongs_command.py: self-test ok")
    return 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    print("usage: tongs_command.py --self-test", file=sys.stderr)
    return 64


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
