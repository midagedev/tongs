#!/usr/bin/env python3
"""Logging reverse proxy for the Harbor runs (stdlib only).

Harnesses talk to http://127.0.0.1:PORT/<path>; the proxy forwards to <upstream>/<path> (--upstream is a host, or
scheme://host[:port][/prefix]: a bare host is https, so `http://127.0.0.1:8080` reaches a local server; a prefix is put in
front of the request's path, and a `/v1` both carry is counted once, so `/v1/chat/completions` reaches
`https://host/api/v1/chat/completions` for the upstream `https://host/api/v1`), replacing the Authorization header with the
real key (the harnesses only ever hold a dummy). The key comes from one of: --key-fd N (read one line from that inherited
descriptor, so it never sits in an environment), --key-env NAME, or --no-key (a server that needs none: no Authorization
header is sent). With a key, only POST /v1/chat/completions and GET /v1/models are forwarded, the request target matched as
written (no query, no fragment, no parameter, no percent-encoding, no dot segment, no other host): whoever can reach the proxy
spends the key, and a task container can. Any other request is answered 404 here and recorded as refused.
The method and the target are judged before the body is read; a body above --max-body-bytes is answered 413, and one that
does not arrive whole within --client-timeout 408. A request the proxy refuses is not read past its headers, has no body file,
and its connection is closed.
--merge-body puts the fields of one JSON object at the top level of every chat request before it goes upstream. With a key
or a merge, a chat request whose body is not one JSON object (bytes that are not UTF-8, a number too long to read, an array,
no body) is answered 400 here and nothing goes upstream: a body the proxy cannot read is one it cannot merge into.
--pin-model ID answers 400 to a chat request whose `model` is not ID. With a key, a chat request that carries `models`,
`plugins`, `transforms`, `route` or `preset` is answered 400 unless the merge sets that field: each moves the request to another model
or adds a paid step. A chat body the proxy judged this way goes upstream written again from what it read, so the upstream
cannot read a second `model` the proxy did not.
It records one line per request in <out>/proxy.jsonl and the request/response bodies, gzipped, in <out>/req-NNNN.json.gz (as
the harness sent it, before the merge) and <out>/resp-NNNN.json.gz. Headers are never written anywhere, and the key's text is
replaced by [key] in everything written. A key must be printable ASCII with no space, quote or backslash, or the proxy does
not start: any other character is written to a JSON file in an escaped form the replacement would not find. A 429 or a 5xx goes back to the harness as the upstream gave it.

Time fields are epoch milliseconds (t0 request seen, t_hdr upstream headers, t_fb first body bytes, t1 last byte);
ttfb_s and total_s are seconds from t0 to the first body bytes and to the end. cost is the upstream's usage.cost and
provider its top-level provider, when it reports them. <out>/summary.json is rewritten when the proxy is told to stop.
"""
import argparse
import gzip
import http.client
import json
import os
import signal
import ssl
import sys
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HOP = {"connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailers",
       "transfer-encoding", "upgrade", "host", "content-length", "authorization", "accept-encoding"}


def now_ms():
    return int(time.time() * 1000)


MERGE_REFUSED = ("model", "messages", "tools", "stream")
ROUTING_FIELDS = ("models", "plugins", "transforms", "route", "preset")
KEYED_CHAT = ("POST", "/v1/chat/completions")
KEYED_MODELS = ("GET", "/v1/models")
# PIN(2026-12-16): no request was weighed [u]; 32 MiB is eight times a 1M-token context at the 4 bytes a token of English text
MAX_BODY_BYTES = 32 * 1024 * 1024
# PIN(2026-12-16): not measured [u]; above the 90 s after which hyper-util's client pool drops an idle connection itself
CLIENT_TIMEOUT_S = 120


def as_dict(v):
    return v if isinstance(v, dict) else {}


def as_list(v):
    return v if isinstance(v, list) else []


def count(v):
    """A token or byte count as a server reports it, or None when it is not a number."""
    return v if isinstance(v, (int, float)) and not isinstance(v, bool) else None


