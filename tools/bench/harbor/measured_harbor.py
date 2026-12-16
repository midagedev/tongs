"""Wraps a Harbor installed agent so an in-container sampler (resmon.sh) runs beside it. The harness command itself is untouched:
setup() additionally uploads resmon.sh; run() starts it before and stops it after, writing /logs/agent/resmon.jsonl (host: <trial>/agent/).
The TOKEN of each harness (how the sampler finds its root process) is unverified
against a real process list except by the sampler's own test (resmon.sh finds an `exec -a` root and its 6-process tree in a debian container).
  -a measured_harbor:MeasuredPi   (also MeasuredOpenCode, MeasuredMiniSweAgent, MeasuredAider, MeasuredTongs)
"""
import contextlib
from pathlib import Path

from harbor.agents.installed.aider import Aider
from harbor.agents.installed.mini_swe_agent import MiniSweAgent
from harbor.agents.installed.opencode import OpenCode
from harbor.agents.installed.pi import Pi
from tongs_harbor import Tongs

_SCRIPT = Path(__file__).with_name("resmon.sh")
_DST = "/installed-agent/resmon.sh"


def measured(cls, token: str, every: int = 2):
    class Measured(cls):
        async def setup(self, environment):
            await super().setup(environment)
            await environment.upload_file(_SCRIPT, _DST)

        async def run(self, instruction, environment, context):
            await environment.exec(
                command=f"nohup sh {_DST} {token} {every} /logs/agent/resmon.jsonl >/dev/null 2>&1 & echo $! > /logs/agent/resmon.pid"
            )
            try:
                await super().run(instruction, environment, context)
            finally:
                with contextlib.suppress(Exception):
                    await environment.exec(command="kill $(cat /logs/agent/resmon.pid) 2>/dev/null; true")

    Measured.__name__ = f"Measured{cls.__name__}"
    return Measured


MeasuredTongs = measured(Tongs, "/usr/local/bin/tongs")
MeasuredPi = measured(Pi, "harbor-endpoint")
MeasuredOpenCode = measured(OpenCode, "opencode")
MeasuredMiniSweAgent = measured(MiniSweAgent, "mini-swe-agent")
MeasuredAider = measured(Aider, "aider")
