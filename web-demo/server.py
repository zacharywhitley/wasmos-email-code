#!/usr/bin/env python3
"""W1.2 — WasmMachine control server.

Serves the web demo with:
- Static file serving (with COOP/COEP headers for SharedArrayBuffer)
- REST API for session management
- WebSocket for terminal attach

Usage:
    python3 server.py [port] [demo-dir]
    python3 server.py 8086 ../demo/linux-shell

API:
    GET  /api/sessions          — list sessions
    POST /api/sessions          — create + start session
    GET  /api/sessions/:id      — inspect session
    POST /api/sessions/:id/terminate  — terminate
    WS   /api/sessions/:id/attach     — terminal attach

Requires: websockets (pip install websockets)
"""

import asyncio
import http
import http.server
import json
import os
import pathlib
import signal
import subprocess
import sys
import threading
import time

try:
    import websockets
    import websockets.server
    HAS_WS = True
except ImportError:
    HAS_WS = False

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8086
DEMO_DIR = sys.argv[2] if len(sys.argv) > 2 else '.'
REPO_ROOT = str(pathlib.Path(__file__).resolve().parent.parent)

# ---- Session state ----

sessions = {}
session_counter = 0

class WasmSession:
    def __init__(self, session_id, workload_name, snapshot_ref):
        self.id = session_id
        self.state = 'created'
        self.workload_name = workload_name
        self.snapshot_ref = snapshot_ref
        self.process = None
        self.created_at = time.time()
        self.events = [{'type': 'created', 'time': time.time()}]
        self.ws_clients = set()
        self._output_buffer = bytearray()

    def start(self, snapshot_dir):
        """Start the wasmtime process."""
        env = dict(os.environ)
        env['V86_MODE'] = 'linux'
        env['V86_SNAPSHOT_DIR'] = snapshot_dir
        env['V86_RESTORE_SNAPSHOT'] = self.snapshot_ref
        env['V86_QUIET'] = '1'

        wasm = os.path.join(REPO_ROOT, 'target/wasm32-wasip2/release/v86.wasm')
        cmd = [
            'wasmtime', 'run',
            '-S', 'http', '-S', 'inherit-network',
            f'--dir={REPO_ROOT}::/',
        ]
        for k, v in env.items():
            if k.startswith('V86_'):
                cmd.extend(['--env', f'{k}={v}'])
        cmd.append(wasm)

        self.process = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )
        self.state = 'running'
        self.events.append({'type': 'started', 'time': time.time()})

        # Start output reader threads
        threading.Thread(target=self._read_stdout, daemon=True).start()
        threading.Thread(target=self._read_stderr, daemon=True).start()

    def _read_stdout(self):
        try:
            while self.process and self.process.stdout:
                data = self.process.stdout.read(4096)
                if not data:
                    break
                self._broadcast(data.decode('utf-8', errors='replace'))
        except Exception:
            pass

    def _read_stderr(self):
        try:
            while self.process and self.process.stderr:
                data = self.process.stderr.read(4096)
                if not data:
                    break
                # stderr goes to server console, not terminal
                sys.stderr.write(data.decode('utf-8', errors='replace'))
                sys.stderr.flush()
        except Exception:
            pass

    def _broadcast(self, text):
        """Send output to all attached WebSocket clients."""
        for ws in list(self.ws_clients):
            try:
                asyncio.run_coroutine_threadsafe(
                    ws.send(json.dumps({'type': 'stdout', 'text': text})),
                    loop,
                )
            except Exception:
                self.ws_clients.discard(ws)

    def send_input(self, data):
        """Send input to the wasmtime process stdin."""
        if self.process and self.process.stdin:
            try:
                self.process.stdin.write(data.encode() if isinstance(data, str) else data)
                self.process.stdin.flush()
            except Exception:
                pass

    def terminate(self):
        if self.process:
            self.process.terminate()
            self.process = None
        self.state = 'terminated'
        self.events.append({'type': 'terminated', 'time': time.time()})

    def to_dict(self):
        return {
            'id': self.id,
            'state': self.state,
            'workloadName': self.workload_name,
            'snapshotRef': self.snapshot_ref,
            'createdAt': self.created_at,
            'eventCount': len(self.events),
        }

# ---- HTTP handler ----

