// Vite config for the Phase 3 next-consumer settings-pane SSR + hydrate demo.
//
// Serves three artefacts on port 5198:
//
//   /runtime-guest.wasm          — the runtime-guest the browser boots
//                                  (same as task-list / form-workspace).
//   /components/settings-pane.component.wasm
//                                — built by `just build-settings-pane`.
//   GET /                        — the shell HTML with the SSR'd initial
//                                  subtree embedded as innerHTML of #mount,
//                                  the ResumeDescriptor in a
//                                  <script type="application/json"
//                                  id="wasmos-resume"> block, and — the
//                                  bit that goes beyond task-list — the
//                                  pre-emitted vela theme CSS inlined into
//                                  <head> so first paint arrives in the
//                                  requested theme (light or dark) without
//                                  a client-side flash.
//
// Dark-mode first-load (PLAN §14.3 criterion 4):
//
//   The vite plugin reads `?theme=` on the request URL. When
//   `?theme=dark` is present (a) the SSR MountRequest carries a
//   `theme` parameter that the capsule uses to seed the initial
//   theme_preference on the guest side, AND (b) the shell HTML sets
//   `<html data-theme="dark">` and pre-emits the vela-components-core
//   CSS bundles WITH THE DARK THEME's token block via
//   `@wasmos/styling-css`'s `emit()`. The pre-emitted <style> nodes
//   carry the same `data-vela-bundle="<name>-host"` /
//   `data-vela-bundle="<name>-rules"` markers the runtime uses to
//   detect existing style elements (see `packages/styling/src/runtime.ts`
//   `ensureStyleElement`), so when `installCore({theme: darkTheme})` runs
//   at hydrate time it adopts the pre-existing element and rewrites
//   textContent to the identical bytes — no new <style> insertion,
//   no cascade shift, no re-paint.
//
// Everything else (SSR pipeline, hydrate flow, capsule wire) is
// inherited from D-008 unchanged. Do NOT bump the SSR pipeline in
// this example — if the demo hits a genuine SSR limit, stop and
// report per the task brief's "scope discipline" clause.

