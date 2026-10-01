// Playwright config for the Phase 1 browser matrix.
//
// Two example dev servers run in parallel (5178 counter, 5179
// terminal); each spec targets its own port explicitly rather than
// relying on a global baseURL.
//
// JSPI note: @tegmentum/wasmos-browser prefers JSPI when the browser
// supports it (Chrome 137+). Playwright ships a recent chromium so
// this is on by default; the runtime-guest also has a sync fallback
// path if JSPI is unavailable, so no launch flags are required.
//
// Screenshot snapshots (see form-workspace-styling.spec.ts):
//
//   snapshotPathTemplate flattens baselines under a single
//   `tests/browser/screenshots/` directory rather than the Playwright
//   default of `<spec-file>-snapshots/`. Only one spec (the Styling
//   IR pixel-diff spec) commits baselines today, so a flat layout
//   reads better than one directory per spec file; every baseline
//   name is the `arg` passed to `toHaveScreenshot`, so the argument
//   itself has to remain unique across specs that opt in.
//
//   The `-{platform}` suffix keeps per-platform baselines side by
//   side (`…-darwin.png`, `…-linux.png`). Chromium on Linux paints
//   text through freetype where macOS paints through CoreText, and
//   the resulting glyph rasterisation delta exceeds the tolerance
//   budget below on the small button crop the styling spec pins.
//   `{platform}` expands from `process.platform`, so a run on macOS
//   picks up the `-darwin` file and a run on CI Linux picks up the
//   `-linux` file (see form-workspace-styling.spec.ts for the
//   regeneration recipe and the current Linux-baseline gap).
//
//   `maxDiffPixels: 200` and `threshold: 0.2` are set globally so
//   the pixel-diff spec inherits sane defaults. The tolerance
//   absorbs the sub-pixel antialiasing wobble the CSS backend
//   produces on font hinting across Chromium builds without
//   masking a genuine token / theme regression (the assertion is
//   on the ::part(root) surface which is a flat coloured
//   rectangle — the noise floor is entirely from the label text
//   and border edges).
//
// Per-spec sharding via TEST_SPECS env var:
//
//   Booting all ~19 example dev servers in one Playwright run
//   drives peak node memory past 4 GB, and macOS memorystatus
//   (jetsam) reliably SIGKILLs the pnpm/playwright parent when
//   free memory drops into the low tens of MB — the failure mode
//   observed as exit code 137 on `just test-browser`. To bound
//   concurrent memory, the SPECS map below pairs each spec-file
//   with the Vite server(s) it needs, and TEST_SPECS selects a
//   comma-separated subset. `just test-browser` invokes playwright
//   once per spec basename so at most one Vite dev server is alive
//   at a time. Direct `pnpm exec playwright test some.spec.ts`
//   without TEST_SPECS still boots every server for iteration
//   ergonomics.

import { defineConfig, devices } from "@playwright/test";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const EXAMPLES = resolve(HERE, "..", "..", "examples");

type WebServerEntry = {
    command: string;
    url: string;
    reuseExistingServer: boolean;
    timeout: number;
    stdout: "pipe";
    stderr: "pipe";
};

function server(exampleDir: string, port: number, timeoutMs = 120_000): WebServerEntry {
    return {
        command: `pnpm --dir ${resolve(EXAMPLES, exampleDir)} start`,
        url: `http://127.0.0.1:${port}`,
        reuseExistingServer: !process.env["CI"],
        timeout: timeoutMs,
        stdout: "pipe",
        stderr: "pipe",
    };
}

// Cargo-driven backend helper. Most examples are Vite-only, but the
// auth-* showcases pair a Vite frontend with a small axum backend on
// its own port; `backend()` mirrors `server()` for that second
// process. `readyUrl` is a specific path the backend responds to
// during warm-up so Playwright's "server ready" probe doesn't have to
// wait on the root route (which the axum backends deliberately don't
// mount). A generous timeout allows a cold `cargo run` to compile the
// example on first invocation.
function backend(
    cratePackage: string,
    exampleBin: string,
    readyUrl: string,
    timeoutMs = 300_000,
): WebServerEntry {
    return {
        command: `cargo run --example ${exampleBin} -p ${cratePackage}`,
        url: readyUrl,
        reuseExistingServer: !process.env["CI"],
        timeout: timeoutMs,
        stdout: "pipe",
        stderr: "pipe",
    };
}

