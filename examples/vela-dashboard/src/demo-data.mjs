// Demo dataset provider — the (b) landing per the plan doc's "Data
// model" section: a `createMockDataset`-backed provider that runs
// the aggregations in JavaScript over hand-authored seed rows.
//
// `createDatasetProvider(seed)` returns a `DatasetProvider` shape the
// @vela/dashboard host understands. On each `resolve(query, params)`
// call it:
//
//   1. Parses the panel's SQL query enough to pick which base
//      relation (sales / metrics) and which aggregation to run.
//   2. Honors `$start` / `$end` (from the dashboard's time-range
//      filter) and `$sel_start` / `$sel_end` (from a selection edge)
//      to bound the row set.
//   3. Runs the aggregation in JS and packages the result as a
//      `createMockDataset` handle whose initial `subscribe.next()`
//      returns the aggregated rows.
//
// A real deployment swaps this whole file for a DuckDB / DBSP-backed
// provider. The dashboard runtime itself doesn't care — every
// aggregation lives here, not in the runtime.

// NOTE: we intentionally do NOT use `createMockDataset` here even
// though it advertises the right shape. That helper's `subscribe`
// runs its WHERE-clause sniff over the SQL, which for our panels
// references base-table columns (`kind`, `ts`, `region`, ...) that
// don't exist on our pre-aggregated result rows — the sniff would
// filter down to zero rows on every subscribe. Instead we hand back
// a minimal Dataset that ignores the SQL entirely and returns the
// pre-computed aggregation as the first (and only) subscription
// update. A production DuckDB provider would parse the SQL properly
// and never hit this issue.

// ---------------------------------------------------------------------------
// Time-range filter → concrete (start, end) UNIX millis pair.
// The filter values are the option strings declared in the dashboard
// `filter time-range` block.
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

// Aggregations don't emit nulls anywhere so a `nullCell` helper
// isn't needed by this file.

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
    // Group latency samples by (hour-bucket, service). Compute p99
    // per bucket via the plain "sort + pick index" definition
    // (quantile_cont with linear interpolation degenerates to this
    // for small buckets and the demo's bucket sizes are small).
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
        // p99: the sample below which 99% of observations fall. For a
        // sorted list of length N, that's index floor(0.99 * (N - 1)).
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
    // avg(CAST(value_bool AS INT)) per (hour, service).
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

// ---------------------------------------------------------------------------
// Query dispatch — SQL string sniff. Real providers parse; the demo
// keys on stable substrings that the compiled queries carry verbatim.
// ---------------------------------------------------------------------------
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
// Selection extraction — the runtime passes the raw selection value
// verbatim under `sel_<panel-title>`. The "Error rate" chart's
// `vela-chart-selection` events carry `{ rows: [...] }`; a caller
// (or a Playwright hook) can also publish a `{ startMs, endMs }`
// shape directly via `handle.publishSelection`. Both are honored.
// ---------------------------------------------------------------------------
function extractSelectionWindow(selVal) {
    if (!selVal) return null;
    if (typeof selVal !== "object") return null;
    if (typeof selVal.startMs === "number" && typeof selVal.endMs === "number") {
        return { startMs: selVal.startMs, endMs: selVal.endMs };
    }
    if (Array.isArray(selVal.rows) && selVal.rows.length > 0) {
        // Assume selection rows carry a temporal cell in position 0 —
        // matches the "Error rate" panel's schema.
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
// Public API — build a DatasetProvider from the loaded seed data.
// ---------------------------------------------------------------------------
export function createDatasetProvider({ sales, metrics, nowMs = DEMO_NOW_MS }) {
    return {
        async resolve(query, params = {}) {
            const kind = detectQueryKind(query);
            if (kind === null) {
                throw new Error(
                    `demo-data provider: unrecognised query (no matching aggregation fixture)\n${query}`,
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
                    // Selection window from "Error rate" — panel title
                    // becomes the params key `sel_Error rate`.
                    const selWin = extractSelectionWindow(
                        params["sel_Error rate"],
                    );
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
// aggregation happens in `createDatasetProvider.resolve` above; this
// wrapper's only job is to hand the result to the runtime.
// `subscribe` emits ONE `initial` update and then blocks forever
// (never emits a delta, never signals drain) — matching how a
// static aggregation would behave under a pull loop.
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
                    // No further deltas — park the waiter until close.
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
            throw new Error("demo-data staticDataset is read-only");
        },
    };
}

// ---------------------------------------------------------------------------
// Seed loader — imports the two JSON files. Vite's ?raw / JSON
// handling loads the file at bundle time; a Node consumer would use
// fs.readFileSync.
// ---------------------------------------------------------------------------
export async function loadDemoSeed() {
    // Vite transforms `.json` imports into JS modules without the
    // `with { type: "json" }` assertion (see main.mjs comment).
    const [sales, metrics] = await Promise.all([
        import("../seed/sales.json").then((m) => m.default),
        import("../seed/metrics.json").then((m) => m.default),
    ]);
    return { sales, metrics };
}
