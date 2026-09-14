// <vela-chart> example — main entry.
//
// Two modes:
//
//   Static (D-018 Phase-1) — hard-coded (category, value) dataset.
//   "Add bar" emits an apply-delta directly on the chart; clicking
//   a bar writes to the selection relation and dispatches
//   vela-chart-selection.
//
//   Live (D-018 Phase-2) — subscribes to a mock @wasmos/dataset
//   provider via subscribeToChart. The chart's setData / applyDelta
//   are driven by the subscription's initial + delta updates.
//   "Add bar" mutates the underlying store (mock.push); the delta
//   fans out through the WIT `subscription` handle. Toggling modes
//   drops the active subscription and restores the static payload.

import { defineVelaChart } from "@wasmos/visualization/vela-chart";
import { createMockDataset } from "@wasmos/dataset/mock";
import { subscribeToChart } from "@wasmos/dataset/vela-chart";

const statusEl = document.getElementById("status");
const rowCountEl = document.getElementById("row-count");
const selectionEl = document.getElementById("selection-display");
const modeDisplayEl = document.getElementById("mode-display");
const modeStaticBtn = document.getElementById("btn-mode-static");
const modeLiveBtn = document.getElementById("btn-mode-live");

function setStatus(msg) {
    if (statusEl) statusEl.textContent = msg;
}

const SEED_ROWS = [
    row(cellString("Alpha"), cellNumber(12)),
    row(cellString("Bravo"), cellNumber(28)),
    row(cellString("Charlie"), cellNumber(19)),
    row(cellString("Delta"), cellNumber(35)),
    row(cellString("Echo"), cellNumber(22)),
];

const COLUMNS = [
    { name: "category", type: { tag: "string-type" } },
    { name: "value", type: { tag: "number-type" } },
];

const DATASET = {
    columns: COLUMNS,
    rows: SEED_ROWS,
};

let extraBarIndex = 0;

/**
 * Current mode ("static" | "live") + the active live-mode
 * subscription / mock handle so the toggle can tear the wiring
 * down cleanly.
 */
const state = {
    mode: "static",
    liveSubscription: null,
    mockHandle: null,
};

function row(...cells) {
    return { cells };
}
function cellString(val) {
    return { tag: "string-cell", val };
}
function cellNumber(val) {
    return { tag: "number-cell", val };
}

function refreshRowCount(chart) {
    const rt = chart.getRuntime();
    if (rt && rowCountEl) rowCountEl.textContent = String(rt.getState().dataset.rows.length);
}

function renderSelection(selection) {
    if (!selectionEl) return;
    if (selection.rows.length === 0) {
        selectionEl.textContent = "(none)";
        return;
    }
    const labels = selection.rows
        .map((r) => (r.cells[0] && r.cells[0].tag === "string-cell" ? r.cells[0].val : "?"))
        .join(", ");
    selectionEl.textContent = labels;
}

function setMode(chart, next) {
    if (next === state.mode) return;
    tearDownLive();
    state.mode = next;
    modeStaticBtn?.setAttribute("aria-pressed", String(next === "static"));
    modeLiveBtn?.setAttribute("aria-pressed", String(next === "live"));
    if (modeDisplayEl) modeDisplayEl.textContent = next;
    if (next === "static") {
        chart.setData(DATASET);
        // Poll after the microtask so the render observed the fresh
        // dataset before we read it back.
        queueMicrotask(() => refreshRowCount(chart));
        setStatus("static mode: hard-coded dataset");
    } else {
        wireLive(chart).catch((err) => {
            console.error("[vela-chart] live-mode wire failed:", err);
            setStatus(`live wire failed: ${err?.message ?? String(err)}`);
        });
    }
}

async function wireLive(chart) {
    const handle = createMockDataset({
        columns: COLUMNS,
        rows: SEED_ROWS.slice(),
    });
    state.mockHandle = handle;
    state.liveSubscription = await subscribeToChart(
        handle.dataset,
        {
            sql: "SELECT category, value FROM sales",
            parameters: { tag: "positional", val: [] },
        },
        chart,
        {
            onError: (err) => {
                console.error("[vela-chart] subscription error:", err);
                setStatus(`subscription error: ${err?.message ?? String(err)}`);
            },
        },
    );
    // Give the subscribe wrapper's pull loop room to deliver the
    // initial payload before the row count is polled.
    queueMicrotask(() => refreshRowCount(chart));
    setStatus("live mode: subscribed to mock provider");
}

function tearDownLive() {
    if (state.liveSubscription) {
        state.liveSubscription.close();
        state.liveSubscription = null;
    }
    state.mockHandle = null;
}

function boot() {
    defineVelaChart();
    const chart = document.querySelector("vela-chart");
    if (!chart) throw new Error("vela-chart mount point not in DOM");

    // Start in static mode with the hard-coded dataset.
    chart.setData(DATASET);
    refreshRowCount(chart);

    chart.addEventListener("vela-chart-selection", (ev) => {
        renderSelection(ev.detail.selection);
    });

    modeStaticBtn?.addEventListener("click", () => setMode(chart, "static"));
    modeLiveBtn?.addEventListener("click", () => setMode(chart, "live"));

    const addBtn = document.getElementById("btn-add-bar");
    if (addBtn) {
        addBtn.addEventListener("click", () => {
            extraBarIndex++;
            const newRow = row(
                cellString(`Foxtrot-${extraBarIndex}`),
                cellNumber(10 + extraBarIndex * 4),
            );
            if (state.mode === "live" && state.mockHandle) {
                // Live mode: mutate the underlying store — the
                // subscription's poller notices and fans out a delta
                // that lands on the chart via applyDelta.
                state.mockHandle.mutate.push(newRow);
                queueMicrotask(() => refreshRowCount(chart));
                setStatus(
                    `mutated store: +1 row (Foxtrot-${extraBarIndex}) via subscription`,
                );
            } else {
                chart.applyDelta({
                    positive: [newRow],
                    negative: [],
                });
                refreshRowCount(chart);
                setStatus(`applied delta: +1 bar (Foxtrot-${extraBarIndex})`);
            }
        });
    }

    const clearBtn = document.getElementById("btn-clear-selection");
    if (clearBtn) {
        clearBtn.addEventListener("click", () => {
            chart.setSelection({ rows: [] });
            renderSelection({ rows: [] });
            setStatus("selection cleared");
        });
    }

    setStatus("ready");
    document.documentElement.setAttribute("data-wasmos-ready", "");
}

try {
    boot();
} catch (err) {
    console.error("[vela-chart] boot failed:", err);
    setStatus(
        `boot failed: ${err && err.message ? err.message : String(err)}`,
    );
    document.documentElement.setAttribute(
        "data-wasmos-error",
        err && err.message ? err.message : String(err),
    );
}
