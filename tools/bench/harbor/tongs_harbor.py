"""Harbor installed-agent adapter for tongs. Written for Harbor 0.28.0; the copy the Terminal-Bench 2.1 jobs of 2026-12-13 ran
(README.md beside this file).

Run it with the module on PYTHONPATH:   -a tongs_harbor:Tongs
Agent options (--ak key=value):
  binary_dir=/abs/dir   host directory holding tongs-linux-x86_64 and tongs-linux-aarch64 (the archives' `tongs`, renamed)
  expect=SHA            text that `tongs --version` must contain (the pinned commit); a mismatch fails the setup
  mode=all              tongs run --mode   (default all: nobody to ask)
  sandbox=off           tongs run --sandbox  (default off: the container is the sandbox; see README)
  max_turns=N           tongs run --max-turns (default: not passed, so the build's own default)
  reuse=SPEC            tongs run --reuse
  wire_model=ID         the model id sent in requests, as written (a hosted id such as vendor/model). Default: the part of -m after
                        its first slash
  reasoning_effort=W    tongs run --effort (off|low|medium|high|xhigh|max)
  extra_args="..."      appended to the tongs command line, shell-quoted by you
  engine_entry=JSON     more keys of the engine's entry in a tongs config file, a JSON object or @FILE on the host: {"vision":true},
                        budget_field, extra_body, effort_field ... (docs/config.md, the engines.NAME rows). With it the adapter writes
                        <trial>/agent/tongs-config.json, one engine `bench` whose endpoint, model and key_env are what the command
                        line carried, and runs `tongs run - --config FILE --engine bench` without --endpoint, --model and --key-env.
                        An entry that sets endpoint, model, key_env or key, that is not one JSON object, that writes a key twice, or
                        that is too large or too deep is refused by name when the options are read (tongs_command.py). The entry is
                        kept with the results, so nothing secret belongs in it. A relative FILE is beside this script.
                        Default: none, and the command is as it was.
  apt_extra=curl,git,build-essential   apt-get install these in the container before the run. Harbor's installers add curl (pi, opencode, mini,
                        aider), git (mini, aider), build-essential (mini) and nodejs/npm (opencode) to the task image; tongs installs nothing, so
                        without this the arms start in different containers. Default: none.
                        A failed try is repeated from clean lists, three tries inside 660 s (apt_step); the last failure fails the setup.
  atif=true             after the trial's agent phase, on the host, write the session as an ATIF trajectory to <trial>/agent/trajectory.json
                        with the host's own binary of binary_dir (`tongs sessions export --format atif` on the trial's state folder).
                        It runs outside the agent's time limit and for a run Harbor cancelled too. A failed export is named in the
                        trial's log, in tongs-atif.rc / tongs-atif.stderr beside it and in the result's metadata, and changes
                        nothing else. Default: true.
  atif_timeout_sec=N    the export's own limit in seconds. Default: 60.
"""

import json
import platform
import re
import shlex
import subprocess
import tomllib
import uuid
from pathlib import Path
from typing import Annotated, Literal, override

from pydantic import Field, field_validator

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

from tongs_command import BIN as _BIN, ERR as _ERR, LOGS as _LOGS, OUT as _OUT, RC as _RC, STATE_NAME as _STATE_NAME, engine_entry, run_command

# Harbor reads <trial>/agent/trajectory.json (trial.py, _sync_agent_output); the other two say how the export ended
_ATIF = "trajectory.json"
_SESSION_ID = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_-]*")  # the container writes the id: it becomes an argument of a host command
_ATIF_RC = "tongs-atif.rc"  # 0, or why not: no_session, invalid_session_id, several_sessions, no_binary, exit N, empty_output, timeout, exec_failed
_ATIF_ERR = "tongs-atif.stderr"
# exits tongs documents for a run that happened: the verifier, not the exit, decides the score
_RAN = {0, 79, 80, 81}


