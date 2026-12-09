#!/usr/bin/env bash
# Self-test of the lane's boundary (design §15.5). Run it on the VM host against a running guest (`run.sh up` first).
# Each check prints PASS or FAIL with what was seen; the exit code is the number of failed checks. It resets the guest,
# starts its own stand-in engine (never a real one) and leaves the egress policy as it found it.
set -uo pipefail

RUN="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)/run.sh"
readonly RUN
# PIN(2026-12-09): a switch is one ssh round trip (0.16-0.20 s over 6 runs); without the reply rule it took 14.7 s on 5 of 6.
readonly SWITCH_LIMIT_S=5
fails=0

check() { # check NAME STATUS DETAIL: STATUS 0 means the property holds; DETAIL may hold guest text
  if (($2 == 0)); then
    printf 'PASS  %s\n' "$1"
  else
    printf 'FAIL  %s: %s\n' "$1" "$(printf '%s' "${3:0:200}" | tr -d '\000-\037\177')"
    fails=$((fails + 1))
  fi
}

ok() { (($1)) && echo 0 || echo 1; } # ok COND: a check status (0 holds) from an arithmetic condition

guest() { bash "$RUN" exec -- "$@" </dev/null; } # exec forwards stdin to the guest: never let it eat a caller's script

egress() { bash "$RUN" egress "$1" >/dev/null; }

policy() { bash "$RUN" status | awk '/^egress/ {print $3}'; }

# What the guest sees of the proxy: http://10.0.2.2:PORT, from the lane's own status.
endpoint() { bash "$RUN" status | awk '/^endpoint/ {print $3}'; }

# gpy CODE HOST:PORT: run python3 CODE in the guest with the host and the port as its arguments.
gpy() { guest python3 -c "$1" "${2%:*}" "${2##*:}" 2>&1; }

guest true >/dev/null 2>&1 || {
  echo "selftest: no running guest; run: run.sh up" >&2
  exit 64
}
previous=$(policy)
work=$(mktemp -d)
python3 "$(dirname "$RUN")/engine_stub.py" --port-file "$work/stub.port" --log "$work/stub.log" &
stub_pid=$!
results=''
# shellcheck disable=SC2329 # run by the EXIT trap
cleanup() {
  kill "$stub_pid" 2>/dev/null
  rm -rf "$work"
  [[ $results != */runs/2* ]] || rm -rf "$results" # the folder the run check made under the state dir
  egress "$previous"
}
trap cleanup EXIT
until [[ -s $work/stub.port ]]; do sleep 0.1; done
stub=$(<"$work/stub.port")
: >"$work/stub.log" # the stand-in writes it on its first request; the checks below read it either way

# ---- the guest itself ---------------------------------------------------------------------------------------------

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
check "the guest user is refused port 22 for lack of privilege (the ssh reply rule matches on it)" "$([[ $bind_errno == 13 ]] && echo 0 || echo 1)" "bind answered '$bind_errno', not EACCES (13)"

out=$(guest sudo -n true 2>&1)
check "the guest user has no sudo" "$([[ $? != 0 && $out == *'password is required'* ]] && echo 0 || echo 1)" "sudo -n true answered '$out'"
out=$(guest nft list ruleset 2>&1)
check "the guest user cannot read or change the egress rules" "$([[ $? != 0 && $out == *'Operation not permitted'* ]] && echo 0 || echo 1)" "nft list ruleset answered '$out'"

# ---- egress and the engine proxy ----------------------------------------------------------------------------------

egress open
guest curl -sS -m 8 -o /dev/null https://1.1.1.1 >/dev/null 2>&1
check "a public IP is reachable while egress is open (the control for the check below)" "$?" "curl to a public address failed"

# The defect is a race, so one try can pass by luck: three tries, the slowest counts.
slowest=0
for _ in 1 2 3; do
  egress open
  start=$SECONDS
  egress "127.0.0.1:$stub"
  took=$((SECONDS - start))
  ((took > slowest)) && slowest=$took
done
check "switching from open to a rule takes under ${SWITCH_LIMIT_S} s, three times (the control channel survives)" "$((slowest < SWITCH_LIMIT_S ? 0 : 1))" "the slowest took ${slowest} s"

