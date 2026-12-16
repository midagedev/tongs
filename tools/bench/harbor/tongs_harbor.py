"""Harbor installed-agent adapter for tongs. Written for Harbor 0.28.0; the copy the Terminal-Bench 2.1 jobs of 2026-12-13 ran
(README.md beside this file).

Run it with the module on PYTHONPATH:   -a tongs_harbor:Tongs
Agent options (--ak key=value):
  binary_dir=/abs/dir   host directory holding tongs-linux-x86_64 and tongs-linux-aarch64 (the archives' `tongs`, renamed)
  expect=SHA            text that `tongs --version` must contain (the pinned commit); a mismatch fails the setup
  mode=all              tongs run --mode   (default all: nobody to ask)
  sandbox=off           tongs run --sandbox  (default off: the container is the sandbox; see README)
  max_turns=N           tongs run --max-turns (default: tongs's own 100)
  reuse=SPEC            tongs run --reuse
  reasoning_effort=W    tongs run --effort (off|low|medium|high|xhigh|max)
  extra_args="..."      appended to the tongs command line, shell-quoted by you
  apt_extra=curl,git,build-essential   apt-get install these in the container before the run. Harbor's installers add curl (pi, opencode, mini,
                        aider), git (mini, aider), build-essential (mini) and nodejs/npm (opencode) to the task image; tongs installs nothing, so
                        without this the arms start in different containers. Default: none.
  atif=true             after the run, write the session as an ATIF trajectory to /logs/agent/trajectory.json (host: <trial>/agent/),
                        with `tongs sessions export --format atif`. A failed export is named in the trial's log and in
                        tongs-atif.rc / tongs-atif.stderr beside it, and changes nothing else. Default: true.
  atif_timeout_sec=N    the export's own limit in seconds; it runs inside the trial's agent limit. Default: 10.
"""

import contextlib
import json
import re
import shlex
import tomllib
import uuid
from pathlib import Path
from typing import Annotated, Literal, override

from pydantic import Field

from harbor.agents.agent_auth_resolution import (
    MissingModelCredentialError,
    ModelConnectionSpec,
    ProviderAccess,
    ResolvedModelConnection,
)
from harbor.agents.capabilities import AgentCapabilities
from harbor.agents.installed.base import (
    AgentAuthenticationError,
    BaseInstalledAgent,
    NetworkConnectionError,
    NonZeroAgentExitCodeError,
    with_prompt_template,
)
from harbor.agents.options import Cli, InstalledAgentOptions
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext
from harbor.models.model_api_format import ModelApiFormat

_BIN = "/usr/local/bin/tongs"
_LOGS = "/logs/agent"  # Harbor's agent log mount: whatever lands here is in <trial>/agent on the host
_OUT = "tongs.jsonl"  # --json stdout: the events and the last `result` object
_ERR = "tongs.stderr"
_RC = "tongs.rc"
_STATE = f"{_LOGS}/tongs-state"
# Harbor reads <trial>/agent/trajectory.json (trial.py, _sync_agent_output); the other two say how the export ended
_ATIF = "trajectory.json"
_ATIF_RC = "tongs-atif.rc"  # 0, or the export's exit, or no_session / empty_output / exec_failed
_ATIF_ERR = "tongs-atif.stderr"
# exits tongs documents for a run that happened: the verifier, not the exit, decides the score
_RAN = {0, 79, 80, 81}
# names tongs's shell already receives, or that must never reach it
_SKIP_ENV = "PATH HOME LANG LC_ALL TERM TMPDIR USER PWD OLDPWD SHLVL _ HOSTNAME"


