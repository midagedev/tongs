#!/usr/bin/env bash
# The tongs VM lane (design §15.5): a disposable Linux guest where commands a model chose are verified.
# Runs ON the VM host: Linux, aarch64, KVM. The guest gets no host directory, no host credential and no host
# environment. State lives in $TONGS_VM_HOME. Usage and exit codes: tools/vm/README.md.
set -euo pipefail
umask 077
export LC_ALL=C

readonly PROG=tongs-vm
# Exit codes (README). 64-76 are the lane's own; a guest command's own code passes through `test` and `exec`.
readonly EX_USAGE=64 EX_HOST=65 EX_TOOL=66 EX_NOBASE=67 EX_FETCH=68 EX_DISK=69 EX_PROVISION=70 EX_BOOT=71
readonly EX_STATE=72 EX_EGRESS=73 EX_SSH=74 EX_COPY=75 EX_TOOLCHAIN=76

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
readonly ROOT
# Design values (design §15.5); each is overridable per host.
readonly MEM_MB=${TONGS_VM_MEM_MB:-4096} CPUS=${TONGS_VM_CPUS:-4} DISK_GB=${TONGS_VM_DISK_GB:-20}
readonly MIN_FREE_GB=${TONGS_VM_MIN_FREE_GB:-10} BOOT_TIMEOUT_S=${TONGS_VM_BOOT_TIMEOUT_S:-120}
readonly OUT_MAX_MB=${TONGS_VM_OUT_MAX_MB:-512} CPUSET=${TONGS_VM_CPUSET:-}
readonly IMAGE_URL=${TONGS_VM_IMAGE_URL:-https://cloud-images.ubuntu.com/releases/24.04/release}
readonly IMAGE_NAME=${TONGS_VM_IMAGE_NAME:-ubuntu-24.04-server-cloudimg-arm64.img}
readonly KEYRING=${TONGS_VM_IMAGE_KEYRING:-/usr/share/keyrings/ubuntu-cloudimage-keyring.gpg}
readonly EFI=${TONGS_VM_EFI:-/usr/share/qemu-efi-aarch64/QEMU_EFI.fd}

readonly STATE=${TONGS_VM_HOME:-${HOME:-}/.local/state/tongs-vm}
readonly CACHE=$STATE/cache MARKER=$STATE/.tongs-vm LOCK=$STATE/lock
readonly LANE_KEY=$STATE/id_lane HOST_KEY=$STATE/host_key KNOWN_HOSTS=$STATE/known_hosts
readonly BASE=$STATE/base.qcow2 BASE_PARTIAL=$STATE/base.partial.qcow2 OVERLAY=$STATE/overlay.qcow2 SEED=$STATE/seed.img
readonly BASE_TOOLCHAIN=$STATE/base.toolchain PID_FILE=$STATE/qemu.pid PORT_FILE=$STATE/ssh.port KERNEL_DIR=$STATE/kernel
readonly EGRESS_FILE=$STATE/egress CONSOLE=$STATE/console.log PROVISION_LOG=$STATE/provision.log
STAGE_BOOT_MS=0 STAGE_SETUP_MS=0
SSH_CONNECT_TIMEOUT_S=5

die() { # die CODE NAME MESSAGE: one named line on stderr, then the exit code
  printf '%s: %s: %s\n' "$PROG" "$2" "$3" >&2
  exit "$1"
}

say() { printf '%s: [%3ds] %s\n' "$PROG" "$SECONDS" "$*"; }

usage() {
  cat <<'EOF'
usage: run.sh COMMAND [ARGS]
  up                          build the base once, then boot the overlay (a kept one, else a fresh one)
  sync DIR                    copy a tree into the guest by tar over ssh (.git and target are left out)
  test [-- CARGO-ARGS]        cargo test --workspace in the guest; the exit code is cargo's
  exec -- CMD [ARGS]          run a command in the guest as the unprivileged user, in the synced tree
  egress HOST:PORT|open|closed  guest rule: loopback plus one endpoint only, lifted, or loopback only
  out GUEST-DIR HOST-DIR      copy a guest directory out (regular files and directories only)
  reset                       drop the overlay, boot a fresh one
  down | destroy | status
EOF
}

usage_die() {
  usage >&2
  die "$EX_USAGE" usage "$1"
}

now_ms() {
  local t=$EPOCHREALTIME
  printf '%s' "$((${t/./} / 1000))"
}

fmt_ms() { printf '%d.%d s' "$(($1 / 1000))" "$(($1 % 1000 / 100))"; }

# ---- host checks ------------------------------------------------------------------------------------------------

require() { # require TOOL PACKAGE
  command -v "$1" >/dev/null 2>&1 || die "$EX_TOOL" missing-tool "$1 not found (Ubuntu package: $2)"
}

require_host() {
  [[ $(uname -s) == Linux && $(uname -m) == aarch64 ]] ||
    die "$EX_HOST" unsupported-host "the lane runs on Linux aarch64 with KVM; this host is $(uname -s) $(uname -m)"
  [[ -r /dev/kvm && -w /dev/kvm ]] ||
    die "$EX_HOST" no-kvm "/dev/kvm is missing or not readable and writable by $(id -un)"
  require qemu-system-aarch64 qemu-system-arm
  require qemu-img qemu-utils
  require cloud-localds cloud-image-utils
  require curl curl
  require gpgv gpgv
  require ssh-keygen openssh-client
}

require_build_inputs() { # the stock image boots through UEFI, and its checksums are checked against a keyring
  [[ -r $EFI ]] || die "$EX_TOOL" missing-tool "UEFI firmware $EFI not found (Ubuntu package: qemu-efi-aarch64)"
  [[ -r $KEYRING ]] || die "$EX_TOOL" missing-tool "image keyring $KEYRING not found; set TONGS_VM_IMAGE_KEYRING"
}

require_ssh_tools() {
  require ssh openssh-client
  require tar tar
}

check_disk() { # the disk must keep MIN_FREE_GB free even after a guest fills its whole disk
  local free_bytes free_gb
  free_bytes=$(df -P -B1 "$STATE" | awk 'NR==2 {print $4}')
  free_gb=$((free_bytes / 1073741824))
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

lock_lane() { # fd 9 holds the lock; qemu is started with 9 closed so it never inherits it
  exec 9>"$LOCK"
  flock -n 9 || die "$EX_STATE" busy "another tongs-vm command holds the lane ($LOCK)"
}

require_base() {
  [[ -f $BASE ]] || die "$EX_NOBASE" no-base "no base image under $STATE; run: run.sh up"
}

# ---- qemu process -----------------------------------------------------------------------------------------------

qemu_pid() { # the pid of this lane's qemu, or nothing; the pidfile alone is not trusted, /proc must agree
  local pid cmdline
  [[ -f $PID_FILE ]] || return 0
  pid=$(<"$PID_FILE")
  [[ $pid =~ ^[0-9]+$ && -r /proc/$pid/cmdline ]] || return 0
  cmdline=$(tr '\0' ' ' <"/proc/$pid/cmdline")
  if [[ $cmdline == *"-name tongs-vm,process=tongs-vm-qemu"* && $cmdline == *"$STATE/"* ]]; then
    printf '%s\n' "$pid"
  fi
  return 0
}

guest_running() { [[ -n $(qemu_pid) ]]; }

wait_exit() { # wait_exit PID SECONDS: succeeds when the process is gone
  local pid=$1 end=$((SECONDS + $2))
  while kill -0 "$pid" 2>/dev/null; do
    ((SECONDS < end)) || return 1
    sleep 0.1
  done
}

stop_qemu() { # end this lane's qemu: SIGTERM, then SIGKILL; only the pid /proc confirms is ever signalled
  local pid
  pid=$(qemu_pid)
  [[ -n $pid ]] || return 0
  kill "$pid" 2>/dev/null || true
  if ! wait_exit "$pid" 10; then
    say "qemu ignored SIGTERM for 10 s; sending SIGKILL"
    kill -9 "$pid" 2>/dev/null || true
    wait_exit "$pid" 10 || die "$EX_STATE" stuck-qemu "qemu pid $pid did not exit after SIGKILL"
  fi
  rm -f "$PID_FILE" "$PORT_FILE"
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

start_qemu() { # start_qemu DISK firmware|direct [SEED]: boot DISK; ssh is forwarded on a loopback port only
  # firmware: the stock image through UEFI (the base build). direct: the kernel and initrd the build took out of the
  # base, which skips UEFI and the boot loader. PIN(2026-12-09): 4.4-5.1 s to ssh against 11.4-11.9 s through UEFI,
  # measured on one aarch64 host with the same 4 vCPU and 4 GiB.
  local disk=$1 mode=$2 seed=${3:-} port
  local -a pin=() args boot
  port=$(free_port)
  [[ -z $CPUSET ]] || pin=(taskset -c "$CPUSET")
  if [[ $mode == direct ]]; then
    [[ -f $KERNEL_DIR/vmlinuz && -f $KERNEL_DIR/initrd.img && -f $KERNEL_DIR/cmdline ]] ||
      die "$EX_NOBASE" no-kernel "no kernel under $KERNEL_DIR; run destroy, then up"
    boot=(-kernel "$KERNEL_DIR/vmlinuz" -initrd "$KERNEL_DIR/initrd.img" -append "$(<"$KERNEL_DIR/cmdline")")
  else
    boot=(-bios "$EFI")
  fi
  args=(-name "tongs-vm,process=tongs-vm-qemu" -machine "virt,accel=kvm,gic-version=host" -cpu host
    -smp "$CPUS" -m "$MEM_MB" "${boot[@]}" -display none -monitor none -nodefaults
    -serial "file:$CONSOLE" -device virtio-rng-pci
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
  local user=$1 port
  shift
  port=$(<"$PORT_FILE")
  ssh -T -F /dev/null \
    -o BatchMode=yes -o IdentitiesOnly=yes -o IdentityAgent=none -o "IdentityFile=$LANE_KEY" \
    -o PreferredAuthentications=publickey -o PasswordAuthentication=no \
    -o ForwardAgent=no -o ForwardX11=no -o ClearAllForwardings=yes \
    -o StrictHostKeyChecking=yes -o "UserKnownHostsFile=$KNOWN_HOSTS" -o GlobalKnownHostsFile=/dev/null \
    -o HostKeyAlias=tongs-vm -o HostKeyAlgorithms=ssh-ed25519 \
    -o "ConnectTimeout=$SSH_CONNECT_TIMEOUT_S" -o ServerAliveInterval=15 -o LogLevel=ERROR \
    -p "$port" "$user@127.0.0.1" "$@"
}

guest_status() { # guest_ssh, but ssh's own failure (255) is a named exit; any other status passes through
  local rc=0
  guest_ssh "$@" || rc=$?
  ((rc != 255)) || die "$EX_SSH" ssh-failed "ssh to the guest failed (a guest command that exits 255 reads the same)"
  return "$rc"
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
    guest_running || die "$EX_BOOT" boot-failed "qemu exited during boot; console log: $CONSOLE"
    ((SECONDS < end)) || die "$EX_BOOT" boot-timeout "no ssh login after $2 s (a wrong host key reads the same); console log: $CONSOLE"
    sleep 0.2
  done
}

user_line() { # the remote shell line that runs "$@" as the lane user, in the synced tree, with cargo on PATH
  # shellcheck disable=SC2016 # $HOME and $PATH are meant to expand in the guest, not here
  printf 'export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$HOME/target" TONGS_VM_GUEST=1; cd "$HOME/work" && '
  printf '%q ' "$@"
}

# ---- egress -----------------------------------------------------------------------------------------------------

egress_rules() { # egress_rules [IP PORT]: the guest's nftables ruleset; ssh (tcp 22 in, replies out) is the control channel
  # A connection opened while no ruleset existed is not tracked: its replies read as new and are dropped until the host
  # sends again (14.7 s, the ssh keepalive). So the replies are matched by port, `tcp sport 22`, and not by ct state alone.
  local allow=''
  [[ $# -ne 2 ]] || allow="ip daddr $1 tcp dport $2 accept"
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

parse_endpoint() { # parse_endpoint HOST:PORT: prints "IP PORT"; a name is resolved here, the guest gets no DNS
  local host port ip=''
  [[ $1 =~ ^([^:]+):([0-9]+)$ ]] || die "$EX_EGRESS" bad-endpoint "expected IPv4-or-name:PORT or open, got '$1'"
  host=${BASH_REMATCH[1]}
  port=${BASH_REMATCH[2]}
  ((10#$port >= 1 && 10#$port <= 65535)) || die "$EX_EGRESS" bad-endpoint "port out of range in '$1'"
  case $host in
    localhost | 127.*) die "$EX_EGRESS" loopback-endpoint "127.x inside the guest is the guest itself; the host's loopback is 10.0.2.2 (use 10.0.2.2:$port)" ;;
    *) ;;
  esac
  if [[ $host =~ ^[0-9]+(\.[0-9]+){3}$ ]]; then
    ip=$host
  else
    ip=$(getent ahostsv4 "$host" 2>/dev/null | awk 'NR==1 {print $1}') || ip=''
  fi
  [[ -n $ip ]] || die "$EX_EGRESS" unresolved-endpoint "cannot resolve '$host' to an IPv4 address on the host"
  printf '%s %s\n' "$ip" "$((10#$port))"
}

apply_policy() { # apply_policy closed|open|IP:PORT: load that policy into the guest, applied by root there
  case $1 in
    closed) egress_rules ;;
    open) printf 'table inet tongs_egress\ndelete table inet tongs_egress\n' ;;
    *) egress_rules "${1%:*}" "${1##*:}" ;;
  esac | guest_ssh ubuntu 'sudo nft -f -' ||
    die "$EX_EGRESS" egress-failed "the guest refused the '$1' ruleset (is ssh up? is the endpoint an IPv4 address?)"
}

stored_policy() { if [[ -f $EGRESS_FILE ]]; then cat "$EGRESS_FILE"; else echo closed; fi; }

# ---- toolchain --------------------------------------------------------------------------------------------------

toolchain_spec() { # toolchain_spec DIR: "CHANNEL COMPONENTS" from DIR/rust-toolchain.toml; no file means stable
  local file=$1/rust-toolchain.toml text channel comps=''
  [[ -f $file ]] || {
    printf 'stable -\n'
    return 0
  }
  text=$(sed 's/#.*//' "$file" | tr '\n' ' ')
  [[ $text =~ channel[[:space:]]*=[[:space:]]*\"([^\"]+)\" ]] ||
    die "$EX_TOOLCHAIN" toolchain-file "$file names no channel (expected: channel = \"...\")"
  channel=${BASH_REMATCH[1]}
  if [[ $text =~ components[[:space:]]*=[[:space:]]*\[([^]]*)\] ]]; then
    comps=$(tr -d ' "' <<<"${BASH_REMATCH[1]}")
  fi
  [[ $text != *targets* ]] || die "$EX_TOOLCHAIN" toolchain-file "$file lists targets; the lane installs the host target only"
  [[ $channel =~ ^[A-Za-z0-9._-]+$ && $comps =~ ^[A-Za-z0-9._,-]*$ ]] ||
    die "$EX_TOOLCHAIN" toolchain-file "$file: channel or components hold characters the lane does not accept"
  printf '%s %s\n' "$channel" "${comps:--}"
}

# ---- base image -------------------------------------------------------------------------------------------------

image_ok() { [[ -f $CACHE/$IMAGE_NAME ]] && (cd "$CACHE" && grep -F " *$IMAGE_NAME" SHA256SUMS | sha256sum --check --status -); }

fetch_image() { # the signed SHA256SUMS first, then the image it names
  local base=$IMAGE_URL
  if ! { curl -fsSL --retry 3 --connect-timeout 15 -o "$CACHE/SHA256SUMS" "$base/SHA256SUMS" &&
    curl -fsSL --retry 3 --connect-timeout 15 -o "$CACHE/SHA256SUMS.gpg" "$base/SHA256SUMS.gpg"; }; then
    die "$EX_FETCH" fetch-failed "cannot download SHA256SUMS from $base"
  fi
  gpgv --keyring "$KEYRING" "$CACHE/SHA256SUMS.gpg" "$CACHE/SHA256SUMS" 2>/dev/null ||
    die "$EX_FETCH" bad-signature "SHA256SUMS is not signed by a key in $KEYRING"
  if ! image_ok; then
    say "downloading $IMAGE_NAME"
    curl -fsSL --retry 3 --connect-timeout 15 -o "$CACHE/$IMAGE_NAME" "$base/$IMAGE_NAME" ||
      die "$EX_FETCH" fetch-failed "cannot download $base/$IMAGE_NAME"
    image_ok || die "$EX_FETCH" bad-checksum "$IMAGE_NAME does not match the signed SHA256SUMS"
  fi
}

make_keys() { # the lane's own keys: the client key (the guest holds only its public half) and the guest's host key
  [[ -f $LANE_KEY ]] || ssh-keygen -q -t ed25519 -N '' -C tongs-vm-lane -f "$LANE_KEY"
  [[ -f $HOST_KEY ]] || ssh-keygen -q -t ed25519 -N '' -C tongs-vm-guest -f "$HOST_KEY"
  printf 'tongs-vm %s\n' "$(cut -d' ' -f1,2 "$HOST_KEY.pub")" >"$KNOWN_HOSTS"
}

make_seed() { # the first-boot cloud-init seed: two users, the lane's key, the guest's host key; no password anywhere
  local dir
  dir=$(mktemp -d "$STATE/seed.XXXXXX")
  {
    printf '#cloud-config\nssh_pwauth: false\ndisable_root: true\nssh_keys:\n  ed25519_private: |\n'
    sed 's/^/    /' "$HOST_KEY"
    printf '  ed25519_public: %s\nusers:\n' "$(cat "$HOST_KEY.pub")"
    printf '  - {name: ubuntu, shell: /bin/bash, lock_passwd: true, sudo: "ALL=(ALL) NOPASSWD:ALL", ssh_authorized_keys: ["%s"]}\n' "$(cat "$LANE_KEY.pub")"
    printf '  - {name: tongs, shell: /bin/bash, lock_passwd: true, ssh_authorized_keys: ["%s"]}\n' "$(cat "$LANE_KEY.pub")"
  } >"$dir/user-data"
  printf 'instance-id: tongs-vm-base\nlocal-hostname: tongs-vm\n' >"$dir/meta-data"
  cloud-localds "$SEED" "$dir/user-data" "$dir/meta-data"
  rm -rf "$dir"
}

prov_system() { # root in the guest: build tools, the egress default, a quiet boot
  guest_ssh ubuntu 'sudo bash -s' <<'EOS'
set -euo pipefail
cloud-init status --wait
export DEBIAN_FRONTEND=noninteractive
apt-get -o DPkg::Lock::Timeout=120 update -qq </dev/null
apt-get -o DPkg::Lock::Timeout=120 install -y -qq --no-install-recommends \
  build-essential git curl ca-certificates pkg-config nftables </dev/null
install -d -o tongs -g tongs /home/tongs/work
# A disposable test guest never updates itself or phones home; masking these also keeps a boot short.
systemctl mask snapd.service snapd.socket snapd.seeded.service unattended-upgrades.service \
  apt-daily.timer apt-daily-upgrade.timer motd-news.timer
EOS
}

prov_rust() { # the unprivileged user's toolchain: rustup-init checked against its published digest
  local channel=$1 comps=$2
  guest_ssh tongs "$(printf 'bash -s -- %q %q' "$channel" "$comps")" <<'EOS'
set -euo pipefail
channel=$1 comps=$2
cd "$(mktemp -d)"
url=https://static.rust-lang.org/rustup/dist/aarch64-unknown-linux-gnu
curl -fsSL --retry 3 -o rustup-init "$url/rustup-init"
curl -fsSL --retry 3 -o rustup-init.sha256 "$url/rustup-init.sha256"
echo "$(cut -d' ' -f1 rustup-init.sha256)  rustup-init" | sha256sum --check --status -
chmod +x rustup-init
args=(-y --profile minimal --default-toolchain "$channel" --no-modify-path)
if [[ $comps != - ]]; then
  IFS=, read -ra list <<<"$comps"
  for c in "${list[@]}"; do args+=(-c "$c"); done
fi
./rustup-init "${args[@]}" </dev/null
"$HOME/.cargo/bin/rustc" --version
EOS
}

prov_lockdown() { # from the next boot on the guest is closed until the runner opens one endpoint
  egress_rules | guest_ssh ubuntu 'sudo tee /etc/nftables.conf >/dev/null'
  guest_ssh ubuntu 'sudo systemctl enable nftables && sudo touch /etc/cloud/cloud-init.disabled' </dev/null
}

extract_kernel() { # the base's own kernel, initrd and command line, so that an overlay boots without UEFI
  local dir=$KERNEL_DIR cmdline
  mkdir -p "$dir"
  # shellcheck disable=SC2016 # the command substitution runs in the guest
  guest_ssh ubuntu 'sudo cat "$(readlink -f /boot/vmlinuz)"' </dev/null >"$dir/vmlinuz"
  # shellcheck disable=SC2016 # the command substitution runs in the guest
  guest_ssh ubuntu 'sudo cat "$(readlink -f /boot/initrd.img)"' </dev/null >"$dir/initrd.img"
  cmdline=$(guest_ssh ubuntu 'cat /proc/cmdline' </dev/null | sed -E 's/(BOOT_IMAGE|console)=[^ ]*//g; s/  +/ /g')
  printf '%s console=ttyAMA0\n' "$cmdline" >"$dir/cmdline"
  [[ -s $dir/vmlinuz && -s $dir/initrd.img ]] || return 1
}

step() { # step NAME COMMAND...: a provisioning step, output to the log, failure is the named exit
  local name=$1
  shift
  say "provision: $name"
  "$@" >>"$PROVISION_LOG" 2>&1 ||
    die "$EX_PROVISION" provision-failed "step '$name' failed; $PROVISION_LOG ends: $(tail -n 2 "$PROVISION_LOG" | tr '\n' ' ')"
}

abort_build() { # EXIT trap while the base is built: no half-built base, no stray qemu
  stop_qemu || true
  rm -f "$BASE_PARTIAL"
}

build_base() {
  local spec channel comps
  spec=$(toolchain_spec "$ROOT")
  channel=${spec% *}
  comps=${spec#* }
  say "building the base (once): toolchain $channel, components $comps"
  require_build_inputs
  check_disk
  make_keys
  fetch_image
  : >"$PROVISION_LOG"
  trap abort_build EXIT
  qemu-img convert -O qcow2 "$CACHE/$IMAGE_NAME" "$BASE_PARTIAL"
  qemu-img resize -q "$BASE_PARTIAL" "${DISK_GB}G"
  make_seed
  start_qemu "$BASE_PARTIAL" firmware "$SEED"
  wait_ssh ubuntu 300
  step "system packages" prov_system
  step "rust $channel" prov_rust "$channel" "$comps"
  step "egress default" prov_lockdown
  step "kernel for direct boot" extract_kernel
  guest_ssh ubuntu 'sudo systemctl poweroff' </dev/null 2>/dev/null || true
  wait_exit "$(qemu_pid)" 60 || die "$EX_PROVISION" provision-failed "the provisioned guest did not power off in 60 s"
  rm -f "$PID_FILE" "$PORT_FILE" "$SEED"
  mv "$BASE_PARTIAL" "$BASE"
  chmod a-w "$BASE"
  printf '%s %s\n' "$channel" "$comps" >"$BASE_TOOLCHAIN"
  trap - EXIT
  say "base ready: $(du -h "$BASE" | cut -f1) on disk"
}

# ---- guest lifecycle --------------------------------------------------------------------------------------------

new_overlay() {
  rm -f "$OVERLAY"
  qemu-img create -q -f qcow2 -F qcow2 -b "$BASE" "$OVERLAY"
}

set_guest_clock() { # a direct-booted guest has no hardware clock, so it starts at the base's build time: set it here
  guest_ssh ubuntu "sudo date -u -s @$EPOCHSECONDS" </dev/null >/dev/null ||
    die "$EX_BOOT" clock-failed "could not set the guest clock over ssh"
}

start_guest() { # boots OVERLAY, sets its clock, applies the stored egress policy; STAGE_* hold the stage times in ms
  local t0 t1 t2
  t0=$(now_ms)
  start_qemu "$OVERLAY" direct
  wait_ssh tongs "$BOOT_TIMEOUT_S"
  t1=$(now_ms)
  set_guest_clock
  apply_policy "$(stored_policy)"
  t2=$(now_ms)
  STAGE_BOOT_MS=$((t1 - t0))
  STAGE_SETUP_MS=$((t2 - t1))
}

# ---- commands ---------------------------------------------------------------------------------------------------

cmd_up() {
  [[ $# -eq 0 ]] || usage_die "up takes no arguments"
  require_host
  require_ssh_tools
  require flock util-linux
  init_state
  lock_lane
  [[ -f $BASE ]] || build_base
  if guest_running; then
    say "the guest is already running (ssh 127.0.0.1:$(<"$PORT_FILE"))"
    return 0
  fi
  if [[ -f $OVERLAY ]]; then
    say "booting the kept overlay"
  else
    check_disk
    new_overlay
  fi
  start_guest
  say "guest up, egress $(stored_policy)"
}

cmd_sync() {
  [[ $# -eq 1 && -d $1 ]] || usage_die "sync takes one existing directory"
  require_ssh_tools
  require_running
  local want have
  want=$(toolchain_spec "$1")
  have=$(<"$BASE_TOOLCHAIN")
  [[ $want == "$have" ]] ||
    die "$EX_TOOLCHAIN" toolchain-drift "the base has '$have' but $1 names '$want'; run destroy, then up"
  # shellcheck disable=SC2016 # $HOME is meant to expand in the guest, not here
  tar -C "$1" --exclude=./.git --exclude=./target -cf - . |
    guest_ssh tongs 'rm -rf "$HOME/work" && mkdir "$HOME/work" && tar -C "$HOME/work" -xf -' ||
    die "$EX_COPY" sync-failed "copying $1 into the guest failed"
  say "synced $1 into the guest's ~/work"
}

cmd_test() {
  local -a cargo_args=()
  if (($# > 0)); then
    [[ $1 == -- ]] || usage_die "test takes only: -- CARGO-ARGS"
    shift
    cargo_args=("$@")
  fi
  require_ssh_tools
  require_running
  local rc=0
  guest_status tongs "$(user_line cargo test --workspace "${cargo_args[@]+"${cargo_args[@]}"}")" || rc=$?
  exit "$rc"
}

cmd_exec() {
  [[ ${1:-} == -- && $# -ge 2 ]] || usage_die "exec needs: -- CMD [ARGS]"
  shift
  require_ssh_tools
  require_running
  local rc=0
  guest_status tongs "$(user_line "$@")" || rc=$?
  exit "$rc"
}

cmd_egress() {
  [[ $# -eq 1 ]] || usage_die "egress takes HOST:PORT, open or closed"
  require_ssh_tools
  require_running
  local policy endpoint ip port
  case $1 in
    open | closed) policy=$1 ;;
    *)
      endpoint=$(parse_endpoint "$1")
      read -r ip port <<<"$endpoint"
      policy=$ip:$port
      ;;
  esac
  apply_policy "$policy"
  printf '%s\n' "$policy" >"$EGRESS_FILE"
  say "egress $policy"
}

archive_refusal() { # prints why a guest-made tar is refused, nothing when it is fine; it is read as root on the host
  local listing names
  listing=$(tar -tvf "$1" 2>&1) || {
    printf 'the guest archive does not list: %s' "$listing"
    return 0
  }
  if grep -qv '^[-d]' <<<"$listing"; then
    printf 'the archive holds links, devices or fifos; only regular files and directories are copied out'
    return 0
  fi
  names=$(tar -tf "$1")
  if grep -Eq '^/|(^|/)\.\.(/|$)' <<<"$names"; then
    printf "the archive holds an absolute or '..' path"
  fi
  return 0
}

cmd_out() {
  [[ $# -eq 2 && -n $1 && -n $2 ]] || usage_die "out takes GUEST-DIR and HOST-DIR"
  require_ssh_tools
  require_running
  local tmp reason rc=0
  tmp=$(mktemp "$STATE/out.XXXXXX")
  # The size cap is the host's: ulimit -f ends the ssh writer (SIGXFSZ, status 153) at the cap.
  (
    ulimit -f "$((OUT_MAX_MB * 1024))"
    guest_ssh tongs "$(printf 'cd %q && tar -h -cf - .' "$1")" >"$tmp"
  ) || rc=$?
  case $rc in
    0) ;;
    153) rm -f "$tmp" && die "$EX_COPY" out-too-large "the archive passed TONGS_VM_OUT_MAX_MB=$OUT_MAX_MB" ;;
    255) rm -f "$tmp" && die "$EX_SSH" ssh-failed "ssh to the guest failed" ;;
    *) rm -f "$tmp" && die "$EX_COPY" out-failed "tar in the guest exited $rc" ;;
  esac
  reason=$(archive_refusal "$tmp")
  [[ -z $reason ]] || {
    rm -f "$tmp"
    die "$EX_COPY" refused-archive "$reason"
  }
  if ! { mkdir -p "$2" && (umask 022 && tar -C "$2" -xf "$tmp" --no-same-owner --no-same-permissions); }; then
    rm -f "$tmp"
    die "$EX_COPY" out-failed "extracting into $2 failed"
  fi
  rm -f "$tmp"
  say "copied $1 out to $2"
}

cmd_reset() {
  [[ $# -eq 0 ]] || usage_die "reset takes no arguments"
  require_host
  require_ssh_tools
  require flock util-linux
  require_base
  init_state
  lock_lane
  local t0
  check_disk
  t0=$(now_ms)
  stop_qemu
  new_overlay
  start_guest
  say "reset: fresh overlay reachable in $(fmt_ms "$(($(now_ms) - t0))") (boot to ssh $(fmt_ms "$STAGE_BOOT_MS"), clock and egress rules $(fmt_ms "$STAGE_SETUP_MS")), egress $(stored_policy)"
}

cmd_down() {
  [[ $# -eq 0 ]] || usage_die "down takes no arguments"
  require_ssh_tools
  [[ -d $STATE ]] && lock_lane
  if ! guest_running; then
    say "the guest is already down"
    return 0
  fi
  guest_ssh ubuntu 'sudo systemctl poweroff' </dev/null 2>/dev/null || true
  if wait_exit "$(qemu_pid)" 30; then
    rm -f "$PID_FILE" "$PORT_FILE"
  else
    say "the guest did not power off in 30 s; stopping qemu"
    stop_qemu
  fi
  say "guest down; the overlay is kept (run: reset for a fresh one)"
}

cmd_destroy() {
  [[ $# -eq 0 ]] || usage_die "destroy takes no arguments"
  [[ -e $MARKER ]] || die "$EX_STATE" no-lane "nothing to destroy: $STATE is not a tongs-vm state dir"
  lock_lane
  stop_qemu
  rm -f "$BASE" "$BASE_PARTIAL" "$OVERLAY" "$SEED" "$BASE_TOOLCHAIN" "$PID_FILE" "$PORT_FILE" "$EGRESS_FILE" \
    "$CONSOLE" "$PROVISION_LOG" "$LANE_KEY" "$LANE_KEY.pub" "$HOST_KEY" "$HOST_KEY.pub" "$KNOWN_HOSTS" "$STATE"/out.*
  rm -rf "$CACHE" "$KERNEL_DIR"
  rm -f "$MARKER"
  exec 9>&-
  rm -f "$LOCK"
  rmdir "$STATE" 2>/dev/null || say "left in $STATE: $(find "$STATE" -mindepth 1 -maxdepth 1 -printf '%f ')"
  say "destroyed"
}

cmd_status() {
  [[ $# -eq 0 ]] || usage_die "status takes no arguments"
  local pid free
  echo "state dir : $STATE"
  if [[ -f $BASE ]]; then
    echo "base      : $(du -h "$BASE" | cut -f1) on disk, toolchain $(<"$BASE_TOOLCHAIN")"
  else
    echo "base      : none"
  fi
  if [[ -f $OVERLAY ]]; then
    echo "overlay   : $(du -h "$OVERLAY" | cut -f1) on disk"
  else
    echo "overlay   : none"
  fi
  pid=$(qemu_pid)
  if [[ -n $pid ]]; then
    echo "guest     : running, qemu pid $pid, ssh 127.0.0.1:$(<"$PORT_FILE"), $CPUS vCPU, $MEM_MB MiB"
  else
    echo "guest     : down"
  fi
  echo "egress    : $(stored_policy)"
  if [[ -d $STATE ]]; then
    free=$(df -P -B1 "$STATE" | awk 'NR==2 {printf "%d", $4 / 1073741824}')
    echo "host free : $free GiB"
  fi
}

main() {
  (($# >= 1)) || usage_die "no command"
  local cmd=$1
  shift
  case $cmd in
    up) cmd_up "$@" ;;
    sync) cmd_sync "$@" ;;
    test) cmd_test "$@" ;;
    exec) cmd_exec "$@" ;;
    egress) cmd_egress "$@" ;;
    out) cmd_out "$@" ;;
    reset) cmd_reset "$@" ;;
    down) cmd_down "$@" ;;
    destroy) cmd_destroy "$@" ;;
    status) cmd_status "$@" ;;
    -h | --help | help) usage ;;
    *) usage_die "unknown command '$cmd'" ;;
  esac
}

main "$@"
