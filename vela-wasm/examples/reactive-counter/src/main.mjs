// examples/reactive-counter — Reactivity 101 for @vela/reactive.
//
// Demonstrates the full triad on one page:
//
//   derive   — writes `a + b` into <output id="sum">.
//   compute  — memoized `(a + b)²`, exposed as a reactive cell.
//   effect   — logs "a=… b=… c=…" into a status line whenever any
//              of the three inputs changes.
//   subscribe— the compute cell's `.subscribe(fn)` pushes each new
//              squared value into a running log.
//
// The page is intentionally minimal — the primitives read from
// `<input>` elements and write to `<output>` elements via
// CSS-selector references, per D-014's "HTML remains primary"
// constraint. Removing this script leaves a working form.

import { derive, effect, compute, flushSync } from "@vela/reactive";

// derive: sum of a and b, written to #sum.
derive("#sum", ["#a", "#b"], ({ "#a": a, "#b": b }) =>
    String(Number(a) + Number(b)),
);

// compute: (a + b)² as a memoized reactive cell.
const squaredCell = compute(["#a", "#b"], ({ "#a": a, "#b": b }) => {
    const s = Number(a) + Number(b);
    return s * s;
});

// Reflect the compute cell into #squared via derive-over-compute.
derive("#squared", [squaredCell], (values) =>
    String(Object.values(values)[0]),
);

// effect: log every input change. Idempotent — rebuilding the
// status line is safe to re-run on any dep flip.
const statusEl = document.getElementById("status");
effect(["#a", "#b", "#c"], ({ "#a": a, "#b": b, "#c": c }) => {
    statusEl.textContent = `a=${a} b=${b} c=${c}   (tick @ ${new Date().toLocaleTimeString()})`;
});

// subscribe: append each new squared value to a running log so the
// memoization behavior is visible — the log ONLY grows when
// `compute`'s output actually changes (typing "3" into an input
// already at "3" produces no new line).
const logEl = document.getElementById("squared-log");
squaredCell.subscribe((next) => {
    const line = document.createElement("div");
    line.textContent = `squared → ${next}`;
    logEl.appendChild(line);
    // Keep the log at a manageable size.
    while (logEl.childElementCount > 40) logEl.removeChild(logEl.firstChild);
    logEl.scrollTop = logEl.scrollHeight;
});

// Force one synchronous flush so first paint already reflects the
// wiring — otherwise the outputs show "…" until the next paint
// frame. `flushSync` is a scheduler escape hatch documented for
// exactly this "kick the initial render" case.
flushSync();

// Boot marker for e2e specs.
document.documentElement.setAttribute("data-vela-reactive-ready", "");
