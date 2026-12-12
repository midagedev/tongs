#!/usr/bin/env bash
# The tests of `sign-mac.sh`, on any OS: `codesign`, `xcrun` (notarytool) and `spctl` are stubs that answer the way the
# real ones print, so the script's own logic runs without a Mac, a certificate or Apple's service:
#
#   tools/release/test-sign.sh
#
# What they pin:
#   - a good run: the binary is signed with the hardened runtime and a timestamp by the identity given, the zip that goes
#     to the notary service holds the binary, and the archive that comes out holds the same files with the same modes, the
#     signed binary, and nothing else;
#   - what must produce no archive: each of the four settings unset (named, before anything is made), an archive that is
#     not a macOS one, an archive with a file missing or one too many, a signature that is not a Developer ID's, has no
#     runtime flag, no team, or is for the other CPU, a verification that fails, a notary service that says Invalid (its
#     log is printed), says nothing, or says Accepted with a failing exit.
# What they cannot show: that Apple accepts the signature. The first run of the workflow with the secrets shows that.
# Needs `tar`, `gzip`, `zip` and `mktemp`.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
script="$root/tools/release/sign-mac.sh"
[ -f "$script" ] || { echo "test-sign: $script is not there" >&2; exit 66; }
command -v zip > /dev/null || { echo "test-sign: zip is not installed" >&2; exit 66; }

work="$(mktemp -d "${TMPDIR:-/tmp}/tongs-test-sign.XXXXXX")"
trap 'rm -rf "$work"' EXIT
bin="$work/bin"
mkdir -p "$bin" "$work/tmp"

passed=0
failed=0
ok() { passed=$((passed + 1)); }
bad() {
    failed=$((failed + 1))
    echo "FAIL $1" >&2
    if [ -n "${2:-}" ]; then
        printf '%s\n' "$2" | sed 's/^/    /' >&2
    fi
}
expect() {
    if [ "$2" = "$3" ]; then ok; else bad "$1" "wanted: $3
    got:    $2"; fi
}
contains() {
    case "$2" in
        *"$3"*) ok ;;
        *) bad "$1" "wanted to find: $3
    in:             $2" ;;
    esac
}
lacks() {
    case "$2" in
        *"$3"*) bad "$1" "did not want to find: $3
    in:                  $2" ;;
        *) ok ;;
    esac
}

# The stubs. They read what the test sets in the environment, and write what they were asked into $STUB_LOG.
cat > "$bin/codesign" << 'EOF'
#!/bin/sh
# codesign --force --options runtime --timestamp --sign ID FILE | --verify --strict [--verbose=2] FILE | -dvv FILE
echo "codesign $*" >> "$STUB_LOG"
for last; do :; done
case "$1" in
    --force)
        printf 'SIGNED-BY:%s\n' "$6" >> "$last"
        ;;
    --verify)
        [ "${STUB_VERIFY_RC:-0}" = 0 ] || { echo "$last: invalid signature" >&2; exit "$STUB_VERIFY_RC"; }
        grep -q '^SIGNED-BY:' "$last" || { echo "$last: code object is not signed at all" >&2; exit 1; }
        echo "$last: valid on disk" >&2
        ;;
    -dvv)
        case "$last" in
            *x86_64-apple-darwin*) cpu=x86_64 ;;
            *) cpu=arm64 ;;
        esac
        cpu="${STUB_CPU:-$cpu}"
        flags='0x10000(runtime)'
        [ "${STUB_RUNTIME:-1}" = 1 ] || flags='0x0(none)'
        {
            echo "Executable=$last"
            echo "Identifier=tongs"
            echo "Format=Mach-O thin ($cpu)"
            echo "CodeDirectory v=20500 size=18066 flags=$flags hashes=558+2 location=embedded"
            echo "Authority=${STUB_AUTHORITY-Developer ID Application: Test Maker (TEAM123456)}"
            echo "Authority=Developer ID Certification Authority"
            echo "Authority=Apple Root CA"
            echo "TeamIdentifier=${STUB_TEAM-TEAM123456}"
        } >&2
        ;;
