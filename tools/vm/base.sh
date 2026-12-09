# shellcheck shell=bash disable=SC2153,SC2154
# The base image of the tongs VM lane: the signed Ubuntu cloud image, provisioned once through ssh with build tools,
# the toolchain rust-toolchain.toml names and the closed egress default. Sourced by run.sh (never run on its own): it
# uses run.sh's paths, constants and helpers, and it is the only part that needs the network and the build-only tools.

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
install -d -o tongs -g tongs /home/tongs/work /home/tongs/out
# A disposable test guest never updates itself or phones home; masking these also keeps a boot short.
systemctl mask snapd.service snapd.socket snapd.seeded.service unattended-upgrades.service \
  apt-daily.timer apt-daily-upgrade.timer motd-news.timer
EOS
}

prov_rust() { # the unprivileged user's toolchain: rustup-init checked against its published digest, then the tree's pin
  guest_ssh tongs 'mkdir -p ~/tc && cat >~/tc/rust-toolchain.toml' <"$ROOT/rust-toolchain.toml"
  guest_ssh tongs 'bash -s' <<'EOS'
set -euo pipefail
cd "$(mktemp -d)"
url=https://static.rust-lang.org/rustup/dist/aarch64-unknown-linux-gnu
curl -fsSL --retry 3 -o rustup-init "$url/rustup-init"
curl -fsSL --retry 3 -o rustup-init.sha256 "$url/rustup-init.sha256"
echo "$(cut -d' ' -f1 rustup-init.sha256)  rustup-init" | sha256sum --check --status -
chmod +x rustup-init
./rustup-init -y --profile minimal --default-toolchain none --no-modify-path </dev/null
cd ~/tc && "$HOME/.cargo/bin/rustup" toolchain install </dev/null && "$HOME/.cargo/bin/rustc" --version
EOS
}

prov_lockdown() { # from the next boot on the guest is closed until the runner opens one endpoint
  egress_rules | guest_ssh ubuntu 'sudo tee /etc/nftables.conf >/dev/null'
  guest_ssh ubuntu 'sudo systemctl enable nftables && sudo touch /etc/cloud/cloud-init.disabled' </dev/null
}

step() { # step NAME COMMAND...: a provisioning step, output to the log; a failure anywhere inside it is the named exit
  local name=$1
  shift
  say "provision: $name"
  try "$@" >>"$PROVISION_LOG" 2>&1
  ((TRY_RC == 0)) || die "$EX_PROVISION" provision-failed "step '$name' failed; $PROVISION_LOG ends: $(plain "$(tail -n 2 "$PROVISION_LOG" | tr '\n' ' ')")"
}

abort_build() { # EXIT trap while the base is built: no half-built base, no stray qemu
  stop_qemu || true
  rm -f "$BASE_PARTIAL"
}

build_base() {
  say "building the base (once)"
  need_tools cloud-localds:cloud-image-utils curl:curl gpgv:gpgv ssh-keygen:openssh-client
  [[ -r $KEYRING ]] || die "$EX_TOOL" missing-tool "image keyring $KEYRING not found; set TONGS_VM_IMAGE_KEYRING"
  check_disk
  make_keys
  fetch_image
  : >"$PROVISION_LOG"
  trap abort_build EXIT
  qemu-img convert -O qcow2 "$CACHE/$IMAGE_NAME" "$BASE_PARTIAL"
  qemu-img resize -q "$BASE_PARTIAL" "${DISK_GB}G"
  make_seed
  start_qemu "$BASE_PARTIAL" "$SEED"
  wait_ssh ubuntu 300
  step "system packages" prov_system
  step "rust toolchain" prov_rust
  step "egress default" prov_lockdown
  guest_ssh ubuntu 'sudo systemctl poweroff' </dev/null 2>/dev/null || true
  wait_exit "$(qemu_pid)" 60 || die "$EX_PROVISION" provision-failed "the provisioned guest did not power off in 60 s"
  rm -f "$PID_FILE" "$PORT_FILE" "$SEED"
  mv "$BASE_PARTIAL" "$BASE"
  chmod a-w "$BASE"
  toolchain_sha >"$BASE_TOOLCHAIN"
  trap - EXIT
  say "base ready: $(du -h "$BASE" | cut -f1) on disk"
}
