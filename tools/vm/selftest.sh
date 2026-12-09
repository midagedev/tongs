#!/usr/bin/env bash
# Self-test of the lane's boundary (design §15.5). Run it on the VM host against a running guest (`run.sh up` first).
# Each check prints PASS or FAIL with what was seen; the exit code is the number of failed checks. It resets the guest
# and leaves the egress policy as it found it.
set -uo pipefail

RUN="$(dirname "${BASH_SOURCE[0]}")/run.sh"
readonly RUN
# PIN(2026-12-09): a switch is one ssh round trip (0.16-0.20 s over 6 runs); without the reply rule it took 14.7 s on 5 of 6.
readonly SWITCH_LIMIT_S=5
fails=0

check() { # check NAME STATUS DETAIL: STATUS 0 means the property holds
  if (($2 == 0)); then
    printf 'PASS  %s\n' "$1"
  else
    printf 'FAIL  %s: %s\n' "$1" "$3"
    fails=$((fails + 1))
  fi
}

guest() { bash "$RUN" exec -- "$@" </dev/null; } # exec forwards stdin to the guest: never let it eat a caller's script

egress() { bash "$RUN" egress "$1" >/dev/null; }

previous=$(bash "$RUN" status | awk '/^egress/ {print $3}')
[[ -n $previous ]] || {
  echo "selftest: no running lane; run: run.sh up" >&2
  exit 64
}

mounts=$(guest grep -E ' (9p|virtiofs|fuse\.sshfs|nfs[0-9]*|cifs|vboxsf) ' /proc/mounts || true)
check "no host filesystem is mounted in the guest" "$([[ -z $mounts ]] && echo 0 || echo 1)" "$mounts"

# `tcp sport 22 accept` lets any packet from source port 22 leave the guest, so it holds only while the guest user
# cannot bind port 22. sshd already holds 22, so any bind fails; only EACCES (13) shows the privilege is what stops it
# (a lowered net.ipv4.ip_unprivileged_port_start gives EADDRINUSE, 98).
bind_errno=$(guest python3 -c 'import socket
try:
    socket.socket().bind(("0.0.0.0", 22))
    print("bound")
except OSError as e:
    print(e.errno)' 2>&1)
check "the guest user is refused port 22 for lack of privilege (the ssh reply rule matches on it)" "$([[ $bind_errno == 13 ]] && echo 0 || echo 1)" "bind answered '${bind_errno:0:40}', not EACCES (13)"

guest sudo -n true >/dev/null 2>&1
check "the guest user has no sudo" "$(($? == 0 ? 1 : 0))" "sudo -n true succeeded"
guest nft list ruleset >/dev/null 2>&1
check "the guest user cannot read or change the egress rules" "$(($? == 0 ? 1 : 0))" "nft list ruleset succeeded"

# The defect is a race, so one try can pass by luck: three tries, the slowest counts.
slowest=0
for _ in 1 2 3; do
  egress open
  start=$SECONDS
  egress 10.0.2.2:9
  took=$((SECONDS - start))
  ((took > slowest)) && slowest=$took
done
check "switching from open to a rule takes under ${SWITCH_LIMIT_S} s, three times (the control channel survives)" "$((slowest < SWITCH_LIMIT_S ? 0 : 1))" "the slowest took ${slowest} s"

guest timeout 12 curl -sS -m 6 -o /dev/null https://1.1.1.1 >/dev/null 2>&1
check "a public IP is unreachable under a one-endpoint rule" "$(($? == 0 ? 1 : 0))" "curl to a public address succeeded"
guest timeout 8 bash -c 'exec 3<>/dev/tcp/10.0.2.2/9' >/dev/null 2>&1
rc=$?
check "the allowed endpoint is reached (connected or refused, not dropped)" "$((rc == 124 ? 1 : 0))" "connect to 10.0.2.2:9 timed out"
guest timeout 8 bash -c 'exec 3<>/dev/tcp/10.0.2.2/10' >/dev/null 2>&1
rc=$?
check "another port on the same host address is dropped" "$((rc == 124 ? 0 : 1))" "connect to 10.0.2.2:10 ended with $rc, not a timeout"

guest sh -c 'echo marker > ~/selftest-marker' >/dev/null
bash "$RUN" reset >/dev/null
guest sh -c 'test ! -e ~/selftest-marker'
check "a file written before reset is gone after it" "$?" "the marker survived the reset"
guest_now=$(guest date -u +%s)
[[ $guest_now =~ ^[0-9]+$ ]] || { # the guest is untrusted: its output never reaches an arithmetic context unchecked
  check "the guest clock matches the host's within 5 s" 1 "the guest answered '${guest_now:0:40}', not a number"
  guest_now=0
}
skew=$((guest_now - $(date -u +%s)))
check "the guest clock matches the host's within 5 s" "$((skew > -5 && skew < 5 ? 0 : 1))" "the guest is ${skew} s off"
now=$(bash "$RUN" status | awk '/^egress/ {print $3}')
check "the egress policy is kept across reset" "$([[ $now == 10.0.2.2:9 ]] && echo 0 || echo 1)" "policy is '$now'"

egress "$previous"
((fails == 0)) && echo "selftest: all checks hold" || echo "selftest: $fails failed" >&2
exit "$fails"
