// examples/vela-dashboard — the Phase-3 analytics-dashboard demo's
// entry point.
//
// Composes:
//   - @vela/dashboard              — mount the CompiledDashboard
//   - @wasmos/visualization        — <vela-chart> definition (imported
//                                     as a side-effect via
//                                     defineVelaChart)
//   - @wasmos/visualization-ir     — loadDashboard() rehydrates the
//                                     compiled JSON manifest
//   - @wasmos/dataset-ducklink     — the DuckLink wasip2 component
//                                     (`ducklink_core.wasm`) hosted
//                                     in-browser via @tegmentum/wasi-
//                                     polyfill. The SAME wasm binary
//                                     runs native under wasmtime.
//                                     Runs the panel SQL in-browser
//                                     through the WIT-typed
//                                     `duckdb:component/database`
//                                     interface. D-019's "WIT is the
//                                     contract; wasm is one
//                                     implementation strategy" thesis
//                                     in production.
//   - @wasmos/dataset              — the JS-side `Dataset` interface
//                                     duckdb-wasm satisfies; the
//                                     dashboard host consumes it
//                                     through the same shape any
//                                     provider (mock, Zenoh, remote
//                                     WasmOS) offers
//   - @vela/router                 — the Router + browser history
//                                     for URL sync
//   - fake in-page AuthRuntime     — same shape @vela/auth-reactive
//                                     accepts; three hardcoded users
//                                     alice (engineer) / bob
//                                     (manager) / carol (admin)
//
// The compiled dashboard JSON is emitted by scripts/build-dashboard.mjs
// (Vite's build script wires it in before `vite build`; dev serves
// the file straight from `dist/`).

import { createDashboardHost, renderFilterSelects, installRouterSync }
    from "@vela/dashboard";
import { loadDashboard } from "@wasmos/visualization-ir";
import { defineVelaChart } from "@wasmos/visualization/vela-chart";
import { Router, installBrowserHistory } from "@vela/router";
import { createDuckLinkDataset } from "@wasmos/dataset-ducklink";
// Warm-up static import — forces Vite's dep discovery to include
// `@bytecodealliance/jco` (which wasi-polyfill's `RuntimeBindgen`
// dynamically imports at runtime to transpile the wasip2 component
// under the hood). Without this, Vite doesn't know jco is needed
// from a dynamic-import-chain and the dev server serves it only
// on-demand — but the on-demand resolve of a package with subpath
// exports can fail silently. The warm-up ensures the module URL is
// live before the runtime asks for it. The static import is a
// no-op at runtime (`_jcoWarmup` is unused).
// eslint-disable-next-line @typescript-eslint/no-unused-vars
import * as _jcoWarmup from "@bytecodealliance/jco/component";
import { createInMemoryNotifications } from "@wasmos/notifications";
// Vite transforms JSON imports into ES modules automatically —
// no `with { type: "json" }` assertion (Vite would then serve the
// file with a text/javascript MIME type that strict JSON-module
// checking rejects).
import compiledJson from "../dist/engineering-metrics.dashboard.compiled.json";
import {
    createDatasetProvider,
    buildSqlSeed,
    loadDemoSeed,
    resolveTimeRange,
    DEMO_NOW_MS,
} from "./demo-data.mjs";
import {
    renderNotificationBadge,
    wireErrorRateAlerts,
    wrapDatasetProviderWithSniff,
} from "./panel-alerts.mjs";

// ---------------------------------------------------------------------------
// Notification store — one per-tab, wired for cross-tab sync so two
// open dashboard tabs share the same badge count + fire-once
// deduplication. Threshold + cooldown are tunable at boot; see the
// README's "Panel alerts" section.
// ---------------------------------------------------------------------------
const ERROR_RATE_THRESHOLD = 0.05; // 5% — fires when max hourly rate exceeds this
const ALERT_COOLDOWN_MS = 60 * 1000; // one post per minute while above threshold
const ALERT_PRINCIPAL = "*"; // subscribe key; notifications post as broadcasts

const notifications = createInMemoryNotifications({
    enableCrossTab: true,
});

const statusEl = document.getElementById("status");
const badgePrincipal = document.getElementById("badge-principal");
const badgeRole = document.getElementById("badge-role");

function setStatus(msg) {
    if (statusEl) statusEl.textContent = msg;
}

// ---------------------------------------------------------------------------
// Fake AuthRuntime — same `{ getPrincipal, subscribe }` shape
// @vela/auth-reactive's `AuthRuntime` interface accepts. Three
// hardcoded users; a real deployment would swap this for the
// @vela/identity-local provider wired to an axum backend.
// ---------------------------------------------------------------------------
const USERS = {
    alice: { id: "alice", role: "engineer" },
    bob: { id: "bob", role: "manager" },
    carol: { id: "carol", role: "admin" },
};

