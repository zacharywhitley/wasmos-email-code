// Vite config for the vela-dashboard example.
//
// The dashboard boots `@wasmos/dataset-duckdb-wasm` which lazy-loads
// `@duckdb/duckdb-wasm` — a ~2-4 MB wasm chunk hosted inside a
// dedicated Worker. Vite ends up serving:
//
//   1. The shell + panels + <vela-chart> runtime — the "index" chunk.
//   2. The duckdb-wasm entry (`duckdb-browser.mjs`) as a dynamic
//      import (lazy) — a code-split chunk.
//   3. The DuckDB Worker script (`duckdb-browser-eh.worker.js`) —
//      fetched by the Worker constructor at first-boot.
//   4. The DuckDB wasm module (`duckdb-eh.wasm`) — fetched by the
//      worker.
//
// Vite handles (1)+(2) via code-splitting automatically. For (3)+(4)
// we exclude `@duckdb/duckdb-wasm` from `optimizeDeps` so the
// Worker + wasm URLs (which duckdb-wasm computes from its own
// package location) resolve unchanged against the pnpm-linked
// `node_modules` copy — pre-bundling would collapse the paths into
// vite's `deps/` layout and break the sibling-file lookup.
//
// Pure client-side otherwise — no backend, no server-side WasmOS.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

// ---------------------------------------------------------------------------
// SSR middleware — intercepts GET / and GET /engineering-metrics and
// returns the pre-rendered shell with panels' first-frame HTML +
// hydration payload injected. Closes success criterion #2 of the
// Phase-3 dashboard plan doc.
//
// The SSR entry lives at `src/ssr.mjs`; a caller can also invoke it
// standalone (`node src/ssr.mjs > dist/prerendered.html`) for the
// alternative static-file path documented in the README.
//
// Dynamic import — the SSR entry pulls the mock provider + seed
// JSONs at import time; deferring keeps the Vite config load-fast
// and lets the middleware boot without paying that cost if no SSR
// request ever arrives (e.g. `pnpm build` doesn't SSR at build time).
// ---------------------------------------------------------------------------
function dashboardSsrMiddleware() {
    let ssrModulePromise = null;
    async function getSsr() {
        if (!ssrModulePromise) {
            ssrModulePromise = import("./src/ssr.mjs");
        }
        return ssrModulePromise;
    }
    return {
        name: "vela-dashboard-ssr",
        configureServer(server) {
            server.middlewares.use(async (req, res, next) => {
                if (req.method !== "GET") return next();
                const url = (req.url || "/").split("?")[0];
                if (url !== "/" && url !== "/engineering-metrics") return next();
                // Skip the SSR path for Vite's dev-server internals (HMR
                // websocket upgrade, @vite/client, node_modules asset
                // requests) — those never match /engineering-metrics
                // anyway, but the accept-header guard protects `/` from
                // being SSR'd for a fetch() request expecting JSON.
                const accept = req.headers.accept ?? "";
                if (accept && !accept.includes("text/html") && !accept.includes("*/*")) {
                    return next();
                }
                try {
                    const ssr = await getSsr();
                    const html = await ssr.renderFullPage();
                    // Let Vite's HTML transforms run — hot module
                    // reloading, /@vite/client injection, etc.
                    const transformed = await server.transformIndexHtml(url, html);
                    res.setHeader("Content-Type", "text/html; charset=utf-8");
                    res.setHeader("Cache-Control", "no-store");
                    res.statusCode = 200;
                    res.end(transformed);
                } catch (err) {
                    const msg = err && err.stack ? err.stack : String(err);
                    res.statusCode = 500;
                    res.setHeader("Content-Type", "text/plain; charset=utf-8");
                    res.end(`vela-dashboard SSR failed:\n${msg}`);
                }
            });
        },
    };
}

export default defineConfig({
    root: HERE,
    plugins: [dashboardSsrMiddleware()],
    server: {
        port: 5312,
        strictPort: true,
        fs: {
            allow: [REPO_ROOT],
        },
    },
    build: {
        target: "esnext",
        outDir: "dist",
        emptyOutDir: false,
    },
    optimizeDeps: {
        // Same rationale as the sibling vela-chart example: keep
        // the pre-bundled surface out of `@wasmos/visualization` so
        // the <vela-chart> element's own module graph loads through
        // pnpm's workspace-linked node_modules unchanged.
        //
        // `@duckdb/duckdb-wasm` is excluded so its sibling
        // `duckdb-browser-*.worker.js` + `duckdb-*.wasm` assets
        // resolve at the pnpm-linked `node_modules` path duckdb-wasm
        // itself uses internally — pre-bundling would collapse the
        // module into vite's `deps/` layout and break those lookups.
        exclude: ["@wasmos/visualization", "@duckdb/duckdb-wasm"],
    },
    // Vite needs to know the duckdb-wasm `.wasm` files are assets
    // that should be copied verbatim rather than transformed. The
    // duckdb-wasm boot path fetches them by URL at runtime.
    assetsInclude: ["**/*.wasm"],
    worker: {
        // duckdb-wasm ships its Workers as ES modules; the default
        // "iife" worker format Vite emits would strip the imports
        // duckdb-wasm's worker relies on.
        format: "es",
    },
});
