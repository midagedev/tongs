#!/usr/bin/env python3
"""Logging reverse proxy for the Harbor runs (stdlib only).

Harnesses talk to http://127.0.0.1:PORT/<path>; the proxy forwards to <upstream>/<path> unchanged (--upstream is a host,
or scheme://host[:port]: a bare host is https, so `http://127.0.0.1:8080` reaches a local server), replacing the
Authorization header with the real key (the harnesses only ever hold a dummy). The key comes from one of: --key-fd N (read
one line from that inherited descriptor, so it never sits in an environment), --key-env NAME (default ZAI_KEY), or --no-key
(a server that needs none: no Authorization header is sent). It records one line per request in <out>/proxy.jsonl and the
request/response bodies, gzipped, in <out>/req-NNNN.json.gz and <out>/resp-NNNN.json.gz. Headers are never written anywhere.

Time fields are epoch milliseconds (t0 request seen, t_hdr upstream headers, t_fb first body bytes, t1 last byte).
"""
import argparse
import gzip
import http.client
import json
import os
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


def parse_upstream(s):
    """`api.z.ai`, `https://api.z.ai`, `http://127.0.0.1:8080` -> (scheme, host, port)."""
    if "://" not in s:
        s = "https://" + s
    u = urllib.parse.urlsplit(s)
    if u.scheme not in ("http", "https") or not u.hostname:
        sys.exit("proxy: --upstream must be a host or http(s)://host[:port]")
    return u.scheme, u.hostname, u.port or (443 if u.scheme == "https" else 80)


class State:
    def __init__(self, out, upstream, key):
        self.out = out
        self.scheme, self.host, self.port = parse_upstream(upstream)
        self.key = key
        self.lock = threading.Lock()
        self.n = 0
        os.makedirs(out, exist_ok=True)
        self.log = open(os.path.join(out, "proxy.jsonl"), "a", buffering=1)

    def next(self):
        with self.lock:
            self.n += 1
            return self.n

    def emit(self, row):
        with self.lock:
            self.log.write(json.dumps(row, separators=(",", ":")) + "\n")


