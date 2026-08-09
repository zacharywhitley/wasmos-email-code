// Demo dataset provider — the DuckDB-wasm variant.
//
// `createDatasetProvider({ dataset, nowMs })` wraps a shipped
// `@wasmos/dataset` `Dataset` (in this landing, produced by
// `createDuckDbWasmDataset` — a real DuckDB engine running inside a
// Worker-hosted wasm module) into the `DatasetProvider` shape the
// `@vela/dashboard` runtime consumes.
//
// The provider's only job is to translate the dashboard's opaque
// filter + selection params ("time-range" name, `sel_Error rate`
// value shape) into the SQL-bindable named params (`$start`, `$end`,
// `$sel_start`, `$sel_end`) the panel queries expect, then hand a
// per-call `Dataset` back that:
//
//   - `query()` re-runs the underlying `dataset.query(spec)` with
//     the params baked in — so the initial resolution reflects the
//     current filter window.
//   - `subscribe()` runs the same query and returns a subscription
//     that emits the initial snapshot + poll-driven deltas from the
//     underlying DuckDB engine (the poll cadence matches the DuckDB
//     Rust reference — 250 ms).
//
// A previous landing of this demo shipped a JS-only mock provider
// that aggregated hand-authored seed rows. The current landing swaps
// that for a real duckdb-wasm sidecar; the entire dashboard shell,
// filter cells, selection linking, policy gates, and router-sync are
// unaware which underlying engine is in use.
//
// The mock aggregation code is preserved under
// `src/demo-data-mock.mjs` so tests can still exercise the JS path
// without booting wasm.

import salesJson from "../seed/sales.json";
import metricsJson from "../seed/metrics.json";

// ---------------------------------------------------------------------------
// Time-range filter → concrete (start, end) UNIX millis pair. Same
// resolution the mock provider used — the dashboard passes an opaque
// filter name; the provider knows how to translate that to a window.
// ---------------------------------------------------------------------------
export function resolveTimeRange(rangeName, nowMs = Date.now()) {
    const day = 24 * 60 * 60 * 1000;
    switch (rangeName) {
        case "last-1h":
            return { start: nowMs - 60 * 60 * 1000, end: nowMs };
        case "last-24h":
            return { start: nowMs - day, end: nowMs };
        case "last-7d":
            return { start: nowMs - 7 * day, end: nowMs };
        case "last-30d":
            return { start: nowMs - 30 * day, end: nowMs };
        default:
            return { start: nowMs - day, end: nowMs };
    }
}

// Anchor the seed timeline to a fixed date. The seed rows themselves
// span the 7 days ending at this anchor — treating "now" as the
// anchor lets time-range filters exercise the seed data without
// requiring the reviewer to be running the demo on a specific date.
// A production provider reads `Date.now()` directly.
export const DEMO_NOW_MS = Date.parse("2026-08-08T12:00:00Z");

// ---------------------------------------------------------------------------
// Seed loader — returns the JSON row arrays. Kept for tooling
// consumers (Playwright helpers, mock provider) that want the raw
// rows.
// ---------------------------------------------------------------------------
export async function loadDemoSeed() {
    return { sales: salesJson, metrics: metricsJson };
}

// ---------------------------------------------------------------------------
// SQL seed — `CREATE TABLE` + batched `INSERT INTO` for both tables.
// The array is fed to `createDuckDbWasmDataset({ sqlSeed })` — each
// statement executes in order against the fresh in-Worker DuckDB.
//
// Batches 100 rows per INSERT to keep individual statements small
// enough for a comfortable duckdb-wasm parse without producing a
// single giant SQL string.
// ---------------------------------------------------------------------------
export function buildSqlSeed({ sales, metrics }) {
    const stmts = [];

    stmts.push(`
        CREATE TABLE sales (
            ts       TIMESTAMP,
            region   VARCHAR,
            amount   INTEGER
        )
    `);
    stmts.push(`
        CREATE TABLE metrics (
            ts         TIMESTAMP,
            kind       VARCHAR,
            service    VARCHAR,
            value_ms   INTEGER,
            value_bool BOOLEAN
        )
    `);

    for (const chunk of chunked(sales, 100)) {
        const values = chunk
            .map((r) =>
                `(${sqlTs(r.ts)}, ${sqlStr(r.region)}, ${sqlNum(r.amount)})`,
            )
            .join(", ");
        stmts.push(`INSERT INTO sales VALUES ${values}`);
    }
    for (const chunk of chunked(metrics, 100)) {
        const values = chunk
            .map((r) =>
                `(${sqlTs(r.ts)}, ${sqlStr(r.kind)}, ${sqlStr(r.service)}, ${sqlNum(r.value_ms)}, ${sqlBool(r.value_bool)})`,
            )
            .join(", ");
        stmts.push(`INSERT INTO metrics VALUES ${values}`);
    }

    return stmts;
}

