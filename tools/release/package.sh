#!/usr/bin/env bash
# Builds the `tongs` release binary for one target, packs it as dist/tongs-<version>-<target>.tar.gz and proves that the
# binary in the archive runs. `.github/workflows/release.yml` runs it on every target; a person can run it the same way.
#
#   tools/release/package.sh <target triple>
#
# Needs the toolchain `rust-toolchain.toml` pins (rustup adds the target itself) and a C linker. On Linux the glibc
# floor of step 2 holds only for a build in an old-glibc userland: on a newer distribution the step stops the script
# by design, and `tools/release/in-container.sh` is the way (the release workflow runs it in a manylinux_2_28 image). Reads:
#   TONGS_BUILD_SHA   the commit `tongs --version` names (CI has no usable `.git`: the workflow sets it)
#   TONGS_EXPECT_VERSION   the version the archive must carry (the tag without its `v`); refused when the workspace differs
#   TONGS_SMOKE=0     skip the smoke run, for a target this machine cannot execute
#
# Steps, each of which stops the script with a named line:
#   1. `cargo build --release --locked` with every build path remapped, so no path of this machine is in the binary;
#   2. the binary names no build path, and on Linux needs no glibc symbol newer than 2.28;
#   3. the archive: the binary, LICENSE, README.md and THIRD-PARTY-LICENSES, in one directory;
#   4. the archive is unpacked in a fresh directory and its binary runs `--version` and one `tongs run` against the fake
#      server (`crates/tongs-cli/tests/smoke.rs`).
set -euo pipefail

target="${1:?usage: tools/release/package.sh <target triple>}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

# The workspace version: the first `version = "..."` of the file, which is [workspace.package]'s.
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
[ -n "$version" ] || { echo "package: no version in Cargo.toml" >&2; exit 65; }
# 0.0.0 is the version of a tree that has never been released: the archive's binary would print `tongs 0.0.0`.
[ "$version" != "0.0.0" ] || { echo "package: Cargo.toml says 0.0.0, the version of an unreleased tree: set the version this release carries" >&2; exit 65; }
if [ -n "${TONGS_EXPECT_VERSION:-}" ] && [ "$TONGS_EXPECT_VERSION" != "$version" ]; then
    echo "package: wanted version $TONGS_EXPECT_VERSION, Cargo.toml says $version" >&2
    exit 65
fi
for file in LICENSE README.md THIRD-PARTY-LICENSES; do
    [ -f "$file" ] || { echo "package: $file is not in the tree" >&2; exit 66; }
done

cargo_home="${CARGO_HOME:-$HOME/.cargo}"
rustup_home="${RUSTUP_HOME:-$HOME/.rustup}"
# Every path of this machine a panic location or a dependency's source path would carry becomes a fixed name.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$root=. --remap-path-prefix=$cargo_home=/cargo --remap-path-prefix=$rustup_home=/rustup"

if command -v rustup > /dev/null; then
    rustup target add "$target"
fi
host="$(rustc -vV | sed -n 's/^host: //p')"
# A build for the host's own triple takes no `--target`: its artifacts are the ones the smoke test's `cargo test` reuses.
if [ "$host" = "$target" ]; then
    cargo build --release --locked -p tongs-cli
    binary="target/release/tongs"
else
    cargo build --release --locked -p tongs-cli --target "$target"
    binary="target/$target/release/tongs"
fi

# 2. what must not be in the binary.
for path in "$root/crates/" "$cargo_home/registry/" "$rustup_home/toolchains/"; do
    if grep -a -F -q -- "$path" "$binary"; then
        echo "package: the binary names the build path $path: a --remap-path-prefix did not apply" >&2
        exit 70
    fi
done
case "$target" in
    *-linux-gnu)
        # What the log of a run shows about the floor, printed before the check so that a red run carries it too.
        echo "package: build host: $(ldd --version 2>&1 | head -n 1)"
        echo "package: glibc versions the binary's symbols ask for: $(objdump -T "$binary" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/^GLIBC_//' | sort -Vu | tr '\n' ' ')"
        echo "package: shared libraries the binary needs:"
        (ldd "$binary" || true) | sed 's/^/package:   /'
        floor="$(objdump -T "$binary" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/^GLIBC_//' | sort -V | tail -n 1)"
        newest="$(printf '%s\n2.28\n' "$floor" | sort -V | tail -n 1)"
        if [ "$newest" != "2.28" ]; then
            echo "package: the binary needs glibc $floor; this release's floor is 2.28" >&2
            exit 70
        fi
        echo "package: glibc floor of the binary: $floor (limit 2.28)"
        ;;
esac

# 3. the archive.
name="tongs-$version-$target"
mkdir -p dist
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/$name"
install -m 755 "$binary" "$stage/$name/tongs"
install -m 644 LICENSE README.md THIRD-PARTY-LICENSES "$stage/$name/"
# `gzip -n` leaves out the name and time, and COPYFILE_DISABLE keeps macOS tar from adding `._` files.
COPYFILE_DISABLE=1 tar -C "$stage" -cf - "$name" | gzip -9 -n > "dist/$name.tar.gz"
echo "package: dist/$name.tar.gz ($(wc -c < "dist/$name.tar.gz" | tr -d ' ') bytes)"
echo "package: archive contents:"
tar -tzf "dist/$name.tar.gz" | sed 's/^/package:   /'

# 4. the smoke run of the archive's own binary.
if [ "${TONGS_SMOKE:-1}" = "0" ]; then
    echo "package: smoke run skipped (TONGS_SMOKE=0)"
    exit 0
fi
unpacked="$(mktemp -d)"
trap 'rm -rf "$stage" "$unpacked"' EXIT
tar -C "$unpacked" -xzf "dist/$name.tar.gz"
for file in tongs LICENSE README.md THIRD-PARTY-LICENSES; do
    [ -f "$unpacked/$name/$file" ] || { echo "package: $file is not in the archive" >&2; exit 70; }
done
echo "package: the archive's own binary says: $("$unpacked/$name/tongs" --version)"
TONGS_SMOKE_BIN="$unpacked/$name/tongs" \
    TONGS_SMOKE_VERSION="$version" \
    TONGS_SMOKE_COMMIT="${TONGS_BUILD_SHA:-}" \
    TONGS_SMOKE_TARGET="$target" \
    cargo test --release --locked -p tongs-cli --test smoke -- --ignored --nocapture
echo "package: $name runs"
