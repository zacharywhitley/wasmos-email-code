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

import { readFileSync, writeFileSync, mkdirSync, existsSync, copyFileSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { homedir } from "node:os";
import {
    MapDashboardResolver,
    compileDashboardSource,
    compileSource,
} from "@wasmos/visualization-ir";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(HERE, "..");
const VIZ_DIR = resolve(ROOT, "viz");
const DIST_DIR = resolve(ROOT, "dist");
const PUBLIC_DIR = resolve(ROOT, "public");
const OUT = resolve(DIST_DIR, "engineering-metrics.dashboard.compiled.json");

// ---------------------------------------------------------------------------
// DuckLink core wasm — build-time copy. The @wasmos/dataset-ducklink
// provider `fetch`es `/ducklink_core.wasm` at runtime; Vite serves
// `public/` at the root. We copy the wasm from the sibling DuckLink
// checkout so the demo works without vendoring the 43 MB binary in
// this repo.
//
// Search order:
//   1. `${DUCKLINK_DIR}/web/public/ducklink_core.wasm` — the file
//      the DuckLink web demo prepares (via `cp ../target/wasm32-
//      wasip2/release/ducklink_core.wasm .`); usually the freshest
//      copy after a `cd ~/git/ducklink && make core`.
//   2. `${DUCKLINK_DIR}/target/wasm32-wasip2/release/ducklink_core.wasm`
//      — the raw cargo-component output.
//
// If neither exists AND `public/ducklink_core.wasm` is already
// present (a caller manually staged it), skip silently. Otherwise
// print a clear error pointing at DuckLink's build instructions.
// ---------------------------------------------------------------------------
const DUCKLINK_DIR = process.env["DUCKLINK_DIR"] ?? resolve(homedir(), "git", "ducklink");
const DUCKLINK_CANDIDATE_PATHS = [
    resolve(DUCKLINK_DIR, "web", "public", "ducklink_core.wasm"),
    resolve(DUCKLINK_DIR, "target", "wasm32-wasip2", "release", "ducklink_core.wasm"),
];
const DUCKLINK_STAGED_PATH = resolve(PUBLIC_DIR, "ducklink_core.wasm");

function copyDucklinkCoreWasm() {
    for (const src of DUCKLINK_CANDIDATE_PATHS) {
        if (existsSync(src)) {
            mkdirSync(PUBLIC_DIR, { recursive: true });
            copyFileSync(src, DUCKLINK_STAGED_PATH);
            const sizeMb = (statSync(src).size / (1024 * 1024)).toFixed(1);
            console.log(`copied ducklink_core.wasm (${sizeMb} MB) from ${src.replace(homedir(), "~")}`);
            return;
        }
    }
    if (existsSync(DUCKLINK_STAGED_PATH)) {
        const sizeMb = (statSync(DUCKLINK_STAGED_PATH).size / (1024 * 1024)).toFixed(1);
        console.log(`ducklink_core.wasm (${sizeMb} MB) already staged at public/; leaving as-is`);
        return;
    }
    console.error("");
    console.error("error: ducklink_core.wasm not found and not already staged");
    console.error("");
    console.error("The @wasmos/dataset-ducklink provider needs a copy of the DuckLink");
    console.error("core wasip2 component. Neither of these paths exists:");
    for (const p of DUCKLINK_CANDIDATE_PATHS) {
        console.error(`  - ${p.replace(homedir(), "~")}`);
    }
    console.error("");
    console.error("Fix (one-time):");
    console.error("  git clone https://github.com/tegmentum/ducklink ~/git/ducklink");
    console.error("  cd ~/git/ducklink");
    console.error("  # see README.md for wasi-sdk + DuckDB prerequisites");
    console.error("  make core");
    console.error("");
    console.error("Or point DUCKLINK_DIR at your ducklink checkout:");
    console.error("  DUCKLINK_DIR=/path/to/ducklink pnpm --filter @wasmos/example-vela-dashboard build");
    console.error("");
    console.error("Or manually stage the wasm at examples/vela-dashboard/public/ducklink_core.wasm");
    console.error("(any wasip2 build of DuckLink's core component works).");
    console.error("");
    process.exit(1);
}

copyDucklinkCoreWasm();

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
