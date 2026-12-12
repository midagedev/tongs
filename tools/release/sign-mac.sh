#!/usr/bin/env bash
# Signs and notarizes the `tongs` binary of one macOS release archive and packs the archive again, in the folder given.
# `.github/workflows/release.yml` runs it on each macOS target after `package.sh` made the unsigned archive; it needs a Mac
# (`codesign`, `xcrun notarytool`) and a keychain that holds the Developer ID Application identity.
#
#   tools/release/sign-mac.sh <unsigned archive> <output folder>
#
# Reads (a missing one stops the script by name, before anything is changed):
#   MAC_SIGN_IDENTITY   the Developer ID Application identity: its hash or its whole name, as `codesign --sign` takes it
#   NOTARY_KEY_FILE     the App Store Connect API key, the `.p8` file
#   NOTARY_KEY_ID       that key's id
#   NOTARY_ISSUER_ID    its issuer id
#
# Steps, each of which stops the script with a named line:
#   1. the archive holds exactly `tongs`, `LICENSE`, `README.md` and `THIRD-PARTY-LICENSES` in one folder;
#   2. `codesign --force --options runtime --timestamp` signs the binary (the hardened runtime, and a secure timestamp
#      that notarization asks for), and the signature is checked: strict verification, the Authority line says Developer
#      ID Application, the runtime flag is set, and the code is for the archive's own CPU;
#   3. the binary, zipped, goes to Apple's notary service and the script waits for the answer; anything but `Accepted`
#      prints the service's log and stops. A bare Mach-O cannot be stapled, so the ticket stays with Apple and Gatekeeper
#      reads it online the first time a downloaded copy runs (docs/install.md);
#   4. the archive is packed again, with the same recipe as `package.sh` (name, layout, modes, `gzip -n`), and the new
#      archive's binary is unpacked in a fresh folder and its signature verified once more.
# It never runs the binary: the job that holds the keys runs no code this repository built. `verify-mac` runs the signed
# binary, on a job without secrets.
# What it prints for the log: `codesign -dvv` of the binary, the notary service's answer, and what `spctl` says (printed
# for a person to read; it decides nothing).
set -euo pipefail

archive="${1:?usage: tools/release/sign-mac.sh <unsigned archive> <output folder>}"
out="${2:?usage: tools/release/sign-mac.sh <unsigned archive> <output folder>}"

fail() { echo "sign-mac: $*" >&2; exit "${2:-70}"; }
# Each line of standard input, marked as this script's.
indent() { while IFS= read -r line; do printf 'sign-mac:   %s\n' "$line"; done; }

for name in MAC_SIGN_IDENTITY NOTARY_KEY_FILE NOTARY_KEY_ID NOTARY_ISSUER_ID; do
    [ -n "${!name:-}" ] || fail "$name is not set: a macOS binary is never released unsigned" 65
done
[ -f "$archive" ] || fail "$archive is not a file" 66
[ -f "$NOTARY_KEY_FILE" ] || fail "NOTARY_KEY_FILE $NOTARY_KEY_FILE is not a file" 66
case "$archive" in
    */tongs-*-apple-darwin.tar.gz | tongs-*-apple-darwin.tar.gz) ;;
    *) fail "$archive is not a tongs macOS archive (tongs-<version>-<target>-apple-darwin.tar.gz)" 65 ;;
esac

base="$(basename "$archive")"
name="${base%.tar.gz}"
case "$name" in
    *-aarch64-apple-darwin) cpu="arm64" ;;
    *-x86_64-apple-darwin) cpu="x86_64" ;;
    *) fail "$base is for a target this script does not sign" 65 ;;
esac

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/in" "$work/check"
mkdir -p "$out"

# 1. what the archive holds.
tar -C "$work/in" -xzf "$archive"
held="$(cd "$work/in" && find . -mindepth 1 | LC_ALL=C sort | tr '\n' ' ')"
want="$(printf './%s ./%s/LICENSE ./%s/README.md ./%s/THIRD-PARTY-LICENSES ./%s/tongs ' "$name" "$name" "$name" "$name" "$name")"
[ "$held" = "$want" ] || fail "the archive holds: $held; it must hold exactly: $want"
binary="$work/in/$name/tongs"

# 2. sign, then read the signature back.
codesign --force --options runtime --timestamp --sign "$MAC_SIGN_IDENTITY" "$binary"
codesign --verify --strict --verbose=2 "$binary"
signature="$(codesign -dvv "$binary" 2>&1)"
indent <<< "$signature"
grep -q '^Authority=Developer ID Application' <<< "$signature" || fail "the binary is not signed by a Developer ID Application identity"
grep -q 'flags=[^ ]*runtime' <<< "$signature" || fail "the binary's signature has no hardened runtime flag"
grep -q "^Format=Mach-O thin ($cpu)" <<< "$signature" || fail "the binary is not a Mach-O for $cpu, which the archive's name says"
grep -q '^TeamIdentifier=[A-Z0-9]' <<< "$signature" || fail "the signature carries no team identifier"

# 3. notarize: the service takes a zip of the binary.
zip -qj "$work/notarize.zip" "$binary"
notary=(--key "$NOTARY_KEY_FILE" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER_ID")
submit_rc=0
xcrun notarytool submit "$work/notarize.zip" "${notary[@]}" --wait --timeout 30m --output-format json > "$work/notary.json" || submit_rc=$?
cat "$work/notary.json"
# A field of the answer, empty when the answer is not JSON or has no such field.
answer() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1])).get(sys.argv[2], ""))' "$work/notary.json" "$1" 2> /dev/null || true; }
status="$(answer status)"
id="$(answer id)"
if [ "$status" != "Accepted" ] || [ "$submit_rc" != 0 ]; then
    [ -z "$id" ] || xcrun notarytool log "$id" "${notary[@]}" || true
    fail "the notary service answered '${status:-nothing}' (notarytool exit $submit_rc) for submission '${id:-none}', not Accepted"
fi
echo "sign-mac: notarized: submission $id, status $status"

# What Gatekeeper's assessment says of a bare binary: printed for the log, never a verdict (a command-line tool is not an app).
echo "sign-mac: spctl --assess --type execute says:"
(spctl --assess --type execute --verbose=4 "$binary" 2>&1 || echo "(exit $?)") | indent

# 4. pack again, the recipe of package.sh, and read the signature back out of the new archive.
# `gzip -n` leaves out the name and time, and COPYFILE_DISABLE keeps macOS tar from adding `._` files.
COPYFILE_DISABLE=1 tar -C "$work/in" -cf - "$name" | gzip -9 -n > "$out/$name.tar.gz"
tar -C "$work/check" -xzf "$out/$name.tar.gz"
[ "$(cd "$work/check" && find . -mindepth 1 | LC_ALL=C sort | tr '\n' ' ')" = "$want" ] || fail "the packed archive does not hold what it must"
codesign --verify --strict "$work/check/$name/tongs" || fail "the signature did not survive the archive"
echo "sign-mac: $out/$name.tar.gz ($(wc -c < "$out/$name.tar.gz" | tr -d ' ') bytes), signed and notarized"
