#!/usr/bin/env python3
"""Minimal snapshot registry server for R2.4 testing.

Serves GET/PUT on /alias/<name> with JSON storage.

Usage:
    python3 scripts/registry-server.py [port]

Default port: 9877
"""
import json
import sys
from http.server import HTTPServer, BaseHTTPRequestHandler
from pathlib import Path

STORE_FILE = Path("/tmp/wasmmachine-registry-server/aliases.json")
STORE_FILE.parent.mkdir(parents=True, exist_ok=True)

def load_store():
    if STORE_FILE.exists():
        return json.loads(STORE_FILE.read_text())
    return {}

def save_store(store):
    STORE_FILE.write_text(json.dumps(store, indent=2))

class RegistryHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/alias/"):
            name = self.path[len("/alias/"):]
            store = load_store()
            if name in store:
                body = json.dumps(store[name]).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            else:
                self.send_response(404)
                self.end_headers()
        elif self.path == "/index":
            store = load_store()
            body = json.dumps(list(store.keys())).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()

    def do_PUT(self):
        if self.path.startswith("/alias/"):
            name = self.path[len("/alias/"):]
            length = int(self.headers.get("Content-Length", 0))
            body = self.rfile.read(length)
            try:
                data = json.loads(body)
                store = load_store()
                store[name] = data
                save_store(store)
                self.send_response(200)
                self.end_headers()
                print(f"  published: {name} → {data.get('digest', '?')[:30]}")
            except Exception as e:
                self.send_response(400)
                self.end_headers()
                print(f"  error: {e}")
        else:
            self.send_response(404)
            self.end_headers()

    def log_message(self, format, *args):
        print(f"  {args[0]}")

if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 9877
    print(f"Registry server on http://127.0.0.1:{port}")
    print(f"Store: {STORE_FILE}")
    HTTPServer(("127.0.0.1", port), RegistryHandler).serve_forever()