esac
EOF
cat > "$bin/xcrun" << 'EOF'
#!/bin/sh
# xcrun notarytool submit ZIP --key F --key-id K --issuer I --wait --timeout 30m --output-format json | log ID ...
echo "xcrun $*" >> "$STUB_LOG"
[ "$1" = notarytool ] || { echo "xcrun: unexpected $1" >&2; exit 2; }
case "$2" in
    submit)
        unzip -Z1 "$3" | sed 's/^/zip-member: /' >> "$STUB_LOG"
        [ "${STUB_SUBMIT_SILENT:-0}" = 1 ] || printf '{"id":"sub-1234","status":"%s","message":"Processing complete"}\n' "${STUB_STATUS:-Accepted}"
        exit "${STUB_SUBMIT_RC:-0}"
        ;;
    log)
        echo "NOTARY-LOG-FOR-$3: the binary is not signed with a valid Developer ID certificate"
        ;;
esac
EOF
cat > "$bin/spctl" << 'EOF'
#!/bin/sh
echo "spctl $*" >> "$STUB_LOG"
for last; do :; done
echo "$last: rejected" >&2
exit 3
EOF
chmod 755 "$bin/codesign" "$bin/xcrun" "$bin/spctl"

# make_archive <dir> <target> [omit|extra]: the layout package.sh makes, at <dir>/tongs-1.2.3-<target>.tar.gz
make_archive() {
    local dir="$1" target="$2" fault="${3:-}" name stage
    name="tongs-1.2.3-$target"
    stage="$work/stage-$target"
    rm -rf "$stage"
    mkdir -p "$stage/$name" "$dir"
    # a stand-in that prints a line if it is ever run, which the tests then look for
    printf '#!/bin/sh\necho "tongs 1.2.3 (abcdef123 %s)"\nexit 0\n' "$target" > "$stage/$name/tongs"
    chmod 755 "$stage/$name/tongs"
    printf 'MIT License\n' > "$stage/$name/LICENSE"
    printf 'readme\n' > "$stage/$name/README.md"
    printf 'notices\n' > "$stage/$name/THIRD-PARTY-LICENSES"
    chmod 644 "$stage/$name/LICENSE" "$stage/$name/README.md" "$stage/$name/THIRD-PARTY-LICENSES"
    [ "$fault" != omit ] || rm "$stage/$name/LICENSE"
    [ "$fault" != extra ] || printf 'x\n' > "$stage/$name/EXTRA"
    COPYFILE_DISABLE=1 tar -C "$stage" -cf - "$name" | gzip -9 -n > "$dir/$name.tar.gz"
}

# run <VAR=value>... -- <archive> <out dir>: sets rc, out, err. The environment is the test's own plus the four settings.
run() {
    local envs=()
    while [ "$1" != "--" ]; do
        envs+=("$1")
        shift
    done
    shift
    : > "$STUB_LOG"
    set +e
    out="$(env -i PATH="$bin:$PATH" HOME="$work/home" TMPDIR="$work/tmp" STUB_LOG="$STUB_LOG" \
        MAC_SIGN_IDENTITY="ABCDEF0123456789" NOTARY_KEY_FILE="$work/key.p8" NOTARY_KEY_ID="KEYID12345" NOTARY_ISSUER_ID="issuer-uuid" \
        ${envs[@]+"${envs[@]}"} bash "$script" "$@" 2> "$work/err")"
    rc=$?
    set -e
    err="$(cat "$work/err")"
    log="$(cat "$STUB_LOG")"
}
# unset_setting <NAME> <archive> <out dir>: like run, with one of the four settings removed
run_without() {
    local name="$1"
    shift
    : > "$STUB_LOG"
    set +e
    # shellcheck disable=SC2016 # single quotes on purpose: the inner shell expands its own $1 and $@
    out="$(env -i PATH="$bin:$PATH" HOME="$work/home" TMPDIR="$work/tmp" STUB_LOG="$STUB_LOG" \
        MAC_SIGN_IDENTITY="ABCDEF0123456789" NOTARY_KEY_FILE="$work/key.p8" NOTARY_KEY_ID="KEYID12345" NOTARY_ISSUER_ID="issuer-uuid" \
        bash -c 'unset "$1"; shift; exec bash "$@"' _ "$name" "$script" "$@" 2> "$work/err")"
    rc=$?
    set -e
    err="$(cat "$work/err")"
    log="$(cat "$STUB_LOG")"
}

