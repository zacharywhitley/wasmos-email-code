// examples/reactive-cross-tab — cross-tab sync demo for @vela/reactive.
//
// Wires a single shared cell (`sharedNote`) whose value is:
//   - updated when the local <input> fires an `input` event
//     (via an `eventCell` → `effect` pipeline),
//   - broadcast to every other tab on this origin via
//     `syncAcrossDocuments`,
//   - reflected back into the local <input>, the <output>, and a
//     running history log via three `derive` / `effect` bindings.
//
// The demo is a live artifact of D-014's constraint 6 ("removing
// Vela degrades, doesn't destroy") — if this script fails to load,
// the input still accepts text; only the cross-tab reflection is
// missing.
//
// Note the `@vela/reactive/graph` import — `makeValueCell` is
// exported from the graph subpath because a cross-doc scenario
// needs a shared mutable value cell as its source of truth; the
// triad's `compute` returns a read-only cell (memoized), which is
// the wrong shape for something that receives remote updates via
// `syncAcrossDocuments`.

import { installGlobal, derive, effect, syncAcrossDocuments, eventCell } from "@vela/reactive";
import { makeValueCell } from "@vela/reactive/graph";

// Register the shared cell on the global registry so
// `syncAcrossDocuments` can locate it by key.
const g = installGlobal();
const sharedNote = makeValueCell("", "sharedNote");
g.cells.sharedNote = sharedNote;

// Local input → shared cell. `eventCell` yields a Cell<string> the
// graph can consume like any other dep; the effect writes each
// keystroke into the shared cell (which then broadcasts).
const noteInput = eventCell("#note", "input");
effect([noteInput], () => {
    const v = noteInput.get();
    if (typeof v === "string") sharedNote.set(v);
});

// Shared cell → local input (for values arriving from remote tabs).
// `derive` writes to a DOM element's shape-appropriate slot: for an
// <input>, that's `.value`. Programmatic `.value` writes do NOT
// dispatch `input` events, so this does not cycle with the eventCell
// above.
derive("#note", [sharedNote], (values) =>
    String(Object.values(values)[0] ?? ""),
);

// Shared cell → visible echo.
derive("#echo", [sharedNote], (values) =>
    String(Object.values(values)[0] ?? ""),
);

// Cross-tab sync — one line, BroadcastChannel-backed.
syncAcrossDocuments("sharedNote");

// Running history — prepend every observed value (local or remote).
const historyEl = document.getElementById("history");
effect([sharedNote], (values) => {
    const v = String(Object.values(values)[0] ?? "");
    const line = `${new Date().toLocaleTimeString()}  ${JSON.stringify(v)}`;
    historyEl.textContent = line + "\n" + historyEl.textContent;
});
