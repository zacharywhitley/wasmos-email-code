// Serves the counter demo AND hosts a tiny SSE relay used by
// `bridgeSessionAcrossTabs` to fan user commands between browser
// tabs (or Playwright contexts, or genuinely different browsers on
// the same machine). Port 5189.
//
// SSE relay protocol (see @wasmos/sdk/cross-tab.ts for the client):
//   POST /_wasmos/cross-tab?key=X&origin=Y   JSON body: {origin, cmd}
//   GET  /_wasmos/cross-tab?key=X&origin=Y   SSE stream of `{origin, cmd}`
//
// The relay keeps an in-process map of `{key -> Set<{origin, res}>}`.
// A POST fans its body out to every other origin's SSE stream on
// the same key. Same-origin echoes are dropped server-side (the
// client also drops them as belt-and-braces).
//
// This is dev-server infrastructure — production capsules replace
// the relay with the actual out-of-tab capsule (SharedWorker,
// service, Continuity backend). The relay is intentionally trivial
// so that the Phase-1 wire extension is easy to reason about.

import { defineConfig } from "vite";
import { copyFileSync, mkdirSync, readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");
const COUNTER_WASM = resolve(REPO_ROOT, "target", "wasm32-unknown-unknown", "release", "counter.component.wasm");
const RUNTIME_GUEST_WASM = resolve(REPO_ROOT, "..", "wit-js-bindgen", "examples", "wasmos-browser", "runtime-guest", "wasmcm_runtime_guest.wasm");

function serveWasm() {
    return {
        name: "wasmos-multi-tab-example-wasm",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                if (req.url && req.url.startsWith("/runtime-guest.wasm")) return sendWasm(res, RUNTIME_GUEST_WASM);
                if (req.url && req.url.startsWith("/components/counter.component.wasm")) return sendWasm(res, COUNTER_WASM);
                return next();
            });
        },
        closeBundle() {
            if (!existsSync(COUNTER_WASM)) throw new Error(`counter wasm not found at ${COUNTER_WASM}; run 'just build-counter' first`);
            const outDir = resolve(HERE, "dist");
            mkdirSync(resolve(outDir, "components"), { recursive: true });
            copyFileSync(RUNTIME_GUEST_WASM, resolve(outDir, "runtime-guest.wasm"));
            copyFileSync(COUNTER_WASM, resolve(outDir, "components", "counter.component.wasm"));
        },
    };
}

function crossTabRelay() {
    // key -> Set of listeners. Listener = { origin, res }.
    const rooms = new Map();

    return {
        name: "wasmos-multi-tab-cross-tab-relay",
        configureServer(server) {
            server.middlewares.use("/_wasmos/cross-tab", (req, res, next) => {
                // The mount path strips the prefix; req.url now
                // starts with the query string (or '/').
                const raw = req.url || "/";
                const query = raw.includes("?") ? raw.slice(raw.indexOf("?")) : "";
                const params = new URLSearchParams(query);
                const key = params.get("key");
                const origin = params.get("origin");
                if (!key || !origin) {
                    res.statusCode = 400;
                    res.setHeader("content-type", "text/plain");
                    res.end("missing key or origin");
                    return;
                }
                if (req.method === "GET") return openSseStream(res, req, rooms, key, origin);
                if (req.method === "POST") return acceptFanout(req, res, rooms, key, origin);
                res.statusCode = 405;
                res.end("method not allowed");
                return;
            });
            // Diagnostic: room sizes. Useful when a spec fails and
            // you want to see whether the relay knew about the
            // peer that never showed up. Also serves as a
            // health-check the spec waits on before clicking.
            server.middlewares.use("/_wasmos/cross-tab-stats", (_req, res) => {
                const stats = {};
                for (const [k, set] of rooms.entries()) {
                    stats[k] = set.size;
                }
                res.setHeader("content-type", "application/json");
                res.end(JSON.stringify(stats));
            });
        },
    };
}

function openSseStream(res, req, rooms, key, origin) {
    res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-cache, no-store",
        connection: "keep-alive",
        // Disable proxy buffering (Vite doesn't proxy in dev, but
        // some setups do; harmless when unused).
        "x-accel-buffering": "no",
    });
    // Initial comment flushes headers so the client's readyState
    // transitions to OPEN promptly. Some browsers keep the request
    // in "connecting" until the first byte lands.
    res.write(":ok\n\n");
    let set = rooms.get(key);
    if (!set) {
        set = new Set();
        rooms.set(key, set);
    }
    const entry = { origin, res };
    set.add(entry);
    const cleanup = () => {
        set.delete(entry);
        if (set.size === 0) rooms.delete(key);
    };
    req.on("close", cleanup);
    req.on("aborted", cleanup);
    res.on("close", cleanup);
    // Keepalive: send an SSE comment every 20s so intermediaries
    // don't drop the connection. Only relevant for very long-lived
    // demos; harmless otherwise.
    const keepalive = setInterval(() => {
        try { res.write(":keep\n\n"); } catch { /* peer gone */ }
    }, 20_000);
    req.on("close", () => clearInterval(keepalive));
}

function acceptFanout(req, res, rooms, key, origin) {
    let body = "";
    req.setEncoding("utf8");
    req.on("data", (chunk) => { body += chunk; });
    req.on("end", () => {
        const set = rooms.get(key);
        if (set && set.size > 0) {
            const payload = `data: ${body.replace(/\r?\n/g, " ")}\n\n`;
            for (const listener of set) {
                if (listener.origin === origin) continue;
                try { listener.res.write(payload); } catch { /* peer gone */ }
            }
        }
        res.statusCode = 204;
        res.end();
    });
    req.on("error", () => {
        try {
            res.statusCode = 500;
            res.end();
        } catch { /* peer gone */ }
    });
}

function sendWasm(res, path) {
    try {
        const bytes = readFileSync(path);
        res.setHeader("Content-Type", "application/wasm");
        res.setHeader("Cache-Control", "no-store");
        res.end(bytes);
    } catch (err) {
        res.statusCode = 500;
        res.setHeader("Content-Type", "text/plain");
        res.end(`failed: ${err && err.message ? err.message : err}`);
    }
}

export default defineConfig({
    root: HERE,
    plugins: [serveWasm(), crossTabRelay()],
    server: {
        port: 5189,
        strictPort: true,
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: { allow: [REPO_ROOT, resolve(REPO_ROOT, "..", "wit-js-bindgen")] },
    },
    build: { target: "esnext", outDir: "dist", emptyOutDir: true },
    optimizeDeps: {
        exclude: [
            "@tegmentum/wasmos-browser",
            "@wasmos/sdk",
            "@wasmos/dom-patcher",
            "@wasmos/elena",
            "@wasmos/protocol",
        ],
    },
});