function principalFor(user) {
    if (!user) return null;
    return {
        id: user.id,
        kind: { tag: "human-user" },
        issuer: "vela:dashboard-demo",
        claims: [
            { uri: "https://schemas.vela.dev/role", value: user.role },
        ],
    };
}

function makeAuthRuntime() {
    let principal = null;
    const listeners = new Set();
    return {
        getPrincipal() {
            return principal ?? undefined;
        },
        subscribe(listener) {
            listeners.add(listener);
            return () => listeners.delete(listener);
        },
        _setPrincipal(next) {
            principal = next;
            for (const l of listeners) l();
        },
    };
}
const authRuntime = makeAuthRuntime();

function renderAuthBadge() {
    const p = authRuntime.getPrincipal();
    badgePrincipal.textContent = p?.id ?? "(anonymous)";
    const roleClaim = p?.claims?.find(
        (c) => c.uri === "https://schemas.vela.dev/role",
    );
    badgeRole.textContent = roleClaim?.value ?? "no role";
}
authRuntime.subscribe(renderAuthBadge);
renderAuthBadge();

// Boot: define <vela-chart> before mounting the dashboard so the
// panels' newly appended custom elements upgrade synchronously.
defineVelaChart();

// Load the compiled manifest into a typed shape.
const compiled = loadDashboard(compiledJson);

// Router + browser-history binding — the URL is the shareable
// state. `installRouterSync` will hydrate filters from the query
// string on install.
const { history } = installBrowserHistory();
const router = new Router({
    history,
    routes: [
        { pattern: "/" },
        { pattern: "/engineering-metrics" },
    ],
});

// Selection state is not URL-synced by default (the payload has no
// canonical query-string shape). We do want share-a-link to
// preserve the brushed range on "Error rate", so we serialise a
// pair of ISO timestamps under `?sel=<startMs>-<endMs>` and
// hydrate them on boot.
const SEL_KEY = "sel";

function readSelectionFromUrl() {
    const currentRoute = router.currentRoute();
    const match = currentRoute.get();
    currentRoute.dispose();
    if (!match) return null;
    const raw = match.query[SEL_KEY];
    if (!raw || typeof raw !== "string") return null;
    const parts = raw.split("-");
    if (parts.length !== 2) return null;
    const startMs = Number(parts[0]);
    const endMs = Number(parts[1]);
    if (!Number.isFinite(startMs) || !Number.isFinite(endMs)) return null;
    return { startMs, endMs };
}

function writeSelectionToUrl(sel) {
    const currentRoute = router.currentRoute();
    const match = currentRoute.get();
    currentRoute.dispose();
    const path = match?.pattern ?? "/engineering-metrics";
    const query = new URLSearchParams();
    for (const [k, v] of Object.entries(match?.query ?? {})) {
        if (typeof v === "string") query.set(k, v);
    }
    if (sel && Number.isFinite(sel.startMs) && Number.isFinite(sel.endMs)) {
        query.set(SEL_KEY, `${Math.round(sel.startMs)}-${Math.round(sel.endMs)}`);
    } else {
        query.delete(SEL_KEY);
    }
    const qs = query.toString();
    router.navigate(qs ? `${path}?${qs}` : path, { replace: true });
}

// Do the initial navigate so `router.currentRoute()` reports the
// browser's current URL before we read filter/selection state off
// it below.
router.navigate(history.location(), { replace: true });

// Boot the dataset engine. This is the ONLY line that swaps between
// providers — the entire dashboard shell, per-panel filter cells,
// selection linking + selection-URL bridge, role gates, and
// router-sync below are completely unaware which provider is under
// the hood. Same wire shape, same code paths.
//
// A previous landing wired `@wasmos/dataset-duckdb-wasm` (the
// browser-only DuckDB npm wrapper); today the demo composes
// `@wasmos/dataset-ducklink` — the DuckLink wasip2 component
// (`ducklink_core.wasm`) served from `public/` and instantiated
// in-browser via `@tegmentum/wasi-polyfill`. The build script
// (`scripts/build-dashboard.mjs`) copies the wasm from a sibling
// DuckLink checkout at build time; see the package README for the
// prerequisite. The `dataset-duckdb-wasm` provider remains
// available as the shorter-path fallback (see its README's
// "Comparison" section).
//
// `createDuckLinkDataset` returns a `Dataset` satisfying the D-018
// Phase-2/3 interface; the `createDatasetProvider` wrapper below
// binds the dashboard's filter + selection params ("time-range" name,
// selection window shape) into the SQL-bindable `$start` / `$end` /
// `$sel_start` / `$sel_end` named parameters the panel queries
// expect.
setStatus("booting ducklink core wasm…");
const { sales, metrics } = await loadDemoSeed();
const dataset = await createDuckLinkDataset({
    sqlSeed: buildSqlSeed({ sales, metrics }),
});
const baseDatasetProvider = createDatasetProvider({
    dataset,
    nowMs: DEMO_NOW_MS,
});

