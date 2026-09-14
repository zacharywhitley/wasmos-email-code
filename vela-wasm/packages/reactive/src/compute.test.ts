// @vela/reactive — compute tests.
//
// Covers:
//   - .get() returns the current value.
//   - .subscribe(fn) fires on change; unsubscribe stops it.
//   - memoization: same input map → no recompute (Object.is on
//     result).
//   - a downstream `derive` picks up the recomputed value.
//   - a compute over another compute (dep chain) — memoization still
//     holds transitively.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { compute } from "./compute.js";
import { derive } from "./derive.js";
import { flushSync, __resetSchedulerForTests } from "./scheduler.js";
import { __resetDomCellCacheForTests } from "./dom-cell.js";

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

describe("compute — get + subscribe", () => {
  it("get() returns the initial computed value", () => {
    setupDom(`<input id="a" value="7">`);
    const doubled = compute(["#a"], ({ "#a": a }) => Number(a) * 2);
    expect(doubled.get()).toBe(14);
  });

  it("subscribe fires with the new value on dep change", () => {
    setupDom(`<input id="a" value="1">`);
    const doubled = compute(["#a"], ({ "#a": a }) => Number(a) * 2);
    const spy = vi.fn();
    doubled.subscribe(spy);

    dispatchInput(document.querySelector("#a")!, "5");
    flushSync();
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(10);
  });

  it("unsubscribe stops the notifications", () => {
    setupDom(`<input id="a" value="0">`);
    const cell = compute(["#a"], ({ "#a": a }) => Number(a));
    const spy = vi.fn();
    const unsub = cell.subscribe(spy);

    dispatchInput(document.querySelector("#a")!, "1");
    flushSync();
    expect(spy).toHaveBeenCalledTimes(1);

    unsub();
    dispatchInput(document.querySelector("#a")!, "2");
    flushSync();
    expect(spy).toHaveBeenCalledTimes(1);
  });
});

describe("compute — memoization", () => {
  it("does not re-run computeFn if the effective input is unchanged", () => {
    // Setting an input to the same value must not re-run compute.
    setupDom(`<input id="a" value="42">`);
    const fn = vi.fn(({ "#a": a }: Record<string, unknown>) => Number(a) + 1);
    const cell = compute(["#a"], fn);
    // Force initial compute so the counter reflects only *change*-driven runs.
    cell.get();
    fn.mockClear();

    // Set to the SAME string value → the value-cell short-circuits
    // on Object.is; compute never sees a dirty.
    dispatchInput(document.querySelector("#a")!, "42");
    flushSync();
    expect(fn).not.toHaveBeenCalled();
    expect(cell.get()).toBe(43);
  });

  it("skips subscribe notification when the result equals the cached value", () => {
    setupDom(`<input id="a" value="0">`);
    // Compute always returns a constant — dep flips change the input
    // but the OUTPUT is memoized.
    const cell = compute(["#a"], () => "constant");
    cell.get();
    const spy = vi.fn();
    cell.subscribe(spy);

    dispatchInput(document.querySelector("#a")!, "changed");
    flushSync();
    // computeFn was called (its input flipped), but its result was
    // the same string — no subscribe notification.
    expect(spy).not.toHaveBeenCalled();
  });
});

describe("compute — chained through derive", () => {
  it("propagates through a compute → derive chain", () => {
    setupDom(`<input id="a" value="3"><output id="out"></output>`);
    const squared = compute(["#a"], ({ "#a": a }) => Number(a) ** 2);
    derive("#out", [squared], (values) => String(Object.values(values)[0]));
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("9");

    dispatchInput(document.querySelector("#a")!, "4");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("16");
  });
});

describe("compute — chained compute → compute", () => {
  it("dep chain: compute over another compute", () => {
    setupDom(`<input id="a" value="2">`);
    const doubled = compute(["#a"], ({ "#a": a }) => Number(a) * 2);
    const plusOne = compute([doubled], (values) => Number(Object.values(values)[0]) + 1);
    expect(plusOne.get()).toBe(5);

    dispatchInput(document.querySelector("#a")!, "10");
    flushSync();
    expect(plusOne.get()).toBe(21);
  });
});

describe("compute — read-only", () => {
  it("throws on .set()", () => {
    setupDom(`<input id="a" value="1">`);
    const cell = compute(["#a"], () => 0);
    // The public type is ReadonlyCell<T>; the mutable shape leaks
    // internally. Verify the guard fires at runtime.
    const asAny = cell as unknown as { set: (v: unknown) => void };
    expect(() => asAny.set(999)).toThrow(/read-only/);
  });
});
