#!/usr/bin/env python3
"""HTTP server with COOP/COEP headers for SharedArrayBuffer support."""

import http.server
import sys
import os

class CORSHandler(http.server.SimpleHTTPRequestHandler):
    def end_headers(self):
        self.send_header('Cross-Origin-Opener-Policy', 'same-origin')
        self.send_header('Cross-Origin-Embedder-Policy', 'require-corp')
        self.send_header('Cross-Origin-Resource-Policy', 'cross-origin')
        super().end_headers()

port = int(sys.argv[1]) if len(sys.argv) > 1 else 8080
print(f"Serving on http://localhost:{port} (with COOP/COEP for SharedArrayBuffer)")
http.server.HTTPServer(('', port), CORSHandler).serve_forever()