class APIHandler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=DEMO_DIR, **kwargs)

    def end_headers(self):
        # COOP/COEP for SharedArrayBuffer
        self.send_header('Cross-Origin-Opener-Policy', 'same-origin')
        self.send_header('Cross-Origin-Embedder-Policy', 'require-corp')
        self.send_header('Cross-Origin-Resource-Policy', 'cross-origin')
        super().end_headers()

    def do_GET(self):
        if self.path == '/api/sessions':
            self._json_response([s.to_dict() for s in sessions.values()])
        elif self.path.startswith('/api/sessions/') and not self.path.endswith('/attach'):
            sid = self.path.split('/')[-1]
            s = sessions.get(sid)
            if s:
                self._json_response({**s.to_dict(), 'events': s.events})
            else:
                self._json_error(404, 'Session not found')
        else:
            super().do_GET()

    def do_POST(self):
        if self.path == '/api/sessions':
            content_len = int(self.headers.get('Content-Length', 0))
            body = json.loads(self.rfile.read(content_len)) if content_len > 0 else {}
            workload = body.get('workloadName', 'dev-shell')
            snapshot_ref = body.get('snapshotRef', 'v86-machine/snap-v86-machine-0002')
            snapshot_dir = body.get('snapshotDir', os.path.join(REPO_ROOT, 'snapshots'))

            global session_counter
            session_counter += 1
            sid = f'ses-{session_counter:04d}'
            s = WasmSession(sid, workload, snapshot_ref)
            sessions[sid] = s
            s.start(snapshot_dir)
            self._json_response(s.to_dict(), 201)

        elif self.path.endswith('/terminate'):
            sid = self.path.split('/')[-2]
            s = sessions.get(sid)
            if s:
                s.terminate()
                self._json_response(s.to_dict())
            else:
                self._json_error(404, 'Session not found')
        else:
            self._json_error(404, 'Not found')

    def _json_response(self, data, status=200):
        body = json.dumps(data, indent=2).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', len(body))
        self.end_headers()
        self.wfile.write(body)

    def _json_error(self, status, message):
        self._json_response({'error': message}, status)

    def log_message(self, format, *args):
        pass  # Suppress access logs

# ---- WebSocket handler ----

async def ws_handler(websocket, path=None):
    """Handle WebSocket connections for terminal attach."""
    # Extract session ID from path: /api/sessions/:id/attach
    ws_path = websocket.path if hasattr(websocket, 'path') else (path or '')
    parts = ws_path.strip('/').split('/')
    if len(parts) < 4 or parts[3] != 'attach':
        await websocket.close(1008, 'Invalid path')
        return

    sid = parts[2]
    session = sessions.get(sid)
    if not session:
        await websocket.close(1008, f'Session not found: {sid}')
        return

    if session.state != 'running':
        await websocket.close(1008, f'Session {sid} is {session.state}')
        return

    # Attach
    session.ws_clients.add(websocket)
    session.events.append({'type': 'attached', 'time': time.time()})
    print(f'[ws] attached to {sid}', file=sys.stderr)

    try:
        async for message in websocket:
            msg = json.loads(message)
            if msg.get('type') == 'stdin':
                session.send_input(msg.get('data', ''))
    except websockets.exceptions.ConnectionClosed:
        pass
    finally:
        session.ws_clients.discard(websocket)
        session.events.append({'type': 'detached', 'time': time.time()})
        print(f'[ws] detached from {sid}', file=sys.stderr)

# ---- Main ----

loop = None

def run_http(port):
    server = http.server.HTTPServer(('', port), APIHandler)
    print(f'HTTP server on http://localhost:{port}', file=sys.stderr)
    server.serve_forever()

async def main():
    global loop
    loop = asyncio.get_event_loop()

    # Start HTTP server in a thread
    http_thread = threading.Thread(target=run_http, args=(PORT,), daemon=True)
    http_thread.start()

    if HAS_WS:
        ws_port = PORT + 1
        async with websockets.server.serve(ws_handler, '', ws_port):
            print(f'WebSocket server on ws://localhost:{ws_port}', file=sys.stderr)
            print(f'Attach: ws://localhost:{ws_port}/api/sessions/<id>/attach', file=sys.stderr)
            await asyncio.Future()  # run forever
    else:
        print('WebSocket not available (pip install websockets)', file=sys.stderr)
        print('Running HTTP only', file=sys.stderr)
        await asyncio.Future()

if __name__ == '__main__':
    print(f'WasmMachine Control Server', file=sys.stderr)
    print(f'Demo dir: {DEMO_DIR}', file=sys.stderr)
    try:
        asyncio.run(main())
    except KeyboardInterrupt:
        print('\nShutting down...', file=sys.stderr)
        for s in sessions.values():
            s.terminate()
