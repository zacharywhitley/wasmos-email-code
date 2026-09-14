// Mock in-JS DatasetProvider — the pre-duckdb-wasm variant of the
// dashboard's dataset backend. Runs the same four aggregations in
// JavaScript over the hand-authored seed rows so tests can exercise
// the dashboard shell without booting a wasm module.
//
// The shipping demo boots `@wasmos/dataset-duckdb-wasm` via
// `src/demo-data.mjs` instead — this file is kept for reference and
// for a future test path that opts into the JS-only shape.
//
// The provider matches the dashboard-consumed `DatasetProvider`
// shape (`resolve(query, params) -> Promise<Dataset>`) exactly; a
// caller swaps between this provider and the duckdb-wasm one with a
// single import change.

import {
    DEMO_NOW_MS,
    resolveTimeRange,
    extractSelectionWindow,
} from "./time-range.mjs";

// ---------------------------------------------------------------------------
// Cell / row helpers — the wire shape @wasmos/dataset consumes.
// ---------------------------------------------------------------------------
const str = (val) => ({ tag: "string-cell", val });
const num = (val) => ({ tag: "number-cell", val });
const tsc = (isoOrMs) => ({
    tag: "temporal-cell",
    val: BigInt(
        typeof isoOrMs === "number"
            ? isoOrMs
            : Date.parse(isoOrMs),
    ),
});
const row = (...cells) => ({ cells });

// ---------------------------------------------------------------------------
// Column-shape declarations. Every query below returns rows shaped by
// one of these column arrays; the panel's `.viz` file declares the
// same shape.
// ---------------------------------------------------------------------------
const COLS_REVENUE = [
    { name: "region", type: { tag: "string-type" } },
    { name: "revenue", type: { tag: "number-type" } },
];
const COLS_LATENCY = [
    { name: "ts", type: { tag: "temporal-type" } },
    { name: "service", type: { tag: "string-type" } },
    { name: "p99", type: { tag: "number-type" } },
];
const COLS_ERROR_RATE = [
    { name: "ts", type: { tag: "temporal-type" } },
    { name: "service", type: { tag: "string-type" } },
    { name: "error_rate", type: { tag: "number-type" } },
];
const COLS_TOP_ERRORS = [
    { name: "service", type: { tag: "string-type" } },
    { name: "n", type: { tag: "number-type" } },
];

// ---------------------------------------------------------------------------
// Aggregations — pure functions over the seed arrays.
// ---------------------------------------------------------------------------
function aggregateRevenueByRegion(salesRows, startMs, endMs) {
    const totals = new Map();
    for (const r of salesRows) {
        const ts = Date.parse(r.ts);
        if (ts < startMs || ts > endMs) continue;
        totals.set(r.region, (totals.get(r.region) ?? 0) + r.amount);
    }
    return Array.from(totals.entries())
        .sort((a, b) => a[0].localeCompare(b[0]))
        .map(([region, revenue]) => row(str(region), num(revenue)));
}

function hourBucket(msSinceEpoch) {
    const hourMs = 60 * 60 * 1000;
    return Math.floor(msSinceEpoch / hourMs) * hourMs;
}

function aggregateLatencyP99(metricsRows, startMs, endMs) {
    const buckets = new Map();
    for (const m of metricsRows) {
        if (m.kind !== "latency") continue;
        const ts = Date.parse(m.ts);
        if (ts < startMs || ts > endMs) continue;
        const b = hourBucket(ts);
        const key = `${b}|${m.service}`;
        if (!buckets.has(key)) buckets.set(key, { b, service: m.service, samples: [] });
        buckets.get(key).samples.push(m.value_ms);
    }
    const out = [];
    for (const { b, service, samples } of buckets.values()) {
        samples.sort((a, b) => a - b);
        const idx = Math.max(0, Math.floor(0.99 * (samples.length - 1)));
        out.push(row(tsc(b), str(service), num(samples[idx])));
    }
    out.sort((a, b) => {
        const at = Number(a.cells[0].val);
        const bt = Number(b.cells[0].val);
        if (at !== bt) return at - bt;
        return a.cells[1].val.localeCompare(b.cells[1].val);
    });
    return out;
}

