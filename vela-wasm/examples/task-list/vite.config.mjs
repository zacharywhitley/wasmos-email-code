// Vite config for the Phase-2 task-list SSR example.
//
// Serves three things:
//
//   /runtime-guest.wasm         — the runtime-guest the browser boots
//                                 (same as the counter example).
//   /components/task-list.component.wasm
//                               — built by `just build-task-list`.
//   GET /                       — the shell HTML, with:
//                                 1. the SSR'd initial subtree
//                                    embedded as innerHTML of the
//                                    mount, and
//                                 2. the ResumeDescriptor embedded
//                                    as <script type="application/json"
//                                    id="wasmos-resume">.
//
// The SSR pipeline is invoked from a middleware that owns one
// `@wasmos/ssr` supervisor for the vite process lifetime. Per D-008
// §4 option (d), the supervisor spawns wasmos-ui-ssr-render-cli
// once and dispatches framed JSON over stdio for each request.
//
// The shell HTML is authored in-line here rather than pulled from
// index.html because the mount's initial HTML changes per request
// (per the SSR'd descriptor's instance-name). A production setup
// would use a templating layer; this example keeps the shape
// simple.

import { defineConfig } from "vite";
import { copyFileSync, mkdirSync, readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { createSsrRuntime } from "@wasmos/ssr";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");
const TASK_LIST_WASM = resolve(
    REPO_ROOT,
    "target",
    "wasm32-unknown-unknown",
    "release",
    "task-list.component.wasm",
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
const RENDER_CLI = resolve(
    REPO_ROOT,
    "target",
    "release",
    "wasmos-ui-ssr-render-cli",
);

let ssr = null;
function getSsr() {
    if (!ssr) {
        ssr = createSsrRuntime({
            binaryPath: RENDER_CLI,
            cwd: REPO_ROOT,
        });
    }
    return ssr;
}

function shellHtml(rendered, resumeDescriptor) {
    return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>WasmOS Task List — Phase 2 SSR example</title>
  <style>
    :root { color-scheme: light dark; font-family: system-ui, sans-serif; }
    body { max-width: 40rem; margin: 2rem auto; padding: 0 1rem; line-height: 1.5; }
    .task-list-widget { border: 1px solid currentColor; padding: 1rem; border-radius: 0.375rem; }
    .task-list { list-style: none; padding: 0; margin: 0; }
    .task { padding: 0.375rem 0; border-bottom: 1px solid rgba(128,128,128,0.2); }
    .task:last-child { border-bottom: 0; }
    .task.done { text-decoration: line-through; opacity: 0.6; }
    .controls { margin-top: 1rem; display: flex; gap: 0.5rem; flex-wrap: wrap; }
    input, button { font: inherit; padding: 0.4rem 0.75rem; }
    #status { margin-top: 1rem; font-family: ui-monospace, monospace; min-height: 1.2em; }
    dl { display: grid; grid-template-columns: max-content 1fr; gap: 0.25rem 1rem;
         font-family: ui-monospace, monospace; font-size: 0.875rem; }
    dt { color: gray; }
    dd { margin: 0; }
  </style>
</head>
<body data-ssr="true">
  <h1>WasmOS task-list — SSR + hydrate</h1>
  <p>The <code>#mount</code> below was rendered on the server via
     <code>wasmos-ui-ssr</code>. On page load, the browser
     <code>hydrate()</code>s it — no snapshot round-trip — and
     picks up patches from the same capsule instance.</p>

  <div id="mount" data-testid="mount">${rendered.html}</div>

  <form id="add-form" class="controls">
    <input id="add-input" type="text" placeholder="new task" required
           data-testid="add-input" />
    <button type="submit" data-testid="btn-add">Add</button>
  </form>

  <dl>
    <dt>view-id</dt><dd id="view-id" data-testid="view-id"></dd>
    <dt>version</dt><dd id="version" data-testid="version">${
        resumeDescriptor.view.version
    }</dd>
    <dt>instance</dt><dd id="instance-name" data-testid="instance-name">${
        resumeDescriptor.instanceName
    }</dd>
  </dl>

  <p id="status" data-testid="status">hydrating…</p>

  <script type="application/json" id="wasmos-resume">${escapeJsonForScript(
      JSON.stringify(resumeDescriptor),
  )}</script>

  <script type="module" src="/src/main.mjs"></script>
</body>
</html>`;
}

function escapeJsonForScript(json) {
    // Same treatment as the Rust `embed_resume_script` helper.
    return json.split("<").join("\\u003c");
}

function serveWasm(res, path) {
    try {
        const bytes = readFileSync(path);
        res.setHeader("Content-Type", "application/wasm");
        res.setHeader("Cache-Control", "no-store");
        res.end(bytes);
    } catch (err) {
        res.statusCode = 500;
        res.setHeader("Content-Type", "text/plain");
        res.end(
            `wasmos-task-list-example: failed to read ${path}: ${
                err && err.message ? err.message : err
            }`,
        );
    }
}

function tasklistSsr() {
    return {
        name: "wasmos-task-list-ssr",
        configureServer(server) {
            server.middlewares.use(async (req, res, next) => {
                if (req.url === "/runtime-guest.wasm") {
                    return serveWasm(res, RUNTIME_GUEST_WASM);
                }
                if (req.url === "/components/task-list.component.wasm") {
                    return serveWasm(res, TASK_LIST_WASM);
                }
                // SSR the shell for GET / (and only /).
                if (req.method === "GET" && (req.url === "/" || req.url === "/index.html")) {
                    try {
                        const rendered = await getSsr().renderToString({
                            component: TASK_LIST_WASM,
                            projection: "task-list",
                            parameters: [
                                { name: "initial", value: "buy milk,write blog,ship it" },
                            ],
                            instanceName: "task-list-demo",
                        });
                        res.setHeader("Content-Type", "text/html; charset=utf-8");
                        res.setHeader("Cache-Control", "no-store");
                        res.end(shellHtml(rendered, rendered.resumeDescriptor));
                        return;
                    } catch (err) {
                        res.statusCode = 500;
                        res.setHeader("Content-Type", "text/plain");
                        res.end(
                            `wasmos-task-list-example: SSR failed: ${
                                err && err.message ? err.message : err
                            }`,
                        );
                        return;
                    }
                }
                return next();
            });
        },
        closeBundle() {
            // Static build: no SSR at build time — we just copy the
            // wasm and let a hosting environment do the SSR at
            // request time. For the demo, dist/index.html gets a
            // shell that behaves like the SSR one but with an
            // empty mount and a client-side fallback.
            const outDir = resolve(HERE, "dist");
            mkdirSync(resolve(outDir, "components"), { recursive: true });
            copyFileSync(RUNTIME_GUEST_WASM, resolve(outDir, "runtime-guest.wasm"));
            copyFileSync(
                TASK_LIST_WASM,
                resolve(outDir, "components", "task-list.component.wasm"),
            );
        },
    };
}

export default defineConfig({
    root: HERE,
    plugins: [tasklistSsr()],
    server: {
        port: 5191,
        strictPort: true,
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: {
            // Allow reading from the wit-js-bindgen sibling checkout
            // for the runtime-guest wasm.
            allow: [
                REPO_ROOT,
                resolve(REPO_ROOT, "..", "wit-js-bindgen"),
            ],
        },
    },
    preview: {
        port: 5191,
        strictPort: true,
    },
});
