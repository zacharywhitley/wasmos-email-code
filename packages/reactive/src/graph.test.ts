// @vela/reactive — graph substrate tests.
//
// The graph substrate is what all three primitives reduce to;
// cycles must throw here so the failure mode is consistent
// regardless of which primitive introduces the loop.
//
// Public API note: cycles are STRUCTURALLY impossible through the
// ordinary `derive` / `effect` / `compute` surface — a fresh node
// can't appear in its own transitive deps because it doesn't exist
// yet. The cycle-detection code path exists as a safety net for:
//   - future extensions that let a cell's deps mutate post-registration,
//   - hand-built cells the framework tier might introduce,
//   - accidental self-references from a caller passing a cell to a
//     primitive that then invalidates it.
// We exercise (b) here by handing the graph a cell whose deps
// include itself.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { compute } from "./compute.js";
import { derive } from "./derive.js";
import { effect } from "./effect.js";
import { flushSync, __resetSchedulerForTests } from "./scheduler.js";
import { __resetDomCellCacheForTests } from "./dom-cell.js";
import { makeComputedCell, makeValueCell } from "./graph.js";
import type { Cell } from "./graph.js";

function setupDom(html: string): void {
  document.body.innerHTML = html;
}

function dispatchInput(el: Element, value: string): void {
  (el as HTMLInputElement).value = value;
  el.dispatchEvent(new Event("input", { bubbles: true }));
}

beforeEach(() => {
  __resetSchedulerForTests();
  __resetDomCellCacheForTests();
});

afterEach(() => {
  __resetSchedulerForTests();
  document.body.innerHTML = "";
});

describe("graph — cycle detection", () => {
  it("throws when a cell in the dep chain has a self-referential loop", () => {
    // Build cellA, then splice cellA into its own deps so it depends
    // on itself. Registering any node that consumes cellA must throw
    // when checkForCycle's DFS visits cellA twice on one path.
    const cellA = makeValueCell(0, "A");
    (cellA.node.deps as Set<Cell<unknown>>).add(cellA);

    expect(() =>
      makeComputedCell([cellA], () => 0, "consumer"),
    ).toThrow(/cycle detected/);
  });

  it("throws when the chain loops back through an intermediate", () => {
    // Build A → B → A: cellA depends on cellB, cellB depends on cellA.
    const cellA = makeValueCell(0, "A");
    const cellB = makeValueCell(0, "B");
    (cellA.node.deps as Set<Cell<unknown>>).add(cellB);
    (cellB.node.deps as Set<Cell<unknown>>).add(cellA);

    expect(() =>
      makeComputedCell([cellA], () => 0, "consumer"),
    ).toThrow(/cycle detected/);
  });

  it("legitimate compute chains do NOT trigger the cycle check", () => {
    setupDom(`<input id="a" value="1">`);
    const c1 = compute(["#a"], ({ "#a": a }) => Number(a) + 1);
    const c2 = compute([c1], (v) => Number(Object.values(v)[0]) + 1);
    const c3 = compute([c2], (v) => Number(Object.values(v)[0]) + 1);
    expect(c3.get()).toBe(4);
  });
});

describe("graph — cross-primitive propagation", () => {
  it("value cell → compute → derive → effect all fire on the same tick", () => {
    setupDom(`<input id="a" value="1"><output id="o"></output>`);
    const c = compute(["#a"], ({ "#a": a }) => Number(a) * 10);
    derive("#o", [c], (v) => String(Object.values(v)[0]));
    let seen: unknown = null;
    effect([c], (v) => {
      seen = Object.values(v)[0];
    });
    flushSync();
    expect(document.querySelector("#o")!.textContent).toBe("10");
    expect(seen).toBe(10);

    dispatchInput(document.querySelector("#a")!, "7");
    flushSync();
    expect(document.querySelector("#o")!.textContent).toBe("70");
    expect(seen).toBe(70);
  });
});