function aggregateErrorRate(metricsRows, startMs, endMs) {
    const buckets = new Map();
    for (const m of metricsRows) {
        if (m.kind !== "error") continue;
        const ts = Date.parse(m.ts);
        if (ts < startMs || ts > endMs) continue;
        const b = hourBucket(ts);
        const key = `${b}|${m.service}`;
        if (!buckets.has(key)) buckets.set(key, { b, service: m.service, sum: 0, n: 0 });
        const bucket = buckets.get(key);
        bucket.sum += m.value_bool ? 1 : 0;
        bucket.n += 1;
    }
    const out = [];
    for (const { b, service, sum, n } of buckets.values()) {
        if (n === 0) continue;
        out.push(row(tsc(b), str(service), num(sum / n)));
    }
    out.sort((a, b) => {
        const at = Number(a.cells[0].val);
        const bt = Number(b.cells[0].val);
        if (at !== bt) return at - bt;
        return a.cells[1].val.localeCompare(b.cells[1].val);
    });
    return out;
}

function aggregateTopErrors(metricsRows, startMs, endMs) {
    const counts = new Map();
    for (const m of metricsRows) {
        if (m.kind !== "error" || !m.value_bool) continue;
        const ts = Date.parse(m.ts);
        if (ts < startMs || ts > endMs) continue;
        counts.set(m.service, (counts.get(m.service) ?? 0) + 1);
    }
    return Array.from(counts.entries())
        .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
        .slice(0, 5)
        .map(([service, n]) => row(str(service), num(n)));
}

const QUERY_KIND = {
    REVENUE: "revenue",
    LATENCY: "latency",
    ERROR_RATE: "error_rate",
    TOP_ERRORS: "top_errors",
};

function detectQueryKind(sql) {
    if (sql.includes("SUM(amount)")) return QUERY_KIND.REVENUE;
    if (sql.includes("quantile_cont(value_ms")) return QUERY_KIND.LATENCY;
    if (sql.includes("avg(CAST(value_bool AS INT))")) return QUERY_KIND.ERROR_RATE;
    if (sql.includes("count(*)") && sql.includes("kind='error'")) return QUERY_KIND.TOP_ERRORS;
    return null;
}

// ---------------------------------------------------------------------------
// Public API — build a DatasetProvider from the loaded seed data.
// ---------------------------------------------------------------------------
export function createMockDatasetProvider({ sales, metrics, nowMs = DEMO_NOW_MS }) {
    return {
        async resolve(query, params = {}) {
            const kind = detectQueryKind(query);
            if (kind === null) {
                throw new Error(
                    `demo-data-mock provider: unrecognised query\n${query}`,
                );
            }
            const rangeName = params["time-range"] ?? "last-24h";
            const { start, end } = resolveTimeRange(rangeName, nowMs);

            let columns;
            let rows;
            switch (kind) {
                case QUERY_KIND.REVENUE:
                    columns = COLS_REVENUE;
                    rows = aggregateRevenueByRegion(sales, start, end);
                    break;
                case QUERY_KIND.LATENCY:
                    columns = COLS_LATENCY;
                    rows = aggregateLatencyP99(metrics, start, end);
                    break;
                case QUERY_KIND.ERROR_RATE:
                    columns = COLS_ERROR_RATE;
                    rows = aggregateErrorRate(metrics, start, end);
                    break;
                case QUERY_KIND.TOP_ERRORS: {
                    columns = COLS_TOP_ERRORS;
                    const selWin = extractSelectionWindow(params["sel_Error rate"]);
                    const scoped = selWin ?? { startMs: start, endMs: end };
                    rows = aggregateTopErrors(
                        metrics,
                        scoped.startMs ?? start,
                        scoped.endMs ?? end,
                    );
                    break;
                }
            }
            return staticDataset(columns, rows);
        },
    };
}

// ---------------------------------------------------------------------------
// A trivial `Dataset` that returns the same pre-computed dataset
// snapshot on every query / subscribe. Ignores the SQL — real
// aggregation happens in `createMockDatasetProvider.resolve` above.
// ---------------------------------------------------------------------------
function staticDataset(columns, rows) {
    const snapshot = { columns, rows };
    return {
        async query() {
            return snapshot;
        },
        async subscribe() {
            const pending = [{ tag: "initial", val: snapshot }];
            let closed = false;
            const waiters = [];
            return {
                async next() {
                    if (closed) return null;
                    const p = pending.shift();
                    if (p) return p;
                    return new Promise((resolve) => waiters.push(resolve));
                },
                close() {
                    if (closed) return;
                    closed = true;
                    for (const w of waiters.splice(0)) w(null);
                },
                [Symbol.asyncDispose]() {
                    if (closed) return;
                    closed = true;
                    for (const w of waiters.splice(0)) w(null);
                },
            };
        },
        async apply() {
            throw new Error("demo-data-mock staticDataset is read-only");
        },
    };
}