class TongsOptions(InstalledAgentOptions):
    binary_dir: str | None = Field(default=None, description="Host dir with tongs-linux-x86_64 / tongs-linux-aarch64.")
    expect: str | None = Field(default=None, description="Text `tongs --version` must contain (commit pin).")
    mode: Literal["ask", "edits", "plan", "all"] = Field(default="all", description="tongs run --mode.")
    sandbox: Literal["work-folder", "off"] = Field(default="off", description="tongs run --sandbox.")
    max_turns: Annotated[int | None, Cli("--max-turns")] = Field(default=None, ge=1, description="Model turn bound.")
    reuse: Annotated[str | None, Cli("--reuse")] = Field(default=None, description="Server reuse rule.")
    reasoning_effort: Annotated[str | None, Cli("--effort")] = Field(default=None, description="tongs run --effort.")
    extra_args: str | None = Field(default=None, description="Raw extra tongs arguments.")
    apt_extra: str | None = Field(default=None, description="Space-separated apt packages to install before the run (same packages the other arms' installers add).")
    # tongs's own `--timeout <agent cap - cap_margin_sec>` so a run ends itself, journals and exits 81 before Harbor
    # cancels the docker exec (which leaves the tongs process running as an orphan). Off unless set.
    cap_margin_sec: int | None = Field(default=None, ge=1, description="Pass tongs --timeout = the trial's agent cap minus this many seconds.")
    atif: bool = Field(default=True, description="Write the session as ATIF to the agent log dir's trajectory.json after the run.")
    atif_timeout_sec: int = Field(default=10, ge=1, description="Limit of the ATIF export, in seconds.")


