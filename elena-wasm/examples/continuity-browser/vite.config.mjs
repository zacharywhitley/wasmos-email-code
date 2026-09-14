// Vite config for the continuity-browser example (ladder step 3).
//
// This example does NOT boot the runtime-guest. It loads a
// wasm-bindgen shim built by `wasm-pack build` in the sibling
// wasm-continuity checkout — see
// `crates/wasm-continuity-example-counter-wasm/` — and drives
// `Substrate::restore` + `Counter::hydrate` against a pre-computed
// `ContinuityEnvelope` (JSON) shipped as a fixture next to this file.
//
// Layout served by the dev server:
//   /pkg/wasm_continuity_example_counter_wasm.js
//   /pkg/wasm_continuity_example_counter_wasm_bg.wasm
//     — copied on the fly out of the wasm-continuity checkout's
//       `crates/wasm-continuity-example-counter-wasm/pkg/` directory,
//       which is populated by `just build-continuity-restore-wasm`.
//   /fixtures/counter-envelope.json
//     — a canonical envelope committed alongside this example. The
//       fixture was generated once by
//       `cross_process_freeze -- <path> 7` and is byte-for-byte the
//       same input `cross_process_restore` consumes on the native
//       lane, so the browser side is proving it can decode the exact
//       envelope shape another substrate emitted.
//
// The wasm-continuity checkout is resolved through the same
// `WASM_CONTINUITY_DIR` env var the run-demo.sh script uses, defaulting
// to `~/git/wasm-continuity`.

import { defineConfig } from "vite";
import { readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { homedir } from "node:os";

const HERE = dirname(fileURLToPath(import.meta.url));
const WASM_CONTINUITY_DIR =
    process.env["WASM_CONTINUITY_DIR"] ||
    resolve(homedir(), "git", "wasm-continuity");
const PKG_DIR = resolve(
    WASM_CONTINUITY_DIR,
    "crates",
    "wasm-continuity-example-counter-wasm",
    "pkg",
);
const PKG_JS = resolve(PKG_DIR, "wasm_continuity_example_counter_wasm.js");
const PKG_WASM = resolve(
    PKG_DIR,
    "wasm_continuity_example_counter_wasm_bg.wasm",
);
const FIXTURE = resolve(HERE, "fixtures", "counter-envelope.json");

function serveShim() {
    return {
        name: "wasmos-continuity-browser-shim",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                // Strip any query string so a Vite-appended `?import`
                // (or a browser cache-buster) still matches the
                // shim's canonical URL. Vite decorates dynamic
                // imports it can't statically resolve with `?import`
                // even when the target is a bare URL, so the
                // middleware has to accept both forms.
                const url = (req.url || "").split("?", 1)[0];
                if (url === "/pkg/wasm_continuity_example_counter_wasm.js") {
                    return sendFile(res, PKG_JS, "text/javascript");
                }
                if (
                    url === "/pkg/wasm_continuity_example_counter_wasm_bg.wasm"
                ) {
                    return sendFile(res, PKG_WASM, "application/wasm");
                }
                if (url === "/fixtures/counter-envelope.json") {
                    return sendFile(res, FIXTURE, "application/json");
                }
                return next();
            });
        },
    };
}

function sendFile(res, path, contentType) {
    try {
        if (!existsSync(path)) {
            res.statusCode = 404;
            res.setHeader("Content-Type", "text/plain");
            res.end(
                `wasmos-continuity-browser: ${path} not found. ` +
                    `Run 'just build-continuity-restore-wasm' first.`,
            );
            return;
        }
        const bytes = readFileSync(path);
        res.setHeader("Content-Type", contentType);
        res.setHeader("Cache-Control", "no-store");
        res.end(bytes);
    } catch (err) {
        res.statusCode = 500;
        res.setHeader("Content-Type", "text/plain");
        res.end(
            `wasmos-continuity-browser: failed to read ${path}: ${
                err && err.message ? err.message : err
            }`,
        );
    }
}

export default defineConfig({
    root: HERE,
    plugins: [serveShim()],
    server: {
        port: 5185,
        strictPort: true,
        // The restore shim doesn't need SharedArrayBuffer, but we
        // keep COOP/COEP on to match the other examples' headers so
        // Playwright's cross-example runs never see a surprise
        // difference.
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: {
            allow: [HERE, WASM_CONTINUITY_DIR],
        },
    },
    build: {
        target: "esnext",
        outDir: "dist",
        emptyOutDir: true,
    },
});