ep=$(endpoint)
# shellcheck disable=SC2016 # the variables expand in the guest
seen=$(guest sh -c 'echo "$TONGS_VM_GUEST $TONGS_ENDPOINT"' 2>&1)
check "a guest command gets TONGS_VM_GUEST=1 and the proxy as TONGS_ENDPOINT" "$([[ $seen == "1 $ep" ]] && echo 0 || echo 1)" "got '$seen', the proxy is '$ep'"
guest curl -sS -m 6 -o /dev/null https://1.1.1.1 >/dev/null 2>&1
check "a public IP is unreachable under a one-endpoint rule (curl timed out, status 28)" "$(ok "$? == 28")" "curl to a public address did not time out"
code=$(guest curl -sS -m 6 -o /dev/null -w '%{http_code}' "$ep/health" 2>&1)
check "the proxy is reached from the guest and passes GET /health to the engine" "$([[ $code == 200 ]] && grep -qx 'GET /health' "$work/stub.log" && echo 0 || echo 1)" "answered '$code'"
guest timeout 8 bash -c "exec 3<>/dev/tcp/10.0.2.2/$stub" >/dev/null 2>&1
check "the engine's own port is dropped for the guest (the proxy cannot be bypassed)" "$(ok "$? == 124")" "a direct connect to the engine port did not time out"
guest timeout 8 bash -c 'exec 3<>/dev/tcp/10.0.2.2/10' >/dev/null 2>&1
check "another port on the same host address is dropped" "$(ok "$? == 124")" "connect to 10.0.2.2:10 did not time out"

refused=0 seen=''
for route in 'POST /shutdown' 'POST /cache/save' 'GET /cache/files' 'POST /cache/files/delete' 'GET /v1/chat/completions' 'DELETE /v1/models' 'GET /v1/models?x=1'; do
  code=$(guest curl -sS -m 6 -o /dev/null -w '%{http_code}' -X "${route% *}" "$ep${route#* }" 2>&1)
  [[ $code == 403 ]] && refused=$((refused + 1)) || seen="$seen [$route: $code]"
done
check "the proxy refuses the admin, cache and shutdown routes, and any verb or query off its list, with 403" "$(ok "$refused == 7")" "answered$seen"