class Tongs(BaseInstalledAgent):
    capabilities = AgentCapabilities(base_url=True, reasoning_effort=True, atif=True)
    MODEL_CONNECTION = ModelConnectionSpec(
        base_url_destination_names={"default": None},
        agent_provider_access=ProviderAccess(
            api_key_candidate_names=["OPENAI_API_KEY"],
            base_url_candidate_names=["OPENAI_BASE_URL", "OPENAI_API_BASE"],
        ),
        supported_api_formats=[ModelApiFormat.OPENAI_CHAT_COMPLETIONS],
    )
    options_model = TongsOptions
    options: TongsOptions
    # tongs prints nothing of the model's transcript to the exec's stdout, and its failures are exits we map
    # ourselves: the built-in text patterns (rate limit, curl: (7) ...) must not reclassify them.
    ERROR_PATTERNS = []

    @classmethod
    @override
    def check_model_credentials(cls, connection, *, kwargs, env, explicit_env=None):
        if connection.user_supplied_base_url is None:
            raise MissingModelCredentialError("tongs needs --base-url: it has no hosted default here.")
        if cls._key_env_name(connection) is None:
            raise MissingModelCredentialError("tongs needs --api-key-name (a local server takes any dummy value).")

    @staticmethod
    def _key_env_name(access: ResolvedModelConnection) -> str | None:
        if access.api_key is None:
            return None
        return next((n for n, v in sorted(access.env.items()) if v == access.api_key), None)

    @staticmethod
    @override
    def name() -> str:
        return "tongs"

    @override
    def get_version_command(self) -> str | None:
        return f"{_BIN} --version"

    @override
    def parse_version(self, stdout: str) -> str:
        return stdout.strip().splitlines()[-1].strip()  # "tongs 0.1.0 (b48cb2c8a x86_64-unknown-linux-gnu)"

    @override
    async def install(self, environment: BaseEnvironment) -> None:
        if not self.options.binary_dir:
            raise ValueError("tongs: pass --ak binary_dir=/abs/dir (tongs-linux-x86_64, tongs-linux-aarch64); there is no release to download")
        arch = (await self.exec_as_root(environment, "uname -m")).stdout.strip()
        name = {"x86_64": "tongs-linux-x86_64", "amd64": "tongs-linux-x86_64", "aarch64": "tongs-linux-aarch64", "arm64": "tongs-linux-aarch64"}.get(arch)
        if name is None:
            raise ValueError(f"tongs: no binary for container arch {arch!r}")
        src = Path(self.options.binary_dir) / name
        if not src.is_file():
            raise FileNotFoundError(f"tongs binary for {arch} missing: {src}")
        if self.options.apt_extra:
            pkgs = shlex.join(p for p in re.split(r"[,\s]+", self.options.apt_extra) if p)  # comma or space separated
            # named failure, no silent skip: a task image without apt-get cannot give this arm the same tools
            await self.exec_as_root(environment, f"command -v apt-get >/dev/null && apt-get update && apt-get install -y {pkgs}", env={"DEBIAN_FRONTEND": "noninteractive"})
        tmp = f"/tmp/tongs-upload-{uuid.uuid4().hex}"
        await environment.upload_file(src, tmp)
        # one binary, no apt, no network: the glibc of every TB 2.1 image (debian 11, 13, ubuntu 24.04, python-slim) is >= 2.31
        out = await self.exec_as_root(environment, f"install -m 0755 {tmp} {_BIN} && rm -f {tmp} && {_BIN} --version")
        if self.options.expect and self.options.expect not in (out.stdout or ""):
            raise RuntimeError(f"tongs --version says {out.stdout!r}, expected it to contain {self.options.expect!r}")

    def _command(self, access: ResolvedModelConnection, key_env: str, instruction_path: str, timeout_sec: int | None = None) -> str:
        o = self.options
        endpoint = access.execution_base_url
        flags = [
            "run", "-", "--endpoint", endpoint, "--model", self.model_name.split("/", 1)[-1],
            "--key-env", key_env, "--state-dir", _STATE,  # per trial, under the log mount: no notes leak between trials
            "--mode", o.mode, "--sandbox", o.sandbox, "--json", "--json-deltas", "off",
        ]
        cli = self.build_cli_flags()  # --max-turns / --reuse / --effort when set
        if timeout_sec is not None:
            cli = f"{cli} --timeout {timeout_sec}".strip()
        extra = o.extra_args or ""
        head = " ".join(shlex.quote(f) for f in flags)
        # The task image's own ENV (PYTHONPATH, DEBIAN_FRONTEND, JAVA_HOME ...) reaches the model's commands under docker exec
        # for every other harness; tongs starts `shell` with PATH HOME LANG LC_ALL TERM TMPDIR USER only. Pass every other name.
        pass_env = (
            f'SE=""; for n in $(env | sed -n "s/^\\([A-Za-z_][A-Za-z0-9_]*\\)=.*/\\1/p"); do '
            f'case " {_SKIP_ENV} {key_env} " in *" $n "*) ;; *) SE="$SE --shell-env $n";; esac; done; '
        )
        return (
            f"mkdir -p {_STATE}; {pass_env}"
            f"{_BIN} {head} {cli} {extra} $SE < {shlex.quote(instruction_path)} "
            f"> {_LOGS}/{_OUT} 2> {_LOGS}/{_ERR}; echo $? > {_LOGS}/{_RC}"
        )

    @staticmethod
    def _atif_command() -> str:
        # The session is the one the run's first event names: the state folder also holds what is not a session (sessions/facts).
        # The trajectory appears only whole (written beside, then moved).
        t, e, r = f"{_LOGS}/{_ATIF}", f"{_LOGS}/{_ATIF_ERR}", f"{_LOGS}/{_ATIF_RC}"
        find_id = f"""sed -n 's/^{{"event":"session",.*"session":"\\([A-Za-z0-9_-]*\\)".*/\\1/p' {_LOGS}/{_OUT} 2>/dev/null | head -n 1"""
        return (
            f'rm -f {t}.tmp; id=$({find_id}); '
            f'if [ -z "$id" ]; then echo "no session event in {_LOGS}/{_OUT}" > {e}; echo no_session > {r}; '
            f'else {_BIN} sessions export "$id" --state-dir {_STATE} --format atif > {t}.tmp 2> {e}; rc=$?; '
            f'if [ $rc -ne 0 ]; then rm -f {t}.tmp; echo $rc > {r}; '
            f'elif [ ! -s {t}.tmp ]; then rm -f {t}.tmp; echo empty_output > {r}; '
            f'else mv {t}.tmp {t} && echo 0 > {r}; fi; fi; '
            f'cat {r}; tail -c 1000 {e}'
        )

    async def _export_atif(self, environment: BaseEnvironment) -> None:
        """Writes the trajectory, or says by name why not. Never raises: the trial's outcome is the run's, not the export's."""
        try:
            out = (await environment.exec(command=self._atif_command(), timeout_sec=self.options.atif_timeout_sec)).stdout or ""
        except Exception as exc:  # any failure of the exec is the same named event
            status, why = "exec_failed", f"{type(exc).__name__}: {exc}"
            with contextlib.suppress(OSError):
                (self.logs_dir / _ATIF_RC).write_text(f"{status}\n")
                (self.logs_dir / _ATIF_ERR).write_text(f"{why}\n")
        else:
            status, _, why = out.partition("\n")
            status = status.strip() or "unreadable"
        if status != "0":
            self.logger.warning(f"tongs: atif_export_failed ({status}); no {_ATIF} for this trial; the run goes on: {why.strip()}")

    def _agent_cap_sec(self) -> float:
        """The trial's agent cap as Harbor computes it: the task's [agent].timeout_sec (or the override) x the agent/global multiplier.
        Read from the trial's own config.json (written by Harbor beside the agent log dir) and the task.toml it names. Named failure if unreadable."""
        cfg = json.loads((self.logs_dir.parent / "config.json").read_text())
        task = tomllib.loads((Path(cfg["task"]["path"]) / "task.toml").read_text())
        base = (cfg.get("agent") or {}).get("override_timeout_sec") or task["agent"]["timeout_sec"]
        mult = cfg.get("agent_timeout_multiplier") or cfg.get("timeout_multiplier") or 1.0
        return float(base) * float(mult)

    @override
    @with_prompt_template
    async def run(self, instruction: str, environment: BaseEnvironment, context: AgentContext) -> None:
        if not self.model_name:
            raise ValueError("tongs: pass -m provider/model (the part after the slash is sent as the model)")
        access = self.model_connection
        key_env = self._key_env_name(access)
        if access.execution_base_url is None or key_env is None:
            raise ValueError("tongs: --base-url and --api-key-name are required")
        path = f"/tmp/tongs-instruction-{uuid.uuid4().hex}.txt"
        await self._upload_config_text(environment, content=instruction, remote_path=path, filename="instruction.txt")
        # direct environment.exec, not _exec: the exit is read below, not classified from text
        timeout_sec = None
        if self.options.cap_margin_sec:
            timeout_sec = int(self._agent_cap_sec()) - self.options.cap_margin_sec
            if timeout_sec < 60:
                raise ValueError(f"tongs: agent cap minus margin is {timeout_sec} s; refusing")
        await environment.exec(command=self._command(access, key_env, path, timeout_sec), env=dict(access.env))
        if self.options.atif:
            await self._export_atif(environment)
        rc_txt = (await environment.exec(command=f"cat {_LOGS}/{_RC} 2>/dev/null || echo missing")).stdout or ""
        rc = rc_txt.strip()
        if not rc.isdigit() or int(rc) not in _RAN:
            tail = (await environment.exec(command=f"tail -c 2000 {_LOGS}/{_ERR} 2>/dev/null")).stdout or ""
            # The run did not happen as asked. 69 server not there, 75 server busy or cut off, 76 not an OpenAI stream: infra,
            # retryable, no valid reward; 77 key refused; 64/65/66/70/73/74/78 or a signal: tongs or its setup, a plain failure.
            code = int(rc) if rc.isdigit() else None
            err = {69: NetworkConnectionError, 75: NetworkConnectionError, 76: NetworkConnectionError, 77: AgentAuthenticationError}.get(code, NonZeroAgentExitCodeError)
            raise err(f"tongs exit {rc or 'unreadable'}: {tail}")

    def _atif_outcome(self) -> str:
        if not self.options.atif:
            return "off"
        try:
            status = (self.logs_dir / _ATIF_RC).read_text().strip()
        except OSError:
            return "not_attempted"
        return "written" if status == "0" else f"failed: {status}"

    @override
    def populate_context_post_run(self, context: AgentContext) -> None:
        out = self.logs_dir / _OUT
        if not out.is_file():
            return
        result = None
        # tongs writes object keys sorted, so the line starts with {"bounds": ... "event":"result" ...; the last one wins
        for line in out.read_text(errors="replace").splitlines():
            if '"event":"result"' in line:
                try:
                    obj = json.loads(line)
                except ValueError:
                    continue
                if obj.get("event") == "result":
                    result = obj
        if result is None:
            return
        t = result.get("tokens") or {}
        context.n_input_tokens = t.get("prompt")  # Harbor: input includes cached
        context.n_cache_tokens = t.get("cached")
        context.n_output_tokens = t.get("completion")
        context.metadata = {k: result.get(k) for k in ("stop", "cause", "exit", "code", "turns", "tool_calls", "refusals", "retries", "speed", "sandbox", "session", "error")}
        context.metadata["atif"] = self._atif_outcome()
