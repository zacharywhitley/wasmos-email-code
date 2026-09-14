// vela-viz-ir example — main entry.
//
// D-018 Phase-3 pipeline:
//
//   .viz source
//      ↓  @wasmos/visualization-ir compileSource()
//   CompiledVisualization
//      ↓  chart.setVisualization()
//   <vela-chart> renders with the IR-declared mark type + intent
//   interactions; setData() delivers rows separately.
//
// Data delivery — the .viz declares a SQL query, but this example
// does NOT execute it. Phase-2's wasmos:dataset provider is the
// delivery seam; a Phase-4 DBSP integration would supply live
// deltas. Here we hard-code a static dataset that matches the
// schema declared in the .viz source.

import { compileSource } from "@wasmos/visualization-ir";
import { defineVelaChart } from "@wasmos/visualization/vela-chart";
import vizSource from "../viz/quarterly-revenue.viz?raw";

const chart = document.querySelector("vela-chart");
const nameEl = document.getElementById("viz-name");
const markTypeEl = document.getElementById("mark-type");
const rolesEl = document.getElementById("required-roles");
const rowCountEl = document.getElementById("row-count");
const selectionEl = document.getElementById("selection-display");
const sourceEl = document.getElementById("viz-source");
const compiledEl = document.getElementById("viz-compiled");

defineVelaChart();

sourceEl.textContent = vizSource;

let compiled;
try {
    compiled = compileSource(vizSource);
} catch (err) {
    compiledEl.textContent = err && err.display ? err.display(vizSource) : String(err);
    throw err;
}

compiledEl.textContent = JSON.stringify(compiled, null, 2);
nameEl.textContent = compiled.name;
markTypeEl.textContent = compiled.marks[0]?.type ?? "—";
rolesEl.textContent = compiled.requiredRoles.length > 0
    ? compiled.requiredRoles.join(", ")
    : "(none)";

// Hand the compiled shape to the chart. The chart mirrors the
// declared mark type onto its `type` attribute for external CSS +
// test hooks; interaction defaults (click → emit-selection) already
// match the IR's declared behaviour so no extra wiring is needed.
chart.setVisualization(compiled);

// Deliver rows separately — same as any other <vela-chart> use.
// Schema matches the .viz declaration.
const DATASET = {
    columns: [
        { name: "quarter", type: { tag: "string-type" } },
        { name: "line", type: { tag: "string-type" } },
        { name: "amount", type: { tag: "number-type" } },
    ],
    rows: [
        row(str("Q1"), str("Hardware"), num(120)),
        row(str("Q2"), str("Hardware"), num(140)),
        row(str("Q3"), str("Hardware"), num(160)),
        row(str("Q4"), str("Hardware"), num(180)),
        row(str("Q1"), str("Software"), num(80)),
        row(str("Q2"), str("Software"), num(110)),
        row(str("Q3"), str("Software"), num(150)),
        row(str("Q4"), str("Software"), num(200)),
    ],
};

chart.setData(DATASET);

const runtime = chart.getRuntime();
if (runtime) {
    rowCountEl.textContent = String(runtime.getState().dataset.rows.length);
    runtime.subscribe((event) => {
        rowCountEl.textContent = String(event.state.dataset.rows.length);
        renderSelection(event.state.selection);
    });
}

chart.addEventListener("vela-chart-selection", (evt) => {
    renderSelection(evt.detail.selection);
});

function renderSelection(selection) {
    if (!selection || selection.rows.length === 0) {
        selectionEl.textContent = "(none)";
        return;
    }
    const labels = selection.rows
        .map((r) => cellString(r.cells[0]))
        .filter(Boolean);
    selectionEl.textContent = labels.join(", ");
}

function cellString(cell) {
    if (!cell) return null;
    if (cell.tag === "string-cell") return cell.val;
    if (cell.tag === "number-cell") return String(cell.val);
    return null;
}

function row(...cells) {
    return { cells };
}
function str(val) {
    return { tag: "string-cell", val };
}
function num(val) {
    return { tag: "number-cell", val };
}