def parse_upstream(s):
    """`api.example`, `https://api.example/api/v1`, `http://127.0.0.1:8080` -> (scheme, host, port, path prefix)."""
    if "://" not in s:
        s = "https://" + s
    u = urllib.parse.urlsplit(s)
    if u.scheme not in ("http", "https") or not u.hostname or u.query or u.fragment or u.username:
        sys.exit("proxy: --upstream must be a host or http(s)://host[:port][/prefix]")
    return u.scheme, u.hostname, u.port or (443 if u.scheme == "https" else 80), u.path.rstrip("/")


def upstream_path(prefix, path):
    """The request's path behind the upstream's prefix; a `/v1` at the end of one and the start of the other is one."""
    if prefix.endswith("/v1") and (path == "/v1" or path.startswith("/v1/") or path.startswith("/v1?")):
        path = path[3:]
    return prefix + path


def parse_merge(text):
    """--merge-body: a JSON object, or @FILE holding one. Refused when it names a field the harness owns."""
    if text.startswith("@"):
        try:
            with open(text[1:]) as f:
                text = f.read()
        except OSError as e:
            sys.exit("proxy: --merge-body: %s" % e)
    try:
        merge = json.loads(text)
    except ValueError as e:
        sys.exit("proxy: --merge-body is not JSON: %s" % e)
    if not isinstance(merge, dict) or not merge:
        sys.exit("proxy: --merge-body must be a JSON object with at least one field")
    owned = sorted(set(merge) & set(MERGE_REFUSED))
    if owned:
        sys.exit("proxy: --merge-body may not name %s: the harness owns %s" % (", ".join(owned), ", ".join(MERGE_REFUSED)))
    return merge


class State:
    def __init__(self, out, upstream, key, merge=None, connect_timeout=30, read_timeout=1500, max_body=MAX_BODY_BYTES,
                 client_timeout=CLIENT_TIMEOUT_S, pin_model=None):
        self.out = out
        self.pin_model = pin_model
        self.max_body, self.client_timeout = max_body, client_timeout
        self.scheme, self.host, self.port, self.prefix = parse_upstream(upstream)
        self.key = key
        self.merge = merge
        self.connect_timeout, self.read_timeout = connect_timeout, read_timeout
        self.lock = threading.Lock()
        self.n = 0
        self.seen = {"requests": 0, "status": {}, "providers": {}, "cost": 0.0, "cost_rows": 0, "prompt_tokens": 0,
                     "cached_tokens": 0, "merged": 0, "refused": 0}
        os.makedirs(out, exist_ok=True)
        self.log = open(os.path.join(out, "proxy.jsonl"), "a", buffering=1)
        if merge is not None:
            with open(os.path.join(out, "merge.json"), "w") as f:
                f.write(self.scrub(json.dumps({"merged_into": "every POST .../chat/completions body, top level", "fields": merge}, indent=1)) + "\n")

    def scrub(self, text):
        """Nothing written carries the key, whatever echoed it."""
        return text.replace(self.key, "[key]") if self.key else text

    def next(self):
        with self.lock:
            self.n += 1
            return self.n

    def emit(self, row):
        with self.lock:
            self.log.write(self.scrub(json.dumps(row, separators=(",", ":"))) + "\n")
            c = self.seen
            c["requests"] += 1
            status = str(row.get("status"))
            c["status"][status] = c["status"].get(status, 0) + 1
            if isinstance(row.get("provider"), str) and row["provider"]:
                c["providers"][row["provider"]] = c["providers"].get(row["provider"], 0) + 1
            if count(row.get("cost")) is not None:
                c["cost"] += row["cost"]
                c["cost_rows"] += 1
            c["prompt_tokens"] += count(row.get("prompt_tokens")) or 0
            c["cached_tokens"] += count(row.get("cached_tokens")) or 0
            c["merged"] += 1 if row.get("merged") else 0
            c["refused"] += 1 if row.get("refused") else 0

    def scrub_stream(self, held, chunk):
        """The same for bytes on their way to the harness: (bytes safe to send, bytes held because they may start the key)."""
        if not self.key:
            return chunk, b""
        key = self.key.encode()
        data = (held + chunk).replace(key, b"[key]")
        for n in range(min(len(key) - 1, len(data)), 0, -1):
            if data.endswith(key[:n]):
                return data[:-n], data[-n:]
        return data, b""

    def write_summary(self):
        with self.lock:
            with open(os.path.join(self.out, "summary.json"), "w") as f:
                f.write(self.scrub(json.dumps(self.seen, indent=1, sort_keys=True)) + "\n")

    def allowed(self, method, target):
        """With a key, only what a chat harness needs is forwarded, and only when the request target is that text exactly."""
        # WHY: a suffix test let `/v1/key#/models` and `/v1/x/../models` reach other pages of the upstream with the key
        return not self.key or (method, target) in (KEYED_CHAT, KEYED_MODELS)

    def is_chat(self, method, target):
        """Whether this request is one the merge applies to."""
        if self.key:
            return (method, target) == KEYED_CHAT
        return method == "POST" and target.split("?")[0].rstrip("/").endswith("/chat/completions")


