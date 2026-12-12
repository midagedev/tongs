#!/usr/bin/env bash
# Runs inside the manylinux_2_28 container (glibc 2.28) that `.github/workflows/release.yml` starts for each Linux
# target: installs rustup from a pinned release, checked against its published sha256, installs the toolchain
# `rust-toolchain.toml` pins, and hands over to `tools/release/package.sh`. The checkout is the working directory.
#
#   tools/release/in-container.sh <target triple>
set -euo pipefail

target="${1:?usage: tools/release/in-container.sh <target triple>}"
# PIN(2026-12-11): rustup 1.29.3, the stable release of that day; the sums are from
# https://static.rust-lang.org/rustup/archive/1.29.3/<triple>/rustup-init.sha256. A bump is its own commit.
rustup_version="1.29.3"
case "$target" in
    x86_64-unknown-linux-gnu) sha="b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55" ;;
    aarch64-unknown-linux-gnu) sha="9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282" ;;
    *) echo "in-container: no rustup-init pinned for $target" >&2; exit 64 ;;
esac

# What the log of a run shows about the userland the binary is built and run in.
echo "in-container: target $target, machine $(uname -m)"
grep -E '^(NAME|VERSION)=' /etc/os-release | sed 's/^/in-container: /' || true
echo "in-container: $(ldd --version 2>&1 | head -n 1)"
echo "in-container: $(gcc --version 2>&1 | head -n 1)"

# rustup-init picks its mode from the name it is started under: a file called anything else (`mktemp` gives
# `tmp.XXXXXXXXXX`) is read as a toolchain proxy and refused with "unknown proxy name: 'tmp'". So it is saved as
# `rustup-init`, in a directory of its own.
installer_dir="$(mktemp -d)"
installer="$installer_dir/rustup-init"
curl --proto '=https' --tlsv1.2 --fail --silent --show-error \
    --output "$installer" \
    "https://static.rust-lang.org/rustup/archive/$rustup_version/$target/rustup-init"
echo "$sha  $installer" | sha256sum --check --status || {
    echo "in-container: rustup-init for $target does not match its pinned sha256" >&2
    exit 70
}
chmod +x "$installer"
"$installer" -y --profile minimal --default-toolchain none --no-modify-path
rm -rf "$installer_dir"
export PATH="$HOME/.cargo/bin:$PATH"
# With no argument this installs the toolchain `rust-toolchain.toml` names, with its components.
rustup toolchain install
echo "in-container: $(rustc --version), $(cargo --version)"
exec tools/release/package.sh "$target"
