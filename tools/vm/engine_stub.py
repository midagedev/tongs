#!/usr/bin/env python3
"""A stand-in engine for the lane's self-test (never started by run.sh): it records every request line it receives,
streams a chat answer as three server-sent chunks one second apart, and answers `/v1/models` with a keep-alive header the
way an engine that ignores `Connection: close` would. A chat body of {"silent":true} gets a head and then nothing; the
stand-in logs `cancelled` if the client's side closes within five seconds, `not cancelled` if it does not.

usage: engine_stub.py --port-file FILE --log FILE   (standard library only)
"""
import argparse
import http.server
import os
import select
import time

CHUNKS = 3
GAP_S = 1.0
SILENT_S = 5.0


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    log_file = ""

    def log_message(self, *_):
        pass

    def note(self, text):
        with open(self.log_file, "a") as log:
            log.write(text + "\n")

    def plain(self, body, connection):
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", connection)
        self.end_headers()
        self.wfile.write(body)

    def stream_head(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Transfer-Encoding", "chunked")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.flush()

    def reply(self):
        self.note(f"{self.command} {self.path}")
        body = self.rfile.read(int(self.headers.get("content-length", "0")))
        if self.path == "/v1/models":
            return self.plain(b"{}", "keep-alive")
        if self.path != "/v1/chat/completions":
            return self.plain(b"reached the engine\n", "close")
        self.stream_head()
        if b"silent" in body:
            readable, _, _ = select.select([self.connection], [], [], SILENT_S)
            self.note("cancelled" if readable and not self.connection.recv(1, 2) else "not cancelled")
            self.close_connection = True
            return
        for i in range(CHUNKS):
            data = f"data: chunk {i}\n\n".encode()
            self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
            self.wfile.flush()
            time.sleep(GAP_S)
        self.wfile.write(b"0\r\n\r\n")
        self.close_connection = True

    do_GET = do_POST = do_PUT = do_DELETE = reply


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port-file", required=True)
    parser.add_argument("--log", required=True)
    args = parser.parse_args()
    Handler.log_file = args.log
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    with open(args.port_file + ".tmp", "w") as out:
        out.write(f"{server.server_address[1]}\n")
    os.replace(args.port_file + ".tmp", args.port_file)
    server.serve_forever()


if __name__ == "__main__":
    main()
