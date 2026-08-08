// Build step — compiles the `.dashboard.viz` file (plus its four
// sibling panel `.viz` files) into a single JSON manifest the
// runtime consumes via `loadDashboard(json)`.
//
// Runs as `node scripts/build-dashboard.mjs` from the example's
// package directory, or (via the `build` script) before every `vite
// build`. Emits `dist/engineering-metrics.dashboard.compiled.json`.
//
// The compiled manifest is a wire artefact — an in-browser
// alternative to compiling every reload. This mirrors the
// `vela-viz-ir` CLI's build-time role: keep the browser bundle free
// of the compiler.

import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import {
    MapDashboardResolver,
    compileDashboardSource,
    compileSource,
} from "@wasmos/visualization-ir";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(HERE, "..");
const VIZ_DIR = resolve(ROOT, "viz");
const DIST_DIR = resolve(ROOT, "dist");
const OUT = resolve(DIST_DIR, "engineering-metrics.dashboard.compiled.json");

const PANEL_FILES = [
    "revenue-by-region.viz",
    "latency-p99.viz",
    "error-rate.viz",
    "top-errors-table.viz",
];
const DASHBOARD_FILE = "engineering-metrics.dashboard.viz";

const resolver = new MapDashboardResolver();
for (const filename of PANEL_FILES) {
    const src = readFileSync(resolve(VIZ_DIR, filename), "utf8");
    let compiled;
    try {
        compiled = compileSource(src);
    } catch (err) {
        console.error(`compile failed: ${filename}`);
        if (err && typeof err.display === "function") {
            console.error(err.display(src));
        } else {
            console.error(err);
        }
        process.exit(1);
    }
    resolver.insert(compiled.name, compiled);
}

const dashboardSrc = readFileSync(resolve(VIZ_DIR, DASHBOARD_FILE), "utf8");
let compiledDashboard;
try {
    compiledDashboard = compileDashboardSource(dashboardSrc, resolver);
} catch (err) {
    console.error(`compile failed: ${DASHBOARD_FILE}`);
    if (err && typeof err.display === "function") {
        console.error(err.display(dashboardSrc));
    } else {
        console.error(err);
    }
    process.exit(1);
}

mkdirSync(DIST_DIR, { recursive: true });
writeFileSync(OUT, JSON.stringify(compiledDashboard, null, 2) + "\n", "utf8");
console.log(
    `compiled ${DASHBOARD_FILE}: ${compiledDashboard.panels.length} panel(s), ${compiledDashboard.filters.length} filter(s), ${compiledDashboard.selectionGraph.length} selection-link(s) → ${OUT.replace(ROOT + "/", "")}`,
);
