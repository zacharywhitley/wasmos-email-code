// examples/vela-dashboard — SSR entry.
//
// Renders the panels' FIRST FRAME server-side in a Node context, so
// `curl http://localhost:5312/engineering-metrics` returns HTML with
// panel titles + first-frame content visible before any wasm boots on
// the client. Closes `docs/vela-phase-3-analytics-dashboard.md`
// success criterion #2.
//
// D-008 shape, alternative simpler path per the follow-up brief:
//
//   - The dashboard is pure JS (no wasm component in the browser
//     shell — duckdb-wasm loads lazily). The `crates/wasmos-ui-ssr`
//     render-cli is a WIT-component renderer; running the dashboard
//     shell through it would require componentising the shell. Not
//     the right lift for a first Phase-3 SSR proof.
//
//   - Instead we render the panels' first-frame HTML in a Node
//     script that reuses the shipped `demo-data-mock.mjs`
//     DatasetProvider (which is what the dashboard shipped with
//     pre-duckdb-wasm) and emits a hydration payload the client
//     picks up on boot. The client still swaps to duckdb-wasm for
//     live queries after hydration; the SSR-time snapshot is the
//     initial paint only.
//
// Shape:
//
//   `renderDashboardHtml({ compiled, sales, metrics, principal })`
//     → { html, hydrationPayload }
//
//   `hydrationPayload` is a `{ panels: { [title]: rows[] } }` JSON
//   object embedded into the page as `<script type="application/json"
//   id="vela-dashboard-ssr">…</script>`. The client's `main.mjs` reads
//   this on boot to paint the initial frame before duckdb-wasm has
//   booted (subsequent live updates come from the real provider).
//
//   `renderShell({ shellHtml, panelsHtml, hydrationPayload })`
//     → the full HTML string — the shell (index.html) with the SSR'd
//     panels injected into `#dashboard` and the hydration script
//     appended into `<body>`.
//
//   `renderCli({ outFile })` — writes the rendered shell to `outFile`
//   (or stdout) for a `node src/ssr.mjs > dist/prerendered.html`
//   invocation.
//
// The Vite dev-server middleware in `vite.config.mjs` composes these
// three pieces on every request to `/` and `/engineering-metrics`.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { createMockDatasetProvider } from "./demo-data-mock.mjs";
import { DEMO_NOW_MS } from "./time-range.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(HERE, "..");

// ---------------------------------------------------------------------------
// Public: default "public reader" principal per the SSR brief.
// Matches the alice-engineer role the client boots into; the dashboard
// `require role in ("engineer", "manager", "admin")` gate passes; the
// Revenue panel (which additionally requires manager / admin) is
// omitted from the SSR output. A caller who wants a different SSR
// default (a manager SSR page for a marketing preview) passes their
// own principal.
// ---------------------------------------------------------------------------
export const PUBLIC_READER_PRINCIPAL = {
    id: "public-reader",
    kind: { tag: "human-user" },
    issuer: "vela:dashboard-demo",
    claims: [{ uri: "https://schemas.vela.dev/role", value: "engineer" }],
};

// ---------------------------------------------------------------------------
// Load the shipped compiled dashboard JSON. Used by both `renderCli`
// (which needs no arguments) and `vite.config.mjs`'s middleware.
// ---------------------------------------------------------------------------
export function loadCompiledDashboardJson() {
    const p = resolve(ROOT, "dist", "engineering-metrics.dashboard.compiled.json");
    return JSON.parse(readFileSync(p, "utf8"));
}

export function loadShellHtml() {
    return readFileSync(resolve(ROOT, "index.html"), "utf8");
}

export async function loadSeed() {
    const sales = JSON.parse(
        readFileSync(resolve(ROOT, "seed", "sales.json"), "utf8"),
    );
    const metrics = JSON.parse(
        readFileSync(resolve(ROOT, "seed", "metrics.json"), "utf8"),
    );
    return { sales, metrics };
}

// ---------------------------------------------------------------------------
// Role-gate evaluation — matches the shipped `packages/dashboard`
// `principalSatisfies` logic (D-017 "AND of caveats, `role in (...)`
// is the primary caveat"). Kept as a small inline function here so the
// SSR entry does not need to import the browser-only
// `@vela/dashboard/auth-gate` at Node import time.
// ---------------------------------------------------------------------------
const ROLE_CLAIM_URI = "https://schemas.vela.dev/role";

function principalSatisfies(principal, authorization) {
    if (!authorization || authorization.length === 0) return true;
    if (!principal) return false;
    const roleClaim = principal.claims?.find((c) => c.uri === ROLE_CLAIM_URI);
    const role = roleClaim?.value ?? null;
    // Every authorization record is ANDed; every `roles` list is
    // ORed. A missing `roles` matches any role.
    for (const record of authorization) {
        const allowed = record.roles ?? record.roleAllowlist ?? null;
        if (!allowed || allowed.length === 0) continue;
        if (!role) return false;
        if (!allowed.includes(role)) return false;
    }
    return true;
}

