#!/bin/sh
# Installs the `tongs` command from a GitHub release: downloads the archive for this machine, checks it against the
# release's SHA256SUMS, and puts the binary in one folder. It never uses sudo and never edits a shell startup file.
#
#   curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh -s -- --version 0.1.0
#   sh install.sh --dry-run
#
# Options:
#   --version X.Y.Z   install that release (a leading `v` is accepted); the default is the latest published release
#   --dry-run         print the target, the URLs and the folder, download and write nothing, exit 0
#   -h, --help        this text
#
# Environment:
#   TONGS_INSTALL_DIR  the folder the binary goes in; default $HOME/.local/bin. Made when it is missing.
#
# Seams, for the tests of this script and for a mirror; a person installing needs none of them:
#   TONGS_INSTALL_UNAME_S  what `uname -s` says (Linux, Darwin), instead of asking the system
#   TONGS_INSTALL_UNAME_M  what `uname -m` says (x86_64, aarch64, arm64, amd64), instead of asking the system
#   TONGS_INSTALL_LIBC     what the C library is, instead of asking the system: `glibc X.Y` or `musl`
#   TONGS_INSTALL_BASE_URL the releases address, default https://github.com/midagedev/tongs/releases. It holds
#                          `download/vX.Y.Z/<file>` and `latest/download/<file>`; a `file://` address works with curl.
#
# What it needs: a POSIX shell, `curl` or `wget`, `tar`, and `sha256sum`, `shasum` or `openssl` for the checksum. A
# machine with none of the checksum tools is refused: the checksum is never skipped.
#
# Exit codes: 0 done (or a dry run), 64 a bad argument, 65 a platform or a release this script refuses, 66 no usable
# folder, 69 a tool is missing, 70 a download, a checksum or the binary failed. Every refusal starts with a name.
#
# The whole script is one function called on its last line, so a download cut short runs nothing.

set -eu

repo_url="https://github.com/midagedev/tongs"
docs_url="$repo_url/blob/main/docs/install.md"
tmp=""

say() {
    printf '%s\n' "$*"
}

die() {
    code="$1"
    shift
    printf 'tongs-install: %s\n' "$*" >&2
    exit "$code"
}

cleanup() {
    if [ -n "$tmp" ]; then
        rm -rf "$tmp"
    fi
}

usage() {
    cat << 'EOF'
Installs the `tongs` command from a GitHub release into one folder. It checks the archive against the release's
SHA256SUMS first, never uses sudo and never edits a shell startup file.

  curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh
  curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh -s -- --version 0.1.0

Options:
  --version X.Y.Z   install that release (a leading `v` is accepted); the default is the latest published release
  --dry-run         print the target, the URLs and the folder; download and write nothing
  -h, --help        this text

Environment:
  TONGS_INSTALL_DIR  the folder the binary goes in; default $HOME/.local/bin (made when it is missing)

Needs: curl or wget, tar, and sha256sum, shasum or openssl. Linux needs glibc 2.28 or newer; macOS 11 or newer.
More: https://github.com/midagedev/tongs/blob/main/docs/install.md
EOF
}

# The target triple of this machine. Sets `os`, `arch`, `target`; refuses what there is no archive for, by name.
detect_target() {
    os="${TONGS_INSTALL_UNAME_S:-$(uname -s)}"
    arch="${TONGS_INSTALL_UNAME_M:-$(uname -m)}"
    case "$arch" in
        x86_64 | amd64) arch="x86_64" ;;
        aarch64 | arm64) arch="aarch64" ;;
        *) die 65 "unsupported_arch: this machine says $arch; archives exist for x86_64 and aarch64 — build from source: cargo install --locked --git https://github.com/midagedev/tongs tongs-cli" ;;
    esac
    case "$os" in
        Darwin)
            target="$arch-apple-darwin"
            ;;
        Linux)
            libc="${TONGS_INSTALL_LIBC:-$(detect_libc)}"
            check_libc "$libc"
            target="$arch-unknown-linux-gnu"
            ;;
        MINGW* | MSYS* | CYGWIN* | Windows_NT)
            die 65 "unsupported_os: there is no Windows build (the shell tool and MCP servers are not supported there)"
            ;;
        *) die 65 "unsupported_os: this machine says $os $arch; archives exist for Linux and macOS — build from source: cargo install --locked --git https://github.com/midagedev/tongs tongs-cli" ;;
    esac
}

# `glibc X.Y`, `musl` or `unknown`, as the C library of this machine says. glibc's `ldd --version` names its version on
# the first line; musl's prints `musl libc` on its standard error and exits non-zero.
detect_libc() {
    out="$(ldd --version 2>&1 || true)"
    case "$out" in
        *musl*)
            say "musl"
            return 0
            ;;
    esac
    ver="$(printf '%s\n' "$out" | sed -n '1s/.* \([0-9][0-9]*\.[0-9][0-9]*\)$/\1/p')"
    if [ -z "$ver" ] && command -v getconf > /dev/null 2>&1; then
        ver="$(getconf GNU_LIBC_VERSION 2> /dev/null | sed -n 's/^glibc \([0-9][0-9.]*\)$/\1/p')"
    fi
    if [ -n "$ver" ]; then
        say "glibc $ver"
    else
        say "unknown"
    fi
}