function* chunked(arr, size) {
    for (let i = 0; i < arr.length; i += size) {
        yield arr.slice(i, i + size);
    }
}

function sqlStr(s) {
    if (s === null || s === undefined) return "NULL";
    return `'${String(s).replace(/'/g, "''")}'`;
}

function sqlNum(n) {
    if (n === null || n === undefined) return "NULL";
    return String(n);
}

function sqlTs(iso) {
    if (iso === null || iso === undefined) return "NULL";
    // DuckDB's TIMESTAMP literal accepts an ISO string with a space
    // separator. We keep the `T` form and cast — DuckDB accepts both.
    return `TIMESTAMP '${String(iso).replace(/'/g, "''")}'`;
}

function sqlBool(b) {
    if (b === null || b === undefined) return "NULL";
    return b ? "TRUE" : "FALSE";
}

// ---------------------------------------------------------------------------
// Selection extraction — the runtime passes the raw selection value
// verbatim under `sel_<panel-title>`. The "Error rate" chart's
// `vela-chart-selection` events carry `{ rows: [...] }`; a caller
// (or a Playwright hook) can also publish a `{ startMs, endMs }`
// shape directly via `handle.publishSelection`. Both are honored.
// ---------------------------------------------------------------------------
export function extractSelectionWindow(selVal) {
    if (!selVal) return null;
    if (typeof selVal !== "object") return null;
    if (typeof selVal.startMs === "number" && typeof selVal.endMs === "number") {
        return { startMs: selVal.startMs, endMs: selVal.endMs };
    }
    if (Array.isArray(selVal.rows) && selVal.rows.length > 0) {
        const stamps = selVal.rows
            .map((r) => {
                const cell = r?.cells?.[0];
                if (!cell) return null;
                if (cell.tag === "temporal-cell") return Number(cell.val);
                return null;
            })
            .filter((v) => v !== null);
        if (stamps.length === 0) return null;
        return { startMs: Math.min(...stamps), endMs: Math.max(...stamps) };
    }
    return null;
}

// ---------------------------------------------------------------------------
// Public API — build a DatasetProvider that binds an underlying
// Dataset (a `createDuckDbWasmDataset` handle in this demo) to the
// dashboard's opaque filter + selection params.
// ---------------------------------------------------------------------------
export function createDatasetProvider({ dataset, nowMs = DEMO_NOW_MS }) {
    return {
        async resolve(query, params = {}) {
            // Bake the dashboard-shape params into the named-param
            // bindings the panel SQL expects.
            const rangeName = params["time-range"] ?? "last-24h";
            const { start, end } = resolveTimeRange(rangeName, nowMs);
            const selWin = extractSelectionWindow(params["sel_Error rate"]);
            const namedParams = [
                { name: "start", value: { tag: "temporal-value", val: BigInt(start) } },
                { name: "end", value: { tag: "temporal-value", val: BigInt(end) } },
            ];
            const scoped = selWin ?? { startMs: start, endMs: end };
            namedParams.push({
                name: "sel_start",
                value: { tag: "temporal-value", val: BigInt(scoped.startMs) },
            });
            namedParams.push({
                name: "sel_end",
                value: { tag: "temporal-value", val: BigInt(scoped.endMs) },
            });

            const spec = {
                sql: query,
                parameters: { tag: "named", val: namedParams },
            };

            // Pre-run the query once so any SQL / bind error surfaces
            // at resolve time (the dashboard reports resolve failures
            // per-panel; a subscribe-time error would fire later and
            // read as flakiness).
            const snapshot = await dataset.query(spec);

            // Return a small `Dataset` whose `subscribe` re-runs the
            // parameterised query against the underlying DuckDB. The
            // dashboard's `subscribe` call passes an empty positional
            // parameters list; the pre-bound spec is what actually
            // runs against duckdb-wasm.
            return wrapPreboundDataset(dataset, spec, snapshot);
        },
    };
}

// ---------------------------------------------------------------------------
// A Dataset facade that carries pre-baked params. `query` / `subscribe`
// delegate to the underlying `dataset` handle with the pre-baked spec
// so the dashboard consumer's parameter-less subscribe call still
// runs the parameterised SQL against duckdb-wasm.
//
// A production DatasetProvider might instead defer to the underlying
// Dataset directly — but the dashboard host's contract is that each
// `resolve` closes over the current filter / selection params, so
// the pre-bake pattern lines up cleanly.
// ---------------------------------------------------------------------------
function wrapPreboundDataset(underlying, boundSpec, initialSnapshot) {
    return {
        async query() {
            return initialSnapshot;
        },
        async subscribe() {
            return underlying.subscribe(boundSpec);
        },
        async apply(spec) {
            return underlying.apply(spec);
        },
    };
}
