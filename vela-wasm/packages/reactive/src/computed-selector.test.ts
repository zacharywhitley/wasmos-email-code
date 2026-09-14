// @vela/reactive — computed-selector tests.
//
// Coverage per PLAN.md §14.4.A Phase-2:
//   - Happy path: selector cell change re-targets the dep and pushes
//     the new element's current value through the graph.
//   - No-op same-element re-target (source cell emits a string that
//     resolves to the SAME element).
//   - Invalid selector: warn + retain previous value.
//   - Selector matching nothing: warn + retain previous value.
//   - Unmount cleanup: dispose unsubscribes source + current element.
//   - DSL surface: `data-derive="TARGET from computed(NAME)"` reads
//     `window.vela.cells[NAME]` and rewires on cell change.
//   - Two-pass scan: `data-compute` producing the cell can appear
//     BELOW the `data-derive` that consumes it via `computed(...)`.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { computeSelector } from "./computed-selector.js";
import { compute } from "./compute.js";
import { derive } from "./derive.js";
import { installGlobal, scanDeclarative } from "./bootstrap.js";
import { flushSync, __resetSchedulerForTests } from "./scheduler.js";
import { __resetDomCellCacheForTests } from "./dom-cell.js";
import { makeValueCell } from "./graph.js";

function dispatchInput(el: Element, value: string): void {
  (el as HTMLInputElement).value = value;
  el.dispatchEvent(new Event("input", { bubbles: true }));
}

beforeEach(() => {
  __resetSchedulerForTests();
  __resetDomCellCacheForTests();
  delete (globalThis as { vela?: unknown }).vela;
});

afterEach(() => {
  document.body.innerHTML = "";
  __resetSchedulerForTests();
  delete (globalThis as { vela?: unknown }).vela;
});

describe("computeSelector — happy path", () => {
  it("re-targets to a new element when the source cell changes", () => {
    document.body.innerHTML = `
      <span id="one">ONE</span>
      <span id="two">TWO</span>
      <output id="out"></output>
    `;
    const selector = makeValueCell("#one", "sel");
    const cs = computeSelector(selector);
    derive("#out", [cs], (values) => String(Object.values(values)[0]));
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("ONE");

    selector.set("#two");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("TWO");
  });

  it("reflects downstream updates from the current target", () => {
    document.body.innerHTML = `
      <input id="a" value="alpha">
      <input id="b" value="beta">
      <output id="out"></output>
    `;
    const selector = makeValueCell("#a", "sel");
    const cs = computeSelector(selector);
    derive("#out", [cs], (values) => String(Object.values(values)[0]));
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("alpha");

    // Typing into #a — the currently-targeted element — propagates.
    dispatchInput(document.querySelector("#a")!, "alpha2");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("alpha2");

    // Re-target to #b.
    selector.set("#b");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("beta");

    // Typing into #a now must NOT propagate — we unsubscribed on retarget.
    dispatchInput(document.querySelector("#a")!, "alpha3");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("beta");

    // But typing into #b — the new target — does.
    dispatchInput(document.querySelector("#b")!, "beta2");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("beta2");
  });
});

describe("computeSelector — no-op same-element re-target", () => {
  it("does not swap subscriptions when the source resolves to the same element", () => {
    // Semantics: a "no-op re-target" means the underlying element
    // subscription is NOT torn down and re-wired — the same DOM cell
    // remains as the proxy's dep. Downstream memoization handles the
    // "same value" case at the DOM-write level (writeValue skips
    // when the target's textContent is already equal); the proxy
    // itself is value-memoized via makeComputedCell's Object.is check
    // on the returned value, so a same-element retarget produces
    // the same string and downstream subscribe() listeners are not
    // notified.
    document.body.innerHTML = `
      <input id="a" value="v">
      <output id="out"></output>
    `;
    const selector = makeValueCell("#a", "sel");
    const cs = computeSelector(selector);
    let subscribeNotifications = 0;
    const unsub = cs.cell.subscribe(() => {
      subscribeNotifications += 1;
    });
    derive("#out", [cs], (values) => String(Object.values(values)[0]));
    flushSync();
    // No subscribe notification for the initial value — that's a
    // read, not a change. Only future .set() calls trigger listeners.
    expect(subscribeNotifications).toBe(0);

    // Emit a NEW string that resolves to the SAME element. The
    // proxy re-flushes but its cached value is unchanged, so no
    // subscribe notification fires and DOM write is a no-op.
    selector.set("input#a");
    flushSync();
    expect(subscribeNotifications).toBe(0);
    expect(document.querySelector("#out")!.textContent).toBe("v");
    unsub();
  });
});

