# The fake MCP server the tests start: a POSIX `sh` script that answers tongs's lines by pattern, keeps a transcript of
# every line it reads, and has one scripted behaviour per tool name or per `FAKE_START` mode. `$1` is the transcript's path;
# `$1.pid` gets its pid, `$1.child` a grandchild's, `$1.cwd` the folder it was started in (`pwd -P`), and `$1.eof` is made
# when its input reaches the end (a server that is ended by a kill never makes it, so a graceful end is told from a kill by
# that file). Every file with a number or text in it is written by `put`: to a temporary name in the same directory and
# then renamed, so a reader that sees the file sees all of it. `chatty` mode writes a line to stderr at its start and at
# each `echo` call and starts a grandchild, `gate` mode starts a grandchild and blocks the start on a read of the
# fifo `$FAKE_GATE`: a test that never opens the fifo for writing holds the start for as long as it wants, with no clock
# in it. `lingers` mode answers as the default does and, when its input ends, makes `$1.eof` and then stays: a SIGTERM
# makes `$1.term` (it does not end the server), so only a SIGKILL ends it.
log=$1
# Writes `$2` and a newline to the file `$1`, whole or not at all.
put() { printf '%s\n' "$2" > "$1.tmp" && /bin/mv "$1.tmp" "$1"; }
put "$log.pid" $$
put "$log.cwd" "$(pwd -P)"
send() { printf '%s\n' "$1"; }
reply() { send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}"; }
say() { reply "{\"content\":[{\"type\":\"text\",\"text\":\"$1\"}]}"; }
refuse() { send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":$1}}"; }
PAGE1='{"name":"echo","description":"Says ok.","inputSchema":{"type":"object","properties":{"x":{"type":"integer"}}}},{"name":"Bad.Name","inputSchema":{"type":"object"}}'
PAGE2='{"name":"fail","inputSchema":{"type":"object"}},{"name":"pic","inputSchema":{"type":"object"}},{"name":"slow","inputSchema":{"type":"object"}},{"name":"hold","inputSchema":{"type":"object"}},{"name":"release","inputSchema":{"type":"object"}},{"name":"crash","inputSchema":{"type":"object"}},{"name":"garbage","inputSchema":{"type":"object"}},{"name":"ask","inputSchema":{"type":"object"}},{"name":"env","inputSchema":{"type":"object"}},{"name":"big","inputSchema":{"type":"object"}},{"name":"refuse","inputSchema":{"type":"object"}},{"name":"huge","inputSchema":{"type":"object"}},{"name":"flood","inputSchema":{"type":"object"}},{"name":"bigid","inputSchema":{"type":"object"}},{"name":"refuse_big","inputSchema":{"type":"object"}},{"name":"bad_big","inputSchema":{"type":"object"}},{"name":"echo","inputSchema":{"type":"object"}},{"name":"tuple","inputSchema":{"type":"array"}}'
case "$FAKE_START" in
  slow) /bin/sleep 30 & put "$log.child" $!; /bin/sleep 5 ;;
  grandchild) /bin/sleep 30 & put "$log.child" $! ;;
  noise) i=0; while [ $i -lt 70 ]; do printf '%01000d\n' 0 >&2; i=$((i+1)); done ;;
  garbage) send 'Server running on stdio' ;;
  exit) printf 'fatal: no config\n' >&2; exit 7 ;;
  chatty) printf 'chatty-stderr-line\n' >&2; /bin/sleep 30 & put "$log.child" $! ;;
  gate) /bin/sleep 30 & put "$log.child" $!; read -r _ < "$FAKE_GATE" ;;
