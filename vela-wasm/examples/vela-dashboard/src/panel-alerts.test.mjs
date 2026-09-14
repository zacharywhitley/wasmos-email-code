// Panel-alerts unit tests — the notifications wiring exercised in
// isolation from the dashboard mount.
//
// Focus:
//   - `maxErrorRate` picks the max value across row cells.
//   - `wireErrorRateAlerts` fires a notification on threshold cross.
//   - Debounce: doesn't re-fire within the cooldown window.
//   - `hasFired` resets when the value drops back below the threshold.
//   - `wrapDatasetProviderWithSniff` identifies the error-rate query
//     by its SQL fragment + delegates every other query verbatim.

import { describe, expect, it, vi } from "vitest";
import { createInMemoryNotifications } from "@wasmos/notifications";
import {
    maxErrorRate,
    wireErrorRateAlerts,
    wrapDatasetProviderWithSniff,
} from "./panel-alerts.mjs";

// The Error-rate panel's rows shape — same cell tags the dashboard's
// mock + duckdb-wasm providers produce.
function row(tsMs, service, rate) {
    return {
        cells: [
            { tag: "temporal-cell", val: BigInt(tsMs) },
            { tag: "string-cell", val: service },
            { tag: "number-cell", val: rate },
        ],
    };
}

describe("maxErrorRate", () => {
    it("returns null for an empty rows array", () => {
        expect(maxErrorRate([])).toBe(null);
    });

    it("picks the maximum value from the third cell", () => {
        const rows = [
            row(1, "billing", 0.01),
            row(1, "web", 0.07),
            row(1, "api", 0.03),
        ];
        expect(maxErrorRate(rows)).toBeCloseTo(0.07);
    });

    it("ignores rows without a numeric third cell", () => {
        const rows = [
            row(1, "billing", 0.02),
            { cells: [{ tag: "temporal-cell", val: 1n }] },
        ];
        expect(maxErrorRate(rows)).toBeCloseTo(0.02);
    });
});

describe("wireErrorRateAlerts", () => {
    it("is a no-op when threshold is null (opt-in wiring)", async () => {
        const store = createInMemoryNotifications();
        const spy = vi.spyOn(store, "post");
        const cb = wireErrorRateAlerts({ notifications: store, threshold: null });
        await cb([row(1, "web", 0.99)]);
        expect(spy).not.toHaveBeenCalled();
    });

    it("fires exactly one notification when the max crosses the threshold", async () => {
        const store = createInMemoryNotifications();
        const spy = vi.spyOn(store, "post");
        const cb = wireErrorRateAlerts({
            notifications: store,
            threshold: 0.05,
            cooldownMs: 60_000,
        });
        await cb([row(1, "web", 0.08)]);
        expect(spy).toHaveBeenCalledTimes(1);
        const call = spy.mock.calls[0][0];
        expect(call.severity).toBe("warning");
        expect(call.title).toMatch(/error rate/i);
        expect(call.body).toContain("8.00%");
        expect(call.targetPrincipal).toBeUndefined();
        expect(call.source).toBe("dashboard");
    });

    it("debounces within the cooldown window (no re-post)", async () => {
        const store = createInMemoryNotifications();
        const spy = vi.spyOn(store, "post");
        let now = 1_000_000;
        const cb = wireErrorRateAlerts({
            notifications: store,
            threshold: 0.05,
            cooldownMs: 60_000,
            now: () => now,
        });
        await cb([row(1, "web", 0.10)]);
        now += 30_000; // 30s later — inside the cooldown
        await cb([row(1, "web", 0.10)]);
        expect(spy).toHaveBeenCalledTimes(1);
        now += 60_000; // now 90s past the first fire — past cooldown
        await cb([row(1, "web", 0.10)]);
        expect(spy).toHaveBeenCalledTimes(2);
    });

    it("resets the hasFired flag when the value drops below threshold", async () => {
        const store = createInMemoryNotifications();
        const spy = vi.spyOn(store, "post");
        let now = 1_000_000;
        const cb = wireErrorRateAlerts({
            notifications: store,
            threshold: 0.05,
            cooldownMs: 60_000,
            now: () => now,
        });
        await cb([row(1, "web", 0.10)]); // fires
        await cb([row(1, "web", 0.02)]); // drops → resets hasFired
        await cb([row(1, "web", 0.08)]); // crosses again → fires
        expect(spy).toHaveBeenCalledTimes(2);
    });

    it("does not fire when every row is below threshold", async () => {
        const store = createInMemoryNotifications();
        const spy = vi.spyOn(store, "post");
        const cb = wireErrorRateAlerts({
            notifications: store,
            threshold: 0.05,
            cooldownMs: 60_000,
        });
        await cb([row(1, "web", 0.02), row(1, "api", 0.03)]);
        expect(spy).not.toHaveBeenCalled();
    });
});

describe("wrapDatasetProviderWithSniff", () => {
    it("identifies the error-rate query by its SQL fragment", async () => {
        const errorRateSql =
            "SELECT date_trunc('hour', ts) AS ts, service, avg(CAST(value_bool AS INT)) AS error_rate FROM metrics WHERE kind='error' AND ts BETWEEN $start AND $end GROUP BY 1, 2 ORDER BY 1";
        const otherSql =
            "SELECT region, SUM(amount) FROM sales WHERE ts BETWEEN $start AND $end GROUP BY region";
        const rowsSeen = [];
        const underlying = {
            resolve: async () => makeStubDataset([row(1, "web", 0.08)]),
        };
        const wrapped = wrapDatasetProviderWithSniff(underlying, async (rows) => {
            rowsSeen.push(rows);
        });

        // Non-matching query — provider returns the underlying dataset
        // unwrapped, so subscribing does NOT hit the sniff.
        const ds1 = await wrapped.resolve(otherSql, {});
        const sub1 = await ds1.subscribe({});
        await sub1.next();
        expect(rowsSeen).toHaveLength(0);

        // Matching query — provider wraps the dataset; the initial
        // pump surfaces the rows through the sniff.
        const ds2 = await wrapped.resolve(errorRateSql, {});
        const sub2 = await ds2.subscribe({});
        await sub2.next();
        // Microtask flush.
        await new Promise((r) => queueMicrotask(r));
        expect(rowsSeen).toHaveLength(1);
        expect(rowsSeen[0]).toHaveLength(1);
    });
});

// Simple test-only Dataset: emits one `initial` update then blocks.
function makeStubDataset(rows) {
    const snapshot = { columns: [], rows };
    return {
        async query() {
            return snapshot;
        },
        async subscribe() {
            let delivered = false;
            let closed = false;
            const waiters = [];
            return {
                async next() {
                    if (closed) return null;
                    if (!delivered) {
                        delivered = true;
                        return { tag: "initial", val: snapshot };
                    }
                    return new Promise((resolve) => waiters.push(resolve));
                },
                close() {
                    closed = true;
                    for (const w of waiters.splice(0)) w(null);
                },
            };
        },
        async apply() {
            throw new Error("read-only");
        },
    };
}