// Map of spec basename (without .spec.ts) → dev servers it
// requires. `just test-browser` iterates this map so each
// playwright invocation boots only its own server(s) and no
// more than a couple of Vites are ever alive at a time.
//
// Ordering here also defines the run order used by
// `just test-browser`, so put fast/cheap specs first when
// tweaking.
const SPECS: Record<string, WebServerEntry[]> = {
    counter: [server("counter", 5178)],
    "counter-resume": [server("counter-elena", 5189)],
    terminal: [server("terminal", 5179)],
    "counter-multi-view": [server("counter-multi-view", 5183)],
    "counter-multi-tab": [server("counter-multi-tab", 5190)],
    "counter-elena": [server("counter-elena", 5189)],
    "counter-react": [server("counter-react", 5180)],
    "counter-vue": [server("counter-vue", 5181)],
    "counter-svelte": [server("counter-svelte", 5182)],
    "counter-angular": [server("counter-angular", 5186)],
    "counter-htmx": [server("counter-htmx", 5187)],
    "data-table": [server("data-table", 5184)],
    "themed-data-table": [server("data-table", 5184)],
    "continuity-browser": [server("continuity-browser", 5185)],
    "form-recovery-b": [server("form-recovery-b", 5194)],
    "jspi-in-shared-worker": [server("jspi-sw-probe", 5195)],
    // D-019 Phase-4 host-component JSPI adapter cross-engine spec
    // (shipped 2026-08-08). The probe wraps a HostAdapter with
    // `createJspiAdapter`, drives it through JS + through a
    // 66-byte hand-crafted core-Wasm module whose promising-
    // wrapped export invokes the suspending import. Runs on
    // chromium / firefox / webkit per the project matrix below.
    "host-component-jspi": [server("host-component-jspi-probe", 5200)],
    // form-workspace is shared by four specs; running them under a
    // single TEST_SPECS invocation reuses the one Vite via
    // reuseExistingServer.
    "form-workspace": [server("form-workspace", 5192)],
    "form-workspace-styling": [server("form-workspace", 5192)],
    "form-workspace-theme-swap": [server("form-workspace", 5192)],
    "form-workspace-vela-components": [server("form-workspace", 5192)],
    "cancel-test": [server("cancel-test", 5193)],
    // task-list dev server spins up wasmos-ui-ssr-render-cli as a
    // subprocess supervisor — heavier warm-up so bump the timeout.
    "task-list-ssr": [server("task-list", 5191, 180_000)],
    "shoelace-parity": [server("shoelace-parity", 5196)],
    "material-parity": [server("material-parity", 5197)],
    // Phase-3 next-consumer SSR demo — settings-pane. Heavier warm-up
    // because the SSR path spins up the wasmos-ui-ssr-render-cli
    // subprocess supervisor.
    "settings-pane": [server("settings-pane", 5198, 180_000)],
    // ~/git/neat roadmap E3 — Vela guest capsule for a NEAT
    // evolution viz. Example dev server builds the companion
    // wasmos-neat-viz-component via `just build-neat-viz`.
    "neat-viz": [server("neat-viz", 5199)],
    // Phase-1 auth showcase — the @vela/identity-local end-to-end
    // demo. Two processes: an axum backend on 8090 (built + run via
    // `cargo run --example auth-local-server -p identity-local`) and a
    // Vite frontend on 5301 that proxies /identity/* and /demo/* to
    // the backend. The frontend Vite is what tests actually navigate
    // to; the backend readiness probe hits GET /demo/whoami which
    // returns 204 for the unauthenticated caller (still 2xx, so
    // Playwright's server-ready check accepts it).
    "auth-local": [
        backend(
            "identity-local",
            "auth-local-server",
            "http://127.0.0.1:8090/demo/whoami",
        ),
        server("auth-local", 5301),
    ],
    // auth-passkeys showcase (PR 7 follow-up). Vite frontend on 5302
    // proxies /identity/* + /demo/* to the axum backend on 8091.
    "auth-passkeys": [
        backend(
            "identity-passkeys",
            "auth-passkeys-server",
            "http://127.0.0.1:8091/demo/whoami",
        ),
        server("auth-passkeys", 5302),
    ],
    // auth-oidc showcase (PR 7 follow-up). Vite frontend on 5303
    // proxies /identity/* + /demo/* to the axum backend on 8092.
    // The auth-oidc-server binary co-hosts a tiny mock OpenID Provider
    // on port 8192 in the same tokio process — when the SP is up the
    // OP is up too, so Playwright only waits on 8092.
    "auth-oidc": [
        backend(
            "identity-oidc",
            "auth-oidc-server",
            "http://127.0.0.1:8092/demo/whoami",
        ),
        server("auth-oidc", 5303),
    ],
    // auth-enterprise-sso showcase (PR 7 follow-up). Vite frontend on
    // 5304 proxies /identity/* + /demo/* to the axum backend on 8093.
    // The auth-enterprise-sso-server binary co-hosts a tiny in-process
    // SAML IdP on port 8193 in the same tokio process — when the SP is
    // up the IdP is up too, so Playwright only waits on 8093.
    "auth-enterprise-sso": [
        backend(
            "identity-enterprise-sso",
            "auth-enterprise-sso-server",
            "http://127.0.0.1:8093/demo/whoami",
        ),
        server("auth-enterprise-sso", 5304),
    ],
    // @vela/reactive Reactivity-101 showcase (PLAN §14.4.A). Pure
    // static frontend on 5310 — no backend, no wasm. The example
    // deliberately sits outside the 5178–5199 example range so the
    // reactive package's demo can be tinkered with without colliding
    // against a running counter/data-table dev server. Kept in sync
    // with global-setup.ts NON_STANDARD_PORTS so a stale sibling can
    // never squat on strictPort:true.
    "reactive-counter": [server("reactive-counter", 5310)],
    // vela-chart showcase (D-018 Phase-1). Vite-only — no wasm blob,
    // no backend. The frontend on 5199 mounts @wasmos/visualization's
    // reference <vela-chart> element over a hard-coded (category,
    // value) dataset and exercises setData / applyDelta /
    // setSelection / resize plus the outbound vela-chart-selection
    // CustomEvent. Depends on packages/visualization having been
    // built (its dist/vela-chart.js is what the example imports);
    // `pnpm -r build` covers that.
    "vela-chart": [server("vela-chart", 5199)],
    // Phase-3 analytics-dashboard end-to-end demo (landing sequence
    // row 5 of docs/vela-phase-3-analytics-dashboard.md). Vite-only
    // — no backend, no wasm blob. The frontend on 5312 mounts
    // @vela/dashboard over four compiled panels + a mock @wasmos/
    // dataset provider that runs the aggregations in JS over the
    // committed seed rows. `start` runs the dashboard-compile step
    // (scripts/build-dashboard.mjs) before booting Vite so the
    // compiled JSON manifest is always fresh. Depends on
    // packages/{dashboard,visualization,visualization-ir,dataset,
    // reactive,router} being built.
    "vela-dashboard": [server("vela-dashboard", 5312)],
    // Phase-3 kanban end-to-end demo (second Phase-3 rewrite per
    // docs/vela-phase-3-kanban.md). Vite-only — no backend, no wasm
    // blob. The frontend on 5314 mounts a small board with a mock
    // @wasmos/dataset provider that persists card moves through the
    // shipped write-side apply verbs; a BroadcastChannel on
    // `wasmos-kanban-sync` fans deltas across tabs. Depends on
    // packages/{dataset,router,reactive,auth-reactive,auth,identity-local}
    // being built.
    "vela-kanban": [server("vela-kanban", 5314)],
    // Phase-3 chat end-to-end demo (third Phase-3 rewrite per
    // docs/vela-phase-3-chat.md). Vite-only — no backend, no wasm
    // blob. The frontend on 5315 mounts a small chat surface with a
    // mock @wasmos/dataset provider that persists message inserts +
    // presence + typing upserts through the shipped write-side apply
    // verbs; a BroadcastChannel on `wasmos-chat-sync` fans deltas
    // across tabs; the compose textarea's `input` events feed
    // @vela/reactive/event-input's eventCell for the typing
    // indicator. Depends on
    // packages/{dataset,router,reactive,auth-reactive,auth,identity-local}
    // being built.
    "vela-chat": [server("vela-chat", 5315)],
    // Phase-3 GitHub-viewer end-to-end demo (fourth Phase-3 rewrite
    // per docs/vela-phase-3-github-viewer.md). Vite-only — no
    // backend, no wasm blob. The frontend on 5317 mounts a read-only
    // GitHub-shaped viewer: repo list, file tree + README (Markdown
    // → HTML via a small parser routing fences through @vela/code-
    // render), file view (Shiki-highlighted through @vela/code-
    // render), commit view (jsdiff + word-diff via @vela/code-
    // render), and issue thread views. File bytes live in a
    // seeded @wasmos/blob-store keyed by tree_entries.blob_key.
    // Private-repo access enforced by the D-017 policy DSL rule at
    // examples/vela-github-viewer/policy/github-viewer.policy
    // (source of truth) with the JS-side check hard-coded pending a
    // JS-side policy runtime. Depends on
    // packages/{dataset,blob-store,code-render,router,reactive,
    // auth-reactive,auth,identity-local} being built.
    "vela-github-viewer": [server("vela-github-viewer", 5317)],
    // Phase-3 CMS end-to-end demo (fifth Phase-3 rewrite per
    // docs/vela-phase-3-cms.md, row A3 of docs/vela-rich-text-editor.md).
    // Vite-only — no backend, no wasm blob. The frontend on 5319
    // mounts a CMS shell: article list (Drafts + Published sections
    // gated by the D-017 policy mirror), a block-based editor
    // (@vela/rich-text) mounted against an in-memory
    // @wasmos/rich-text-doc store via bindToDocument(debounceMs:500),
    // drag-drop image uploads through @wasmos/blob-store, and a
    // publish workflow that fires @wasmos/dataset.apply against the
    // articles table. Depends on
    // packages/{rich-text,rich-text-doc,blob-store,code-render,dataset,
    // router,reactive,auth-reactive,auth,identity-local} being built.
    "vela-cms": [server("vela-cms", 5319)],
    // Phase-3 Notion collab end-to-end demo (sixth Phase-3 rewrite
    // per docs/vela-phase-3-notion.md; row B2 of the rich-text plan).
    // Vite-only — no backend. The frontend on 5320 mounts the A2
    // editor bound to @wasmos/rich-text-doc-loro (browser-side
    // Loro-backed provider of wasmos:rich-text-doc). Real CRDT
    // semantics via loro-crdt's wasm binding; cross-tab peer
    // transport via BroadcastChannel. Cross-node peer transport
    // (WebRTC / WebTransport per D-010) is a future landing. Depends
    // on packages/{rich-text,rich-text-doc,rich-text-doc-loro,router,
    // reactive,protocol,code-render,blob-store} being built.
    "vela-notion": [server("vela-notion", 5320, 180_000)],
    // NB. Port 5200 (host-component-jspi-probe) sits above the
    // 5178–5199 contiguous block above; `global-setup.ts` extends
    // its port-sweep range to include 5200.
};

