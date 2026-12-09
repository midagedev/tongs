# tools/vm — the VM lane

Commands a model chose are verified in a disposable Linux guest, never on a developer's machine (design §15.5). The
lane is a **test lane, not a product sandbox**. It is opt-in and not part of CI.

## Requirements

`run.sh` runs on the VM host: Linux **aarch64** with `/dev/kvm`, bash 5+ and python3. Ubuntu packages:
`qemu-system-arm`, `qemu-utils`, `qemu-efi-aarch64`, `openssh-client`, `util-linux`, `tar`; for `up` also
`cloud-image-utils`, `curl`, `gpgv` and the Ubuntu cloud-image keyring (`TONGS_VM_IMAGE_KEYRING`). Other hosts (x86_64,
macOS) are not supported: there is no other firmware, machine or accelerator branch. A developer whose VM host is
another machine uses `remote.sh`.

## Use

    export TONGS_VM_SSH=<ssh alias>  TONGS_VM_REMOTE_DIR=<abs dir>  TONGS_VM_HOME=<abs state dir>
    tools/vm/remote.sh up                      # first run builds the base (minutes); later runs boot the overlay
    tools/vm/remote.sh egress 127.0.0.1:PORT   # the engine on the VM host, behind the lane's proxy
    tools/vm/remote.sh run -- --test vm -- --ignored

`run` is the whole verification: it copies the tree in, fetches the crates (the only moment the guest's network is
open), runs `cargo test --workspace --offline` with the stored policy, copies the guest's `~/out` to a fresh folder
`$TONGS_VM_HOME/runs/<UTC time>` (its path is printed), and resets the guest. The exit code is cargo's. The tree digest
is printed for the host and for the guest and a difference is a named failure (`tree-drift`). `test` alone refuses to
run when the guest's tree differs from the host's.

`run` first resets a guest that an `exec` or `test` has used since its last reset, so the crate fetch never opens the
network of a guest that may hold a model-chosen command's processes.

The steps by hand: `sync` (the tree this script runs from), `egress open` and `exec -- cargo fetch --locked` (a fresh
guest has no crates and `test` is offline), `test [-- ARGS]`, `exec -- CMD`, `out GUEST-DIR HOST-DIR` (the host
directory must not exist or be empty), `reset`. One command holds the lane at a time; another one is refused (`busy`).

`remote.sh` copies the git-tracked and untracked-not-ignored tree with `rsync -rlc --delete` into `TONGS_VM_REMOTE_DIR`
(refused unless it is absent, empty or holds `.tongs-vm-remote`), then runs `run.sh` there. It lists the untracked files
it copies and refuses an untracked file that looks like a secret (`.env*`, `id_*` keys, `*.pem`, `*.key`, names with
`credential` or `secret`; `.rs` and `.md` files are exempt): `git add` it or ignore it. Keep `TONGS_VM_HOME` out of that
directory. Every other `TONGS_VM_*` variable is passed on. Only `exec` forwards stdin. On the VM host itself, run
`tools/vm/run.sh` directly. `tools/vm/selftest.sh` (on the VM host, guest up) re-checks the boundary with its own
stand-in engine (`engine_stub.py`).

## Files

| file | is |
|---|---|
| `run.sh` | the lane's commands, on the VM host; sourced (not run) it only defines its functions |
| `base.sh` | building the base image, sourced by `run.sh`; the only part that needs the network and the build-only tools |
| `proxy.py` | the engine proxy (python standard library) |
| `remote.sh` | drives `run.sh` on the VM host from a developer's machine |
| `selftest.sh`, `engine_stub.py` | the boundary checks on the VM host, with a stand-in engine |
| `selftest-remote.sh` | `remote.sh`'s host-side rules, with a stand-in ssh and rsync; runs anywhere with git |

## Commands