// Wrap the DatasetProvider so the Error-rate panel's rows are teed off
// into the notifications wiring. Every other panel's subscription
// passes through untouched — see `wrapDatasetProviderWithSniff` for
// the SQL-fragment identification of the error-rate query.
const onErrorRateRows = wireErrorRateAlerts({
    notifications,
    threshold: ERROR_RATE_THRESHOLD,
    cooldownMs: ALERT_COOLDOWN_MS,
});
const datasetProvider = wrapDatasetProviderWithSniff(
    baseDatasetProvider,
    onErrorRateRows,
);
setStatus("ducklink core ready");

// Mount!
const dashboardEl = document.getElementById("dashboard");
const host = createDashboardHost();
const hydratedSelection = readSelectionFromUrl();
const handle = host.mount(dashboardEl, compiled, {
    datasetProvider,
    authRuntime,
    router,
    filterInitial: { "time-range": "last-24h" },
    selectionInitial: hydratedSelection
        ? { "Error rate": hydratedSelection }
        : undefined,
});

// Filter chrome — one `<select>` per compiled filter in the
// #filter-bar. `renderFilterSelects` returns a disposal fn — we
// don't tear it down until the page unloads.
const filterBar = document.getElementById("filter-bar");
renderFilterSelects(filterBar, handle);

// Notification badge — reads `unreadCountCell(notifications, "*")`
// (the wildcard principal matches broadcast posts fired by the
// alert wiring) and drops down a small list on toggle click. The
// badge shows unread count; clicking a "Mark all read" button in
// the dropdown clears the count.
const notifToggle = document.getElementById("notif-toggle");
const notifCount = notifToggle?.querySelector(".notif-count");
const notifDropdown = document.getElementById("notif-dropdown");
if (notifToggle && notifCount && notifDropdown) {
    renderNotificationBadge({
        store: notifications,
        principal: ALERT_PRINCIPAL,
        toggleEl: notifToggle,
        countEl: notifCount,
        dropdownEl: notifDropdown,
    });
}

// URL ↔ filter sync (opt-in per @vela/dashboard/router-sync).
installRouterSync(handle, router);

// Selection-URL bridge — mirror any brushed range on "Error rate"
// into the ?sel= query key so a share-a-link round-trip preserves
// it. `handle.selectionCell(...)` is the read side; publishSelection
// is the write side.
const errorRateSelCell = handle.selectionCell("Error rate");
errorRateSelCell.subscribe(() => {
    const val = errorRateSelCell.get();
    if (!val) {
        writeSelectionToUrl(null);
        return;
    }
    if (
        typeof val === "object"
        && typeof val.startMs === "number"
        && typeof val.endMs === "number"
    ) {
        writeSelectionToUrl(val);
    }
});

// If the browser navigates (back / forward), re-hydrate the
// selection so the "Top errors" panel re-queries.
const routeHandle = router.currentRoute();
routeHandle.subscribe(() => {
    const sel = readSelectionFromUrl();
    if (sel) {
        handle.publishSelection("Error rate", sel);
    } else {
        handle.publishSelection("Error rate", undefined);
    }
});

// ---------------------------------------------------------------------------
// Auth buttons — flip the fake runtime. Every flip re-evaluates
// per-panel visibility inside the dashboard host, so the "Revenue"
// panel appears / disappears atomically.
// ---------------------------------------------------------------------------
document.getElementById("login-alice").addEventListener("click", () => {
    authRuntime._setPrincipal(principalFor(USERS.alice));
});
document.getElementById("login-bob").addEventListener("click", () => {
    authRuntime._setPrincipal(principalFor(USERS.bob));
});
document.getElementById("login-carol").addEventListener("click", () => {
    authRuntime._setPrincipal(principalFor(USERS.carol));
});
document.getElementById("logout").addEventListener("click", () => {
    authRuntime._setPrincipal(null);
});

// ---------------------------------------------------------------------------
// Playwright hook — expose the handle so a spec can drive
// programmatic selection publishes without simulating a brush.
// ---------------------------------------------------------------------------
window.__velaDashboard = {
    handle,
    authRuntime,
    router,
    principalFor,
    resolveTimeRange,
    demoNowMs: DEMO_NOW_MS,
    users: USERS,
    notifications,
    alertConfig: {
        threshold: ERROR_RATE_THRESHOLD,
        cooldownMs: ALERT_COOLDOWN_MS,
        principal: ALERT_PRINCIPAL,
    },
};

// Sign in as engineer by default so the demo lands on the
// hidden-Revenue variant. A brand-new visitor sees the "Revenue"
// panel absent from the DOM; clicking a login button toggles it.
authRuntime._setPrincipal(principalFor(USERS.alice));

setStatus("ready");
document.documentElement.setAttribute("data-vela-dashboard-ready", "");
