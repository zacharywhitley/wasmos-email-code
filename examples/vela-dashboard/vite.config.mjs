// Vite config for the vela-dashboard example.
//
// The dashboard boots `@wasmos/dataset-ducklink` which lazy-loads
// `@tegmentum/wasi-polyfill` and fetches the DuckLink core wasip2
// component (`ducklink_core.wasm`) from `public/`. Vite ends up
// serving:
//
//   1. The shell + panels + <vela-chart> runtime — the "index" chunk.
//   2. The dataset-ducklink adapter — a code-split chunk (dynamic
//      `import()` from `main.mjs`).
//   3. `@tegmentum/wasi-polyfill` — dynamically imported by the
//      adapter on first `createDuckLinkDataset` call.
//   4. `public/ducklink_core.wasm` — 43 MB wasip2 component; the
//      build script (`scripts/build-dashboard.mjs`) copies this
//      from a sibling `~/git/ducklink` checkout at build time.
//
// `optimizeDeps.exclude` for `@tegmentum/wasi-polyfill` mirrors the
// DuckLink web demo's `vite.config.js`: jco's generated bindgen
// (transitively pulled by wasi-polyfill's RuntimeBindgen) has a
// runtime-only `const offset = …; offset = …` reassignment that
// vite's esbuild pre-bundler rejects statically. Serving it as
// native ESM is fine — that branch isn't hit — so the module must
// skip dep pre-bundling.
//
// `@duckdb/duckdb-wasm` also excluded for the sibling
// `@wasmos/dataset-duckdb-wasm` provider, kept installable as a
// fallback path per its README's "Comparison" section.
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
            // `fs.strict: false` matches DuckLink's own vite.config.js —
            // jco loads its own `.core.wasm` helpers from the linked
            // wasi-polyfill checkout, which sits outside the project
            // root under pnpm's `.pnpm/` symlink farm.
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
        // `@tegmentum/wasi-polyfill` excluded — jco's generated
        // bindgen (transitively pulled by RuntimeBindgen) has a
        // runtime-only `const offset = …; offset = …` reassignment
        // that esbuild's pre-bundler rejects statically. Serving it
        // as native ESM is fine (that branch isn't hit at runtime).
        // Mirrors the DuckLink web demo's `vite.config.js`.
        //
        // `@duckdb/duckdb-wasm` also excluded so the sibling
        // `@wasmos/dataset-duckdb-wasm` provider (kept as the
        // shorter-path fallback per its README's "Comparison"
        // section) can boot when a caller opts into that path
        // instead — its `duckdb-browser-*.worker.js` + `duckdb-*.wasm`
        // assets resolve at the pnpm-linked `node_modules` path
        // duckdb-wasm itself uses internally.
        exclude: [
            "@wasmos/visualization",
            "@tegmentum/wasi-polyfill",
            "@bytecodealliance/jco",
            "@duckdb/duckdb-wasm",
        ],
        // Force Vite to know about jco's `./component` subpath +
        // its `js-component-bindgen-component.js` vendor helper up
        // front — wasi-polyfill's `RuntimeBindgen` dynamically
        // `import()`s these at runtime, and Vite in dev only
        // resolves-on-demand for entries it has seen in the module
        // graph. Excluding them from pre-bundling (above) and also
        // listing them here as `include` gives Vite the URL alias
        // resolution WITHOUT pre-bundling the module content.
        include: [
            "@bytecodealliance/jco",
        ],
    },
    // Vite needs to know the `.wasm` files (both the DuckLink core
    // component in `public/` and the sibling duckdb-wasm's assets)
    // are copied verbatim rather than transformed. The runtime
    // `fetch`es them by URL.
    assetsInclude: ["**/*.wasm"],
    worker: {
        // duckdb-wasm ships its Workers as ES modules; the default
        // "iife" worker format Vite emits would strip the imports
        // duckdb-wasm's worker relies on.
        format: "es",
    },
});