esac
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  rest=${line#*\"id\":}; id=${rest%%,*}
  case "$line" in
    *'"method":"initialize"'*)
      case "$FAKE_START" in
        modern) refuse '-32601,"message":"Method not found"' ;;
        modern_named) refuse '-32022,"message":"Unsupported protocol version","data":{"supported":["2026-07-28"],"requested":"2025-11-25"}' ;;
        refuse) refuse '-32603,"message":"no config"' ;;
        refuse_big) refuse "-32603,\"message\":\"$(printf '%050000d' 0)\"" ;;
        notools) reply '{"protocolVersion":"2025-11-25","capabilities":{},"serverInfo":{"name":"fake","version":"1.0"}}' ;;
        *)
          if [ "$FAKE_START" = foreign_id ]; then id=99; fi
          reply "{\"protocolVersion\":\"${FAKE_VERSION:-2025-11-25}\",\"capabilities\":{\"tools\":{\"listChanged\":true}},\"serverInfo\":{\"name\":\"fake\",\"version\":\"1.0\"}}" ;;
      esac ;;
    *'"method":"notifications/initialized"'*)
      if [ "$FAKE_START" = list_changed ]; then
        send '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'
        send '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'
      fi ;;
    *'"method":"tools/list"'*'"cursor":"two"'*)
      case "$FAKE_START" in
        endless) reply '{"tools":[],"nextCursor":"two"}' ;;
        listpages) reply "{\"tools\":[$(cat "$FAKE_LIST2")]}" ;;
        *) reply "{\"tools\":[$PAGE2]}" ;;
      esac ;;
    *'"method":"tools/list"'*)
      case "$FAKE_START" in
        listfile) reply "{\"tools\":[$(cat "$FAKE_LIST")]}" ;;
        listpages) reply "{\"tools\":[$(cat "$FAKE_LIST")],\"nextCursor\":\"two\"}" ;;
        pages) reply "{\"tools\":[],\"nextCursor\":\"c$id\"}" ;;
        deaf) reply "{\"tools\":[$PAGE2]}"; trap '' TERM; while :; do /bin/sleep 1; done ;;
        *) reply "{\"tools\":[$PAGE1],\"nextCursor\":\"two\"}" ;;
      esac ;;
    *'"name":"echo"'*)
      if [ "$FAKE_START" = chatty ]; then printf 'chatty-stderr-line\n' >&2; fi
      say "echo ok" ;;
    *'"name":"fail"'*) reply '{"content":[{"type":"text","text":"no such repo"}],"isError":true}' ;;
    *'"name":"pic"'*) reply '{"content":[{"type":"text","text":"a chart"},{"type":"image","data":"AAAA","mimeType":"image/png"}]}' ;;
    *'"name":"slow"'*) ;;
    *'"name":"hold"'*) held=$id ;;
    *'"name":"release"'*) say "released"; id=$held; say "held" ;;
    *'"name":"crash"'*) printf 'fatal: the fake fell over\n' >&2; exit 3 ;;
    *'"name":"garbage"'*) send 'this is not json' ;;
    *'"name":"ask"'*)
      send '{"jsonrpc":"2.0","id":"s1","method":"sampling/createMessage","params":{}}'
      send '{"jsonrpc":"2.0","id":9,"method":"ping"}'
      IFS= read -r first; IFS= read -r second
      printf '%s\n%s\n' "$first" "$second" >> "$log"
      say "asked" ;;
    *'"name":"env"'*) say "FOO=${FOO-unset} KEEP=${KEEP-unset} CARGO=${CARGO_MANIFEST_DIR-unset}" ;;
    *'"name":"big"'*) say "$(printf '%0200d' 0)" ;;
    *'"name":"huge"'*) head -c 16777217 /dev/zero | tr '\0' 'a' ;;
    *'"name":"flood"'*) yes a | tr -d '\n' ;;
    *'"name":"bigid"'*) send "{\"jsonrpc\":\"2.0\",\"id\":\"$(printf '%0300d' 0)\",\"method\":\"ping\"}" ;;
    *'"name":"bad_big"'*) reply "{\"content\":\"$(printf '%050000d' 0)\"}" ;;
    *'"name":"refuse_big"'*) refuse "-32602,\"message\":\"$(printf '%050000d' 0)\"" ;;
    *'"name":"refuse"'*) refuse '-32602,"message":"Unknown tool"' ;;
  esac
done
: > "$log.eof"
if [ "$FAKE_START" = lingers ]; then
  trap 'put "$log.term" $$' TERM
  while :; do /bin/sleep 1; done
fi