// ---------------------------------------------------------------------------
// Public: compute the SSR-time first-frame payload for each visible
// panel. Returns a `{ panels: { [title]: { columns, rows } }, filters }`
// shape suitable for `<script type="application/json">` embedding.
//
// The mock provider produces the same row shape the client's real
// duckdb-wasm subscription emits, so a client hydrator can drop these
// rows into the chart with no reshape.
// ---------------------------------------------------------------------------
export async function renderInitialPayload({
    compiled,
    sales,
    metrics,
    principal = PUBLIC_READER_PRINCIPAL,
    filterInitial = {},
    nowMs = DEMO_NOW_MS,
}) {
    if (!principalSatisfies(principal, compiled.dashboardAuthorization)) {
        return { panels: {}, filters: {}, dashboardVisible: false };
    }
    const provider = createMockDatasetProvider({ sales, metrics, nowMs });
    const filters = {};
    for (const f of compiled.filters) {
        filters[f.name] = filterInitial[f.name] ?? f.default;
    }
    const panels = {};
    for (const panel of compiled.panels) {
        if (!principalSatisfies(principal, panel.authorization)) {
            // Hidden — no SSR payload (matches the client-side "absent
            // from DOM" semantics).
            continue;
        }
        const sources = panel.visualization?.sources ?? [];
        if (sources.length === 0) {
            panels[panel.title] = { columns: [], rows: [] };
            continue;
        }
        const primary = sources[0];
        try {
            const dataset = await provider.resolve(primary.query, filters);
            const snapshot = await dataset.query();
            panels[panel.title] = {
                columns: snapshot.columns,
                rows: snapshot.rows,
            };
        } catch (err) {
            panels[panel.title] = {
                columns: [],
                rows: [],
                error: String(err?.message ?? err),
            };
        }
    }
    return { panels, filters, dashboardVisible: true };
}

