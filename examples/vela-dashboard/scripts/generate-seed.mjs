// Generate the demo's seed data — sales.json + metrics.json.
//
// The plan doc calls for ~200 sales rows and ~500 metrics rows across
// a 7-day range with realistic-looking noise. This script emits both
// files with a deterministic linear-congruential PRNG so every
// checkout produces byte-identical seed data — reviewers can diff a
// panel's rendered output against a stable baseline.
//
// Not wired into the build (the seed files are committed). Re-run
// this script when the schema shape or aggregation windowing needs
// to change; commit the regenerated files as part of that change.

import { writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const SEED_DIR = resolve(HERE, "..", "seed");

// Deterministic PRNG (Mulberry32) — same-seed same-sequence across
// runs and platforms.
function rng(seed) {
    let a = seed >>> 0;
    return function next() {
        a = (a + 0x6d2b79f5) >>> 0;
        let t = a;
        t = Math.imul(t ^ (t >>> 15), t | 1);
        t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
        return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
}

// Anchor timestamp — the demo pretends "now" is 2026-08-08T12:00:00Z
// so aggregated buckets are stable regardless of when a reviewer
// runs the demo. Filter values like "last-24h" get resolved against
// the loader's live `Date.now()`, but the underlying rows always
// span the seven days ending at this anchor.
const ANCHOR_MS = Date.parse("2026-08-08T12:00:00Z");
const DAY_MS = 24 * 60 * 60 * 1000;
const WEEK_MS = 7 * DAY_MS;

const REGIONS = ["us-west", "us-east", "eu-central", "apac"];
const SERVICES = ["api-gateway", "auth", "dataset", "viz"];

// ---------------------------------------------------------------------------
// Sales — 200 rows of (ts, region, amount).
// Regions cycle round-robin so every region shows up in every filter
// window; amounts are uniform 100–10000. Timestamps drift from anchor
// backwards over 7 days.
// ---------------------------------------------------------------------------
function generateSales() {
    const rand = rng(0xa1b2c3d4);
    const rows = [];
    for (let i = 0; i < 200; i++) {
        // Evenly space rows across the 7-day window with jitter.
        const bucketMs = ANCHOR_MS - WEEK_MS + (WEEK_MS * i) / 200;
        const jitter = (rand() - 0.5) * (WEEK_MS / 200) * 0.9;
        const ts = new Date(Math.round(bucketMs + jitter)).toISOString();
        const region = REGIONS[i % REGIONS.length];
        const amount = Math.round(100 + rand() * 9900);
        rows.push({ ts, region, amount });
    }
    // Sort by ts so downstream aggregations don't have to.
    rows.sort((a, b) => a.ts.localeCompare(b.ts));
    return rows;
}

// ---------------------------------------------------------------------------
// Metrics — 500 rows of (ts, kind, service, value_ms, value_bool).
// Kind alternates deterministically:
//   80% latency: value_ms is a lognormal-ish shape (10..3000ms)
//   20% error:   value_bool is true ~1% of the time
// ---------------------------------------------------------------------------
function generateMetrics() {
    const rand = rng(0xdeadbeef);
    const rows = [];
    for (let i = 0; i < 500; i++) {
        const bucketMs = ANCHOR_MS - WEEK_MS + (WEEK_MS * i) / 500;
        const jitter = (rand() - 0.5) * (WEEK_MS / 500) * 0.9;
        const ts = new Date(Math.round(bucketMs + jitter)).toISOString();
        const service = SERVICES[i % SERVICES.length];
        const isLatency = rand() < 0.8;
        if (isLatency) {
            // Lognormal-ish: base ~ exp(uniform(2, 7)) ≈ 7..1000ms
            // with a fat tail up to ~3000ms.
            const u = 2 + rand() * 5;
            const value_ms = Math.min(3000, Math.round(Math.exp(u)));
            rows.push({
                ts,
                kind: "latency",
                service,
                value_ms,
                value_bool: null,
            });
        } else {
            const value_bool = rand() < 0.05; // ~5% within error rows
            // ≈ 20% error rows * 5% = ~1% overall error rate — matches
            // the plan doc's "~1% error rate" callout.
            rows.push({
                ts,
                kind: "error",
                service,
                value_ms: null,
                value_bool,
            });
        }
    }
    rows.sort((a, b) => a.ts.localeCompare(b.ts));
    return rows;
}

function writeJson(name, data) {
    const path = resolve(SEED_DIR, name);
    writeFileSync(path, JSON.stringify(data, null, 2) + "\n", "utf8");
    console.log(`wrote ${name} (${data.length} rows)`);
}

writeJson("sales.json", generateSales());
writeJson("metrics.json", generateMetrics());
