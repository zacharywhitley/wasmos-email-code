// Vite config for cognition-web-vela — mirrors
// wasmos/vela-wasm/examples/counter's shape with two extensions:
//
// 1. Multi-page routing.  The Vela demo has one entry point per
//    panel (mirroring the React demo's one-panel-per-tab layout).
//    Each entry ships as its own HTML + main.mjs pair; index.html
//    is a landing page linking to each panel.
//
// 2. Reuses cognition/web/src/adopt/* + web/src/runtime/* + the
//    staged /runtime/*.wasm artifacts.  The ML orchestration
//    (model loading via xet, ggml-webgpu shim invocations, ORT
//    routing) is framework-neutral — pulling it in via alias
//    avoids duplicating the ~5k LOC of adopt-lane wiring.

import { defineConfig } from "vite";
import { readFileSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..");
const WASMOS_ROOT = resolve(REPO_ROOT, "..", "wasmos");

// The runtime-guest wasmcm binary lives inside wasmos and gets
// vendored into the React demo at web/public/runtime/. Reuse
// that copy so both demos boot from the same artifact.
const RUNTIME_GUEST_WASM = resolve(
    REPO_ROOT,
    "web",
    "public",
    "runtime",
    "wasmcm_runtime_guest.wasm",
);

// Wasm components produced by scripts/build-components.sh.
const COMPONENTS_DIR = resolve(HERE, "target", "components");

function sendWasm(res, path) {
    try {
        const bytes = readFileSync(path);
        res.setHeader("Content-Type", "application/wasm");
        res.setHeader("Cache-Control", "no-store");
        res.end(bytes);
    } catch (err) {
        res.statusCode = 404;
        res.setHeader("Content-Type", "text/plain");
        res.end(
            `web-vela: ${path} not found — run 'npm run build:components' first (${err && err.message ? err.message : err})`,
        );
    }
}

// Middleware plugin — serves /runtime-guest.wasm from the React
// demo's staged copy and /components/<name>.component.wasm from
// this package's target/components/.
function serveVelaWasm() {
    return {
        name: "cognition-web-vela-wasm",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                if (!req.url) return next();
                if (req.url === "/runtime-guest.wasm") {
                    return sendWasm(res, RUNTIME_GUEST_WASM);
                }
                const m = req.url.match(/^\/components\/([\w.-]+\.component\.wasm)$/);
                if (m) {
                    return sendWasm(res, resolve(COMPONENTS_DIR, m[1]));
                }
                // Reuse the React demo's public tree — the vela
                // demo does not restage models, runtime wasms, or
                // adopt-lane .js glue. Anything under /runtime/,
                // /adopt/, /decision/, /models/, or a top-level
                // `.wasm` served by the React demo is proxied
                // through to that public/ folder.
                //
                // Also catch `/@fs/runtime/...` — code in
                // cognition-model-store.js builds URLs via
                // `new URL('/runtime/cognition_web.js', import.meta.url)`;
                // when import.meta.url resolves under Vite's `/@fs/`
                // prefix, the constructed URL can land at
                // `/@fs/runtime/...` instead of `/runtime/...` and Vite's
                // SPA fallback then returns index.html.  Handle the
                // rewrite here.
                const publicMatch = req.url.match(/^(?:\/@fs)?(\/(?:runtime|adopt|decision|models|espeak-ng-data)\/[^?]+|\/[^/?]+\.(?:wasm|xyflow\.json))(?:\?.*)?$/);
                if (publicMatch) {
                    const rel = publicMatch[1];
                    const src = resolve(REPO_ROOT, "web", "public", rel.replace(/^\//, ""));
                    try {
                        const st = statSync(src);
                        if (st.isFile()) {
                            const bytes = readFileSync(src);
                            const mime = rel.endsWith(".wasm")
                                ? "application/wasm"
                                : rel.endsWith(".js") || rel.endsWith(".mjs")
                                    ? "text/javascript"
                                    : rel.endsWith(".json")
                                        ? "application/json"
                                        : "application/octet-stream";
                            res.setHeader("Content-Type", mime);
                            res.setHeader("Cache-Control", "no-store");
                            return res.end(bytes);
                        }
                    } catch { /* fall through to Vite */ }
                }
                return next();
            });
        },
    };
}

export default defineConfig({
    root: HERE,
    plugins: [serveVelaWasm()],
    resolve: {
        // Alias into the React demo's adopt-lane + runtime helpers.
        // These modules are framework-agnostic (WasmosBrowserInvoker,
        // shim invocations, model fetching) — vela consumes them the
        // same way React does.
        alias: {
            "@cognition/adopt": resolve(REPO_ROOT, "web", "src", "adopt"),
            "@cognition/runtime": resolve(REPO_ROOT, "web", "src", "runtime"),
            "@cognition/decision": resolve(REPO_ROOT, "web", "src", "decision"),
        },
    },
    server: {
        port: 5273,
        strictPort: true,
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: {
            allow: [REPO_ROOT, WASMOS_ROOT],
        },
    },
    build: {
        target: "esnext",
        outDir: "dist",
        emptyOutDir: true,
        rollupOptions: {
            input: {
                index: resolve(HERE, "index.html"),
                decision: resolve(HERE, "decision.html"),
                vlm: resolve(HERE, "vlm.html"),
                "llama-webgpu": resolve(HERE, "llama-webgpu.html"),
                speech: resolve(HERE, "speech.html"),
                embed: resolve(HERE, "embed.html"),
                "embed-e5": resolve(HERE, "embed-e5.html"),
                gliner: resolve(HERE, "gliner.html"),
                opencv: resolve(HERE, "opencv.html"),
                "pipeline-graph": resolve(HERE, "pipeline-graph.html"),
                "flow-editor": resolve(HERE, "flow-editor.html"),
                detect: resolve(HERE, "detect.html"),
                segment: resolve(HERE, "segment.html"),
                ocr: resolve(HERE, "ocr.html"),
                classify: resolve(HERE, "classify.html"),
                "gliner-wit": resolve(HERE, "gliner-wit.html"),
                "embed-minilm-wit": resolve(HERE, "embed-minilm-wit.html"),
                "embed-e5-wit": resolve(HERE, "embed-e5-wit.html"),
                "embed-nomic-wit": resolve(HERE, "embed-nomic-wit.html"),
                "classify-wit": resolve(HERE, "classify-wit.html"),
                "speech-wit": resolve(HERE, "speech-wit.html"),
                shell: resolve(HERE, "shell.html"),
            },
        },
    },
    optimizeDeps: {
        exclude: [
            // onnxruntime-web resolves its own wasm assets relative to its
            // module URL — excluding it from pre-bundling keeps that
            // sibling-fetch working (React demo does the same).
            "onnxruntime-web",
            "onnxruntime-web/wasm",
            "onnxruntime-web/webgpu",
            "@tegmentum/wasmos-browser",
            "@wasmos/sdk",
            "@wasmos/dom-patcher",
            "@wasmos/protocol",
            "@wasmos/elena",
            "@wasmos/codec",
            // file: deps symlinked into web/'s runtime modules —
            // vite's pre-bundler can't follow the symlink from
            // the sibling path, so skip pre-bundling.
            "@wasmos/browser-primitives",
        ],
        include: ["dagre", "@xyflow/vela", "@xyflow/system"],
    },
});