pipelined=$(gpy 'import socket, sys
s = socket.create_connection((sys.argv[1], int(sys.argv[2])), timeout=10)
s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\nPOST /shutdown HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n")
data = b""
while True:
    piece = s.recv(4096)
    if not piece:
        break
    data += piece
print(data.count(b"HTTP/1."))' "${ep#http://}")
check "a request pipelined behind another on one connection is not forwarded" "$([[ $pipelined == 1 ]] && echo 0 || echo 1)" "the proxy answered '$pipelined' responses"

stream=$(gpy 'import http.client, sys, time
conn = http.client.HTTPConnection(sys.argv[1], int(sys.argv[2]), timeout=20)
t0 = time.monotonic()
conn.request("POST", "/v1/chat/completions", body=b"{}", headers={"Content-Type": "application/json"})
resp = conn.getresponse()
seen, buf = [], b""
while True:
    piece = resp.read1(4096)
    if not piece:
        break
    buf += piece
    while len(seen) < buf.count(b"data: chunk"):
        seen.append(round(time.monotonic() - t0, 2))
print(resp.status, *seen)' "${ep#http://}")
read -r status first _ last <<<"$stream"
check "a streamed chat passes chunk by chunk (the engine sends three, a second apart)" "$([[ $status == 200 && -n ${last:-} ]] && awk -v f="$first" -v l="$last" 'BEGIN {exit !(f < 1.0 && l - f > 1.5)}' && echo 0 || echo 1)" "arrival times: '$stream'"

alive=$(gpy 'import http.client, sys
conn = http.client.HTTPConnection(sys.argv[1], int(sys.argv[2]), timeout=10)
conn.request("GET", "/v1/models")
first = conn.getresponse()
first.read()
conn.request("GET", "/health")
second = conn.getresponse()
second.read()
print(first.status, first.getheader("connection"), second.status)' "${ep#http://}")
check "the proxy ends every connection and says so (Connection: close), though the engine answered keep-alive" "$([[ $alive == '200 close 200' ]] && echo 0 || echo 1)" "a keep-alive client got '$alive'"

gpy 'import socket, sys, time
s = socket.create_connection((sys.argv[1], int(sys.argv[2])), timeout=10)
s.sendall(b"POST /v1/chat/completions HTTP/1.1\r\nHost: x\r\nContent-Length: 15\r\n\r\n{\"silent\":true}")
s.recv(1000)
s.close()
time.sleep(1.5)' "${ep#http://}" >/dev/null
check "a client that goes away while the engine is silent cancels the engine's request" "$(grep -qx cancelled "$work/stub.log" && echo 0 || echo 1)" "the engine's log: $(tail -n 2 "$work/stub.log" | tr '\n' ' ')"

check "the engine never saw a refused route" "$(grep -Eq 'shutdown|cache|DELETE|GET /v1/chat|\?' "$work/stub.log" && echo 1 || echo 0)" "$(grep -E 'shutdown|cache|DELETE|GET /v1/chat|\?' "$work/stub.log" | tr '\n' ' ')"

# ---- one command at a time, a time cap --------------------------------------------------------------------------------

guest sleep 6 &
sleeper=$!
sleep 1.5
bash "$RUN" reset >/dev/null 2>&1
rc=$?
wait "$sleeper"
slept=$?
check "a reset is refused while another command holds the lane (busy, 72), and that command finishes" "$(ok "$rc == 72 && $slept == 0")" "reset ended $rc, the sleeper $slept"

out=$(echo piped | bash "$RUN" exec -- cat)
check "exec forwards stdin to the guest command" "$([[ $out == piped ]] && echo 0 || echo 1)" "the command printed '$out'"

start=$SECONDS
TONGS_VM_TEST_TIMEOUT_S=2 bash "$RUN" exec -- sleep 30 </dev/null >/dev/null 2>&1
rc=$?
check "a command past TONGS_VM_TEST_TIMEOUT_S is ended (124)" "$(ok "$rc == 124 && SECONDS - start < 12")" "ended $rc after $((SECONDS - start)) s"

# ---- the tree, the copy out ------------------------------------------------------------------------------------------

bash "$RUN" sync >"$work/sync.log" 2>&1
check "sync copies the tree and the digests of both sides agree" "$?" "$(tail -n 2 "$work/sync.log")"
egress open
bash "$RUN" test -- -h >"$work/test.log" 2>&1
test_rc=$?
guest timeout 12 curl -sS -m 6 -o /dev/null https://1.1.1.1 >/dev/null 2>&1
check "test runs under the stored policy: an open left behind is closed before the tests start" "$(ok "$test_rc == 0 && $? == 28")" "test ended $test_rc, curl status $?"
guest sh -c 'echo changed >> ~/work/README.md'
bash "$RUN" test -- -h >"$work/test.log" 2>&1
rc=$?
check "test refuses a guest tree that differs from the host tree (tree-drift, 76) before it runs anything" "$(ok "$rc == 76 && $(grep -c 'tree-drift' "$work/test.log") == 1")" "ended $rc: $(tail -n 1 "$work/test.log")"

guest sh -c 'mkdir -p ~/out/sub && echo journal > ~/out/sub/j'
bash "$RUN" out out "$work/o1" >/dev/null 2>&1
check "out copies a guest directory into a new host directory" "$([[ $(<"$work/o1/sub/j") == journal ]] && echo 0 || echo 1)" "the file did not arrive"
echo keep >"$work/o1/mine"
bash "$RUN" out out "$work/o1" >"$work/out.log" 2>&1
rc=$?
status=1
((rc == 75)) && grep -q out-target-exists "$work/out.log" && [[ $(<"$work/o1/mine") == keep ]] && status=0
check "out refuses a host directory that is not empty, and leaves it as it was" "$status" "ended $rc"
bash "$RUN" out out "$work/o1/mine" >"$work/out.log" 2>&1
rc=$?
check "out refuses a host file as its target" "$(ok "$rc == 75 && $(grep -c out-target-exists "$work/out.log") == 1")" "ended $rc"

# ---- reset ---------------------------------------------------------------------------------------------------------

egress open
check "egress open is not kept: the stored policy is still the endpoint" "$([[ $(policy) == "127.0.0.1:$stub" ]] && echo 0 || echo 1)" "policy is '$(policy)'"
guest sh -c 'echo marker > ~/selftest-marker' >/dev/null
bash "$RUN" reset >/dev/null
guest sh -c 'test ! -e ~/selftest-marker'
check "a file written before reset is gone after it" "$?" "the marker survived the reset"
guest timeout 12 curl -sS -m 6 -o /dev/null https://1.1.1.1 >/dev/null 2>&1
check "a reset ends an open egress: the public IP is unreachable again (status 28)" "$(ok "$? == 28")" "curl did not time out"
guest_now=$(guest date -u +%s)
[[ $guest_now =~ ^[0-9]+$ ]] || { # the guest is untrusted: its output never reaches an arithmetic context unchecked
  check "the guest clock matches the host's within 5 s" 1 "the guest answered '${guest_now:0:40}', not a number"
  guest_now=0
}
skew=$((guest_now - $(date -u +%s)))
check "the guest clock matches the host's within 5 s" "$((skew > -5 && skew < 5 ? 0 : 1))" "the guest is ${skew} s off"
check "the egress policy is kept across reset" "$([[ $(policy) == "127.0.0.1:$stub" ]] && echo 0 || echo 1)" "policy is '$(policy)'"
code=$(guest curl -sS -m 6 -o /dev/null -w '%{http_code}' "$(endpoint)/health" 2>&1)
check "the proxy answers the guest again after a reset" "$([[ $code == 200 ]] && echo 0 || echo 1)" "answered '$code'"

# ---- one command for the whole run ---------------------------------------------------------------------------------

# A detached loop an earlier command left behind knocks on the engine's own port. `run` opens egress for its crate fetch
# and must do so on a fresh guest only. The test phase is made to write a journal and a marker through cargo's runner.
guest sh -c "nohup sh -c 'while :; do curl -s -m 1 -o /dev/null http://10.0.2.2:$stub/leak; sleep 0.2; done' >/dev/null 2>&1 &" >/dev/null
# shellcheck disable=SC2016 # $TONGS_VM_OUT and $HOME expand in the guest, when cargo runs the runner
runner='target.aarch64-unknown-linux-gnu.runner=["sh","-c","echo journal >>\"$TONGS_VM_OUT/run-journal\"; : >\"$HOME/selftest-marker\"","x"]'
bash "$RUN" run -- --config "$runner" >"$work/run.log" 2>&1
rc=$?
results=$(sed -n 's/^.*results in //p' "$work/run.log")
status=1
((rc == 0 && $(grep -c 'tree digest' "$work/run.log") >= 2)) && [[ -f $results/run-journal ]] && guest sh -c 'test ! -e ~/selftest-marker' && status=0
check "run syncs, tests, copies ~/out to a fresh state-dir folder, and resets" "$status" "ended $rc: $(tail -n 2 "$work/run.log" | tr '\n' ' ')"
check "run opens egress on a fresh guest only: a loop an earlier command left never reached the engine's own port" "$(grep -q '/leak' "$work/stub.log" && echo 1 || echo 0)" "the engine saw: $(grep -c '/leak' "$work/stub.log") requests"

# ---- the lane's own functions ---------------------------------------------------------------------------------------

out=$(
  # shellcheck source=run.sh
  source "$RUN"
  # shellcheck disable=SC2329 # run by step
  inner() {
    false
    true
  }
  step "a function whose first command fails" inner >/dev/null 2>&1
  echo "reached"
)
rc=$?
check "a provisioning step whose first command fails is a failure, though its last command succeeds (provision-failed, 70)" "$([[ $rc == 70 && -z $out ]] && echo 0 || echo 1)" "ended $rc, printed '$out'"

((fails == 0)) && echo "selftest: all checks hold" || echo "selftest: $fails failed" >&2
exit "$fails"
