// Pure-JS time-range + selection helpers shared between the browser
// (main.mjs → demo-data.mjs) and the Node SSR entry (ssr.mjs).
//
// Extracted from `demo-data.mjs` so ssr.mjs can consume the same
// constants + helpers WITHOUT going through the JSON-import chain
// that demo-data.mjs's `import salesJson from "../seed/sales.json"`
// establishes. Node CLI invocation of ssr.mjs needs to avoid pulling
// in ESM JSON imports (which require the `with { type: "json" }`
// import attribute Vite adds automatically and Node does not).

// Anchor the seed timeline to a fixed date. The seed rows themselves
// span the 7 days ending at this anchor — treating "now" as the
// anchor lets time-range filters exercise the seed data without
// requiring the reviewer to be running the demo on a specific date.
// A production provider reads `Date.now()` directly.
export const DEMO_NOW_MS = Date.parse("2026-08-08T12:00:00Z");

/**
 * Time-range filter name → concrete (start, end) UNIX millis pair.
 * The dashboard passes an opaque filter name; the provider translates
 * it to a window. Mirrors the resolver the demo shipped with the
 * initial landing.
 */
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

/**
 * Extract a `{ startMs, endMs }` window from the raw selection value
 * a chart publishes. The Error-rate chart emits
 * `{ rows: [{ cells: [...] }] }`; programmatic publishes carry
 * `{ startMs, endMs }` directly. Both are honored.
 */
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