class TongsOptions(InstalledAgentOptions):
    binary_dir: str | None = Field(default=None, description="Host dir with tongs-linux-x86_64 / tongs-linux-aarch64.")
    expect: str | None = Field(default=None, description="Text `tongs --version` must contain (commit pin).")
    mode: Literal["ask", "edits", "plan", "all"] = Field(default="all", description="tongs run --mode.")
    sandbox: Literal["work-folder", "off"] = Field(default="off", description="tongs run --sandbox.")
    max_turns: Annotated[int | None, Cli("--max-turns")] = Field(default=None, ge=1, description="Model turn bound.")
    reuse: Annotated[str | None, Cli("--reuse")] = Field(default=None, description="Server reuse rule.")
    wire_model: str | None = Field(default=None, description="Model id sent in requests; default: -m after its first slash.")
    reasoning_effort: Annotated[str | None, Cli("--effort")] = Field(default=None, description="tongs run --effort.")
    extra_args: str | None = Field(default=None, description="Raw extra tongs arguments.")
    engine_entry: dict | str | None = Field(default=None, description="More keys of the engine's entry in tongs's config file: a JSON object, or @FILE on the host.")
    apt_extra: str | None = Field(default=None, description="Space-separated apt packages to install before the run (same packages the other arms' installers add).")
    # tongs's own `--timeout <agent cap - cap_margin_sec>` so a run ends itself, journals and exits 81 before Harbor
    # cancels the docker exec (which leaves the tongs process running as an orphan). Off unless set.
    cap_margin_sec: int | None = Field(default=None, ge=1, description="Pass tongs --timeout = the trial's agent cap minus this many seconds.")
    atif: bool = Field(default=True, description="Write the session as ATIF to the agent log dir's trajectory.json after the run, on the host.")
    atif_timeout_sec: int = Field(default=60, ge=1, description="Limit of the ATIF export, in seconds.")

    # WHY: Harbor reads `--ak name=value` as JSON where it parses, so an inline object arrives as a dict and @FILE as text
    @field_validator("engine_entry", mode="before")
    @classmethod
    def _engine_entry(cls, given):
        return None if given is None else engine_entry(given)


# PIN(2026-12-17): three tries inside 660 s, pauses of 10 s and 20 s, and 10 s for `timeout -k`: at most 690 s, under the
# 720 s Harbor 0.28.0 gives agent setup with launch.sh's default multiplier (DEFAULT_SETUP_TIMEOUT_SEC 360 x 2).
APT_TRIES = 3
APT_BUDGET_SEC = 660


# WHY: Debian's package-name rule (Policy 5.6.1), so a caller cannot put shell into the root command.
_APT_NAME = re.compile(r"[a-z0-9][a-z0-9+.-]+")