# The Linux archives are built against glibc 2.28: refuse a musl system, an older glibc, and a library it cannot name.
check_libc() {
    case "$1" in
        musl)
            die 65 "unsupported_libc: this system uses musl (Alpine, for one) and the Linux archives need glibc 2.28 or newer — build from source: cargo install --locked --git https://github.com/midagedev/tongs tongs-cli"
            ;;
        "glibc "*)
            ver="${1#glibc }"
            major="${ver%%.*}"
            rest="${ver#*.}"
            minor="${rest%%.*}"
            case "$major$minor" in
                *[!0-9]* | "") die 65 "unsupported_libc: cannot read the glibc version from '$1'" ;;
            esac
            if [ "$major" -lt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -lt 28 ]; }; then
                die 65 "unsupported_libc: this system has glibc $ver and the Linux archives need 2.28 or newer — build from source: cargo install --locked --git https://github.com/midagedev/tongs tongs-cli"
            fi
            ;;
        *)
            die 65 "unsupported_libc: cannot tell which C library this system has (ldd --version said nothing usable) — if it is glibc 2.28 or newer, run again with TONGS_INSTALL_LIBC='glibc 2.28'; otherwise build from source: cargo install --locked --git https://github.com/midagedev/tongs tongs-cli"
            ;;
    esac
}

# Downloads $1 to $2. curl when there is one, else wget. Only https, except for a file:// mirror address.
fetch() {
    url="$1"
    dest="$2"
    if command -v curl > /dev/null 2>&1; then
        proto="=https"
        case "$url" in
            file://*) proto="=https,file" ;;
        esac
        curl --fail --silent --show-error --location --proto "$proto" --proto-redir "=https" \
            --retry 2 --connect-timeout 20 --output "$dest" "$url" || return
        # With --retry, curl 8.14.1 exits 0 after an error that it does not try again, such as a 404.
        [ -s "$dest" ]
    elif command -v wget > /dev/null 2>&1; then
        case "$url" in
            https://*) ;;
            *) die 69 "no_download_tool: $url needs curl (wget fetches https addresses only)" ;;
        esac
        wget -q -O "$dest" "$url"
    else
        die 69 "no_download_tool: neither curl nor wget is installed — install one of them, or download the archive by hand ($docs_url)"
    fi
}

# The SHA-256 of file $1, lowercase hex.
sha256_of() {
    if command -v sha256sum > /dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum > /dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    elif command -v openssl > /dev/null 2>&1; then
        openssl dgst -sha256 "$1" | sed 's/^.*= *//'
    else
        die 69 "no_checksum_tool: none of sha256sum, shasum and openssl is installed, and the checksum is never skipped"
    fi
}