STUB_LOG="$work/stub.log"
printf 'key\n' > "$work/key.p8"
mkdir -p "$work/home"
names() { (cd "$1" && find . -mindepth 1 | LC_ALL=C sort | tr '\n' ' '); }
# shellcheck disable=SC2012 # `ls -l` is the one way to read a mode that macOS and Linux share
mode_of() { ls -l "$1" | cut -c 1-10; }

# --- a good run, for each target -----------------------------------------------------------------------------------
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    name="tongs-1.2.3-$target"
    rm -rf "$work/in" "$work/out" "$work/un"
    make_archive "$work/in" "$target"
    run -- "$work/in/$name.tar.gz" "$work/out"
    expect "$target: exit code" "$rc" "0"
    contains "$target: says what it did" "$out" "signed and notarized"
    contains "$target: prints the Authority line" "$out" "Authority=Developer ID Application: Test Maker"
    contains "$target: prints the notary answer" "$out" "\"status\":\"Accepted\""
    contains "$target: prints what spctl says" "$out" "spctl --assess --type execute says:"
    lacks "$target: the binary is not run" "$out" "tongs 1.2.3 (abcdef123"
    contains "$target: signed with the hardened runtime, a timestamp and the identity" "$log" \
        "codesign --force --options runtime --timestamp --sign ABCDEF0123456789 "
    contains "$target: verified strictly" "$log" "codesign --verify --strict --verbose=2 "
    contains "$target: submitted with the API key, and waited for" "$log" \
        "--key $work/key.p8 --key-id KEYID12345 --issuer issuer-uuid --wait"
    contains "$target: the notary zip holds the binary" "$log" "zip-member: tongs"
    lacks "$target: the notary zip holds nothing else" "$log" "zip-member: LICENSE"
    mkdir "$work/un"
    tar -C "$work/un" -xzf "$work/out/$name.tar.gz"
    expect "$target: the archive holds the same four files" "$(names "$work/un")" \
        "./$name ./$name/LICENSE ./$name/README.md ./$name/THIRD-PARTY-LICENSES ./$name/tongs "
    contains "$target: the binary in it is the signed one" "$(cat "$work/un/$name/tongs")" "SIGNED-BY:ABCDEF0123456789"
    expect "$target: the binary keeps its mode" "$(mode_of "$work/un/$name/tongs")" "-rwxr-xr-x"
    expect "$target: LICENSE keeps its mode" "$(mode_of "$work/un/$name/LICENSE")" "-rw-r--r--"
    expect "$target: LICENSE is the one packed" "$(cat "$work/un/$name/LICENSE")" "MIT License"
    expect "$target: only the archive is in the output folder" "$(ls "$work/out")" "$name.tar.gz"
    expect "$target: no work folder is left" "$(find "$work/tmp" -mindepth 1 | wc -l | tr -d ' ')" "0"
done

# --- the four settings: each, unset, is named and stops everything before an output folder is made ----------------------
make_archive "$work/in" aarch64-apple-darwin
for setting in MAC_SIGN_IDENTITY NOTARY_KEY_FILE NOTARY_KEY_ID NOTARY_ISSUER_ID; do
    rm -rf "$work/out"
    run_without "$setting" "$work/in/tongs-1.2.3-aarch64-apple-darwin.tar.gz" "$work/out"
    expect "$setting unset: exit code" "$rc" "65"
    contains "$setting unset: named" "$err" "sign-mac: $setting is not set: a macOS binary is never released unsigned"
    expect "$setting unset: nothing was signed" "$log" ""
    holds_absent=0
    [ ! -e "$work/out" ] || holds_absent=1
    expect "$setting unset: no output folder" "$holds_absent" "0"