def apt_step(names: list[str]) -> str:
    bad = [name for name in names if not _APT_NAME.fullmatch(name)]
    if bad or not names:
        raise ValueError(f"apt_step: not package names: {bad!r}" if bad else "apt_step: no package named")
    pkgs = shlex.join(names)
    # WHY: a mirror's transient failure (apt-get update exit 100, "Hash Sum mismatch") loses the trial ungraded; a later try
    # starts from clean lists, and the last try's exit code and output are what Harbor reports.
    # WHY: an image with no `timeout`, or one that refuses `-k`, got its packages before the tries were bound; it still does,
    # and then only Harbor's setup limit ends a try that hangs.
    attempt = f"apt-get -o Acquire::Retries=3 update && apt-get -o Acquire::Retries=3 install -y {pkgs}"
    return (
        "command -v apt-get >/dev/null && { "
        "if timeout -k 1 1 true 2>/dev/null; then how=k; elif timeout 1 true 2>/dev/null; then how=t; else how=none; fi; "
        'case $how in k) echo "apt setup: bound by timeout -k" >&2;; t) echo "apt setup: bound by timeout, which has no -k here" >&2;; '
        '*) echo "apt setup: no usable timeout here, bound by the setup limit alone" >&2;; esac; '
        'bound() { case $how in k) timeout -k 10 "$left" "$@";; t) timeout "$left" "$@";; *) "$@";; esac; }; '
        f"end=$(($(date +%s)+{APT_BUDGET_SEC})); n=1; "
        "while :; do "
        "left=$((end-$(date +%s))); "
        f'[ "$left" -gt 0 ] || {{ echo "apt setup: no time left of {APT_BUDGET_SEC} s" >&2; rc=124; break; }}; '
        f"bound sh -c {shlex.quote(attempt)}; rc=$?; "
        '[ "$rc" -eq 0 ] && break; '
        f'echo "apt setup: try $n of {APT_TRIES} failed with exit $rc" >&2; '
        f'[ "$n" -ge {APT_TRIES} ] && break; '
        "apt-get clean; rm -rf /var/lib/apt/lists/*; sleep $((n*10)); n=$((n+1)); "
        'done; (exit "$rc"); }'
    )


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
            pkgs = [p for p in re.split(r"[,\s]+", self.options.apt_extra) if p]  # comma or space separated
            # named failure, no silent skip: a task image without apt-get cannot give this arm the same tools
            await self.exec_as_root(environment, apt_step(pkgs), env={"DEBIAN_FRONTEND": "noninteractive"})
        tmp = f"/tmp/tongs-upload-{uuid.uuid4().hex}"
        await environment.upload_file(src, tmp)
        # one binary, no apt, no network: the glibc of every TB 2.1 image (debian 11, 13, ubuntu 24.04, python-slim) is >= 2.31
        out = await self.exec_as_root(environment, f"install -m 0755 {tmp} {_BIN} && rm -f {tmp} && {_BIN} --version")
        if self.options.expect and self.options.expect not in (out.stdout or ""):
            raise RuntimeError(f"tongs --version says {out.stdout!r}, expected it to contain {self.options.expect!r}")

    def _command(self, access: ResolvedModelConnection, key_env: str, instruction_path: str, timeout_sec: int | None = None) -> str:
        o = self.options
        cli = self.build_cli_flags()  # --max-turns / --reuse / --effort when set
        if timeout_sec is not None:
            cli = f"{cli} --timeout {timeout_sec}".strip()
        return run_command(
            endpoint=access.execution_base_url, model=o.wire_model or self.model_name.split("/", 1)[-1], key_env=key_env,
            mode=o.mode, sandbox=o.sandbox, cli=cli, extra=o.extra_args or "", instruction_path=instruction_path, entry=o.engine_entry,
        )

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
        rc_txt = (await environment.exec(command=f"cat {_LOGS}/{_RC} 2>/dev/null || echo missing")).stdout or ""
        rc = rc_txt.strip()
        if not rc.isdigit() or int(rc) not in _RAN:
            tail = (await environment.exec(command=f"tail -c 2000 {_LOGS}/{_ERR} 2>/dev/null")).stdout or ""
            # The run did not happen as asked. 69 server not there, 75 server busy or cut off, 76 not an OpenAI stream: infra,
            # retryable, no valid reward; 77 key refused; 64/65/66/70/73/74/78 or a signal: tongs or its setup, a plain failure.
            code = int(rc) if rc.isdigit() else None
            err = {69: NetworkConnectionError, 75: NetworkConnectionError, 76: NetworkConnectionError, 77: AgentAuthenticationError}.get(code, NonZeroAgentExitCodeError)
            raise err(f"tongs exit {rc or 'unreadable'}: {tail}")

    @staticmethod
    def _host_binary_name() -> str | None:
        return {"x86_64": "tongs-linux-x86_64", "amd64": "tongs-linux-x86_64", "aarch64": "tongs-linux-aarch64", "arm64": "tongs-linux-aarch64"}.get(platform.machine().lower())

    def _session_id(self) -> tuple[str | None, str]:
        """The session to export: the one the run's first event names, else the state folder's only journal. (id, why not)."""
        out = self.logs_dir / _OUT
        try:
            with out.open(errors="replace") as lines:
                first = json.loads(lines.readline() or "null")
            if isinstance(first, dict) and first.get("event") == "session" and isinstance(first.get("session"), str) and first["session"]:
                if not _SESSION_ID.fullmatch(first["session"]):
                    return None, f"invalid_session_id: the session event of {out.name} names {first['session'][:80]!r}"
                return first["session"], ""
        except (OSError, ValueError, RecursionError):
            pass
        sessions = self.logs_dir / _STATE_NAME / "sessions"
        try:
            found = sorted(d.name for d in sessions.iterdir() if (d / "journal.jsonl").is_file())
        except OSError as exc:
            return None, f"no_session: no session event in {out.name} and {sessions} is unreadable ({exc})"
        if len(found) == 1:
            if not _SESSION_ID.fullmatch(found[0]):
                return None, f"invalid_session_id: the only journal under {sessions} is in {found[0][:80]!r}"
            return found[0], ""
        if not found:
            return None, f"no_session: no session event in {out.name} and no journal under {sessions}"
        return None, f"several_sessions: no session event in {out.name} and {len(found)} journals under {sessions}"

    def _export_atif(self) -> str:
        """Writes <trial>/agent/trajectory.json on the host and returns `written`, or `failed: REASON` with the reason named in the
        trial's log and beside the trajectory. Never raises: the trial's outcome is the run's, not the export's."""
        target, rc_file, err_file = self.logs_dir / _ATIF, self.logs_dir / _ATIF_RC, self.logs_dir / _ATIF_ERR
        if target.is_file():
            return "written"
        status, why = self._try_export(target)
        try:
            rc_file.write_text(f"{status}\n")
            err_file.write_text(why if why.endswith("\n") or not why else f"{why}\n")
        except OSError as exc:
            self.logger.warning(f"tongs: atif_status_unwritten: {exc}")
        if status == "0":
            return "written"
        self.logger.warning(f"tongs: atif_export_failed ({status}); no {_ATIF} for this trial; its outcome is unchanged: {why.strip()[-1000:]}")
        return f"failed: {status}"

    def _guarded_export(self) -> str:
        # WHY: Harbor has no guard around populate_context_post_run; an exception here would end the trial before the verifier
        try:
            return self._export_atif()
        except Exception as exc:
            reason = f"export_raised {type(exc).__name__}"
            self.logger.warning(f"tongs: atif_export_failed ({reason}); no {_ATIF} for this trial; its outcome is unchanged: {str(exc)[:1000]}")
            return f"failed: {reason}"

    def _try_export(self, target: Path) -> tuple[str, str]:
        session, why = self._session_id()
        if session is None:
            return why.split(":", 1)[0], why
        name = self._host_binary_name()
        binary = Path(self.options.binary_dir or "") / (name or "")
        if not self.options.binary_dir or name is None or not binary.is_file():
            return "no_binary", f"no tongs binary for this host ({platform.machine()}) in binary_dir {self.options.binary_dir!r}"
        argv = [str(binary), "sessions", "export", session, "--state-dir", str(self.logs_dir / _STATE_NAME), "--format", "atif"]
        tmp = target.with_name(f"{target.name}.tmp")
        try:
            with tmp.open("wb") as out:
                done = subprocess.run(argv, stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.PIPE, timeout=self.options.atif_timeout_sec, check=False)
            err = done.stderr.decode(errors="replace")
            if done.returncode != 0:
                return f"exit {done.returncode}", err
            if tmp.stat().st_size == 0:
                return "empty_output", err
            tmp.replace(target)
            return "0", err
        except subprocess.TimeoutExpired:
            return "timeout", f"the export did not end in {self.options.atif_timeout_sec} s"
        except OSError as exc:
            return "exec_failed", f"{type(exc).__name__}: {exc}"
        finally:
            tmp.unlink(missing_ok=True)

    def _last_result(self) -> dict | None:
        out = self.logs_dir / _OUT
        if not out.is_file():
            return None
        result = None
        # tongs writes object keys sorted, so the line starts with {"bounds": ... "event":"result" ...; the last one wins
        for line in out.read_text(errors="replace").splitlines():
            if '"event":"result"' in line:
                try:
                    obj = json.loads(line)
                except (ValueError, RecursionError):
                    continue
                if isinstance(obj, dict) and obj.get("event") == "result":
                    result = obj
        return result

    @override
    def populate_context_post_run(self, context: AgentContext) -> None:
        # WHY: Harbor calls this on the host after the agent phase, a cancelled one too, outside the agent's time limit
        atif = self._guarded_export() if self.options.atif else "off"
        result = self._last_result()
        if result is None:
            context.metadata = {"atif": atif}
            return
        t = result.get("tokens") or {}
        context.n_input_tokens = t.get("prompt")  # Harbor: input includes cached
        context.n_cache_tokens = t.get("cached")
        context.n_output_tokens = t.get("completion")
        context.metadata = {k: result.get(k) for k in ("stop", "cause", "exit", "code", "turns", "tool_calls", "refusals", "retries", "speed", "sandbox", "session", "error")}
        context.metadata["atif"] = atif
