// <vela-chart> example — main entry.
//
// Boot sequence:
//   1. Register the <vela-chart> custom element.
//   2. Seed a static (category, value) dataset via setData(...).
//   3. Wire the "Add bar" button to apply-delta with one positive row.
//   4. Wire the "Clear selection" button to setSelection({rows: []}).
//   5. Listen for vela-chart-selection events (D-018 property 3 —
//      selection-as-relation writes coming OUT of the renderer).

import { defineVelaChart } from "@wasmos/visualization/vela-chart";

const statusEl = document.getElementById("status");
const rowCountEl = document.getElementById("row-count");
const selectionEl = document.getElementById("selection-display");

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

const DATASET = {
    columns: [
        { name: "category", type: { tag: "string-type" } },
        { name: "value", type: { tag: "number-type" } },
    ],
    rows: SEED_ROWS,
};

let extraBarIndex = 0;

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
    const state = chart.getRuntime().getState();
    if (rowCountEl) rowCountEl.textContent = String(state.dataset.rows.length);
}

function renderSelection(selection) {
    if (!selectionEl) return;
    if (selection.rows.length === 0) {
        selectionEl.textContent = "(none)";
        return;
    }
    // First cell is the category label; extract it for a compact readout.
    const labels = selection.rows
        .map((r) => (r.cells[0] && r.cells[0].tag === "string-cell" ? r.cells[0].val : "?"))
        .join(", ");
    selectionEl.textContent = labels;
}

function boot() {
    defineVelaChart();
    const chart = document.querySelector("vela-chart");
    if (!chart) throw new Error("vela-chart mount point not in DOM");

    chart.setData(DATASET);
    refreshRowCount(chart);

    // D-018 property 3 — the renderer emits a vela-chart-selection
    // event whenever a user click writes to the selection relation.
    // This is the OUTgoing side of "selection as first-class
    // relation". A cross-view host wires this to another chart's
    // setSelection to link the two.
    chart.addEventListener("vela-chart-selection", (ev) => {
        renderSelection(ev.detail.selection);
    });

    const addBtn = document.getElementById("btn-add-bar");
    if (addBtn) {
        addBtn.addEventListener("click", () => {
            extraBarIndex++;
            chart.applyDelta({
                positive: [
                    row(
                        cellString(`Foxtrot-${extraBarIndex}`),
                        cellNumber(10 + extraBarIndex * 4),
                    ),
                ],
                negative: [],
            });
            refreshRowCount(chart);
            setStatus(`applied delta: +1 bar (Foxtrot-${extraBarIndex})`);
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
