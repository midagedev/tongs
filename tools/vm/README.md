# tools/vm — the VM lane

Commands a model chose are verified in a disposable Linux guest, never on a developer's machine (design §15.5). The
lane is a **test lane, not a product sandbox**. It is opt-in and not part of CI.

## Requirements

`run.sh` runs on the VM host: Linux **aarch64** with `/dev/kvm` and bash 5+. Ubuntu packages: `qemu-system-arm`,
`qemu-utils`, `cloud-image-utils`, `openssh-client`, `curl`, `gpgv`, `util-linux`, and for `up` only `qemu-efi-aarch64`
and the Ubuntu cloud-image keyring (`TONGS_VM_IMAGE_KEYRING`). Other hosts (x86_64, macOS) are not supported: there is
no other firmware, machine or accelerator branch. A developer whose VM host is another machine uses `remote.sh`.

## Use

    export TONGS_VM_SSH=<ssh alias>  TONGS_VM_REMOTE_DIR=<abs dir>  TONGS_VM_HOME=<abs state dir>
    tools/vm/remote.sh up                  # first run builds the base (minutes); later runs boot the overlay
    tools/vm/remote.sh sync .              # the tree goes in by tar over ssh
    tools/vm/remote.sh egress open         # a first build fetches crates; a guest boots with no outbound network
    tools/vm/remote.sh test                # cargo test --workspace; `test -- --test vm -- --ignored` runs the guest-only scripts
    tools/vm/remote.sh egress 10.0.2.2:PORT   # then loopback plus the model endpoint only
    tools/vm/remote.sh exec -- sh -c 'cd ~/work && ...'
    tools/vm/remote.sh out journals /abs/dir     # on the VM host, outside the synced tree (a sync would erase it)
    tools/vm/remote.sh reset               # fresh guest; ~/target is gone, so the next test is a cold build

`remote.sh` copies the git-tracked and untracked-not-ignored tree with `rsync -rlc --delete` into `TONGS_VM_REMOTE_DIR`
(refused unless it is absent, empty or holds `.tongs-vm-remote`), then runs `run.sh` there. Keep `TONGS_VM_HOME` out of
that directory. Every other `TONGS_VM_*` variable is passed on. On the VM host itself, run `tools/vm/run.sh` directly.
`tools/vm/selftest.sh` (on the VM host, guest up) re-checks the boundary: no host mount, no sudo, the rule, reset.

## Commands

| command | does |
|---|---|
| `up` | build the base once (signed image, build tools, rustup per `rust-toolchain.toml`), boot the overlay |
| `sync DIR` | replace `~/work` with DIR (`.git`, `target` left out); refuses a toolchain the base does not hold |
| `test [-- ARGS]` | `cargo test --workspace ARGS` as the guest user; cargo's exit code is the exit code |
| `exec -- CMD` | run CMD in `~/work` as the guest user; its exit code is the exit code |
| `egress HOST:PORT\|open\|closed` | loopback plus one endpoint (no DNS), lifted, or loopback only; kept over `reset` |
| `out GUEST-DIR HOST-DIR` | tar out; only regular files and directories, capped by `TONGS_VM_OUT_MAX_MB` |
| `reset` / `down` / `destroy` / `status` | fresh overlay / power off, keep overlay / delete everything / show state |

Under user-mode networking the VM host's own loopback is `10.0.2.2` inside the guest. A model endpoint bound to the
host's `127.0.0.1:8080` is therefore `egress 10.0.2.2:8080`; a `127.x` endpoint is refused by name. DNS is never open.

## What it isolates, and what it does not

- A VM boundary: the guest is an overlay on a read-only base; `reset` is a boot (the base's own kernel, no UEFI).
- No host directory in the guest (no 9p, virtiofs or sshfs), no host environment, no agent, no host key. ssh uses a key
  made for the lane, listens on `127.0.0.1` only, and pins the guest's host key.
- Commands run as a user without sudo. The egress rule is loaded by root in the guest, at every boot, closed by default.
- Not isolated: after `egress open` the guest reaches the VM host's loopback and LAN. A kernel exploit in the guest is
  out of scope. A rule drops DHCP, so a lease is not renewed (its length is not measured): reset a long-lived guest.

## Exit codes

Every failure prints `tongs-vm: <name>: <message>`. A guest command's own code passes through `test` and `exec`; a
command that itself exits 64-79 or 255 reads like a lane error: read the prefix.

`run.sh`: 64 usage, 65 unsupported host / bad state dir / no KVM, 66 missing tool, 67 no base (run `up`), 68 image
fetch, signature or checksum, 69 disk low, 70 provisioning failed, 71 boot failed or timed out, 72 wrong guest state
(down, busy), 73 egress refused, 74 ssh failed, 75 copy failed or archive refused, 76 toolchain file or drift.
`remote.sh`: 77 configuration, 78 remote dir refused, 79 staging, rsync or ssh failed.

## Settings

`TONGS_VM_HOME` (default `~/.local/state/tongs-vm`), `_MEM_MB` 4096, `_CPUS` 4, `_DISK_GB` 20 (sparse),
`_MIN_FREE_GB` 10 (spare disk kept beside a full guest disk), `_BOOT_TIMEOUT_S` 120, `_OUT_MAX_MB` 512, `_CPUSET`
(a `taskset -c` list for qemu, e.g. one core type on a mixed-core host), `_IMAGE_URL`, `_IMAGE_NAME`, `_IMAGE_KEYRING`,
`_EFI`.
