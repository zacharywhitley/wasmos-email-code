// Vite config for the Path B form-recovery demo (port 5194).
//
// Path A vs Path B — see docs/continuity-demo.md:
//   * Path A (5185) — wasm-bindgen shim. One wasm blob, wasm-bindgen
//     boilerplate, no runtime-guest, no component. Ships as
//     examples/continuity-browser.
//   * Path B (this file, 5194) — componentised runtime-guest lane. Two
//     wasm blobs: the wasmcm runtime-guest core module (loader binds
//     `wasmos:host/transport` + `wasmos:host/embedder-callbacks` as JS
//     closures) plus the form-recovery Wasm Component (produced by
//     `cargo component build` in the sibling wasm-continuity checkout;
//     see `just build-form-recovery`). The runtime-guest parses the
//     component, instantiates it, and dispatches WIT calls via a raw
//     C-ABI driver; the browser side is `@tegmentum/wasmos-browser`'s
//     `bootComponentGuest` — no wasm-bindgen anywhere in the lane.
//
// Layout served by the dev server:
//   /runtime-guest.wasm
//     — wasmcm_runtime_guest.wasm from the sibling wit-js-bindgen
//       checkout (examples/wasmos-browser/runtime-guest/).
//   /components/form-recovery.component.wasm
//     — the form-recovery componentised guest, built by
//       `just build-form-recovery` which shells out to
//       `cargo component build --release` inside
//       wasm-continuity-example-form-recovery.
//
// Both sibling checkouts are resolved via env vars (same convention as
// examples/continuity-browser + the counter/task-list examples):
//   * WASM_CONTINUITY_DIR — defaults to ~/git/wasm-continuity
//   * WIT_JS_BINDGEN_DIR  — defaults to ~/git/wit-js-bindgen

import { defineConfig } from "vite";
import { copyFileSync, mkdirSync, readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { homedir } from "node:os";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

const WASM_CONTINUITY_DIR =
    process.env["WASM_CONTINUITY_DIR"] ||
    resolve(homedir(), "git", "wasm-continuity");
const WIT_JS_BINDGEN_DIR =
    process.env["WIT_JS_BINDGEN_DIR"] ||
    resolve(homedir(), "git", "wit-js-bindgen");

const FORM_RECOVERY_WASM = resolve(
    WASM_CONTINUITY_DIR,
    "target",
    "wasm32-unknown-unknown",
    "release",
    "wasm_continuity_example_form_recovery.wasm",
);
const RUNTIME_GUEST_WASM = resolve(
    WIT_JS_BINDGEN_DIR,
    "examples",
    "wasmos-browser",
    "runtime-guest",
    "wasmcm_runtime_guest.wasm",
);

function serveWasm() {
    return {
        name: "wasmos-form-recovery-b-wasm",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                const url = (req.url || "").split("?", 1)[0];
                if (url === "/runtime-guest.wasm") {
                    return sendWasm(res, RUNTIME_GUEST_WASM);
                }
                if (
                    url ===
                    "/components/form-recovery.component.wasm"
                ) {
                    return sendWasm(res, FORM_RECOVERY_WASM);
                }
                return next();
            });
        },
        closeBundle() {
            if (!existsSync(FORM_RECOVERY_WASM)) {
                throw new Error(
                    `wasmos-form-recovery-b: component wasm not found at ${FORM_RECOVERY_WASM}; run 'just build-form-recovery' first`,
                );
            }
            if (!existsSync(RUNTIME_GUEST_WASM)) {
                throw new Error(
                    `wasmos-form-recovery-b: runtime-guest wasm not found at ${RUNTIME_GUEST_WASM}; ensure ~/git/wit-js-bindgen is checked out`,
                );
            }
            const outDir = resolve(HERE, "dist");
            mkdirSync(resolve(outDir, "components"), { recursive: true });
            copyFileSync(
                RUNTIME_GUEST_WASM,
                resolve(outDir, "runtime-guest.wasm"),
            );
            copyFileSync(
                FORM_RECOVERY_WASM,
                resolve(
                    outDir,
                    "components",
                    "form-recovery.component.wasm",
                ),
            );
        },
    };
}

function sendWasm(res, path) {
    try {
        if (!existsSync(path)) {
            res.statusCode = 404;
            res.setHeader("Content-Type", "text/plain");
            res.end(
                `wasmos-form-recovery-b: ${path} not found. ` +
                    `Run 'just build-form-recovery' first.`,
            );
            return;
        }
        const bytes = readFileSync(path);
        res.setHeader("Content-Type", "application/wasm");
        res.setHeader("Cache-Control", "no-store");
        res.end(bytes);
    } catch (err) {
        res.statusCode = 500;
        res.setHeader("Content-Type", "text/plain");
        res.end(
            `wasmos-form-recovery-b: failed to read ${path}: ${
                err && err.message ? err.message : err
            }`,
        );
    }
}

export default defineConfig({
    root: HERE,
    plugins: [serveWasm()],
    server: {
        port: 5194,
        strictPort: true,
        // COOP/COEP kept on to match the other continuity-adjacent
        // examples so Playwright's cross-example runs never see a
        // surprise headers difference.
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: {
            allow: [
                HERE,
                REPO_ROOT,
                WASM_CONTINUITY_DIR,
                WIT_JS_BINDGEN_DIR,
            ],
        },
    },
    build: {
        target: "esnext",
        outDir: "dist",
        emptyOutDir: true,
    },
    optimizeDeps: {
        exclude: ["@tegmentum/wasmos-browser"],
    },
});