import { defineConfig } from "vite";
import {
    copyFileSync,
    mkdirSync,
    readFileSync,
    existsSync,
} from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { createSsrRuntime } from "@wasmos/ssr";
import { emit } from "@wasmos/styling-css";
import {
    velaButtonBundle,
    velaDialogBundle,
    velaSelectBundle,
} from "@vela/components-core/bundle";
import { lightTheme } from "@vela/theme-light";
import { darkTheme } from "@vela/theme-dark";
import { highContrastTheme } from "@vela/theme-high-contrast";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");
const SETTINGS_WASM = resolve(
    REPO_ROOT,
    "target",
    "wasm32-unknown-unknown",
    "release",
    "settings-pane.component.wasm",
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

// The bundles this demo composes. The 6-bundle installCore() set
// (button + dialog + input + select + checkbox + table) is registered
// on the client too, but only these three actually paint anything on
// the settings-pane page — pre-emitting these three server-side is
// what guarantees zero <style> insertions at hydrate time for the
// components the user can see. The other three bundles' <style>
// elements are inserted by the client-side applyBundle() calls; that
// insertion happens once, before first user interaction, and doesn't
// re-paint anything the user is looking at.
const SSR_EMITTED_BUNDLES = [
    { name: "vela-components-core", bundle: velaButtonBundle },
    { name: "vela-components-core-dialog", bundle: velaDialogBundle },
    { name: "vela-components-core-select", bundle: velaSelectBundle },
];

const THEMES = new Map([
    ["light", lightTheme],
    ["dark", darkTheme],
    ["high-contrast", highContrastTheme],
]);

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

/// Pre-emit the vela component CSS for the requested theme. Returns
/// a single HTML string containing 6 <style> elements (host + rules
/// per bundle) that the browser's styling runtime will adopt in
/// place at hydrate time.
function emitThemedStyleBlocks(theme) {
    const chunks = [];
    for (const { name, bundle } of SSR_EMITTED_BUNDLES) {
        const emitted = emit(bundle, theme);
        // The runtime looks up <style data-vela-bundle="<name>-host">
        // and <style data-vela-bundle="<name>-rules"> by exact
        // attribute match. Emit the same shape here so the client-
        // side applyBundle() call finds them and rewrites textContent
        // rather than creating fresh <style> nodes.
        chunks.push(
            `<style data-vela-bundle="${name}-host" data-vela-ssr="true">${emitted.hostBlock}</style>`,
        );
        chunks.push(
            `<style data-vela-bundle="${name}-rules" data-vela-ssr="true">${emitted.ruleBlock}</style>`,
        );
    }
    return chunks.join("\n    ");
}

function shellHtml(rendered, resumeDescriptor, themeName) {
    const theme = THEMES.get(themeName) ?? lightTheme;
    const themedStyles = emitThemedStyleBlocks(theme);
    return `<!doctype html>
<html lang="en" data-theme="${themeName}">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>WasmOS Settings — Phase 3 SSR + hydrate showcase</title>
  <style>
    /* Page-level chrome. The vela components render themselves via
       the pre-emitted <style> blocks below; these rules cover only
       the page skeleton (body, header, mount container, section
       spacing) so the first-paint experience matches the final
       layout without waiting on hydration. */
    :root {
      color-scheme: light dark;
      font-family: system-ui, -apple-system, sans-serif;
    }
    :root[data-theme="dark"] {
      background: #0b1220;
      color: #f9fafb;
      color-scheme: dark;
    }
    :root[data-theme="light"] {
      background: #f9fafb;
      color: #111827;
      color-scheme: light;
    }
    :root[data-theme="high-contrast"] {
      background: #000000;
      color: #ffffff;
      color-scheme: dark;
    }
    body {
      max-width: 44rem;
      margin: 2rem auto;
      padding: 0 1rem;
      line-height: 1.5;
      background: inherit;
      color: inherit;
    }
    header {
      display: flex;
      align-items: baseline;
      gap: 1rem;
      flex-wrap: wrap;
      margin-bottom: 1rem;
    }
    .settings-pane-root {
      display: flex;
      flex-direction: column;
      gap: 1.5rem;
      padding: 1rem;
      border: 1px solid currentColor;
      border-radius: 0.5rem;
    }
    .settings-pane-section {
      display: flex;
      flex-direction: column;
      gap: 0.5rem;
      padding-bottom: 0.75rem;
      border-bottom: 1px solid rgba(128, 128, 128, 0.3);
    }
    .settings-pane-section:last-of-type {
      border-bottom: 0;
      padding-bottom: 0;
    }
    .settings-pane-heading {
      margin: 0;
      font-size: 1.05rem;
      font-weight: 600;
      color: inherit;
    }
    .settings-pane-section input[type="text"],
    .settings-pane-section input[type="email"],
    .settings-pane-section select {
      font: inherit;
      padding: 0.4rem 0.6rem;
      border-radius: 0.25rem;
      border: 1px solid rgba(128, 128, 128, 0.4);
      background: transparent;
      color: inherit;
    }
    .settings-pane-section input[type="checkbox"] {
      margin-right: 0.4rem;
    }
    .settings-pane-summary {
      display: block;
      font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
      font-size: 0.85rem;
      padding: 0.5rem;
      border-radius: 0.25rem;
      background: rgba(128, 128, 128, 0.15);
      overflow-wrap: anywhere;
    }
    .controls {
      display: flex;
      gap: 0.5rem;
      flex-wrap: wrap;
      margin-top: 1rem;
    }
    .theme-picker {
      margin-top: 1rem;
      display: flex;
      gap: 0.5rem;
      align-items: baseline;
      flex-wrap: wrap;
    }
    dl {
      display: grid;
      grid-template-columns: max-content 1fr;
      gap: 0.25rem 1rem;
      font-family: ui-monospace, monospace;
      font-size: 0.85rem;
      margin-top: 1rem;
    }
    dt { color: gray; }
    dd { margin: 0; }
    #status {
      margin-top: 1rem;
      font-family: ui-monospace, monospace;
      min-height: 1.2em;
    }
  </style>

  <!-- SSR-emitted vela theme CSS. The client-side styling runtime
       adopts these <style> elements at hydrate time (see
       @wasmos/styling::ensureStyleElement); no new <style> nodes are
       inserted at the point installCore() runs for the three bundles
       whose components are visible on the page. -->
    ${themedStyles}
</head>
<body data-ssr="true" data-ssr-theme="${themeName}">
  <header>
    <h1 style="margin: 0">Settings</h1>
    <span style="opacity: 0.7">Phase-3 next-consumer showcase</span>
  </header>

  <p>
    This page's DOM below was rendered on the server via
    <code>wasmos-ui-ssr</code> against the
    <code>settings-pane</code> capsule. Its <code>&lt;style&gt;</code>
    blocks in <code>&lt;head&gt;</code> already carry the
    <strong>${themeName}</strong> theme's tokens — no client-side
    theme flash on first paint. Every form control has a
    <code>data-wnid</code> attribute the hydrator adopts; every
    change dispatches a capsule command.
  </p>

  <div id="mount" data-testid="mount">${rendered.html}</div>

  <div class="controls">
    <vela-button
      id="btn-save"
      data-testid="btn-save"
      variant="primary"
    >Save</vela-button>
    <vela-button
      id="btn-reset"
      data-testid="btn-reset"
      variant="secondary"
    >Reset to defaults</vela-button>
  </div>

  <div class="theme-picker">
    <vela-select
      id="theme-picker"
      data-testid="theme-picker"
      value="${themeName}"
    >
      <span slot="label">Theme override</span>
      <option value="light">light</option>
      <option value="dark">dark</option>
      <option value="high-contrast">high-contrast</option>
    </vela-select>
  </div>

  <!-- Confirmation dialog for Reset. Rendered as vela-dialog so the
       composition assertion (vela-button + vela-dialog + vela-select)
       is satisfied. Opens when the user clicks Reset; the Cancel
       vela-button dismisses; the Confirm vela-button (destructive
       variant) dispatches the capsule's reset command. -->
  <vela-dialog id="confirm-reset" data-testid="confirm-reset">
    <span slot="title">Reset all settings?</span>
    <p>
      This restores every field on this page to its default value.
      The current session's saved-generation counter is preserved.
    </p>
    <div slot="footer">
      <vela-button
        data-testid="confirm-reset-cancel"
        variant="secondary"
        id="confirm-reset-cancel"
      >Cancel</vela-button>
      <vela-button
        data-testid="confirm-reset-confirm"
        variant="destructive"
        id="confirm-reset-confirm"
      >Reset</vela-button>
    </div>
  </vela-dialog>

  <dl>
    <dt>view-id</dt><dd id="view-id" data-testid="view-id"></dd>
    <dt>version</dt><dd id="version" data-testid="version">${
        resumeDescriptor.view.version
    }</dd>
    <dt>instance</dt><dd id="instance-name" data-testid="instance-name">${
        resumeDescriptor.instanceName
    }</dd>
    <dt>ssr-theme</dt><dd id="ssr-theme" data-testid="ssr-theme">${themeName}</dd>
  </dl>

  <p id="status" data-testid="status">hydrating...</p>

  <script type="application/json" id="wasmos-resume">${escapeJsonForScript(
      JSON.stringify(resumeDescriptor),
  )}</script>

  <script type="application/json" id="wasmos-settings-boot">${JSON.stringify(
      { theme: themeName },
  )}</script>

  <script type="module" src="/src/main.mjs"></script>
</body>
</html>`;
}

function escapeJsonForScript(json) {
    // Same treatment as `crates/wasmos-ui-ssr/src/descriptor.rs::embed_resume_script`.
    return json.split("<").join("\\u003c");
}

function pickTheme(reqUrl) {
    try {
        const url = new URL(reqUrl, "http://127.0.0.1");
        const q = url.searchParams.get("theme");
        if (q && THEMES.has(q)) return q;
    } catch {
        // ignore; default to light.
    }
    return "light";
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
            `wasmos-settings-pane-example: failed to read ${path}: ${
                err && err.message ? err.message : err
            }`,
        );
    }
}