// Comma-separated list of spec basenames (matches keys in SPECS).
// Empty / unset → include everything (matches original behaviour).
const specsEnv = process.env["TEST_SPECS"];
const selectedSpecs: string[] = specsEnv
    ? specsEnv
          .split(",")
          .map((s) => s.trim())
          .filter((s) => s.length > 0)
    : Object.keys(SPECS);

for (const s of selectedSpecs) {
    if (!(s in SPECS)) {
        const known = Object.keys(SPECS).join(", ");
        throw new Error(
            `TEST_SPECS entry "${s}" is not a known spec. Known: ${known}`,
        );
    }
}

// Deduplicate webServer entries across the selected specs — two
// specs that share the same example (e.g. form-workspace's four
// specs) must not spawn two Vites on the same port.
const seenPorts = new Set<string>();
const activeServers: WebServerEntry[] = [];
for (const specName of selectedSpecs) {
    for (const s of SPECS[specName]!) {
        if (seenPorts.has(s.url)) continue;
        seenPorts.add(s.url);
        activeServers.push(s);
    }
}

// Match only the selected specs so an isolated invocation runs
// exactly the tests whose servers it booted.
const testMatch: RegExp = specsEnv
    ? new RegExp(
          `/(${selectedSpecs
              .map((s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
              .join("|")})\\.spec\\.ts$`,
      )
    : /.*\.spec\.ts/;

