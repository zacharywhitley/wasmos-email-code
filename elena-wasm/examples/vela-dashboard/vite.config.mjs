// Vite config for the vela-dashboard example.
//
// The dashboard boots `@wasmos/dataset-ducklink` which lazy-loads
// the wasm-cm runtime-guest driver (`@tegmentum/wasmos-browser`)
// + emitted runtime-guest bindings + the WASI byte-frame provider
// bridge (`@wasmos/runtime-guest-bridge`), then fetches the
// DuckLink core wasip2 component (`ducklink_core.wasm`) from
// `public/`. Vite ends up serving:
//
//   1. The shell + panels + <vela-chart> runtime — the "index" chunk.
//   2. The dataset-ducklink adapter — a code-split chunk (dynamic
//      `import()` from `main.mjs`).
//   3. The runtime-guest interpreter wasm
//      (`@tegmentum/wasmos-browser/runtime-guest.wasm`) —
//      dynamically imported by the adapter on first
//      `createDuckLinkDataset` call.
//   4. `public/ducklink_core.wasm` — 43 MB wasip2 component; the
//      build script (`scripts/build-dashboard.mjs`) copies this
//      from a sibling `~/git/ducklink` checkout at build time.
//
// `@duckdb/duckdb-wasm` remains excluded so the sibling
// `@wasmos/dataset-duckdb-wasm` provider (kept as the
// shorter-path fallback per its README's "Comparison" section)
// can boot when a caller opts into that path instead.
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
            // Allow serving files from the whole repo — the
            // runtime-guest interpreter wasm ships under
            // `@tegmentum/wasmos-browser`'s file: link, which sits
            // outside `node_modules` when resolved through pnpm.
            strict: false,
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
        // `@duckdb/duckdb-wasm` excluded so the sibling
        // `@wasmos/dataset-duckdb-wasm` provider (kept as the
        // shorter-path fallback per its README's "Comparison"
        // section) can boot when a caller opts into that path
        // instead — its `duckdb-browser-*.worker.js` + `duckdb-*.wasm`
        // assets resolve at the pnpm-linked `node_modules` path
        // duckdb-wasm itself uses internally.
        //
        // `@tegmentum/wasmos-browser` excluded so its
        // `runtime-guest.wasm?url` subpath — resolved via the
        // native Vite `?url` suffix — is not pre-bundled into a
        // JS blob (esbuild has no notion of the `?url` query, so
        // pre-bundling would strip the URL semantics).
        exclude: [
            "@wasmos/visualization",
            "@duckdb/duckdb-wasm",
            "@tegmentum/wasmos-browser",
        ],
    },
    // Vite needs to know the `.wasm` files (the DuckLink core
    // component in `public/`, the runtime-guest interpreter wasm
    // shipped via `@tegmentum/wasmos-browser`, and the sibling
    // duckdb-wasm's assets) are copied verbatim rather than
    // transformed. The runtime `fetch`es them by URL.
    assetsInclude: ["**/*.wasm"],
    worker: {
        // duckdb-wasm ships its Workers as ES modules; the default
        // "iife" worker format Vite emits would strip the imports
        // duckdb-wasm's worker relies on.
        format: "es",
    },
});
