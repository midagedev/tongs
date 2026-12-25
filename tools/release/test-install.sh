#!/usr/bin/env bash
# The tests of `install.sh`, run under each shell named on the command line (default: sh):
#
#   tools/release/test-install.sh             under `sh`
#   tools/release/test-install.sh sh dash     under each of them; a shell that is not there fails the run by name
#
# What they pin:
#   - `--dry-run` for each of the four release targets (the machine faked by the script's own seams), with a curl and a
#     wget that fail loudly if called: a dry run touches neither the network nor the folder;
#   - the refusals, each by its name and exit code: musl, a glibc older than 2.28, a library it cannot name, an operating
#     system and a CPU with no archive, a bad version, an unknown flag;
#   - real installs against a fake release folder over `file://`: a pinned version, the latest one, a second install over
#     a first, and the same through a stub `wget`;
#   - what must install nothing: a tampered archive (the checksum code runs), an archive the sums do not list, a missing
#     release, a binary that does not run, an archive without the binary, a folder that cannot be made, no checksum tool,
#     no download tool. A first install is absent afterwards and an earlier one is untouched.
# It needs only what the script needs, plus `tar`, `gzip` and `mktemp`. Runs on Linux and macOS.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
script="$root/install.sh"
[ -f "$script" ] || { echo "test-install: $script is not there" >&2; exit 66; }
shells=("$@")
[ "${#shells[@]}" -gt 0 ] || shells=(sh)

work="$(mktemp -d "${TMPDIR:-/tmp}/tongs-test-install.XXXXXX")"
trap 'rm -rf "$work"' EXIT
home="$work/home"
mkdir -p "$home" "$work/tmp"

passed=0
failed=0
ok() {
    passed=$((passed + 1))
}
bad() {
    failed=$((failed + 1))
    echo "FAIL [$shell_name] $1" >&2
    if [ -n "${2:-}" ]; then
        printf '%s\n' "$2" | sed 's/^/    /' >&2
    fi
}
# holds <description> <command...>: passes when the command succeeds
holds() {
    local description="$1"
    shift
    if "$@"; then ok; else bad "$description"; fi
}
# expect <description> <actual> <wanted>
expect() {
    if [ "$2" = "$3" ]; then ok; else bad "$1" "wanted: $3
    got:    $2"; fi
}
# contains <description> <text> <needle>
contains() {
    case "$2" in
        *"$3"*) ok ;;
        *) bad "$1" "wanted to find: $3
    in:             $2" ;;
    esac
}
# lacks <description> <text> <needle>
lacks() {
    case "$2" in
        *"$3"*) bad "$1" "did not want to find: $3
    in:                  $2" ;;
        *) ok ;;
    esac
}

sha256_file() {
    if command -v sha256sum > /dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    else
        shasum -a 256 "$1" | cut -d ' ' -f 1
    fi
}

# run <VAR=value>... -- <install.sh args>: runs the script under $shell_path in an empty environment of the test's own
# (a developer's TONGS_INSTALL_* never leaks in) and sets rc, out, err.
run() {
    local envs=()
    while [ "$1" != "--" ]; do
        envs+=("$1")
        shift
    done
    shift
    set +e
    out="$(env -i PATH="$PATH" HOME="$home" TMPDIR="$work/tmp" ${envs[@]+"${envs[@]}"} "$shell_path" "$script" "$@" 2> "$work/err")"
    rc=$?
    set -e
    err="$(cat "$work/err")"
}

# A fake release folder at $1: download/v<version>/{SHA256SUMS, one archive per target} and latest/download/SHA256SUMS.
# $2 version, $3 what the fake `tongs` does (a shell script body), the rest the targets.
make_release() {
    local rel="$1" version="$2" body="$3" target stage dl="$1/download/v$2"
    shift 3
    mkdir -p "$dl" "$rel/latest/download"
    : > "$dl/SHA256SUMS"
    for target in "$@"; do
        stage="$work/stage-$target"
        rm -rf "$stage"
        mkdir -p "$stage/tongs-$version-$target"
        printf '#!/bin/sh\n%s\n' "$body" > "$stage/tongs-$version-$target/tongs"
        chmod 755 "$stage/tongs-$version-$target/tongs"
        printf 'MIT License\n' > "$stage/tongs-$version-$target/LICENSE"
        COPYFILE_DISABLE=1 tar -C "$stage" -czf "$dl/tongs-$version-$target.tar.gz" "tongs-$version-$target"
        printf '%s  %s\n' "$(sha256_file "$dl/tongs-$version-$target.tar.gz")" "tongs-$version-$target.tar.gz" >> "$dl/SHA256SUMS"
    done
    cp "$dl/SHA256SUMS" "$rel/latest/download/SHA256SUMS"
}