main() {
    version=""
    dry_run=0
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --version)
                [ "$#" -ge 2 ] || die 64 "usage: --version needs a version, as in --version 0.1.0"
                version="$2"
                shift 2
                ;;
            --version=*)
                version="${1#--version=}"
                shift
                ;;
            --dry-run)
                dry_run=1
                shift
                ;;
            -h | --help)
                usage
                exit 0
                ;;
            *) die 64 "usage: unknown argument '$1' (sh install.sh --help)" ;;
        esac
    done
    version="${version#v}"
    if [ -n "$version" ]; then
        case "$version" in
            [0-9]*.[0-9]*.[0-9]* | [0-9]*.[0-9]*.[0-9]*[-+]*) ;;
            *) die 64 "bad_version: '$version' is not a release version like 0.1.0" ;;
        esac
        case "$version" in
            *[!0-9A-Za-z.+-]*) die 64 "bad_version: '$version' is not a release version like 0.1.0" ;;
        esac
    fi

    detect_target
    base="${TONGS_INSTALL_BASE_URL:-$repo_url/releases}"
    dir="${TONGS_INSTALL_DIR:-}"
    if [ -z "$dir" ]; then
        [ -n "${HOME:-}" ] || die 66 "no_install_dir: HOME is not set — set TONGS_INSTALL_DIR to the folder the binary goes in"
        dir="$HOME/.local/bin"
    fi
    if [ -n "$version" ]; then
        sums_url="$base/download/v$version/SHA256SUMS"
        archive_url="$base/download/v$version/tongs-$version-$target.tar.gz"
    else
        sums_url="$base/latest/download/SHA256SUMS"
        archive_url="$base/download/v<VERSION>/tongs-<VERSION>-$target.tar.gz"
    fi

    if [ "$dry_run" -eq 1 ]; then
        say "tongs-install: dry run, nothing is downloaded or written"
        say "  target      $target"
        if [ -n "$version" ]; then
            say "  version     $version"
        else
            say "  version     latest published release (<VERSION> below is read from its SHA256SUMS)"
        fi
        say "  checksums   $sums_url"
        say "  archive     $archive_url"
        say "  install to  $dir/tongs"
        exit 0
    fi

    tmp="$(mktemp -d "${TMPDIR:-/tmp}/tongs-install.XXXXXX")"
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM HUP

    fetch "$sums_url" "$tmp/SHA256SUMS" || die 70 "no_release: could not download $sums_url — there is no published release yet, that version does not exist, or the network is down; releases are listed at $repo_url/releases"

    # The line of this target's archive, `<64 hex digits>  tongs-<version>-<target>.tar.gz` (the name may start with the
    # `*` of a binary-mode checksum line): exactly one of them, printed as `<digest> <name>`.
    line="$(awk -v ver="$version" -v target="$target" '
        $1 ~ /^[0-9a-fA-F]+$/ && length($1) == 64 {
            file = $2
            sub(/^\*/, "", file)
            if (ver != "") { want = (file == "tongs-" ver "-" target ".tar.gz") }
            else { want = (file ~ ("^tongs-[0-9][0-9A-Za-z.+-]*-" target "\\.tar\\.gz$")) }
            if (want) { print tolower($1), file }
        }' "$tmp/SHA256SUMS")"
    found="$(printf '%s\n' "$line" | grep -c . || true)"
    case "$found" in
        0) die 65 "no_archive_for_target: $sums_url has no archive for $target" ;;
        1) ;;
        *) die 65 "no_archive_for_target: $sums_url lists more than one archive for $target" ;;
    esac
    expected="${line%% *}"
    name="${line#* }"
    if [ -z "$version" ]; then
        version="${name#tongs-}"
        version="${version%-"$target".tar.gz}"
        archive_url="$base/download/v$version/$name"
    fi

    say "tongs-install: downloading $name"
    fetch "$archive_url" "$tmp/$name" || die 70 "download_failed: could not download $archive_url"
    actual="$(sha256_of "$tmp/$name")"
    if [ "$actual" != "$expected" ]; then
        die 70 "checksum_mismatch: $name has sha256 $actual and SHA256SUMS says $expected — nothing was installed; do not use that file"
    fi

    member="tongs-$version-$target/tongs"
    tar -xzf "$tmp/$name" -C "$tmp" "$member" || die 70 "bad_archive: $name does not hold $member — nothing was installed"
    chmod 755 "$tmp/$member"
    built="$("$tmp/$member" --version 2>&1)" || die 70 "binary_does_not_run: the downloaded binary failed ($built) — nothing was installed; see $docs_url"

    if [ ! -d "$dir" ]; then
        mkdir -p "$dir" || die 66 "install_dir_not_writable: cannot make $dir — set TONGS_INSTALL_DIR to a folder you own (this script never uses sudo)"
        say "tongs-install: made $dir"
    fi
    previous=""
    if [ -x "$dir/tongs" ]; then
        previous="$("$dir/tongs" --version 2> /dev/null || true)"
    fi
    cp "$tmp/$member" "$dir/.tongs.new.$$" || die 66 "install_dir_not_writable: cannot write in $dir — set TONGS_INSTALL_DIR to a folder you own (this script never uses sudo)"
    mv -f "$dir/.tongs.new.$$" "$dir/tongs" || {
        rm -f "$dir/.tongs.new.$$"
        die 66 "install_dir_not_writable: cannot replace $dir/tongs — set TONGS_INSTALL_DIR to a folder you own (this script never uses sudo)"
    }

    if [ -n "$previous" ]; then
        say "tongs-install: replaced $previous"
    fi
    say "tongs-install: installed $built to $dir/tongs"
    say "  archive    $archive_url"
    say "  checksum   sha256 $actual, as SHA256SUMS lists it"
    say "  changed    only $dir/tongs: no shell startup file was edited and nothing was run with sudo"
    case ":${PATH:-}:" in
        *":$dir:"*) ;;
        *) say "  note       $dir is not on your PATH: add it yourself, or run $dir/tongs" ;;
    esac
    say "To remove tongs: rm $dir/tongs"
    if [ "$os" = "Darwin" ]; then
        say "Its sessions and notes are kept in \$HOME/Library/Application Support/tongs, its config in \$HOME/.config/tongs/config.json; this script touches neither ($docs_url)."
    else
        say "Its sessions and notes are kept in \${XDG_DATA_HOME:-\$HOME/.local/share}/tongs, its config in \${XDG_CONFIG_HOME:-\$HOME/.config}/tongs/config.json; this script touches neither ($docs_url)."
    fi
}

main "$@"
