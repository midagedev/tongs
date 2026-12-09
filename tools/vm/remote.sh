#!/usr/bin/env bash
# Drive the VM lane on another machine (design §15.5): copy this tree to a directory on the VM host, then run
# tools/vm/run.sh there with the arguments given. Needs TONGS_VM_SSH (an ssh alias or user@host) and
# TONGS_VM_REMOTE_DIR (an absolute path that only this script writes). Every other TONGS_VM_* variable is passed on.
# Runs on a developer's machine; kept to bash 3.2 so macOS's own bash works.
set -euo pipefail

readonly PROG=tongs-vm-remote
# Exit codes (README). run.sh's own codes (64-76) and a guest command's code pass through unchanged.
readonly EX_CONFIG=77 EX_REFUSED=78 EX_SYNC=79

die() { # die CODE NAME MESSAGE
  printf '%s: %s: %s\n' "$PROG" "$2" "$3" >&2
  exit "$1"
}

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
readonly ROOT
readonly HOST=${TONGS_VM_SSH:-} DIR=${TONGS_VM_REMOTE_DIR:-}
readonly MARKER=.tongs-vm-remote

[[ $# -ge 1 ]] || die "$EX_CONFIG" usage "usage: remote.sh COMMAND [ARGS]  (the commands of tools/vm/run.sh)"
[[ -n $HOST && $HOST != -* && $HOST != *[[:space:]]* ]] ||
  die "$EX_CONFIG" no-host "set TONGS_VM_SSH to an ssh alias or user@host"
[[ -n $DIR && $DIR == /* && $DIR != / && $DIR =~ ^[A-Za-z0-9_./-]+$ && $DIR != *..* ]] ||
  die "$EX_CONFIG" bad-remote-dir "TONGS_VM_REMOTE_DIR must be an absolute path of [A-Za-z0-9_./-], not /, no '..': '$DIR'"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

# The tree is what git would hold: tracked and untracked-not-ignored files, minus any deleted in the working tree.
# The untracked files are listed, and one that looks like a secret stops the copy: the tree goes to a machine that
# runs model-chosen commands (source and doc files are exempt). `git add` says a file belongs in the tree; .gitignore
# says it does not.
untracked=$(git -C "$ROOT" ls-files -o --exclude-standard)
secrets=$(printf '%s\n' "$untracked" |
  grep -Ei '(^|/)(\.env[^/]*|id_(rsa|dsa|ecdsa|ed25519)[^/]*|[^/]*\.(pem|key|p12|pfx)|[^/]*(credential|secret)[^/]*)$' |
  grep -Evi '\.(rs|md)$' || true)
[[ -z $secrets ]] ||
  die "$EX_REFUSED" untracked-secret "untracked files that look like secrets: ${secrets//$'\n'/ } (git add them to copy them, or add them to .gitignore)"
if [[ -n $untracked ]]; then
  printf '%s: copying %s untracked files: %s\n' "$PROG" "$(printf '%s\n' "$untracked" | wc -l | tr -d ' ')" \
    "$(printf '%s\n' "$untracked" | head -n 8 | tr '\n' ' ')" >&2
fi
# The stage is built first because rsync --delete does nothing with --files-from.
git -C "$ROOT" ls-files -z -co --exclude-standard |
  while IFS= read -r -d '' file; do
    if [[ -e $ROOT/$file || -L $ROOT/$file ]]; then printf '%s\0' "$file"; fi
  done |
  rsync -rlp --from0 --files-from=- "$ROOT/" "$stage/" ||
  die "$EX_SYNC" stage-failed "could not stage the tree of $ROOT"
: >"$stage/$MARKER"

# --delete may only ever run in a directory this script created: absent, empty, or marked.
check_rc=0
ssh -o BatchMode=yes "$HOST" bash -s -- "$DIR" <<'EOS' || check_rc=$?
set -eu
dir=$1
if [ -e "$dir" ] && [ ! -d "$dir" ]; then exit 3; fi
if [ -d "$dir" ] && [ -n "$(find "$dir" -mindepth 1 -maxdepth 1 -print -quit)" ] && [ ! -e "$dir/.tongs-vm-remote" ]; then exit 4; fi
mkdir -p "$dir"
touch "$dir/.tongs-vm-remote"
EOS
case $check_rc in
  0) ;;
  3 | 4) die "$EX_REFUSED" remote-dir-refused "$HOST:$DIR exists and is not a directory this script made (no $MARKER); pick another directory" ;;
  *) die "$EX_SYNC" ssh-failed "ssh to $HOST failed (status $check_rc)" ;;
esac

rsync -rlc --delete -e 'ssh -o BatchMode=yes' "$stage/" "$HOST:$DIR/" ||
  die "$EX_SYNC" rsync-failed "rsync into $HOST:$DIR failed"

env_args=()
for name in $(compgen -e); do
  case $name in
    TONGS_VM_SSH | TONGS_VM_REMOTE_DIR) ;;
    TONGS_VM_*) env_args+=("$name=${!name}") ;;
    *) ;;
  esac
done
remote=$(printf 'cd %q && env' "$DIR"
printf ' %q' ${env_args[@]+"${env_args[@]}"} bash tools/vm/run.sh "$@")

# Only `exec` forwards stdin to the guest; every other command must not eat a caller's script or a CI's input.
[[ $1 == exec ]] || exec </dev/null
rc=0
ssh -T -o BatchMode=yes "$HOST" "$remote" || rc=$?
if [[ $rc -eq 255 ]]; then
  die "$EX_SYNC" ssh-failed "ssh to $HOST failed while running run.sh (a command that exits 255 reads the same)"
fi
exit "$rc"