def parse_body(body):
    """The body as JSON, or None when it is not: wrong bytes, a number past the interpreter's digit limit, nesting too deep."""
    try:
        return json.loads(body)
    except Exception:
        return None


def summarize_request(j):
    """Top-level facts of an OpenAI chat request, without copying text."""
    info = {}
    for k in ("model", "stream", "temperature", "top_p", "max_tokens", "max_completion_tokens", "thinking",
              "reasoning_effort", "stream_options", "tool_choice", "parallel_tool_calls", "do_sample"):
        if k in j:
            info[k] = j[k]
    msgs = [as_dict(m) for m in as_list(j.get("messages"))]
    tools = as_list(j.get("tools"))
    info["n_messages"] = len(msgs)
    info["n_tools"] = len(tools)
    info["tools_bytes"] = len(json.dumps(tools))
    info["tool_names"] = [(as_dict(as_dict(t).get("function")).get("name") or as_dict(t).get("name")) for t in tools]
    sysc = 0
    for m in msgs:
        if m.get("role") in ("system", "developer"):
            c = m.get("content")
            sysc += len(c) if isinstance(c, str) else len(json.dumps(c))
    info["system_chars"] = sysc
    info["n_tool_msgs"] = sum(1 for m in msgs if m.get("role") == "tool")
    info["other_keys"] = sorted(set(j) - set(info) - {"messages", "tools"})
    return info


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "tongs-bench-proxy"

    def log_message(self, *a):  # silence default stderr logging
        pass

    def setup(self):
        # WHY: a client that sends nothing more would otherwise hold its thread, and a half-sent body its memory, for ever
        self.timeout = self.server.st.client_timeout
        super().setup()

    def refuse(self, row, status, why):
        """The proxy's own answer: a row, no body file, nothing upstream, and the connection closed with its body unread."""
        row.update({"status": status, "refused": why, "t1": now_ms()})
        self.emit(row)
        self.close_connection = True
        text = json.dumps({"error": {"message": "proxy: " + why, "code": status}}).encode()
        try:
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(text)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(text)
        except OSError:
            pass

    def do_GET(self):
        self.proxy()

    def do_POST(self):
        self.proxy()

    def do_DELETE(self):
        self.proxy()

    def proxy(self):
        st = self.server.st
        rid = st.next()
        t0 = now_ms()
        row = {"id": rid, "t0": t0, "method": self.command, "path": self.path.split("?")[0], "req_bytes": 0,
               "ua": (self.headers.get("User-Agent") or "")[:80]}
        # WHY: what a harness or an upstream sends must not cost the row; a request with no row is a spend nobody can see
        self.rowed = False
        try:
            self.forward(st, rid, t0, row)
        except Exception as e:
            self.close_connection = True
            if not self.rowed:
                row["error"] = ((row.get("error") or "") + " proxy:" + repr(e)[:200]).strip()
                row.setdefault("status", 0)
                row.setdefault("t1", now_ms())
                self.emit(row)

    def emit(self, row):
        self.rowed = True
        self.server.st.emit(row)

    def forward(self, st, rid, t0, row):
        declared = (self.headers.get("Content-Length") or "0").strip()
        # WHY: http.server folds a leading `//` of self.path into `/`; the key's two targets are matched as the client wrote them
        words = self.requestline.split(" ")
        target = words[1] if len(words) == 3 else ""
        if not st.allowed(self.command, target):
            row["declared_bytes"] = declared[:20]
            return self.refuse(row, 404, "not exactly POST /v1/chat/completions or GET /v1/models, and the proxy holds a key")
        if not (declared.isascii() and declared.isdigit()):
            row["declared_bytes"] = declared[:20]
            return self.refuse(row, 400, "Content-Length is not a count of bytes")
        length = int(declared[:20])
        if length > st.max_body:
            row["declared_bytes"] = declared[:20]
            return self.refuse(row, 413, "the body is above %d bytes (--max-body-bytes)" % st.max_body)
        try:
            body = self.rfile.read(length) if length else b""
        except OSError as e:
            return self.refuse(row, 408, "the body did not arrive within %g s (--client-timeout): %s" % (st.client_timeout, repr(e)[:80]))
        row["req_bytes"] = len(body)
        if len(body) != length:
            return self.refuse(row, 400, "the connection ended %d bytes into a body declared as %d" % (len(body), length))
        parsed = parse_body(body) if body else None
        chat = st.is_chat(self.command, target)
        # WHY: forwarding what cannot be read would let the sender leave the merged fields out, a provider pin among them
        judged = chat and bool(st.key or st.merge is not None or st.pin_model is not None)
        if judged and not isinstance(parsed, dict):
            return self.refuse(row, 400, "the body of a chat request is not one JSON object, and the proxy holds a key, merges fields or pins the model")
        row["req"] = summarize_request(parsed) if isinstance(parsed, dict) else {}
        if chat and st.pin_model is not None and parsed.get("model") != st.pin_model:
            return self.refuse(row, 400, "the request's model is not the pinned one (--pin-model)")
        if chat and st.key:
            routing = sorted(k for k in ROUTING_FIELDS if k in parsed and k not in (st.merge or {}))
            if routing:
                return self.refuse(row, 400, "the request carries %s, which the proxy does not forward with a key" % ", ".join(routing))
        sent = body
        if judged:
            if st.merge is not None:
                row["merged"] = sorted(st.merge)
                replaced = sorted(k for k in st.merge if k in parsed)
                if replaced:
                    row["merge_replaced"] = replaced
                parsed.update(st.merge)
            # WHY: the upstream must read the object the proxy judged; of two `model` fields in the bytes it might take the other
            try:
                body = json.dumps(parsed, separators=(",", ":")).encode()
            except Exception as e:
                return self.refuse(row, 400, "the body could not be written again: " + repr(e)[:80])
        if sent:
            with gzip.open(os.path.join(st.out, "req-%04d.json.gz" % rid), "wb") as f:
                f.write(st.scrub(sent.decode("utf-8", "replace")).encode() if st.key else sent)
        hdrs = {}
        for k, v in self.headers.items():
            if k.lower() not in HOP:
                hdrs[k] = v
        hdrs.pop("Authorization", None)
        hdrs.pop("authorization", None)
        if st.key:
            hdrs["Authorization"] = "Bearer " + st.key
        hdrs["Accept-Encoding"] = "identity"
        if body:
            hdrs["Content-Length"] = str(len(body))
        try:
            if st.scheme == "https":
                conn = http.client.HTTPSConnection(st.host, st.port, timeout=st.connect_timeout, context=ssl.create_default_context())
            else:
                conn = http.client.HTTPConnection(st.host, st.port, timeout=st.connect_timeout)
            conn.connect()
            conn.sock.settimeout(st.read_timeout)
            conn.request(self.command, upstream_path(st.prefix, self.path), body=body or None, headers=hdrs)
            resp = conn.getresponse()
        except Exception as e:
            row.update({"status": 0, "error": "upstream:" + repr(e)[:200], "t1": now_ms()})
            self.emit(row)
            self.send_response(502)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        row["t_hdr"] = now_ms()
        row["status"] = resp.status
        ctype = resp.getheader("Content-Type") or ""
        is_sse = "text/event-stream" in ctype
        self.send_response(resp.status)
        for k, v in resp.getheaders():
            if k.lower() not in HOP and k.lower() != "content-encoding":
                self.send_header(k, st.scrub(v))
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()

        raw = bytearray()
        sse_buf = b""
        agg = {"content": [], "reasoning": [], "tools": {}, "usage": None, "finish": None, "model": None, "provider": None,
               "chunks": 0}
        client_gone = False
        t_fb = None
        held = b""
        while True:
            try:
                chunk = resp.read1(65536)
            except Exception as e:
                row["error"] = "read:" + repr(e)[:200]
                chunk = b""
            if t_fb is None and chunk:
                t_fb = now_ms()
            # WHY: an upstream that echoes the key (an error naming the header it got) must not hand it to the harness's container
            last = not chunk
            chunk, held = st.scrub_stream(held, chunk)
            if last:
                chunk, held = chunk + held, b""
            if not chunk:
                if last:
                    break
                continue
            raw += chunk
            if is_sse:
                sse_buf += chunk
                while b"\n" in sse_buf:
                    line, sse_buf = sse_buf.split(b"\n", 1)
                    line = line.strip()
                    if line.startswith(b"data:"):
                        payload = line[5:].strip()
                        if payload and payload != b"[DONE]":
                            self.feed(agg, payload)
            if not client_gone:
                try:
                    self.wfile.write(b"%x\r\n" % len(chunk) + chunk + b"\r\n")
                    self.wfile.flush()
                except Exception:
                    client_gone = True
                    row["client_abort"] = True
            if last:
                break
        if not client_gone:
            try:
                self.wfile.write(b"0\r\n\r\n")
                self.wfile.flush()
            except Exception:
                row["client_abort"] = True
        row["t_fb"] = t_fb
        row["t1"] = now_ms()
        row["resp_bytes"] = len(raw)
        if not is_sse and raw:
            try:
                j = as_dict(json.loads(bytes(raw)))
            except Exception:
                j = {}
            agg["usage"] = j.get("usage")
            if j.get("timings"):
                agg["timings"] = j["timings"]
            agg["model"] = j.get("model")
            agg["provider"] = j.get("provider")
            ch = as_dict((as_list(j.get("choices")) or [{}])[0])
            agg["finish"] = ch.get("finish_reason")
            m = as_dict(ch.get("message"))
            if isinstance(m.get("content"), str):
                agg["content"].append(m["content"])
            if isinstance(m.get("reasoning_content"), str):
                agg["reasoning"].append(m["reasoning_content"])
            for i, tc in enumerate(as_list(m.get("tool_calls"))):
                f = as_dict(as_dict(tc).get("function"))
                agg["tools"][i] = {"name": f.get("name"), "args": [f["arguments"] if isinstance(f.get("arguments"), str) else ""]}
        if resp.status != 200 and raw:
            row["err_body"] = bytes(raw)[:600].decode("utf-8", "replace")
        u = as_dict(agg["usage"])
        row["usage"] = u
        row["prompt_tokens"] = count(u.get("prompt_tokens"))
        row["completion_tokens"] = count(u.get("completion_tokens"))
        row["cached_tokens"] = count(as_dict(u.get("prompt_tokens_details")).get("cached_tokens"))
        row["reasoning_tokens"] = count(as_dict(u.get("completion_tokens_details")).get("reasoning_tokens"))
        row["finish"] = agg["finish"]
        if isinstance(agg.get("timings"), dict):
            row["timings"] = {k: agg["timings"].get(k) for k in ("prompt_n", "prompt_ms", "prompt_per_second", "predicted_n", "predicted_ms",
                                                                  "predicted_per_second", "cache_n", "draft_n", "draft_n_accepted", "draft_off")}
        row["model_echo"] = agg["model"]
        row["provider"] = agg["provider"] if isinstance(agg["provider"], str) else None
        row["cost"] = count(u.get("cost"))
        row["ttfb_s"] = round((t_fb - t0) / 1000, 3) if t_fb is not None else None
        row["total_s"] = round((row["t1"] - t0) / 1000, 3)
        row["content_chars"] = sum(len(x) for x in agg["content"])
        row["reasoning_chars"] = sum(len(x) for x in agg["reasoning"])
        row["tool_calls"] = [{"name": t["name"], "arg_chars": sum(len(a) for a in t["args"])}
                             for _, t in sorted(agg["tools"].items())]
        row["chunks"] = agg["chunks"]
        self.emit(row)
        if resp.status == 200 or body:
            out = {"content": "".join(agg["content"]), "reasoning": "".join(agg["reasoning"]),
                   "tools": [{"name": t["name"], "args": "".join(t["args"])} for _, t in sorted(agg["tools"].items())],
                   "usage": agg["usage"], "finish": agg["finish"]}
            with gzip.open(os.path.join(st.out, "resp-%04d.json.gz" % rid), "wb") as f:
                f.write(st.scrub(json.dumps(out)).encode())
        try:
            conn.close()
        except Exception:
            pass

    @staticmethod
    def feed(agg, payload):
        try:
            j = json.loads(payload)
        except Exception:
            return
        if not isinstance(j, dict):
            return
        agg["chunks"] += 1
        if j.get("model"):
            agg["model"] = j["model"]
        if j.get("provider"):
            agg["provider"] = j["provider"]
        if j.get("usage"):
            agg["usage"] = j["usage"]
        if j.get("timings"):
            agg["timings"] = j["timings"]   # llama-server style `timings` of bloomery-serve: the server's own pp / tg rates, draft counts
        for ch in as_list(j.get("choices")):
            ch = as_dict(ch)
            d = as_dict(ch.get("delta"))
            if isinstance(d.get("content"), str):
                agg["content"].append(d["content"])
            if isinstance(d.get("reasoning_content"), str):
                agg["reasoning"].append(d["reasoning_content"])
            for tc in as_list(d.get("tool_calls")):
                tc = as_dict(tc)
                idx = tc.get("index") if isinstance(tc.get("index"), int) else 0
                t = agg["tools"].setdefault(idx, {"name": None, "args": []})
                f = as_dict(tc.get("function"))
                if f.get("name"):
                    t["name"] = f["name"]
                if isinstance(f.get("arguments"), str):
                    t["args"].append(f["arguments"])
            if ch.get("finish_reason"):
                agg["finish"] = ch["finish_reason"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--bind", default="127.0.0.1", help="listen address; a container reaches the host only on 0.0.0.0 or the docker bridge address")
    ap.add_argument("--out", required=True)
    ap.add_argument("--upstream", required=True, help="host, or scheme://host[:port][/prefix]")
    ap.add_argument("--merge-body", default=None, help="a JSON object, or @FILE, merged at the top level of every chat request body")
    ap.add_argument("--connect-timeout", type=float, default=30, help="seconds to reach the upstream")
    ap.add_argument("--read-timeout", type=float, default=1500, help="seconds the upstream may stay silent")
    ap.add_argument("--pin-model", default=None, help="a chat request whose model is not this id is answered 400")
    ap.add_argument("--max-body-bytes", type=int, default=MAX_BODY_BYTES, help="a request body above this is answered 413 and not read")
    ap.add_argument("--client-timeout", type=float, default=CLIENT_TIMEOUT_S, help="seconds a harness may stay silent while its request is read, or between two requests of one connection")
    ap.add_argument("--key-env", default=None, help="read the key from this environment variable")
    ap.add_argument("--key-fd", type=int, default=None, help="read the key (one line) from this inherited descriptor")
    ap.add_argument("--no-key", action="store_true", help="the upstream needs no key: send no Authorization header")
    a = ap.parse_args()
    if a.no_key:
        key = ""
    elif a.key_fd is not None:
        with os.fdopen(a.key_fd, "r", closefd=True) as f:
            key = f.readline().strip()
    elif a.key_env:
        key = os.environ.get(a.key_env, "")
    else:
        key = ""
    if not key and not a.no_key:
        print("proxy: no key (--key-fd or --key-env missing or empty); pass --no-key for a server that needs none", file=sys.stderr)
        sys.exit(64)
    # WHY: json.dumps writes a quote, a backslash or a non-ASCII character escaped, so scrub() would not find such a key
    if any(not ("!" <= c <= "~") or c in "\"\\'" for c in key):
        print("proxy: the key has a character that is not printable ASCII, or a space, quote or backslash; refusing to start", file=sys.stderr)
        sys.exit(64)
    merge = parse_merge(a.merge_body) if a.merge_body is not None else None
    st = State(a.out, a.upstream, key, merge, a.connect_timeout, a.read_timeout, a.max_body_bytes, a.client_timeout, a.pin_model)
    srv = ThreadingHTTPServer((a.bind, a.port), Handler)
    srv.daemon_threads = True
    srv.st = st

    def stop(*_):
        threading.Thread(target=srv.shutdown, daemon=True).start()

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    print("proxy up %d -> %s://%s:%d%s key=%s merge=%s%s" % (a.port, st.scheme, st.host, st.port, st.prefix, "replaced" if key else "none",
                                                            ",".join(sorted(merge)) if merge else "none",
                                                            " model=" + a.pin_model if a.pin_model is not None else ""), flush=True)
    try:
        srv.serve_forever()
    finally:
        st.write_summary()


if __name__ == "__main__":
    main()
