// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Tiny static file server for m18-bundlers-e2e.sh. Serves a single
// directory over HTTP with the small set of MIME types the bundler
// examples produce.
//
// Usage:
//   node m18-static-server.mjs <docroot> <port>

import * as http from 'node:http';
import * as fs from 'node:fs';
import * as path from 'node:path';

const [, , DOCROOT, PORT_STR] = process.argv;
if (!DOCROOT || !PORT_STR) {
    console.error('usage: m18-static-server.mjs <docroot> <port>');
    process.exit(2);
}
const DOCROOT_ABS = path.resolve(DOCROOT);
const PORT = parseInt(PORT_STR, 10);

function mimeOf(ext) {
    switch (ext) {
        case '.html': return 'text/html; charset=utf-8';
        case '.js':
        case '.mjs': return 'application/javascript; charset=utf-8';
        case '.wasm': return 'application/wasm';
        case '.json': return 'application/json; charset=utf-8';
        case '.map': return 'application/json; charset=utf-8';
        case '.css': return 'text/css; charset=utf-8';
        default: return 'application/octet-stream';
    }
}

const server = http.createServer((req, res) => {
    if (req.method !== 'GET' && req.method !== 'HEAD') {
        res.writeHead(405).end();
        return;
    }
    const urlPath = new URL(req.url, 'http://x').pathname;
    let rel = urlPath === '/' ? 'index.html' : urlPath.slice(1);
    const abs = path.resolve(DOCROOT_ABS, rel);
    if (!abs.startsWith(DOCROOT_ABS)) {
        res.writeHead(403).end();
        return;
    }
    fs.readFile(abs, (err, data) => {
        if (err) {
            res.writeHead(404).end(`not found: ${urlPath}`);
            return;
        }
        res.writeHead(200, { 'content-type': mimeOf(path.extname(abs)) }).end(data);
    });
});

server.listen(PORT, '127.0.0.1', () => {
    console.log(`[m18-static-server] docroot=${DOCROOT_ABS} port=${PORT}`);
});
