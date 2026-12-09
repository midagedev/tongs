#!/usr/bin/env bash
# The tongs VM lane (design §15.5): a disposable Linux guest where commands a model chose are verified.
# Runs ON the VM host: Linux, aarch64, KVM. The guest gets no host directory, no host credential and no host
# environment; it reaches an engine only through tools/vm/proxy.py. State lives in $TONGS_VM_HOME. Usage and exit
# codes: tools/vm/README.md. Sourced (not run), it only defines its functions, which tools/vm/selftest.sh uses.
set -euo pipefail
umask 077
export LC_ALL=C

readonly PROG=tongs-vm
# Exit codes (README). 64-76 are the lane's own; a guest command's own code passes through `test` and `exec`.
readonly EX_USAGE=64 EX_HOST=65 EX_TOOL=66 EX_NOBASE=67 EX_FETCH=68 EX_DISK=69 EX_PROVISION=70 EX_BOOT=71
readonly EX_STATE=72 EX_EGRESS=73 EX_SSH=74 EX_COPY=75 EX_DRIFT=76

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
readonly ROOT
# Design values (design §15.5); each is overridable per host.
readonly MEM_MB=${TONGS_VM_MEM_MB:-4096} CPUS=${TONGS_VM_CPUS:-4} DISK_GB=${TONGS_VM_DISK_GB:-20}
readonly MIN_FREE_GB=${TONGS_VM_MIN_FREE_GB:-10} BOOT_TIMEOUT_S=${TONGS_VM_BOOT_TIMEOUT_S:-120}
readonly OUT_MAX_MB=${TONGS_VM_OUT_MAX_MB:-512} TEST_TIMEOUT_S=${TONGS_VM_TEST_TIMEOUT_S:-3600} CPUSET=${TONGS_VM_CPUSET:-}
readonly IMAGE_URL=${TONGS_VM_IMAGE_URL:-https://cloud-images.ubuntu.com/releases/24.04/release}
readonly IMAGE_NAME=${TONGS_VM_IMAGE_NAME:-ubuntu-24.04-server-cloudimg-arm64.img}
readonly KEYRING=${TONGS_VM_IMAGE_KEYRING:-/usr/share/keyrings/ubuntu-cloudimage-keyring.gpg}
readonly EFI=${TONGS_VM_EFI:-/usr/share/qemu-efi-aarch64/QEMU_EFI.fd}
readonly HOST_ADDR=10.0.2.2 # the VM host's own loopback, as the guest sees it under user-mode networking

readonly STATE=${TONGS_VM_HOME:-${HOME:-}/.local/state/tongs-vm}
readonly CACHE=$STATE/cache MARKER=$STATE/.tongs-vm LOCK=$STATE/lock RUNS=$STATE/runs
readonly LANE_KEY=$STATE/id_lane HOST_KEY=$STATE/host_key KNOWN_HOSTS=$STATE/known_hosts
readonly BASE=$STATE/base.qcow2 BASE_PARTIAL=$STATE/base.partial.qcow2 OVERLAY=$STATE/overlay.qcow2 SEED=$STATE/seed.img
readonly BASE_TOOLCHAIN=$STATE/base.toolchain PID_FILE=$STATE/qemu.pid PORT_FILE=$STATE/ssh.port
readonly PROXY_PID=$STATE/proxy.pid PROXY_PORT=$STATE/proxy.port PROXY_LOG=$STATE/proxy.log DIRTY=$STATE/dirty
readonly EGRESS_FILE=$STATE/egress CONSOLE=$STATE/console.log PROVISION_LOG=$STATE/provision.log
SSH_CONNECT_TIMEOUT_S=5
TRY_RC=0

die() { # die CODE NAME MESSAGE: one named line on stderr, then the exit code
  printf '%s: %s: %s\n' "$PROG" "$2" "$3" >&2
  exit "$1"
}

say() { printf '%s: [%3ds] %s\n' "$PROG" "$SECONDS" "$*"; }

plain() { tr -d '\000-\037\177' <<<"${1:0:200}"; } # guest text, safe for a terminal

usage() {
  cat <<'EOF'
usage: run.sh COMMAND [ARGS]    (details: tools/vm/README.md)
  up | reset | down | destroy | status
  run [-- CARGO-ARGS]           sync, fetch crates, test, copy ~/out to runs/, reset
  sync | test [-- CARGO-ARGS] | exec -- CMD [ARGS]
  egress HOST:PORT|open|closed  the engine on this host behind the proxy only, open until the next boot, or closed
  out GUEST-DIR HOST-DIR        copy a guest directory out; HOST-DIR must be new or empty
EOF
}

usage_die() {
  usage >&2
  die "$EX_USAGE" usage "$1"
}

try() { # try COMMAND...: run it in a subshell with errexit ON and leave its status in TRY_RC; `cmd || ...` silences errexit
  set +e
  (
    set -e
    "$@"
  )
  TRY_RC=$?
  set -e
}

# ---- host checks ------------------------------------------------------------------------------------------------

need_tools() { # need_tools TOOL:PACKAGE...
  local t
  for t; do
    command -v "${t%%:*}" >/dev/null 2>&1 || die "$EX_TOOL" missing-tool "${t%%:*} not found (Ubuntu package: ${t##*:})"
  done
}

require_host() {
  ((BASH_VERSINFO[0] >= 5)) || die "$EX_HOST" old-bash "bash 5 or newer is required; this is $BASH_VERSION"
  [[ $TEST_TIMEOUT_S =~ ^[1-9][0-9]*$ ]] || die "$EX_USAGE" bad-setting "TONGS_VM_TEST_TIMEOUT_S must be a positive number of seconds ('$TEST_TIMEOUT_S')"
  [[ $(uname -s) == Linux && $(uname -m) == aarch64 ]] ||
    die "$EX_HOST" unsupported-host "the lane runs on Linux aarch64 with KVM; this host is $(uname -s) $(uname -m)"
  [[ -r /dev/kvm && -w /dev/kvm ]] || die "$EX_HOST" no-kvm "/dev/kvm is missing or not readable and writable by $(id -un)"
  [[ -r $EFI ]] || die "$EX_TOOL" missing-tool "UEFI firmware $EFI not found (Ubuntu package: qemu-efi-aarch64)"
  need_tools qemu-system-aarch64:qemu-system-arm qemu-img:qemu-utils flock:util-linux setsid:util-linux \
    ssh:openssh-client tar:tar python3:python3
}

check_disk() { # the disk must keep MIN_FREE_GB free even after a guest fills its whole disk
  local free_gb
  free_gb=$(($(df -P -B1 "$STATE" | awk 'NR==2 {print $4}') / 1073741824))
  ((free_gb >= MIN_FREE_GB + DISK_GB)) ||
    die "$EX_DISK" disk-low "$free_gb GiB free under $STATE; the lane keeps $MIN_FREE_GB GiB spare plus up to $DISK_GB GiB for a guest disk"
}

init_state() {
  [[ $STATE == /* && $STATE != / ]] || die "$EX_HOST" bad-state-dir "TONGS_VM_HOME must be an absolute path, not /: '$STATE'"
  case $STATE/ in
    "$ROOT"/*) die "$EX_HOST" bad-state-dir "state dir $STATE lies inside the source tree $ROOT; a tree sync would erase it" ;;
    *) ;;
  esac
  if [[ -d $STATE && ! -e $MARKER && -n $(find "$STATE" -mindepth 1 -maxdepth 1 -print -quit) ]]; then
    die "$EX_HOST" bad-state-dir "$STATE exists, is not empty and is not a tongs-vm state dir"
  fi
  mkdir -p "$CACHE"
  : >"$MARKER"
}

lock_lane() { # one command at a time on the lane; fd 9 holds the lock and children that outlive the command close it
  exec 9>"$LOCK"
  flock -n 9 || die "$EX_STATE" busy "another tongs-vm command holds the lane ($LOCK)"
}

# ---- processes: qemu and the engine proxy -----------------------------------------------------------------------

lane_pid() { # lane_pid PIDFILE MARKER: the pid in PIDFILE if /proc agrees it is this lane's (MARKER and the state dir on its command line)
  local pid cmdline
  [[ -f $1 ]] || return 0
  pid=$(<"$1")
  [[ $pid =~ ^[0-9]+$ && -r /proc/$pid/cmdline ]] || return 0
  cmdline=$(tr '\0' ' ' <"/proc/$pid/cmdline")
  if [[ $cmdline == *"$2"* && $cmdline == *"$STATE/"* ]]; then printf '%s\n' "$pid"; fi
  return 0
}

qemu_pid() { lane_pid "$PID_FILE" "-name tongs-vm,process=tongs-vm-qemu"; }
proxy_pid() { lane_pid "$PROXY_PID" "tools/vm/proxy.py"; }
guest_running() { [[ -n $(qemu_pid) ]]; }

wait_exit() { # wait_exit PID SECONDS: succeeds when the process is gone
  local pid=$1 end=$((SECONDS + $2))
  while kill -0 "$pid" 2>/dev/null; do
    ((SECONDS < end)) || return 1
    sleep 0.1
  done
}

stop_pid() { # stop_pid PIDFILE MARKER: SIGTERM, then SIGKILL; only a pid /proc confirms as ours is ever signalled
  local pid
  pid=$(lane_pid "$1" "$2")
  if [[ -n $pid ]]; then
    kill "$pid" 2>/dev/null || true
    if ! wait_exit "$pid" 10; then
      say "pid $pid ignored SIGTERM for 10 s; sending SIGKILL"
      kill -9 "$pid" 2>/dev/null || true
      wait_exit "$pid" 10 || die "$EX_STATE" stuck-process "pid $pid did not exit after SIGKILL"
    fi
  fi
  rm -f "$1"
}

stop_qemu() {
  stop_pid "$PID_FILE" "-name tongs-vm,process=tongs-vm-qemu"
  rm -f "$PORT_FILE"
}

stop_proxy() {
  stop_pid "$PROXY_PID" "tools/vm/proxy.py"
  rm -f "$PROXY_PORT"
}

start_proxy() { # start_proxy HOST:PORT: a fresh proxy to the engine there; PROXY_PORT names its port once it listens
  local end=$((SECONDS + 10))
  stop_proxy
  setsid -f python3 "$ROOT/tools/vm/proxy.py" --upstream "$1" --pid-file "$PROXY_PID" --port-file "$PROXY_PORT" \
    >"$PROXY_LOG" 2>&1 </dev/null 9>&-
  until [[ -s $PROXY_PORT ]]; do
    ((SECONDS < end)) || die "$EX_EGRESS" proxy-failed "the engine proxy did not start; see $PROXY_LOG"
    sleep 0.1
  done
}

free_port() { # a loopback port nothing listens on
  local port
  for _ in $(seq 1 30); do
    port=$((20000 + (RANDOM * 32768 + RANDOM) % 40000))
    if ! (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
      printf '%s\n' "$port"
      return 0
    fi
  done
  die "$EX_BOOT" no-port "no free loopback port found in 30 tries"
}

start_qemu() { # start_qemu DISK [SEED]: boot DISK through UEFI; ssh is forwarded on a loopback port only
  local disk=$1 seed=${2:-} port serial=null
  local -a pin=() args
  port=$(free_port)
  [[ -z $CPUSET ]] || pin=(taskset -c "$CPUSET")
  [[ -z $seed ]] || serial=file:$CONSOLE # only a base build keeps a console: a guest could grow the file without bound
  args=(-name "tongs-vm,process=tongs-vm-qemu" -machine "virt,accel=kvm,gic-version=host" -cpu host
    -smp "$CPUS" -m "$MEM_MB" -bios "$EFI" -display none -monitor none -nodefaults
    -serial "$serial" -device virtio-rng-pci
    -drive "if=none,id=disk0,file=$disk,format=qcow2" -device "virtio-blk-pci,drive=disk0"
    # The MAC is pinned: the guest's network config matches on it. romfile= : no PXE ROM is installed.
    -netdev "user,id=net0,ipv6=off,hostfwd=tcp:127.0.0.1:$port-:22"
    -device "virtio-net-pci,netdev=net0,mac=52:54:00:12:34:56,romfile="
    -daemonize -pidfile "$PID_FILE")
  if [[ -n $seed ]]; then
    args+=(-drive "if=none,id=seed0,file=$seed,format=raw,readonly=on" -device "virtio-blk-pci,drive=seed0")
  fi
  rm -f "$PID_FILE"
  "${pin[@]+"${pin[@]}"}" qemu-system-aarch64 "${args[@]}" 9>&- ||
    die "$EX_BOOT" qemu-failed "qemu-system-aarch64 did not start (see its message above)"
  printf '%s\n' "$port" >"$PORT_FILE"
}

# ---- ssh into the guest -----------------------------------------------------------------------------------------

guest_ssh() { # guest_ssh USER COMMAND-LINE: one ssh; no host ssh config, agent, identity or environment is used
  local user=$1
  shift
  ssh -T -F /dev/null \
    -o BatchMode=yes -o IdentitiesOnly=yes -o IdentityAgent=none -o "IdentityFile=$LANE_KEY" \
    -o PreferredAuthentications=publickey -o PasswordAuthentication=no \
    -o ForwardAgent=no -o ForwardX11=no -o ClearAllForwardings=yes \
    -o StrictHostKeyChecking=yes -o "UserKnownHostsFile=$KNOWN_HOSTS" -o GlobalKnownHostsFile=/dev/null \
    -o HostKeyAlias=tongs-vm -o HostKeyAlgorithms=ssh-ed25519 \
    -o "ConnectTimeout=$SSH_CONNECT_TIMEOUT_S" -o ServerAliveInterval=15 -o LogLevel=ERROR \
    -p "$(<"$PORT_FILE")" "$user@127.0.0.1" "$@"
}

require_running() {
  guest_running || die "$EX_STATE" guest-down "the guest is not running; run: run.sh up"
  [[ -f $PORT_FILE ]] || die "$EX_STATE" guest-down "no ssh port recorded; run: run.sh reset"
}

wait_ssh() { # wait_ssh USER SECONDS
  # While the guest boots, user-mode networking accepts the TCP connection and nothing answers: a long connect timeout
  # would make every attempt wait it out, so a poll is short and frequent.
  local user=$1 end=$((SECONDS + $2)) SSH_CONNECT_TIMEOUT_S=1
  until guest_ssh "$user" true </dev/null 2>/dev/null; do
    guest_running || die "$EX_BOOT" boot-failed "qemu exited during boot (an overlay boot keeps no console; destroy and up keep one)"
    ((SECONDS < end)) || die "$EX_BOOT" boot-timeout "no ssh login after $2 s (a wrong host key reads the same)"
    sleep 0.2
  done
}

guest_run() { # guest_run CMD ARGS...: as the lane user in ~/work, ended after TEST_TIMEOUT_S; a guest status passes through
  local rc=0 env line
  # shellcheck disable=SC2016 # $HOME and $PATH are meant to expand in the guest, not here
  env='export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$HOME/target" TONGS_VM_GUEST=1 TONGS_VM_OUT="$HOME/out"'
  [[ -z $(proxy_pid) ]] || env+=" TONGS_ENDPOINT=http://$HOST_ADDR:$(<"$PROXY_PORT")"
  # shellcheck disable=SC2016
  line=$(printf '%s; cd "$HOME/work" && timeout -k 10 %d' "$env" "$TEST_TIMEOUT_S"
    printf ' %q' "$@")
  : >"$DIRTY" # from here on the guest may hold processes of a command a model chose, until the next reset
  guest_ssh tongs "$line" || rc=$?
  ((rc != 255)) || die "$EX_SSH" ssh-failed "ssh to the guest failed (a guest command that exits 255 reads the same)"
  return "$rc"
}

# ---- egress -----------------------------------------------------------------------------------------------------

egress_rules() { # egress_rules [PORT]: the guest's nftables ruleset; ssh (tcp 22 in, replies out) is the control channel
  # A connection opened while no ruleset existed is not tracked: its replies read as new and are dropped until the host
  # sends again (14.7 s, the ssh keepalive). So the replies are matched by port, `tcp sport 22`, and not by ct state alone.
  local allow=''
  [[ $# -ne 1 ]] || allow="ip daddr $HOST_ADDR tcp dport $1 accept"
  cat <<EOF
table inet tongs_egress
delete table inet tongs_egress
table inet tongs_egress {
  chain input {
    type filter hook input priority 0; policy drop;
    iifname "lo" accept
    ct state established,related accept
    tcp dport 22 accept
    counter drop
  }
  chain output {
    type filter hook output priority 0; policy drop;
    oifname "lo" accept
    ct state established,related accept
    tcp sport 22 accept
    $allow
    counter drop
  }
}
EOF
}

check_endpoint() { # the engine's HOST:PORT on this host; the proxy resolves it, the guest gets no DNS
  local port=${1##*:}
  [[ $1 =~ ^[A-Za-z0-9][A-Za-z0-9.-]*:[0-9]{1,5}$ ]] && ((10#$port >= 1 && 10#$port <= 65535)) && return 0
  die "$EX_EGRESS" bad-endpoint "expected the engine's HOST:PORT on this host, open or closed; got '$1'"
}

apply_policy() { # apply_policy closed|open|HOST:PORT: load that policy into the guest, applied by root there
  local rules
  case $1 in
    closed) stop_proxy && rules=$(egress_rules) ;;
    open) rules=$'table inet tongs_egress\ndelete table inet tongs_egress' ;;
    *) start_proxy "$1" && rules=$(egress_rules "$(<"$PROXY_PORT")") ;;
  esac
  guest_ssh ubuntu 'sudo nft -f -' <<<"$rules" ||
    die "$EX_EGRESS" egress-failed "the guest refused the '$1' ruleset (is ssh up?)"
}

# The stored policy is closed or an engine endpoint. `open` is never stored: it lasts until the guest next boots, so a
# forgotten open cannot leak into the next run.
stored_policy() { cat "$EGRESS_FILE" 2>/dev/null || echo closed; }

# ---- base image -------------------------------------------------------------------------------------------------

toolchain_sha() { # the base is built for one rust-toolchain.toml; a changed one needs a new base
  [[ -f $ROOT/rust-toolchain.toml ]] || die "$EX_TOOL" toolchain-file "no rust-toolchain.toml under $ROOT"
  sha256sum <"$ROOT/rust-toolchain.toml" | cut -d' ' -f1
}

# shellcheck source=base.sh
source "$ROOT/tools/vm/base.sh"

# ---- guest lifecycle --------------------------------------------------------------------------------------------

boot_guest() { # boot the overlay and apply the stored egress policy
  start_qemu "$OVERLAY"
  wait_ssh tongs "$BOOT_TIMEOUT_S"
  apply_policy "$(stored_policy)"
}

reset_guest() { # drop the overlay, boot a fresh one on the base
  check_disk
  stop_qemu
  rm -f "$OVERLAY" "$DIRTY"
  qemu-img create -q -f qcow2 -F qcow2 -b "$BASE" "$OVERLAY"
  boot_guest
}

# ---- the tree in the guest --------------------------------------------------------------------------------------

# The digest of a tree: the contents of its regular files by name, .git and target left out as the copy leaves them out.
readonly DIGEST='find . \( -path ./.git -o -path ./target \) -prune -o -type f -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum | sha256sum | cut -d" " -f1'

tree_check() { # the guest's ~/work holds exactly this tree: both digests are printed and compared
  local host guest
  host=$(cd "$ROOT" && bash -c "$DIGEST")
  guest=$(guest_ssh tongs "cd \"\$HOME/work\" && $DIGEST" </dev/null 2>/dev/null) || guest=''
  [[ $guest =~ ^[0-9a-f]{64}$ ]] || die "$EX_DRIFT" tree-drift "the guest gave no digest of ~/work ('$(plain "$guest")'); run: sync"
  say "tree digest: host ${host:0:16} guest ${guest:0:16}"
  [[ $host == "$guest" ]] || die "$EX_DRIFT" tree-drift "the guest's ~/work differs from $ROOT; run: sync"
}

copy_out() { # copy_out GUEST-DIR HOST-DIR: HOST-DIR must not exist or be empty; the guest's tar is untrusted
  local tmp reason listing rc=0
  if [[ -L $2 || (-e $2 && (! -d $2 || -n $(find "$2" -mindepth 1 -maxdepth 1 -print -quit))) ]]; then
    die "$EX_COPY" out-target-exists "$2 exists and is not an empty directory; out never writes over a host file"
  fi
  tmp=$(mktemp "$STATE/out.XXXXXX")
  # The size cap is the host's: ulimit -f ends the ssh writer (SIGXFSZ, status 153) at the cap.
  (
    ulimit -f "$((OUT_MAX_MB * 1024))"
    guest_ssh tongs "$(printf 'cd %q && tar -h -cf - .' "$1")" >"$tmp"
  ) || rc=$?
  case $rc in
    0) # GNU tar itself refuses '..' and strips a leading '/'; links, devices and fifos are refused here
      if ! listing=$(tar -tvf "$tmp" 2>&1); then
        reason="the guest archive does not list: $(plain "$listing")"
      elif grep -qv '^[-d]' <<<"$listing"; then
        reason="the archive holds links, devices or fifos; only regular files and directories are copied out"
      elif ! { mkdir -p "$2" && (umask 022 && tar -C "$2" -xf "$tmp" --no-same-owner --no-same-permissions); }; then
        reason="extracting into $2 failed"
      fi
      ;;
    153) reason="the archive passed TONGS_VM_OUT_MAX_MB=$OUT_MAX_MB" ;;
    255) reason="ssh to the guest failed" ;;
    *) reason="tar in the guest exited $rc" ;;
  esac
  rm -f "$tmp"
  [[ -z ${reason:-} ]] || die "$EX_COPY" out-failed "$reason"
  say "copied $1 out to $2"
}

# ---- commands ---------------------------------------------------------------------------------------------------

cmd_up() {
  [[ -f $BASE ]] || build_base
  if guest_running; then
    say "the guest is already running (ssh 127.0.0.1:$(<"$PORT_FILE"))"
    return 0
  fi
  if [[ -f $OVERLAY ]]; then
    say "booting the kept overlay"
    boot_guest
  else
    reset_guest
  fi
  say "guest up, egress $(stored_policy)"
}

sync_tree() { # the tree this script runs from, so "the host tree" has one meaning
  [[ $(toolchain_sha) == "$(<"$BASE_TOOLCHAIN")" ]] ||
    die "$EX_DRIFT" toolchain-drift "rust-toolchain.toml changed since the base was built; run destroy, then up"
  # shellcheck disable=SC2016 # $HOME is meant to expand in the guest, not here
  tar -C "$ROOT" --exclude=./.git --exclude=./target -cf - . |
    guest_ssh tongs 'rm -rf "$HOME/work" && mkdir "$HOME/work" && tar -C "$HOME/work" -xf -' ||
    die "$EX_COPY" sync-failed "copying $ROOT into the guest failed"
  tree_check
}

cmd_sync() {
  [[ $# -eq 0 ]] || usage_die "sync takes no argument: it copies the tree this script runs from"
  sync_tree
}

cmd_test() {
  [[ $# -eq 0 || $1 == -- ]] || usage_die "test takes only: -- CARGO-ARGS"
  (($# == 0)) || shift
  tree_check
  apply_policy "$(stored_policy)" # a test never runs under a leftover open
  guest_run cargo test --workspace --offline "$@" </dev/null
}

cmd_exec() { # stdin is forwarded to the guest
  [[ ${1:-} == -- && $# -ge 2 ]] || usage_die "exec needs: -- CMD [ARGS]"
  shift
  guest_run "$@"
}

cmd_egress() {
  [[ $# -eq 1 ]] || usage_die "egress takes HOST:PORT, open or closed"
  [[ $1 == open || $1 == closed ]] || check_endpoint "$1"
  apply_policy "$1"
  [[ $1 == open ]] || printf '%s\n' "$1" >"$EGRESS_FILE"
  say "egress $1$([[ $1 != open ]] || echo ' (until the guest next boots)')"
}

cmd_out() {
  [[ $# -eq 2 && -n $1 && -n $2 ]] || usage_die "out takes GUEST-DIR and HOST-DIR"
  copy_out "$1" "$2"
}

fetch_and_test() { # the crates come in while egress is open; the tests run under the stored policy only
  apply_policy open
  guest_run cargo fetch --locked </dev/null
  cmd_test "$@"
}

cmd_run() { # sync, fetch, test, copy ~/out out, reset: the guest is reset whatever the test did; the exit code is cargo's
  [[ $# -eq 0 || $1 == -- ]] || usage_die "run takes only: -- CARGO-ARGS"
  (($# == 0)) || shift
  local rc dest
  dest=$RUNS/$(date -u +%Y%m%dT%H%M%SZ)
  mkdir -p "$RUNS"
  [[ ! -e $DIRTY ]] || reset_guest # egress opens only on a fresh guest: no earlier command's process may reach the host through it
  sync_tree
  try fetch_and_test -- "$@"
  rc=$TRY_RC
  try copy_out out "$dest"
  ((rc != 0)) || rc=$TRY_RC
  reset_guest
  say "run done: exit $rc, results in $dest"
  exit "$rc"
}

cmd_reset() {
  [[ -f $BASE ]] || die "$EX_NOBASE" no-base "no base image under $STATE; run: run.sh up"
  reset_guest
  say "reset: a fresh overlay is up, egress $(stored_policy)"
}

cmd_down() {
  if guest_running; then
    guest_ssh ubuntu 'sudo systemctl poweroff' </dev/null 2>/dev/null || true
    wait_exit "$(qemu_pid)" 30 || say "the guest did not power off in 30 s; stopping qemu"
  fi
  stop_qemu
  stop_proxy
  say "guest down; the overlay is kept (run: reset for a fresh one)"
}

cmd_destroy() { # everything but runs/ (the results are the developer's); the marker stays while anything does
  stop_qemu
  stop_proxy
  rm -f "$BASE" "$BASE_PARTIAL" "$OVERLAY" "$SEED" "$BASE_TOOLCHAIN" "$EGRESS_FILE" "$CONSOLE" "$PROVISION_LOG" \
    "$PROXY_LOG" "$DIRTY" "$LANE_KEY" "$LANE_KEY.pub" "$HOST_KEY" "$HOST_KEY.pub" "$KNOWN_HOSTS" "$STATE"/out.*
  rm -rf "$CACHE"
  exec 9>&-
  rm -f "$LOCK"
  if [[ -n $(find "$STATE" -mindepth 1 -maxdepth 1 ! -name "${MARKER##*/}" -print -quit) ]]; then
    say "destroyed; kept in $STATE: $(find "$STATE" -mindepth 1 -maxdepth 1 ! -name "${MARKER##*/}" -printf '%f ')"
  else
    rm -f "$MARKER"
    rmdir "$STATE"
    say "destroyed"
  fi
}

cmd_status() {
  local pid
  pid=$(qemu_pid)
  echo "state dir : $STATE"
  echo "guest     : $([[ -z $pid ]] && echo down || echo "running, qemu pid $pid, ssh 127.0.0.1:$(cat "$PORT_FILE" 2>/dev/null)")"
  echo "egress    : $(stored_policy)"
  [[ -z $(proxy_pid) ]] || echo "endpoint  : http://$HOST_ADDR:$(cat "$PROXY_PORT" 2>/dev/null) (what the guest sees of the engine)"
}

main() {
  (($# >= 1)) || usage_die "no command"
  local cmd=$1
  shift
  case $cmd in
    -h | --help | help) usage; return 0 ;;
    up | reset | down | destroy | status) (($# == 0)) || usage_die "$cmd takes no arguments" ;;
    sync | test | exec | egress | out | run) ;;
    *) usage_die "unknown command '$cmd'" ;;
  esac
  [[ $cmd != status ]] || { cmd_status; return 0; }
  require_host
  init_state
  lock_lane
  case $cmd in sync | test | exec | egress | out | run) require_running ;; *) ;; esac
  "cmd_$cmd" "$@" # a command's status is the script's: a guest command's code passes through
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then main "$@"; fi