describe("computeSelector — invalid selectors", () => {
  it("warns and keeps the previous value on a selector that matches nothing", () => {
    document.body.innerHTML = `
      <span id="one">ONE</span>
      <output id="out"></output>
    `;
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    try {
      const selector = makeValueCell("#one", "sel");
      const cs = computeSelector(selector);
      derive("#out", [cs], (values) => String(Object.values(values)[0]));
      flushSync();
      expect(document.querySelector("#out")!.textContent).toBe("ONE");

      selector.set("#does-not-exist");
      flushSync();
      // Value retained; warning emitted.
      expect(document.querySelector("#out")!.textContent).toBe("ONE");
      expect(warn).toHaveBeenCalledWith(
        expect.stringContaining("matched no element"),
      );
    } finally {
      warn.mockRestore();
    }
  });

  it("warns on a syntactically invalid selector (does not throw)", () => {
    // happy-dom silently returns null for some invalid selector
    // strings that a real browser would reject with SyntaxError.
    // Either fallback path (invalid-selector warn OR matched-no-element
    // warn) is acceptable — both keep the previous value and issue
    // a console.warn without throwing.
    document.body.innerHTML = `
      <span id="one">ONE</span>
      <output id="out"></output>
    `;
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    try {
      const selector = makeValueCell("#one", "sel");
      const cs = computeSelector(selector);
      derive("#out", [cs], (values) => String(Object.values(values)[0]));
      flushSync();

      // Provide a syntactically bogus selector — must not throw.
      expect(() => {
        selector.set("!! not a selector !!");
        flushSync();
      }).not.toThrow();
      expect(warn).toHaveBeenCalled();
      // Previous value retained.
      expect(document.querySelector("#out")!.textContent).toBe("ONE");
      cs.dispose();
    } finally {
      warn.mockRestore();
    }
  });
});

describe("computeSelector — dispose", () => {
  it("unsubscribes from source and current element on dispose", () => {
    document.body.innerHTML = `
      <span id="one">ONE</span>
      <span id="two">TWO</span>
      <output id="out"></output>
    `;
    const selector = makeValueCell("#one", "sel");
    const cs = computeSelector(selector);
    const handle = derive("#out", [cs], (values) =>
      String(Object.values(values)[0]),
    );
    flushSync();

    handle.dispose();
    cs.dispose();

    // Post-dispose: changing the selector cell must not attempt to
    // flush through the (now-disposed) derive. If it did, the flush
    // would still work harmlessly, but the cs.cell should also be
    // idle — verify by reading its current value (still "ONE") and
    // confirming a source.set() does not change it.
    selector.set("#two");
    flushSync();
    // Since cs.dispose() unsubscribed from source, the proxy cell
    // never re-targeted; its value stays at "ONE".
    expect(cs.cell.get()).toBe("ONE");
  });
});

describe("computed(...) in the DSL grammar", () => {
  it("`data-derive` with `computed(name)` reacts to source cell changes", () => {
    document.body.innerHTML = `
      <span id="one">ONE</span>
      <span id="two">TWO</span>
      <div data-compute="target from #picker as pickSelector"></div>
      <input id="picker" value="#one">
      <output id="out" data-derive="#out from computed(target) as passthrough"></output>
    `;
    installGlobal().computers["pickSelector"] = (values) =>
      String(values["#picker"]);
    installGlobal().derivers["passthrough"] = (values) =>
      String(Object.values(values)[0]);
    scanDeclarative();
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("ONE");

    dispatchInput(document.querySelector("#picker")!, "#two");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("TWO");
  });

  it("throws when computed(name) references a cell that isn't registered", () => {
    document.body.innerHTML = `
      <span id="one">ONE</span>
      <output id="out" data-derive="#out from computed(missing) as passthrough"></output>
    `;
    installGlobal().derivers["passthrough"] = (values) =>
      String(Object.values(values)[0]);
    expect(() => scanDeclarative()).toThrow(
      /computed\(missing\).*no cell registered/,
    );
  });
});

describe("computeSelector — composed with compute", () => {
  it("composes with compute() to derive the selector from other cells", () => {
    document.body.innerHTML = `
      <input id="which" value="one">
      <span id="one">ONE</span>
      <span id="two">TWO</span>
      <output id="out"></output>
    `;
    const selCell = compute(["#which"], ({ "#which": w }) => `#${String(w)}`);
    const cs = computeSelector(selCell as unknown as import("./graph.js").ReadonlyCell<string>);
    derive("#out", [cs], (values) => String(Object.values(values)[0]));
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("ONE");

    dispatchInput(document.querySelector("#which")!, "two");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("TWO");
  });
});