done
rm -rf "$work/out"
run NOTARY_KEY_FILE="$work/missing.p8" -- "$work/in/tongs-1.2.3-aarch64-apple-darwin.tar.gz" "$work/out"
expect "a key file that is not there: exit code" "$rc" "66"
contains "a key file that is not there: named" "$err" "NOTARY_KEY_FILE $work/missing.p8 is not a file"

# --- archives it must refuse -----------------------------------------------------------------------------------------
rm -rf "$work/out" "$work/in2"
make_archive "$work/in2" x86_64-unknown-linux-gnu
run -- "$work/in2/tongs-1.2.3-x86_64-unknown-linux-gnu.tar.gz" "$work/out"
expect "a Linux archive: exit code" "$rc" "65"
contains "a Linux archive: named" "$err" "is not a tongs macOS archive"
run -- "$work/in/missing.tar.gz" "$work/out"
expect "no such archive: exit code" "$rc" "66"
make_archive "$work/in3" aarch64-apple-darwin omit
run -- "$work/in3/tongs-1.2.3-aarch64-apple-darwin.tar.gz" "$work/out"
expect "an archive without LICENSE: exit code" "$rc" "70"
contains "an archive without LICENSE: named" "$err" "sign-mac: the archive holds:"
expect "an archive without LICENSE: nothing was signed" "$log" ""
make_archive "$work/in4" aarch64-apple-darwin extra
run -- "$work/in4/tongs-1.2.3-aarch64-apple-darwin.tar.gz" "$work/out"
expect "an archive with a stray file: exit code" "$rc" "70"
contains "an archive with a stray file: named" "$err" "sign-mac: the archive holds:"

# --- signatures it must refuse; each leaves no archive ---------------------------------------------------------------
src="$work/in/tongs-1.2.3-aarch64-apple-darwin.tar.gz"
refuse() { # refuse <description> <want text in stderr> <VAR=value>...
    local description="$1" want="$2"
    shift 2
    rm -rf "$work/out"
    run "$@" -- "$src" "$work/out"
    if [ "$rc" != 0 ]; then ok; else bad "$description: exit code is 0"; fi
    contains "$description: named" "$err" "$want"
    expect "$description: no archive made" "$(find "$work/out" -mindepth 1 2> /dev/null | wc -l | tr -d ' ')" "0"
}
refuse "a development certificate" "not signed by a Developer ID Application identity" "STUB_AUTHORITY=Apple Development: Someone (ABCDE12345)"
refuse "no Authority line" "not signed by a Developer ID Application identity" "STUB_AUTHORITY="
refuse "no hardened runtime" "has no hardened runtime flag" STUB_RUNTIME=0
refuse "the other CPU" "not a Mach-O for arm64" STUB_CPU=x86_64
refuse "no team identifier" "carries no team identifier" "STUB_TEAM=not set"
refuse "a verification that fails" "invalid signature" STUB_VERIFY_RC=3
refuse "a notary service that says Invalid" "answered 'Invalid' (notarytool exit 0) for submission 'sub-1234'" STUB_STATUS=Invalid
contains "Invalid: the service's log is printed" "$out" "NOTARY-LOG-FOR-sub-1234"
refuse "a notary service that says Rejected" "answered 'Rejected'" STUB_STATUS=Rejected
refuse "a notary service that says nothing" "answered 'nothing' (notarytool exit 5) for submission 'none'" STUB_SUBMIT_SILENT=1 STUB_SUBMIT_RC=5
refuse "Accepted with a failing exit" "(notarytool exit 4)" STUB_SUBMIT_RC=4

echo "test-sign: $passed checks passed, $failed failed"
[ "$failed" -eq 0 ]