def summarize_request(body):
    """Top-level facts of an OpenAI chat request, without copying text."""
    info = {}
    try:
        j = json.loads(body)
    except Exception:
        return info, None
    for k in ("model", "stream", "temperature", "top_p", "max_tokens", "max_completion_tokens", "thinking",
              "reasoning_effort", "stream_options", "tool_choice", "parallel_tool_calls", "do_sample"):
        if k in j:
            info[k] = j[k]
    msgs = j.get("messages") or []
    info["n_messages"] = len(msgs)
    info["n_tools"] = len(j.get("tools") or [])
    info["tools_bytes"] = len(json.dumps(j.get("tools") or []))
    info["tool_names"] = [((t.get("function") or {}).get("name") or t.get("name")) for t in (j.get("tools") or [])]
    sysc = 0
    for m in msgs:
        if m.get("role") in ("system", "developer"):
            c = m.get("content")
            sysc += len(c) if isinstance(c, str) else len(json.dumps(c))
    info["system_chars"] = sysc
    info["n_tool_msgs"] = sum(1 for m in msgs if m.get("role") == "tool")
    info["other_keys"] = sorted(set(j) - set(info) - {"messages", "tools"})
    return info, j


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "wbproxy"

    def log_message(self, *a):  # silence default stderr logging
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
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        row = {"id": rid, "t0": t0, "method": self.command, "path": self.path.split("?")[0], "req_bytes": len(body),
               "ua": (self.headers.get("User-Agent") or "")[:80]}
        info, _ = summarize_request(body) if body else ({}, None)
        row["req"] = info
        if body:
            with gzip.open(os.path.join(st.out, "req-%04d.json.gz" % rid), "wb") as f:
                f.write(body)
        eff = os.environ.get("WB_FORCE_EFFORT")
        if eff and body and self.command == "POST" and self.path.split("?")[0].endswith("/chat/completions"):
            # equalizing arm: every harness's chat request carries this reasoning_effort; `req` above keeps what it sent
            try:
                j = json.loads(body)
                j["reasoning_effort"] = eff
                body = json.dumps(j).encode()
                row["forced_effort"] = eff
            except Exception as e:
                row["force_error"] = repr(e)[:100]
        force = os.environ.get("WB_FORCE_THINKING")
        if force == "off" and body and self.command == "POST" and self.path.split("?")[0].endswith("/chat/completions"):
            # equalizing arm only: every harness's request carries thinking disabled; `req` above keeps what it sent
            try:
                j = json.loads(body)
                j["thinking"] = {"type": "disabled"}
                j.pop("reasoning_effort", None)
                body = json.dumps(j).encode()
                row["forced_thinking"] = "off"
            except Exception as e:
                row["force_error"] = repr(e)[:100]
        fk = os.environ.get("WB_FORCE_KWARGS")
        if fk and body and self.command == "POST" and self.path.split("?")[0].endswith("/chat/completions"):
            # lever arm only: merge this JSON object (e.g. {"chat_template_kwargs":{"enable_thinking":false}}) into every chat request; `req` above keeps what the harness sent
            try:
                j = json.loads(body)
                j.update(json.loads(fk))
                body = json.dumps(j).encode()
                row["forced_kwargs"] = json.loads(fk)
            except Exception as e:
                row["force_error"] = repr(e)[:100]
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
                conn = http.client.HTTPSConnection(st.host, st.port, timeout=1500, context=ssl.create_default_context())
            else:
                conn = http.client.HTTPConnection(st.host, st.port, timeout=1500)
            conn.request(self.command, self.path, body=body or None, headers=hdrs)
            resp = conn.getresponse()
        except Exception as e:
            row.update({"status": 0, "error": "upstream:" + repr(e)[:200], "t1": now_ms()})
            st.emit(row)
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
                self.send_header(k, v)
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()

        raw = bytearray()
        sse_buf = b""
        agg = {"content": [], "reasoning": [], "tools": {}, "usage": None, "finish": None, "model": None,
               "chunks": 0}
        client_gone = False
        t_fb = None
        while True:
            try:
                chunk = resp.read1(65536)
            except Exception as e:
                row["error"] = "read:" + repr(e)[:200]
                break
            if not chunk:
                break
            if t_fb is None:
                t_fb = now_ms()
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
                j = json.loads(bytes(raw))
                agg["usage"] = j.get("usage")
                if j.get("timings"):
                    agg["timings"] = j["timings"]
                agg["model"] = j.get("model")
                ch = (j.get("choices") or [{}])[0]
                agg["finish"] = ch.get("finish_reason")
                m = ch.get("message") or {}
                if m.get("content"):
                    agg["content"].append(m["content"])
                if m.get("reasoning_content"):
                    agg["reasoning"].append(m["reasoning_content"])
                for i, tc in enumerate(m.get("tool_calls") or []):
                    f = tc.get("function") or {}
                    agg["tools"][i] = {"name": f.get("name"), "args": [f.get("arguments") or ""]}
                if resp.status != 200:
                    row["err_body"] = bytes(raw)[:600].decode("utf-8", "replace")
            except Exception:
                if resp.status != 200:
                    row["err_body"] = bytes(raw)[:600].decode("utf-8", "replace")
        if is_sse and resp.status != 200:
            row["err_body"] = bytes(raw)[:600].decode("utf-8", "replace")
        u = agg["usage"] or {}
        row["usage"] = u
        row["prompt_tokens"] = u.get("prompt_tokens")
        row["completion_tokens"] = u.get("completion_tokens")
        row["cached_tokens"] = (u.get("prompt_tokens_details") or {}).get("cached_tokens")
        row["reasoning_tokens"] = (u.get("completion_tokens_details") or {}).get("reasoning_tokens")
        row["finish"] = agg["finish"]
        if agg.get("timings"):
            row["timings"] = {k: agg["timings"].get(k) for k in ("prompt_n", "prompt_ms", "prompt_per_second", "predicted_n", "predicted_ms",
                                                                  "predicted_per_second", "cache_n", "draft_n", "draft_n_accepted", "draft_off")}
        row["model_echo"] = agg["model"]
        row["content_chars"] = sum(len(x) for x in agg["content"])
        row["reasoning_chars"] = sum(len(x) for x in agg["reasoning"])
        row["tool_calls"] = [{"name": t["name"], "arg_chars": sum(len(a) for a in t["args"])}
                             for _, t in sorted(agg["tools"].items())]
        row["chunks"] = agg["chunks"]
        st.emit(row)
        if resp.status == 200 or body:
            out = {"content": "".join(agg["content"]), "reasoning": "".join(agg["reasoning"]),
                   "tools": [{"name": t["name"], "args": "".join(t["args"])} for _, t in sorted(agg["tools"].items())],
                   "usage": agg["usage"], "finish": agg["finish"]}
            with gzip.open(os.path.join(st.out, "resp-%04d.json.gz" % rid), "wb") as f:
                f.write(json.dumps(out).encode())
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
        agg["chunks"] += 1
        if j.get("model"):
            agg["model"] = j["model"]
        if j.get("usage"):
            agg["usage"] = j["usage"]
        if j.get("timings"):
            agg["timings"] = j["timings"]   # llama-server style `timings` of bloomery-serve: the server's own pp / tg rates, draft counts
        for ch in j.get("choices") or []:
            d = ch.get("delta") or {}
            if d.get("content"):
                agg["content"].append(d["content"])
            if d.get("reasoning_content"):
                agg["reasoning"].append(d["reasoning_content"])
            for tc in d.get("tool_calls") or []:
                idx = tc.get("index", 0)
                t = agg["tools"].setdefault(idx, {"name": None, "args": []})
                f = tc.get("function") or {}
                if f.get("name"):
                    t["name"] = f["name"]
                if f.get("arguments"):
                    t["args"].append(f["arguments"])
            if ch.get("finish_reason"):
                agg["finish"] = ch["finish_reason"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--bind", default="127.0.0.1", help="listen address; a container reaches the host only on 0.0.0.0 or the docker bridge address")
    ap.add_argument("--out", required=True)
    ap.add_argument("--upstream", default="api.z.ai", help="host, or scheme://host[:port]")
    ap.add_argument("--key-env", default="ZAI_KEY")
    ap.add_argument("--key-fd", type=int, default=None, help="read the key (one line) from this inherited descriptor")
    ap.add_argument("--no-key", action="store_true", help="the upstream needs no key: send no Authorization header")
    a = ap.parse_args()
    if a.no_key:
        key = ""
    elif a.key_fd is not None:
        with os.fdopen(a.key_fd, "r", closefd=True) as f:
            key = f.readline().strip()
    else:
        key = os.environ.get(a.key_env, "")
    if not key and not a.no_key:
        print("proxy: no key (--key-fd empty or key env empty); pass --no-key for a server that needs none", file=sys.stderr)
        sys.exit(64)
    st = State(a.out, a.upstream, key)
    srv = ThreadingHTTPServer((a.bind, a.port), Handler)
    srv.daemon_threads = True
    srv.st = st
    print("proxy up", a.port, flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