export default defineConfig({
    testDir: HERE,
    testMatch,
    fullyParallel: false,
    workers: 1,
    reporter: [["list"]],
    // Kill anything squatting on the reserved 5178–5199 dev-server
    // range before we boot our own Vites. Guards against stale Vites
    // left behind by a sibling worktree grabbing our strictPort:true
    // ports first. See global-setup.ts for the trade-off (a manually
    // started dev server in that range gets killed too).
    globalSetup: "./global-setup.ts",
    snapshotPathTemplate: "{testDir}/screenshots/{arg}-{platform}{ext}",
    expect: {
        toHaveScreenshot: {
            maxDiffPixels: 200,
            threshold: 0.2,
        },
    },
    use: {
        trace: "retain-on-failure",
        video: "retain-on-failure",
    },
    projects: [
        {
            name: "chromium",
            use: { ...devices["Desktop Chrome"] },
        },
        // Firefox + WebKit are opt-in for the two specs that touch
        // the SharedWorker capsule host and the JSPI-in-SharedWorker
        // probe under PLAN §14.1 (Gate 1) — see docs/decisions.md
        // §D-012 cross-engine-reality section for the empirical
        // per-engine facts these projects verify.
        //
        // The rest of the browser matrix is not yet ported to
        // firefox/webkit: specs with screenshot baselines
        // (form-workspace-styling), specs that lean on chromium-only
        // devtools APIs, and specs that use experimental web
        // platform APIs a given engine's Playwright-bundled build
        // may not ship, are expected to fail on firefox/webkit
        // until each is audited individually. Filter to the pair
        // that DOES run under all three engines with:
        //
        //   pnpm exec playwright test \
        //     --project=firefox --project=webkit \
        //     jspi-in-shared-worker.spec.ts counter-multi-tab.spec.ts
        {
            name: "firefox",
            use: { ...devices["Desktop Firefox"] },
        },
        {
            name: "webkit",
            use: { ...devices["Desktop Safari"] },
        },
    ],
    webServer: activeServers,
});