# A folder of symlinks to the tools the script and these tests use, minus the ones named, as the whole PATH of a run.
limited_path() {
    local bin="$1" tool found skip
    shift
    rm -rf "$bin"
    mkdir -p "$bin"
    for tool in awk sed grep cut mktemp tar gzip chmod cp mv rm mkdir cat uname curl sha256sum shasum openssl; do
        for skip in "$@"; do
            [ "$tool" != "$skip" ] || continue 2
        done
        found="$(command -v "$tool" 2> /dev/null || true)"
        case "$found" in /*) ln -s "$found" "$bin/$tool" ;; esac
    done
}

fail_stubs="$work/failing-bin"
mkdir -p "$fail_stubs"
for tool in curl wget; do
    printf '#!/bin/sh\necho "%s was called with $*" >&2\ntouch "%s/network-used"\nexit 99\n' "$tool" "$work" > "$fail_stubs/$tool"
    chmod 755 "$fail_stubs/$tool"
done

version="0.1.0"
targets=(x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin x86_64-apple-darwin)
release_url="https://github.com/midagedev/tongs/releases"

for shell_name in "${shells[@]}"; do
    shell_path="$(command -v "$shell_name" 2> /dev/null || true)"
    if [ -z "$shell_path" ]; then
        echo "test-install: the shell '$shell_name' is not installed here" >&2
        exit 66
    fi

    # --- dry run, for each target -----------------------------------------------------------------------------------
    rm -f "$work/network-used"
    for entry in "Linux x86_64 x86_64-unknown-linux-gnu" "Linux aarch64 aarch64-unknown-linux-gnu" \
        "Linux amd64 x86_64-unknown-linux-gnu" "Linux arm64 aarch64-unknown-linux-gnu" \
        "Darwin arm64 aarch64-apple-darwin" "Darwin x86_64 x86_64-apple-darwin"; do
        read -r uname_s uname_m target <<< "$entry"
        run "PATH=$fail_stubs:$PATH" "TONGS_INSTALL_UNAME_S=$uname_s" "TONGS_INSTALL_UNAME_M=$uname_m" \
            "TONGS_INSTALL_LIBC=glibc 2.28" "TONGS_INSTALL_DIR=$work/never/bin" -- --dry-run --version "$version"
        expect "dry run $uname_s $uname_m: exit code" "$rc" "0"
        contains "dry run $uname_s $uname_m: target" "$out" "  target      $target"
        contains "dry run $uname_s $uname_m: checksums URL" "$out" "  checksums   $release_url/download/v$version/SHA256SUMS"
        contains "dry run $uname_s $uname_m: archive URL" "$out" "  archive     $release_url/download/v$version/tongs-$version-$target.tar.gz"
        contains "dry run $uname_s $uname_m: folder" "$out" "  install to  $work/never/bin/tongs"
        expect "dry run $uname_s $uname_m: standard error" "$err" ""
    done
    holds "dry run called curl or wget" test ! -e "$work/network-used"
    holds "dry run made the install folder" test ! -e "$work/never"

    # A dry run with no version names the latest release without asking the network which it is.
    run "PATH=$fail_stubs:$PATH" "TONGS_INSTALL_UNAME_S=Darwin" "TONGS_INSTALL_UNAME_M=arm64" -- --dry-run
    expect "dry run, no version: exit code" "$rc" "0"
    contains "dry run, no version: latest checksums" "$out" "  checksums   $release_url/latest/download/SHA256SUMS"
    contains "dry run, no version: default folder" "$out" "  install to  $home/.local/bin/tongs"
    holds "dry run without a version called curl or wget" test ! -e "$work/network-used"
    run "TONGS_INSTALL_UNAME_S=Darwin" "TONGS_INSTALL_UNAME_M=arm64" -- --dry-run --version "v$version"
    contains "dry run: a leading v is accepted" "$out" "  version     $version"

    # --- refusals, by name --------------------------------------------------------------------------------------------
    linux_x64=("TONGS_INSTALL_UNAME_S=Linux" "TONGS_INSTALL_UNAME_M=x86_64")
    run "${linux_x64[@]}" "TONGS_INSTALL_LIBC=musl" -- --dry-run
    expect "musl: exit code" "$rc" "65"
    contains "musl: name" "$err" "tongs-install: unsupported_libc: this system uses musl"
    contains "musl: the way out is the build from the repository, not a crate that is not published" "$err" \
        "cargo install --locked --git https://github.com/midagedev/tongs tongs-cli"
    run "${linux_x64[@]}" "TONGS_INSTALL_LIBC=glibc 2.27" -- --dry-run
    expect "glibc 2.27: exit code" "$rc" "65"
    contains "glibc 2.27: name" "$err" "unsupported_libc: this system has glibc 2.27"
    run "${linux_x64[@]}" "TONGS_INSTALL_LIBC=glibc 1.99" -- --dry-run
    expect "glibc 1.99: exit code" "$rc" "65"
    run "${linux_x64[@]}" "TONGS_INSTALL_LIBC=glibc 2.28" -- --dry-run
    expect "glibc 2.28 is the floor and passes: exit code" "$rc" "0"
    run "${linux_x64[@]}" "TONGS_INSTALL_LIBC=glibc 3.0" -- --dry-run
    expect "glibc 3.0 passes: exit code" "$rc" "0"
    run "${linux_x64[@]}" "TONGS_INSTALL_LIBC=unknown" -- --dry-run
    expect "unknown libc: exit code" "$rc" "65"
    contains "unknown libc: name" "$err" "unsupported_libc: cannot tell which C library"
    run "${linux_x64[@]}" "TONGS_INSTALL_LIBC=glibc two" -- --dry-run
    expect "unreadable glibc version: exit code" "$rc" "65"
    run "TONGS_INSTALL_UNAME_S=FreeBSD" "TONGS_INSTALL_UNAME_M=x86_64" -- --dry-run
    expect "FreeBSD: exit code" "$rc" "65"
    contains "FreeBSD: name" "$err" "unsupported_os: this machine says FreeBSD x86_64"
    run "TONGS_INSTALL_UNAME_S=MINGW64_NT-10.0" "TONGS_INSTALL_UNAME_M=x86_64" -- --dry-run
    expect "Windows shell: exit code" "$rc" "65"
    contains "Windows shell: name" "$err" "unsupported_os: there is no Windows build"
    run "TONGS_INSTALL_UNAME_S=Linux" "TONGS_INSTALL_UNAME_M=riscv64" "TONGS_INSTALL_LIBC=glibc 2.39" -- --dry-run
    expect "riscv64: exit code" "$rc" "65"
    contains "riscv64: name" "$err" "unsupported_arch: this machine says riscv64"
    run "${linux_x64[@]}" "TONGS_INSTALL_LIBC=glibc 2.39" -- --dry-run --version "1.2"
    expect "version 1.2: exit code" "$rc" "64"
    contains "version 1.2: name" "$err" "bad_version"
    run "${linux_x64[@]}" "TONGS_INSTALL_LIBC=glibc 2.39" -- --dry-run --version "../../x/1.2.3"
    expect "version with slashes: exit code" "$rc" "64"
    contains "version with slashes: name" "$err" "bad_version"
    run "${linux_x64[@]}" -- --frobnicate
    expect "unknown flag: exit code" "$rc" "64"
    contains "unknown flag: name" "$err" "usage: unknown argument '--frobnicate'"
    run -- --version
    expect "--version with no value: exit code" "$rc" "64"
    run -- --help
    expect "--help: exit code" "$rc" "0"
    contains "--help: says what it is" "$out" "never uses sudo and never edits a shell startup file"

    # --- the machine as it is: no seam, uname and ldd answer for themselves ---------------------------------------------
    run -- --dry-run --version "$version"
    case "$(uname -s)/$(uname -m)" in
        Linux/x86_64 | Linux/amd64) host_target="x86_64-unknown-linux-gnu" ;;
        Linux/aarch64 | Linux/arm64) host_target="aarch64-unknown-linux-gnu" ;;
        Darwin/x86_64) host_target="x86_64-apple-darwin" ;;
        Darwin/arm64) host_target="aarch64-apple-darwin" ;;
        *) host_target="" ;;
    esac
    if [ "$rc" -eq 0 ]; then
        # the hosts this runs on (CI's Linux and macOS, a developer's) are ones with an archive
        expect "unseamed dry run: the host's target" "$(printf '%s\n' "$out" | sed -n 's/^  target  *//p')" "$host_target"
    else
        expect "unseamed dry run: a refusal exits 65" "$rc" "65"
        contains "unseamed dry run: a refusal has a name" "$err" "tongs-install: unsupported_"
    fi

    # --- the libc detection with no seam: a stub `ldd` that says what glibc's and musl's say ---------------------------
    ldd_bin="$work/ldd-bin"
    limited_path "$ldd_bin"
    # shellcheck disable=SC2016 # single quotes on purpose: the stub's own text expands when the stub runs
    printf '#!/bin/sh\ncat "%s/ldd.out"\nexit "$(cat "%s/ldd.rc")"\n' "$ldd_bin" "$ldd_bin" > "$ldd_bin/ldd"
    chmod 755 "$ldd_bin/ldd"
    for entry in "0|ldd (Debian GLIBC 2.28-10+deb10u2) 2.28|0" "0|ldd (Ubuntu GLIBC 2.39-0ubuntu8.9) 2.39|0" \
        "0|ldd (GNU libc) 2.38|0" "0|ldd (GNU libc) 2.27|65" "0|ldd (Ubuntu GLIBC 2.27-3ubuntu1.6) 2.27|65" \
        "1|musl libc (x86_64)|65" "127||65"; do
        IFS='|' read -r ldd_rc ldd_text want_rc <<< "$entry"
        printf '%s\n' "$ldd_text" > "$ldd_bin/ldd.out"
        printf '%s\n' "$ldd_rc" > "$ldd_bin/ldd.rc"
        run "PATH=$ldd_bin" "TONGS_INSTALL_UNAME_S=Linux" "TONGS_INSTALL_UNAME_M=x86_64" -- --dry-run --version "$version"
        expect "ldd says '$ldd_text' (exit $ldd_rc): exit code" "$rc" "$want_rc"
    done
    run "PATH=$ldd_bin" "TONGS_INSTALL_UNAME_S=Linux" "TONGS_INSTALL_UNAME_M=x86_64" -- --dry-run --version "$version"
    contains "ldd says nothing: the refusal says it cannot tell" "$err" "cannot tell which C library"
    printf 'musl libc (x86_64)\n' > "$ldd_bin/ldd.out"
    printf '1\n' > "$ldd_bin/ldd.rc"
    run "PATH=$ldd_bin" "TONGS_INSTALL_UNAME_S=Linux" "TONGS_INSTALL_UNAME_M=x86_64" -- --dry-run --version "$version"
    contains "ldd says musl: name" "$err" "unsupported_libc: this system uses musl"

    # --- a download cut short runs nothing: every few lines of the script as a pipe would cut it ----------------------
    total="$(wc -l < "$script" | tr -d ' ')"
    rm -f "$work/network-used"
    cut_at=5
    while [ "$cut_at" -lt "$total" ]; do
        head -n "$cut_at" "$script" > "$work/cut.sh"
        set +e
        out="$(env -i PATH="$fail_stubs:$PATH" HOME="$home" TMPDIR="$work/tmp" TONGS_INSTALL_DIR="$work/cut-dir" \
            TONGS_INSTALL_UNAME_S=Linux TONGS_INSTALL_UNAME_M=x86_64 "TONGS_INSTALL_LIBC=glibc 2.35" \
            "$shell_path" < "$work/cut.sh" 2>&1)"
        set -e
        case "$out" in
            *"downloading"* | *"installed"*) bad "a script cut after line $cut_at ran its work" "$out" ;;
            *) ok ;;
        esac
        cut_at=$((cut_at + 7))
    done
    holds "a cut script made the install folder" test ! -e "$work/cut-dir"
    holds "a cut script called curl or wget" test ! -e "$work/network-used"

    # --- real installs against a fake release over file:// ------------------------------------------------------------
    rel="$work/release-$shell_name"
    make_release "$rel" "$version" 'echo "tongs 0.1.0 (abcdef123 fake)"' "${targets[@]}"
    base="file://$rel"
    seams=("TONGS_INSTALL_UNAME_S=Linux" "TONGS_INSTALL_UNAME_M=aarch64" "TONGS_INSTALL_LIBC=glibc 2.35" "TONGS_INSTALL_BASE_URL=$base")

    dest="$work/bin-$shell_name/one/two"
    run "${seams[@]}" "TONGS_INSTALL_DIR=$dest" -- --version "$version"
    expect "install: exit code" "$rc" "0"
    expect "install: the binary is in the folder and runs" "$("$dest/tongs" --version 2> /dev/null || true)" "tongs 0.1.0 (abcdef123 fake)"
    holds "install: the binary is not executable" test -x "$dest/tongs"
    contains "install: says what it installed" "$out" "installed tongs 0.1.0 (abcdef123 fake) to $dest/tongs"
    contains "install: says which archive" "$out" "$base/download/v$version/tongs-$version-aarch64-unknown-linux-gnu.tar.gz"
    contains "install: says how to remove it" "$out" "To remove tongs: rm $dest/tongs"
    contains "install: names where state lives" "$out" "tongs, its config in"
    contains "install: says the folder is not on PATH" "$out" "$dest is not on your PATH"
    contains "install: says it edited nothing else" "$out" "no shell startup file was edited and nothing was run with sudo"
    expect "install: the folder holds only the binary" "$(ls -A "$dest")" "tongs"
    expect "install: HOME is untouched" "$(find "$home" -mindepth 1 | wc -l | tr -d ' ')" "0"
    expect "install: no temp folder is left" "$(find "$work/tmp" -mindepth 1 | wc -l | tr -d ' ')" "0"

    # the latest release: the version is read from the sums; a second install over the first says what it replaced
    run "${seams[@]}" "TONGS_INSTALL_DIR=$dest" "PATH=$dest:$PATH" --
    expect "latest over an earlier install: exit code" "$rc" "0"
    contains "latest: replaced the earlier one" "$out" "replaced tongs 0.1.0 (abcdef123 fake)"
    contains "latest: the archive of the version the sums name" "$out" "$base/download/v$version/tongs-$version-aarch64-unknown-linux-gnu.tar.gz"
    lacks "latest: a folder on PATH gets no PATH note" "$out" "is not on your PATH"

    # macOS names its state in Library, Linux under XDG
    dest_mac="$work/bin-$shell_name/mac"
    run "TONGS_INSTALL_UNAME_S=Darwin" "TONGS_INSTALL_UNAME_M=arm64" "TONGS_INSTALL_BASE_URL=$base" "TONGS_INSTALL_DIR=$dest_mac" -- --version "$version"
    expect "macOS install: exit code" "$rc" "0"
    contains "macOS install: state place" "$out" 'Library/Application Support/tongs'

    # a stub wget, with no curl on the PATH, for a mirror at an https address
    wget_bin="$work/wget-bin"
    limited_path "$wget_bin" curl
    # shellcheck disable=SC2016 # single quotes on purpose: the stub's own text expands when the stub runs
    printf '#!/bin/sh\n[ "$1" = "-q" ] && [ "$2" = "-O" ] || { echo "wget stub: unexpected arguments: $*" >&2; exit 98; }\ncp "$REL/${4#https://mirror.test/rel/}" "$3"\n' > "$wget_bin/wget"
    chmod 755 "$wget_bin/wget"
    dest_wget="$work/bin-$shell_name/wget"
    run "PATH=$wget_bin" "REL=$rel" "${seams[@]}" "TONGS_INSTALL_BASE_URL=https://mirror.test/rel" "TONGS_INSTALL_DIR=$dest_wget" -- --version "$version"
    expect "install through wget: exit code" "$rc" "0"
    holds "install through wget: no binary ($err)" test -x "$dest_wget/tongs"
    run "PATH=$wget_bin" "REL=$rel" "${seams[@]}" "TONGS_INSTALL_DIR=$dest_wget" -- --version "$version"
    expect "wget, file:// address: exit code" "$rc" "69"
    contains "wget, file:// address: name" "$err" "no_download_tool"

    # --- what must install nothing ----------------------------------------------------------------------------------
    # a tampered archive: the sums are those of the real one
    bad_rel="$work/tampered-$shell_name"
    make_release "$bad_rel" "$version" 'echo "tongs 0.1.0 (abcdef123 fake)"' "${targets[@]}"
    printf 'tampered' >> "$bad_rel/download/v$version/tongs-$version-aarch64-unknown-linux-gnu.tar.gz"
    dest_bad="$work/bin-$shell_name/tampered"
    run "${seams[@]}" "TONGS_INSTALL_BASE_URL=file://$bad_rel" "TONGS_INSTALL_DIR=$dest_bad" -- --version "$version"
    expect "tampered archive: exit code" "$rc" "70"
    contains "tampered archive: name" "$err" "checksum_mismatch"
    holds "tampered archive: the folder was made" test ! -e "$dest_bad"
    # ... and an earlier install is left as it was
    mkdir -p "$dest_bad"
    printf '#!/bin/sh\necho earlier\n' > "$dest_bad/tongs"
    chmod 755 "$dest_bad/tongs"
    run "${seams[@]}" "TONGS_INSTALL_BASE_URL=file://$bad_rel" "TONGS_INSTALL_DIR=$dest_bad" -- --version "$version"
    expect "tampered archive over an earlier install: exit code" "$rc" "70"
    expect "tampered archive: the earlier binary is untouched" "$("$dest_bad/tongs")" "earlier"
    expect "tampered archive: the folder holds only the earlier binary" "$(ls -A "$dest_bad")" "tongs"

    # the sums do not list this target
    other="$work/other-$shell_name"
    make_release "$other" "$version" 'echo hi' x86_64-apple-darwin
    run "${seams[@]}" "TONGS_INSTALL_BASE_URL=file://$other" "TONGS_INSTALL_DIR=$work/bin-$shell_name/other" -- --version "$version"
    expect "no archive for the target: exit code" "$rc" "65"
    contains "no archive for the target: name" "$err" "no_archive_for_target"
    run "${seams[@]}" "TONGS_INSTALL_BASE_URL=file://$other" "TONGS_INSTALL_DIR=$work/bin-$shell_name/other" --
    expect "no archive for the target, latest: exit code" "$rc" "65"

    # a version that is not published, and a base with no release at all
    run "${seams[@]}" "TONGS_INSTALL_DIR=$work/bin-$shell_name/none" -- --version 9.9.9
    expect "no such release: exit code" "$rc" "70"
    contains "no such release: name" "$err" "no_release"
    holds "no such release: the folder was made" test ! -e "$work/bin-$shell_name/none"
    run "${seams[@]}" "TONGS_INSTALL_BASE_URL=file://$work/empty-$shell_name" "TONGS_INSTALL_DIR=$work/bin-$shell_name/none" --
    expect "no release at all (latest): exit code" "$rc" "70"
    contains "no release at all (latest): name" "$err" "no_release"

    # a curl that says 0 after a download that failed, as 8.14.1 does with --retry
    quiet_curl="$work/quiet-curl-$shell_name"
    mkdir -p "$quiet_curl"
    printf '#!/bin/sh\nexit 0\n' > "$quiet_curl/curl"
    chmod 755 "$quiet_curl/curl"
    run "PATH=$quiet_curl:$PATH" "${seams[@]}" "TONGS_INSTALL_DIR=$work/bin-$shell_name/none" -- --version "$version"
    expect "curl says 0 and wrote nothing: exit code" "$rc" "70"
    contains "curl says 0 and wrote nothing: name" "$err" "no_release"

    # the binary in a correctly summed archive does not run
    broken="$work/broken-$shell_name"
    make_release "$broken" "$version" 'echo "cannot run" >&2; exit 1' "${targets[@]}"
    run "${seams[@]}" "TONGS_INSTALL_BASE_URL=file://$broken" "TONGS_INSTALL_DIR=$work/bin-$shell_name/broken" -- --version "$version"
    expect "binary that does not run: exit code" "$rc" "70"
    contains "binary that does not run: name" "$err" "binary_does_not_run"
    holds "binary that does not run: the folder was made" test ! -e "$work/bin-$shell_name/broken"

    # a summed archive that does not hold the binary
    hollow="$work/hollow-$shell_name"
    make_release "$hollow" "$version" 'echo hi' aarch64-unknown-linux-gnu
    dl="$hollow/download/v$version"
    mkdir -p "$work/hollow-stage/tongs-$version-aarch64-unknown-linux-gnu"
    printf 'MIT License\n' > "$work/hollow-stage/tongs-$version-aarch64-unknown-linux-gnu/LICENSE"
    COPYFILE_DISABLE=1 tar -C "$work/hollow-stage" -czf "$dl/tongs-$version-aarch64-unknown-linux-gnu.tar.gz" "tongs-$version-aarch64-unknown-linux-gnu"
    printf '%s  %s\n' "$(sha256_file "$dl/tongs-$version-aarch64-unknown-linux-gnu.tar.gz")" "tongs-$version-aarch64-unknown-linux-gnu.tar.gz" > "$dl/SHA256SUMS"
    run "${seams[@]}" "TONGS_INSTALL_BASE_URL=file://$hollow" "TONGS_INSTALL_DIR=$work/bin-$shell_name/hollow" -- --version "$version"
    expect "archive without the binary: exit code" "$rc" "70"
    contains "archive without the binary: name" "$err" "bad_archive"
    rm -rf "$work/hollow-stage"

    # a folder that cannot be made: its parent is a file
    : > "$work/a-file"
    run "${seams[@]}" "TONGS_INSTALL_DIR=$work/a-file/bin" -- --version "$version"
    expect "folder that cannot be made: exit code" "$rc" "66"
    contains "folder that cannot be made: name" "$err" "install_dir_not_writable"
    contains "folder that cannot be made: says no sudo" "$err" "never uses sudo"

    # no HOME and no TONGS_INSTALL_DIR
    run "${seams[@]}" "HOME=" -- --version "$version"
    expect "no HOME, no folder: exit code" "$rc" "66"
    contains "no HOME, no folder: name" "$err" "no_install_dir"

    # no checksum tool: refused, never skipped; no download tool: refused
    nosum="$work/nosum-bin"
    limited_path "$nosum" sha256sum shasum openssl
    dest_nosum="$work/bin-$shell_name/nosum"
    run "PATH=$nosum" "${seams[@]}" "TONGS_INSTALL_DIR=$dest_nosum" -- --version "$version"
    expect "no checksum tool: exit code" "$rc" "69"
    contains "no checksum tool: name" "$err" "no_checksum_tool"
    holds "no checksum tool: the folder was made" test ! -e "$dest_nosum"
    nodl="$work/nodl-bin"
    limited_path "$nodl" curl wget
    run "PATH=$nodl" "${seams[@]}" "TONGS_INSTALL_DIR=$work/bin-$shell_name/nodl" -- --version "$version"
    expect "no download tool: exit code" "$rc" "69"
    contains "no download tool: name" "$err" "no_download_tool"
    expect "no temp folder is left after the refusals" "$(find "$work/tmp" -mindepth 1 | wc -l | tr -d ' ')" "0"
done

echo "test-install: $passed checks passed, $failed failed, under: ${shells[*]}"
[ "$failed" -eq 0 ]
