#!/usr/bin/env python3
"""Simple TCP echo server for S4.1 projection proof."""
import socket
import sys
import threading

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 7777

def handle(conn, addr):
    try:
        while True:
            data = conn.recv(4096)
            if not data:
                break
            # Echo back with a prefix so we can verify it's not loopback
            conn.sendall(b"ECHO:" + data)
    except Exception:
        pass
    finally:
        conn.close()

srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(('0.0.0.0', PORT))
srv.listen(5)
print(f"Echo server listening on :{PORT}", file=sys.stderr)

while True:
    conn, addr = srv.accept()
    threading.Thread(target=handle, args=(conn, addr), daemon=True).start()