// ---------------------------------------------------------------------------
// HTML rendering — panels' first frame. Each visible panel becomes a
// `<div class="vela-dashboard-ssr-panel">` with the title + a small
// table of first-frame rows. The client swaps this out for the real
// `<vela-chart>` element on hydration.
// ---------------------------------------------------------------------------
function escapeHtml(s) {
    return String(s)
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;")
        .replace(/'/g, "&#39;");
}

function formatCellValue(cell) {
    if (!cell) return "";
    switch (cell.tag) {
        case "string-cell":
            return String(cell.val);
        case "number-cell": {
            const n = Number(cell.val);
            if (!Number.isFinite(n)) return String(cell.val);
            // Keep short — 4 decimals for fractions, integer otherwise.
            return Math.abs(n) < 1 && n !== 0 ? n.toFixed(4) : String(n);
        }
        case "temporal-cell": {
            const ms = Number(cell.val);
            if (!Number.isFinite(ms)) return String(cell.val);
            return new Date(ms).toISOString().slice(0, 16).replace("T", " ");
        }
        default:
            return String(cell.val ?? "");
    }
}

function renderPanelHtml(title, { columns, rows, error }) {
    const safeTitle = escapeHtml(title);
    if (error) {
        return `<div class="vela-dashboard-ssr-panel" data-vela-dashboard-panel-ssr="${safeTitle}">
    <div class="panel-title">${safeTitle}</div>
    <div class="ssr-error">SSR error: ${escapeHtml(error)}</div>
</div>`;
    }
    const displayedRows = rows.slice(0, 8);
    const headerCells = columns
        .map((c) => `<th>${escapeHtml(c.name)}</th>`)
        .join("");
    const bodyRows = displayedRows
        .map((r) => {
            const cells = (r.cells ?? [])
                .map((c) => `<td>${escapeHtml(formatCellValue(c))}</td>`)
                .join("");
            return `<tr>${cells}</tr>`;
        })
        .join("");
    const more =
        rows.length > displayedRows.length
            ? `<tfoot><tr><td colspan="${columns.length}">…and ${rows.length - displayedRows.length} more rows</td></tr></tfoot>`
            : "";
    const rowCountLabel = `${rows.length} row${rows.length === 1 ? "" : "s"}`;
    return `<div class="vela-dashboard-ssr-panel" data-vela-dashboard-panel-ssr="${safeTitle}">
    <div class="panel-title">${safeTitle} <span class="ssr-row-count">(${rowCountLabel}, SSR)</span></div>
    <table class="ssr-table">
        <thead><tr>${headerCells}</tr></thead>
        <tbody>${bodyRows}</tbody>
        ${more}
    </table>
</div>`;
}

/**
 * Render the panels' first-frame HTML + hydration payload.
 *
 * @returns {{ html: string, payload: object }}
 *   `html` — the `<div class="vela-dashboard-panels">…</div>`
 *   subtree to inject into the shell's `#dashboard` mount point.
 *   `payload` — the JSON hydration payload; embed as
 *   `<script type="application/json" id="vela-dashboard-ssr">…</script>`.
 */
export async function renderDashboardHtml({
    compiled,
    sales,
    metrics,
    principal = PUBLIC_READER_PRINCIPAL,
    filterInitial = {},
    nowMs = DEMO_NOW_MS,
}) {
    const payload = await renderInitialPayload({
        compiled,
        sales,
        metrics,
        principal,
        filterInitial,
        nowMs,
    });
    if (!payload.dashboardVisible) {
        return {
            html: `<div class="vela-dashboard-ssr" data-vela-dashboard-name="${escapeHtml(compiled.name)}" data-vela-dashboard-ssr-hidden="true">
    <p class="ssr-notice">Dashboard hidden — the SSR principal does not satisfy the role gate.</p>
</div>`,
            payload,
        };
    }
    const panelHtml = compiled.panels
        .map((p) => {
            const rec = payload.panels[p.title];
            if (!rec) return ""; // hidden per role gate
            return renderPanelHtml(p.title, rec);
        })
        .filter(Boolean)
        .join("\n");
    const html = `<div class="vela-dashboard-panels vela-dashboard-panels-ssr" data-vela-dashboard-ssr="${escapeHtml(compiled.name)}">
${panelHtml}
</div>`;
    return { html, payload };
}

// ---------------------------------------------------------------------------
// Shell composition — takes the shipped `index.html` verbatim and
// injects the SSR'd panel subtree into `#dashboard` + the hydration
// payload script into `<body>`.
// ---------------------------------------------------------------------------

/** JSON embedding — <-escape so an injected `</script>` can't close the tag. */
function escapeJsonForScript(json) {
    return json.split("<").join("\\u003c");
}

/** BigInt-safe JSON — the wire cells use BigInt for `temporal-cell.val`. */
export function stringifyPayload(payload) {
    return JSON.stringify(payload, (_k, v) => (typeof v === "bigint" ? { __bigint: v.toString() } : v));
}

export function injectIntoShell({ shellHtml, panelsHtml, payloadJson }) {
    // Replace the empty `#dashboard` mount with the SSR'd panels. The
    // shell uses `<div id="dashboard" data-testid="dashboard"></div>`
    // as the mount point; we substitute in the SSR subtree.
    const withPanels = shellHtml.replace(
        /<div id="dashboard"([^>]*)><\/div>/,
        (_m, attrs) => `<div id="dashboard"${attrs}>${panelsHtml}</div>`,
    );
    // Append the hydration payload script + a data-attribute
    // marker before the closing </body>.
    const scriptTag = `<script type="application/json" id="vela-dashboard-ssr">${escapeJsonForScript(payloadJson)}</script>`;
    return withPanels
        .replace("<body>", '<body data-vela-dashboard-ssr="true">')
        .replace("</body>", `${scriptTag}\n    </body>`);
}

// ---------------------------------------------------------------------------
// Public: one-shot "give me the full HTML for a request" convenience.
// ---------------------------------------------------------------------------
export async function renderFullPage({
    compiled = null,
    shellHtml = null,
    sales = null,
    metrics = null,
    principal = PUBLIC_READER_PRINCIPAL,
    filterInitial = {},
    nowMs = DEMO_NOW_MS,
} = {}) {
    const c = compiled ?? loadCompiledDashboardJson();
    const shell = shellHtml ?? loadShellHtml();
    const seed = sales && metrics
        ? { sales, metrics }
        : await loadSeed();
    const { html: panelsHtml, payload } = await renderDashboardHtml({
        compiled: c,
        sales: seed.sales,
        metrics: seed.metrics,
        principal,
        filterInitial,
        nowMs,
    });
    return injectIntoShell({
        shellHtml: shell,
        panelsHtml,
        payloadJson: stringifyPayload(payload),
    });
}

// ---------------------------------------------------------------------------
// CLI entry — `node src/ssr.mjs [outfile]` writes the SSR shell to
// `outfile` or stdout. Used by the "static-file" alternative path
// documented in the README's SSR follow-up section.
// ---------------------------------------------------------------------------
async function main() {
    const outfile = process.argv[2];
    const html = await renderFullPage();
    if (outfile) {
        const { writeFileSync } = await import("node:fs");
        writeFileSync(outfile, html, "utf8");
        // eslint-disable-next-line no-console
        console.error(`ssr: wrote ${html.length} bytes to ${outfile}`);
    } else {
        process.stdout.write(html);
    }
}

const isDirectRun = (() => {
    try {
        const scriptPath = fileURLToPath(import.meta.url);
        return process.argv[1] && resolve(process.argv[1]) === scriptPath;
    } catch {
        return false;
    }
})();

if (isDirectRun) {
    main().catch((err) => {
        // eslint-disable-next-line no-console
        console.error("ssr: fatal", err);
        process.exit(1);
    });
}
