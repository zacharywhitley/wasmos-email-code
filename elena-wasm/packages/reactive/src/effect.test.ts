// @vela/reactive — effect tests.
//
// Covers:
//   - initial run on registration.
//   - batching: N dep flips in one tick → 1 effect run.
//   - idempotence: same deps → same effect (deriveFn is a pure
//     function of {key: value}; effect's callback should be
//     re-runnable without observable divergence).
//   - runs on the tick after a change, not synchronously.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { effect } from "./effect.js";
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

describe("effect — lifecycle", () => {
  it("runs once on registration with initial values", () => {
    setupDom(`<input id="a" value="init">`);
    const spy = vi.fn();
    effect(["#a"], spy);
    flushSync();
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith({ "#a": "init" });
  });

  it("does NOT run synchronously — the initial run is scheduled", () => {
    setupDom(`<input id="a" value="x">`);
    const spy = vi.fn();
    effect(["#a"], spy);
    // No flushSync yet — the effect should not have fired.
    expect(spy).not.toHaveBeenCalled();
    flushSync();
    expect(spy).toHaveBeenCalledTimes(1);
  });
});

describe("effect — batching", () => {
  it("coalesces many dep flips in one tick into one run", () => {
    setupDom(`<input id="a" value="0"><input id="b" value="0">`);
    const spy = vi.fn();
    effect(["#a", "#b"], spy);
    flushSync(); // drain the initial run
    spy.mockClear();

    // 5 rapid changes, all before the next flush.
    dispatchInput(document.querySelector("#a")!, "1");
    dispatchInput(document.querySelector("#a")!, "2");
    dispatchInput(document.querySelector("#a")!, "3");
    dispatchInput(document.querySelector("#b")!, "9");
    dispatchInput(document.querySelector("#b")!, "10");
    // Nothing has run yet — everything is queued.
    expect(spy).not.toHaveBeenCalled();

    flushSync();
    // ONE effect run, with the FINAL values.
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith({ "#a": "3", "#b": "10" });
  });

  it("subsequent ticks each produce one run", () => {
    setupDom(`<input id="a" value="">`);
    const spy = vi.fn();
    effect(["#a"], spy);
    flushSync();
    spy.mockClear();

    dispatchInput(document.querySelector("#a")!, "one");
    flushSync();
    dispatchInput(document.querySelector("#a")!, "two");
    flushSync();
    dispatchInput(document.querySelector("#a")!, "three");
    flushSync();

    expect(spy).toHaveBeenCalledTimes(3);
    expect(spy.mock.calls.map((c) => (c[0] as Record<string, unknown>)["#a"])).toEqual([
      "one",
      "two",
      "three",
    ]);
  });
});

describe("effect — idempotence", () => {
  it("re-running the same effect body with the same deps yields the same observable state", () => {
    setupDom(`<input id="a" value="42">`);
    const log: string[] = [];
    const body = (values: Record<string, unknown>): void => {
      // Write into an external observable; a re-run should overwrite
      // to the same value, not append or diverge.
      log.length = 0;
      log.push(String(values["#a"]));
    };
    effect(["#a"], body);
    flushSync();
    expect(log).toEqual(["42"]);
    flushSync(); // forced re-flush — no dep change, so nothing schedules.
    expect(log).toEqual(["42"]);

    dispatchInput(document.querySelector("#a")!, "42");
    // Same value — `set` no-ops, no re-schedule.
    flushSync();
    expect(log).toEqual(["42"]);
  });
});

describe("effect — dispose", () => {
  it("stops firing after dispose()", () => {
    setupDom(`<input id="a" value="">`);
    const spy = vi.fn();
    const handle = effect(["#a"], spy);
    flushSync();
    expect(spy).toHaveBeenCalledTimes(1);

    handle.dispose();
    dispatchInput(document.querySelector("#a")!, "x");
    flushSync();
    expect(spy).toHaveBeenCalledTimes(1); // no new call
  });
});