| command | does |
|---|---|
| `up` | build the base once (signed image, build tools, the toolchain `rust-toolchain.toml` names), boot the overlay |
| `run [-- ARGS]` | `sync`, `cargo fetch` with egress open, `test`, copy `~/out` to `runs/`, `reset` |
| `sync` | replace `~/work` with this tree (`.git`, `target` left out); compares tree digests; refuses a changed `rust-toolchain.toml` |
| `test [-- ARGS]` | `cargo test --workspace --offline ARGS` as the guest user under the stored policy; cargo's exit code |
| `exec -- CMD` | run CMD in `~/work` as the guest user; its exit code. `TONGS_VM_TEST_TIMEOUT_S` ends it (124) |
| `egress HOST:PORT\|open\|closed` | the engine at HOST:PORT behind the proxy only, open until the guest next boots, or loopback only |
| `out GUEST-DIR HOST-DIR` | tar out; regular files and directories only, capped by `TONGS_VM_OUT_MAX_MB`; HOST-DIR new or empty |
| `reset` / `down` / `destroy` / `status` | fresh overlay / power off, keep overlay / delete everything but `runs/` / show state |

Commands in the guest get `TONGS_VM_GUEST=1`, `TONGS_VM_OUT=~/out` and, under an endpoint policy, `TONGS_ENDPOINT`
(`http://10.0.2.2:PORT`, the proxy as the guest sees it).

## The engine proxy

An engine on the VM host holds admin, cache and shutdown routes next to chat. Under an endpoint policy the guest is
allowed one address, the lane's proxy (`proxy.py`, python standard library), and the proxy passes only
`POST /v1/chat/completions`, `GET /v1/models` and `GET /health` to the engine; everything else is `403`. It re-serialises
each request with a fixed header list and ends the connection after one answer, so nothing pipelined behind a request is
forwarded, and it relays the answer as the engine writes it, so a stream is not buffered. `egress HOST:PORT` starts it,
`egress closed`, `down` and `destroy` stop it, and a reset starts it again. The guest holds no credential: run the engine
without an admin key only on a host that does nothing else with it.

## What it isolates, and what it does not

- A VM boundary: the guest is an overlay on a read-only base; `reset` is a boot.
- No host directory in the guest (no 9p, virtiofs or sshfs), no host environment, no agent, no host key. ssh uses a key
  made for the lane, listens on `127.0.0.1` only, and pins the guest's host key.
- Commands run as a user without sudo. The egress rule is loaded by root in the guest, at every boot, closed by default.
  `open` is never stored: the next boot is closed again, and `test` re-applies the stored policy before it runs.
- Not isolated: while egress is open the guest reaches the VM host's loopback and LAN. A kernel exploit in the guest is
  out of scope. A rule drops DHCP, so a lease is not renewed (its length is not measured): reset a long-lived guest.
  The guest's console is kept only for the base build.

## Exit codes

Every failure prints `tongs-vm: <name>: <message>`. A guest command's own code passes through `test`, `exec` and `run`;
a command that itself exits 64-79, 124 (the time cap) or 255 reads like a lane error: read the prefix.

`run.sh`: 64 usage, 65 unsupported host / bad state dir / no KVM, 66 missing tool, 67 no base (run `up`), 68 image
fetch, signature or checksum, 69 disk low, 70 provisioning failed, 71 boot failed or timed out, 72 wrong guest state
(down, busy), 73 egress or proxy refused, 74 ssh failed, 75 copy failed, archive or target refused, 76 tree or
toolchain drift. `remote.sh`: 77 configuration, 78 remote dir or untracked secret refused, 79 staging, rsync or ssh failed.

## Settings

`TONGS_VM_HOME` (default `~/.local/state/tongs-vm`), `_MEM_MB` 4096, `_CPUS` 4, `_DISK_GB` 20 (sparse),
`_MIN_FREE_GB` 10 (spare disk kept beside a full guest disk), `_BOOT_TIMEOUT_S` 120, `_TEST_TIMEOUT_S` 3600 (one `test`,
`exec` or fetch), `_OUT_MAX_MB` 512, `_CPUSET` (a `taskset -c` list for qemu, e.g. one core type on a mixed-core host),
`_IMAGE_URL`, `_IMAGE_NAME`, `_IMAGE_KEYRING`, `_EFI`.
