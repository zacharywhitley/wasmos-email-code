#!/usr/bin/env python3
"""Dev-only static server + reverse proxy for the consent UI.

Serves the files in this directory and proxies /v1/* (HTTP) and /v1/consent/ws
(WebSocket) to a running controld so the browser sees a single origin. This
satisfies WebAuthn's rp_origin requirement.

In production controld itself is expected to serve web/consent/ from the same
origin as /v1/*.

Usage:
    ./serve.py                              # listen 8090, proxy to :9090
    ./serve.py --port 8090 --upstream 9090
    ./serve.py --upstream https://localhost:9443 --insecure
"""

from __future__ import annotations

import argparse
import http.server
import os
import socket
import ssl
import sys
import threading
import urllib.parse
import urllib.request

import http.client


HERE = os.path.dirname(os.path.abspath(__file__))


class ConsentHandler(http.server.SimpleHTTPRequestHandler):
    upstream_host = "localhost"
    upstream_port = 9090
    upstream_scheme = "http"
    insecure = False

    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=HERE, **kwargs)

    # ---- helpers ----

    def _should_proxy(self, path: str) -> bool:
        return path.startswith("/v1/")

    def _upstream_conn(self):
        if self.upstream_scheme == "https":
            ctx = ssl._create_unverified_context() if self.insecure else ssl.create_default_context()
            return http.client.HTTPSConnection(self.upstream_host, self.upstream_port, context=ctx)
        return http.client.HTTPConnection(self.upstream_host, self.upstream_port)

    def _proxy(self, method: str) -> None:
        # WebSocket upgrade handled separately (see do_GET override).
        length = int(self.headers.get("Content-Length", "0") or "0")
        body = self.rfile.read(length) if length else None
        headers = {
            k: v
            for k, v in self.headers.items()
            if k.lower() not in ("host", "content-length")
        }
        try:
            conn = self._upstream_conn()
            conn.request(method, self.path, body=body, headers=headers)
            resp = conn.getresponse()
            self.send_response(resp.status, resp.reason)
            for h, v in resp.getheaders():
                if h.lower() in ("transfer-encoding", "connection"):
                    continue
                self.send_header(h, v)
            self.end_headers()
            while True:
                chunk = resp.read(65536)
                if not chunk:
                    break
                self.wfile.write(chunk)
            conn.close()
        except OSError as e:
            self.send_error(502, f"upstream error: {e}")

    def _proxy_ws(self) -> None:
        """Bidirectional relay for the WebSocket upgrade."""
        try:
            upstream = socket.create_connection(
                (self.upstream_host, self.upstream_port),
            )
        except OSError as e:
            self.send_error(502, f"upstream connect failed: {e}")
            return
        if self.upstream_scheme == "https":
            ctx = (
                ssl._create_unverified_context()
                if self.insecure
                else ssl.create_default_context()
            )
            upstream = ctx.wrap_socket(upstream, server_hostname=self.upstream_host)

        # Forward the upgrade request.
        req_lines = [f"{self.command} {self.path} HTTP/1.1"]
        for k, v in self.headers.items():
            if k.lower() == "host":
                req_lines.append(f"Host: {self.upstream_host}:{self.upstream_port}")
            else:
                req_lines.append(f"{k}: {v}")
        req = "\r\n".join(req_lines) + "\r\n\r\n"
        upstream.sendall(req.encode("latin-1"))

        client_sock = self.connection

        def pipe(src, dst):
            try:
                while True:
                    data = src.recv(65536)
                    if not data:
                        break
                    dst.sendall(data)
            except OSError:
                pass
            finally:
                try: src.shutdown(socket.SHUT_RD)
                except OSError: pass
                try: dst.shutdown(socket.SHUT_WR)
                except OSError: pass

        t1 = threading.Thread(target=pipe, args=(client_sock, upstream), daemon=True)
        t2 = threading.Thread(target=pipe, args=(upstream, client_sock), daemon=True)
        t1.start(); t2.start()
        t1.join(); t2.join()
        upstream.close()

    # ---- HTTP verb overrides ----

    def do_GET(self):
        if self.headers.get("Upgrade", "").lower() == "websocket":
            self._proxy_ws()
            return
        if self._should_proxy(self.path):
            self._proxy("GET")
            return
        super().do_GET()

    def do_POST(self):
        if self._should_proxy(self.path):
            self._proxy("POST")
            return
        self.send_error(405)

    def do_PUT(self):
        if self._should_proxy(self.path):
            self._proxy("PUT")
            return
        self.send_error(405)

    def do_DELETE(self):
        if self._should_proxy(self.path):
            self._proxy("DELETE")
            return
        self.send_error(405)

    def end_headers(self):
        # Consent surface is auth-sensitive; deny external embedding.
        self.send_header("X-Frame-Options", "DENY")
        self.send_header("Referrer-Policy", "no-referrer")
        super().end_headers()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=int(os.environ.get("PORT", 8090)))
    ap.add_argument(
        "--upstream",
        default=os.environ.get("CONTROLD_UPSTREAM", "http://localhost:9090"),
        help="controld URL, e.g. http://localhost:9090",
    )
    ap.add_argument("--insecure", action="store_true", help="skip TLS verify")
    args = ap.parse_args()

    parsed = urllib.parse.urlparse(args.upstream)
    ConsentHandler.upstream_scheme = parsed.scheme or "http"
    ConsentHandler.upstream_host = parsed.hostname or "localhost"
    ConsentHandler.upstream_port = parsed.port or (443 if ConsentHandler.upstream_scheme == "https" else 80)
    ConsentHandler.insecure = args.insecure

    class ThreadingServer(http.server.ThreadingHTTPServer):
        allow_reuse_address = True
        daemon_threads = True

    print(
        f"Serving {HERE} on http://localhost:{args.port}\n"
        f"  proxying /v1/* -> {args.upstream}",
        file=sys.stderr,
    )
    ThreadingServer(("", args.port), ConsentHandler).serve_forever()


if __name__ == "__main__":
    main()
