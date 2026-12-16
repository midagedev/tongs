"""The three arms of the Terminal-Bench 2.1 comparison, as Harbor agent classes.

  -a tb_arms:TongsArm      tongs_harbor.Tongs (custom adapter; apt_extra and binary_dir come as --ak)
  -a tb_arms:PiArm         Harbor's built-in Pi adapter, unchanged except the shared apt step below
  -a tb_arms:OpenCodeArm   Harbor's built-in OpenCode adapter, unchanged except the shared apt step below

Two additions, both listed in README.md:
  1. the same apt package set in all three containers before the agent's own installer runs (curl git build-essential);
     tongs does it through its own `--ak apt_extra=`, Pi and OpenCode through APT_EXTRA below (their installers only add what they need);
  2. resmon.sh (cgroup + process-tree sampler, measured_harbor) runs beside the harness; it changes nothing the harness sees.
"""
from measured_harbor import measured
from tongs_harbor import Tongs
from harbor.agents.installed.opencode import OpenCode
from harbor.agents.installed.pi import Pi

APT_EXTRA = "curl git build-essential"


def with_shared_apt(cls):
    class Shared(cls):
        async def install(self, environment):
            # named failure, no silent skip: an image without apt-get cannot give this arm the same shell tools
            await self.exec_as_root(
                environment,
                f"command -v apt-get >/dev/null && apt-get update && apt-get install -y {APT_EXTRA}",
                env={"DEBIAN_FRONTEND": "noninteractive"},
            )
            await super().install(environment)

    Shared.__name__ = f"Shared{cls.__name__}"
    return Shared


TongsArm = measured(Tongs, "/usr/local/bin/tongs")
PiArm = measured(with_shared_apt(Pi), "harbor-endpoint")
OpenCodeArm = measured(with_shared_apt(OpenCode), "opencode")