function settingsPaneSsr() {
    return {
        name: "wasmos-settings-pane-ssr",
        configureServer(server) {
            server.middlewares.use(async (req, res, next) => {
                if (req.url === "/runtime-guest.wasm") {
                    return serveWasm(res, RUNTIME_GUEST_WASM);
                }
                if (req.url === "/components/settings-pane.component.wasm") {
                    return serveWasm(res, SETTINGS_WASM);
                }
                if (
                    req.method === "GET" &&
                    (req.url === "/" ||
                        req.url === "/index.html" ||
                        req.url.startsWith("/?"))
                ) {
                    try {
                        const themeName = pickTheme(req.url);
                        const rendered = await getSsr().renderToString({
                            component: SETTINGS_WASM,
                            projection: "settings-pane",
                            parameters: [
                                // Seed the capsule's theme_preference
                                // from the URL hint. This matters for
                                // the `data-theme-preference` attribute
                                // on the SSR'd root — the browser reads
                                // it on hydrate to pin the styling
                                // runtime's active theme without a
                                // separate round trip.
                                { name: "theme", value: themeName },
                                {
                                    name: "display-name",
                                    value: "Ada Lovelace",
                                },
                                { name: "language", value: "en" },
                            ],
                            instanceName: "settings-pane-demo",
                        });
                        res.setHeader(
                            "Content-Type",
                            "text/html; charset=utf-8",
                        );
                        res.setHeader("Cache-Control", "no-store");
                        res.end(
                            shellHtml(
                                rendered,
                                rendered.resumeDescriptor,
                                themeName,
                            ),
                        );
                        return;
                    } catch (err) {
                        res.statusCode = 500;
                        res.setHeader("Content-Type", "text/plain");
                        res.end(
                            `wasmos-settings-pane-example: SSR failed: ${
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
            if (!existsSync(SETTINGS_WASM)) {
                throw new Error(
                    `wasmos-settings-pane-example: component wasm not found at ${SETTINGS_WASM}; run 'just build-settings-pane' first`,
                );
            }
            const outDir = resolve(HERE, "dist");
            mkdirSync(resolve(outDir, "components"), { recursive: true });
            copyFileSync(
                RUNTIME_GUEST_WASM,
                resolve(outDir, "runtime-guest.wasm"),
            );
            copyFileSync(
                SETTINGS_WASM,
                resolve(outDir, "components", "settings-pane.component.wasm"),
            );
        },
    };
}

export default defineConfig({
    root: HERE,
    plugins: [settingsPaneSsr()],
    server: {
        port: 5198,
        strictPort: true,
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: {
            allow: [REPO_ROOT, resolve(REPO_ROOT, "..", "wit-js-bindgen")],
        },
    },
    preview: {
        port: 5198,
        strictPort: true,
    },
});
