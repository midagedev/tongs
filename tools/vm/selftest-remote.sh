#!/usr/bin/env bash
# Self-test of remote.sh's host-side rules, with a stand-in ssh and rsync: it needs git and bash, no VM and no network,
# and runs on a developer's machine. Each check prints PASS or FAIL; the exit code is the number of failed checks.
# Kept to bash 3.2 so macOS's own bash works.
set -uo pipefail

SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
fails=0
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

check() { # check NAME STATUS DETAIL
  if [[ $2 == 0 ]]; then printf 'PASS  %s\n' "$1"; else printf 'FAIL  %s: %s\n' "$1" "$3"; fails=$((fails + 1)); fi
}

# A repository holding remote.sh and nothing else, and an ssh and rsync that record what they were asked and read.
mkdir -p "$work/repo/tools/vm" "$work/bin"
cp "$SRC/remote.sh" "$work/repo/tools/vm/"
git -C "$work/repo" init -q .
echo tracked >"$work/repo/a.txt"
git -C "$work/repo" add -A
git -C "$work/repo" -c user.email=t@t -c user.name=t commit -q -m init
printf '#!/bin/sh\necho "rsync $*" >>"%s/calls"\ncase "$*" in *files-from=-*) cat >/dev/null ;; *) ;; esac\n' "$work" >"$work/bin/rsync"
# ssh: only the call that runs run.sh keeps its stdin, as `stdin`; the staging checks read theirs and drop it
printf '#!/bin/sh\necho "ssh $*" >>"%s/calls"\ncase "$*" in *run.sh*) cat >"%s/stdin" ;; *) cat >/dev/null ;; esac\n' "$work" "$work" >"$work/bin/ssh"
chmod +x "$work/bin/rsync" "$work/bin/ssh"

remote() { # remote ARGS...: remote.sh against the repository, stdin from the caller
  TONGS_VM_SSH=host TONGS_VM_REMOTE_DIR=/x/y PATH="$work/bin:$PATH" bash "$work/repo/tools/vm/remote.sh" "$@" 2>&1
}

refused=0 passed=0
for name in .env .env.local id_ed25519 deploy.pem server.key my_credentials.json app-secrets.toml; do
  : >"$work/repo/$name"
  : >"$work/calls"
  out=$(remote status </dev/null)
  rc=$?
  [[ $rc == 78 && $out == *untracked-secret* && ! -s $work/calls ]] && refused=$((refused + 1)) || echo "  not refused: $name (rc $rc)"
  rm -f "$work/repo/$name"
done
check "an untracked file that looks like a secret stops the copy before ssh or rsync is called (78)" "$((refused == 7 ? 0 : 1))" "refused $refused of 7"

for name in secrets.rs credentials.md notes.txt; do
  : >"$work/repo/$name"
  : >"$work/calls"
  out=$(remote status </dev/null)
  [[ $out != *untracked-secret* && $out == *"copying 1 untracked files: $name"* && -s $work/calls ]] && passed=$((passed + 1)) || echo "  wrongly refused or unlisted: $name"
  rm -f "$work/repo/$name"
done
check "source and doc files and ordinary names are copied, and the untracked ones are listed" "$((passed == 3 ? 0 : 1))" "passed $passed of 3"

: >"$work/repo/.env"
git -C "$work/repo" add .env
out=$(remote status </dev/null)
check "a secret-looking file that is git added is the developer's decision and goes along" "$([[ $out != *untracked-secret* ]] && echo 0 || echo 1)" "$out"
git -C "$work/repo" rm -q -f .env

: >"$work/stdin"
echo piped | remote status >/dev/null
check "a command other than exec does not forward stdin to the VM host" "$([[ ! -s $work/stdin ]] && echo 0 || echo 1)" "stdin carried: $(tr '\n' ' ' <"$work/stdin")"
: >"$work/stdin"
echo piped | remote exec -- cat >/dev/null
check "exec forwards stdin" "$(grep -q piped "$work/stdin" && echo 0 || echo 1)" "stdin carried: $(tr '\n' ' ' <"$work/stdin")"

((fails == 0)) && echo "selftest-remote: all checks hold" || echo "selftest-remote: $fails failed" >&2
exit "$fails"
