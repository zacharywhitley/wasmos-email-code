// Vite config for the Phase 3 form-workspace example (port 5192).
//
// The dev server has to serve two wasm blobs that live outside this
// directory — same pattern as the counter and task-list examples —
// plus wrap the mount HTML with the <label>s and boilerplate that
// the capsule-rendered form doesn't emit (labels don't have to be in
// the projection, but they belong to the page's visual contract).

import { defineConfig } from "vite";
import { copyFileSync, mkdirSync, readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");
const FORM_WASM = resolve(
    REPO_ROOT,
    "target",
    "wasm32-unknown-unknown",
    "release",
    "form-workspace.component.wasm",
);
const RUNTIME_GUEST_WASM = resolve(
    REPO_ROOT,
    "..",
    "wit-js-bindgen",
    "examples",
    "wasmos-browser",
    "runtime-guest",
    "wasmcm_runtime_guest.wasm",
);

function serveWasm() {
    return {
        name: "wasmos-form-workspace-example-wasm",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                if (req.url === "/runtime-guest.wasm") {
                    return sendWasm(res, RUNTIME_GUEST_WASM);
                }
                if (
                    req.url ===
                    "/components/form-workspace.component.wasm"
                ) {
                    return sendWasm(res, FORM_WASM);
                }
                return next();
            });
        },
        closeBundle() {
            if (!existsSync(FORM_WASM)) {
                throw new Error(
                    `wasmos-form-workspace-example: component wasm not found at ${FORM_WASM}; run 'just build-form-workspace' first`,
                );
            }
            const outDir = resolve(HERE, "dist");
            mkdirSync(resolve(outDir, "components"), { recursive: true });
            copyFileSync(
                RUNTIME_GUEST_WASM,
                resolve(outDir, "runtime-guest.wasm"),
            );
            copyFileSync(
                FORM_WASM,
                resolve(outDir, "components", "form-workspace.component.wasm"),
            );
        },
    };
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
        res.end(
            `wasmos-form-workspace-example: failed to read ${path}: ${
                err && err.message ? err.message : err
            }`,
        );
    }
}

export default defineConfig({
    root: HERE,
    plugins: [serveWasm()],
    server: {
        port: 5192,
        strictPort: true,
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: {
            allow: [REPO_ROOT, resolve(REPO_ROOT, "..", "wit-js-bindgen")],
        },
    },
    build: {
        target: "esnext",
        outDir: "dist",
        emptyOutDir: true,
    },
    optimizeDeps: {
        exclude: [
            "@tegmentum/wasmos-browser",
            "@vela/components-core",
            "@vela/theme-dark",
            "@vela/theme-high-contrast",
            "@vela/theme-light",
            "@wasmos/dom-patcher",
            "@wasmos/elena",
            "@wasmos/protocol",
            "@wasmos/sdk",
            "@wasmos/styling",
            "@wasmos/styling-css",
        ],
    },
});
