#!/usr/bin/env python3
"""The VM lane's engine proxy (design §15.5): the only thing in the host the guest can reach.

The guest may open one connection target, this proxy's port, and the proxy forwards three routes to the engine and
refuses everything else by name, so a command a model chose cannot reach the engine's admin, cache or shutdown routes.
One request per connection: the request is parsed, re-serialised with `Connection: close` and a fixed header list, and
the connection ends after the answer, so nothing a client pipelines behind a request is ever forwarded. The answer is
relayed as the engine writes it, chunk by chunk, so a stream is not buffered.

usage: proxy.py --upstream HOST:PORT --pid-file FILE --port-file FILE   (standard library only)
"""
import argparse
import http.server
import json
import os
import select
import socket

ALLOWED = (("POST", "/v1/chat/completions"), ("GET", "/v1/models"), ("GET", "/health"))
FORWARDED_HEADERS = ("content-type", "accept")
MAX_BODY = 64 << 20
READ_TIMEOUT_S = 30
CHUNK = 64 << 10
MAX_HEAD = 64 << 10


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = READ_TIMEOUT_S  # a silent client holds a thread for this long, not forever
    upstream = ("", 0)

    def log_message(self, *_):  # a guest could fill the host's disk through a log
        pass

    def handle_one_request(self):
        try:
            self.raw_requestline = self.rfile.readline(65537)
            if self.raw_requestline and self.parse_request():
                self.route()
        except OSError:  # a client that vanishes or stalls ends its own request; nothing is logged for it
            pass
        finally:
            self.close_connection = True  # parse_request reopens it for HTTP/1.1; one request per connection

    def refuse(self, status, why):
        body = json.dumps({"error": {"type": "tongs_vm_proxy", "message": why}}).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def route(self):
        if (self.command, self.path) not in ALLOWED:
            allowed = ", ".join(f"{m} {p}" for m, p in ALLOWED)
            return self.refuse(403, f"{self.command} {self.path[:80]} is not on the lane's allow list ({allowed})")
        if "transfer-encoding" in self.headers:
            return self.refuse(411, "a request body needs a Content-Length; chunked request bodies are refused")
        length = self.headers.get("content-length", "0")
        if not length.isdigit() or int(length) > MAX_BODY:
            return self.refuse(413, f"Content-Length must be a number of at most {MAX_BODY} bytes")
        self.connection.settimeout(None)  # a long prefill is silent for minutes; only the request read is bounded
        try:
            engine = socket.create_connection(self.upstream, timeout=10)
        except OSError as err:
            return self.refuse(502, f"the engine did not accept the connection ({err.strerror})")
        with engine:
            engine.settimeout(None)
            self.relay(engine, int(length))

    def relay(self, engine, length):
        head = f"{self.command} {self.path} HTTP/1.1\r\nHost: {self.upstream[0]}:{self.upstream[1]}\r\n"
        head += f"Connection: close\r\nContent-Length: {length}\r\n"
        for name in FORWARDED_HEADERS:
            value = self.headers.get(name)
            if value is not None and "\r" not in value and "\n" not in value:
                head += f"{name}: {value}\r\n"
        engine.sendall(head.encode("latin-1") + b"\r\n")
        while length:
            piece = self.rfile.read(min(CHUNK, length))
            if not piece:
                return
            engine.sendall(piece)
            length -= len(piece)
        answer = b""
        while b"\r\n\r\n" not in answer:  # the answer's head is rewritten: this connection ends after it, whatever the engine said
            piece = self.read_engine(engine)
            if not piece or len(answer) > MAX_HEAD:
                return
            answer += piece
        head, _, rest = answer.partition(b"\r\n\r\n")
        lines = [line for line in head.split(b"\r\n") if not line.lower().startswith((b"connection:", b"keep-alive:"))]
        self.wfile.write(b"\r\n".join(lines + [b"Connection: close"]) + b"\r\n\r\n" + rest)
        while True:
            piece = self.read_engine(engine)
            if not piece:
                return
            self.wfile.write(piece)

    def read_engine(self, engine):
        """The engine's next bytes, or nothing at its end or when the client has gone: closing the engine's socket then is
        what tells it to stop, also while it is silent (a long prefill)."""
        poller = select.poll()
        poller.register(engine, select.POLLIN)
        poller.register(self.connection, select.POLLIN)
        while True:
            ready = [fd for fd, _ in poller.poll()]
            if engine.fileno() in ready:
                return engine.recv(CHUNK)
            if not self.connection.recv(CHUNK):  # bytes the client sends after its request are dropped, never forwarded
                return b""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--upstream", required=True)
    parser.add_argument("--pid-file", required=True)
    parser.add_argument("--port-file", required=True)
    args = parser.parse_args()
    host, _, port = args.upstream.rpartition(":")
    Handler.upstream = (host, int(port))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    with open(args.pid_file, "w") as out:
        out.write(f"{os.getpid()}\n")
    tmp = args.port_file + ".tmp"
    with open(tmp, "w") as out:  # the port file appears once the socket listens
        out.write(f"{server.server_address[1]}\n")
    os.replace(tmp, args.port_file)
    server.serve_forever()


if __name__ == "__main__":
    main()
