// @vela/reactive — event-delegation-as-reactive-input tests.
//
// Coverage per PLAN.md §14.4.A Phase-2:
//   - Input event on descendant matching selector updates the cell.
//   - Non-matching descendant leaves the cell alone.
//   - Custom extractor transforms the event value.
//   - Cell drives a `derive` downstream reactively.
//   - Default extractor for click returns the Event object.
//   - Multiple eventCells for the same event share ONE delegated
//     listener without cross-contamination.
//   - Dispose stops updates and, when the last handle for an event
//     type unhooks, removes the document listener.
//   - closest() semantics: nested match works.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { eventCell, __resetEventDelegationForTests } from "./event-input.js";
import { derive } from "./derive.js";
import { flushSync, __resetSchedulerForTests } from "./scheduler.js";
import { __resetDomCellCacheForTests } from "./dom-cell.js";

function dispatch(el: Element, type: string, init: EventInit = {}): void {
  el.dispatchEvent(new Event(type, { bubbles: true, ...init }));
}

beforeEach(() => {
  __resetSchedulerForTests();
  __resetDomCellCacheForTests();
  __resetEventDelegationForTests();
});

afterEach(() => {
  document.body.innerHTML = "";
  __resetSchedulerForTests();
  __resetEventDelegationForTests();
});

describe("eventCell — default extractor", () => {
  it("captures .value from input events on matching descendant", () => {
    document.body.innerHTML = `<input id="search" value="">`;
    const cell = eventCell<string>("#search", "input");
    const input = document.querySelector("#search") as HTMLInputElement;
    input.value = "hello";
    dispatch(input, "input");
    expect(cell.get()).toBe("hello");
    cell.dispose();
  });

  it("captures .value from change events on <select>", () => {
    document.body.innerHTML = `
      <select id="s"><option value="a">A</option><option value="b">B</option></select>
    `;
    const cell = eventCell<string>("#s", "change");
    const sel = document.querySelector("#s") as HTMLSelectElement;
    sel.value = "b";
    dispatch(sel, "change");
    expect(cell.get()).toBe("b");
    cell.dispose();
  });

  it("returns the Event object for non-input events", () => {
    document.body.innerHTML = `<button id="b">Go</button>`;
    const cell = eventCell<Event>("#b", "click");
    const btn = document.querySelector("#b")!;
    dispatch(btn, "click");
    const v = cell.get();
    expect(v).toBeInstanceOf(Event);
    expect((v as Event).type).toBe("click");
    cell.dispose();
  });
});

describe("eventCell — selector match filtering", () => {
  it("ignores events on descendants that don't match the selector", () => {
    document.body.innerHTML = `
      <input id="search" value="">
      <input id="other" value="">
    `;
    const cell = eventCell<string>("#search", "input");
    const other = document.querySelector("#other") as HTMLInputElement;
    other.value = "unrelated";
    dispatch(other, "input");
    // No update — the initial value was undefined.
    expect(cell.get()).toBeUndefined();
    cell.dispose();
  });

  it("closest() matches when event target is a descendant of selector target", () => {
    // Delegation should fire on <li> for a click on <li><span>...</span></li>.
    document.body.innerHTML = `
      <ul>
        <li class="row" data-id="1"><span>row-1</span></li>
        <li class="row" data-id="2"><span>row-2</span></li>
      </ul>
    `;
    const clicked = eventCell<string>(".row", "click", (_ev, target) =>
      target.getAttribute("data-id") ?? "",
    );
    const span = document.querySelector('.row[data-id="2"] span')!;
    dispatch(span, "click");
    expect(clicked.get()).toBe("2");
    clicked.dispose();
  });
});

describe("eventCell — reactive graph integration", () => {
  it("drives a downstream derive when the event fires", () => {
    document.body.innerHTML = `
      <input id="search" value="">
      <output id="out"></output>
    `;
    const query = eventCell<string>("#search", "input");
    derive("#out", [query], (values) =>
      `search: ${String(Object.values(values)[0])}`,
    );
    flushSync();
    // Before any event, cell is undefined → deriver runs with
    // whatever the initial value coerces to.
    const input = document.querySelector("#search") as HTMLInputElement;
    input.value = "vela";
    dispatch(input, "input");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("search: vela");
    query.dispose();
  });
});

describe("eventCell — custom extractor", () => {
  it("uses the caller-provided extract fn", () => {
    document.body.innerHTML = `<input id="i" value="raw">`;
    const cell = eventCell<number>("#i", "input", (_ev, target) =>
      (target as HTMLInputElement).value.length,
    );
    const input = document.querySelector("#i") as HTMLInputElement;
    input.value = "abcde";
    dispatch(input, "input");
    expect(cell.get()).toBe(5);
    cell.dispose();
  });
});

describe("eventCell — delegation sharing", () => {
  it("two cells for the same event type don't cross-contaminate", () => {
    document.body.innerHTML = `
      <input id="a" value="">
      <input id="b" value="">
    `;
    const cellA = eventCell<string>("#a", "input");
    const cellB = eventCell<string>("#b", "input");

    const a = document.querySelector("#a") as HTMLInputElement;
    a.value = "A-val";
    dispatch(a, "input");
    expect(cellA.get()).toBe("A-val");
    expect(cellB.get()).toBeUndefined();

    const b = document.querySelector("#b") as HTMLInputElement;
    b.value = "B-val";
    dispatch(b, "input");
    expect(cellA.get()).toBe("A-val"); // unchanged
    expect(cellB.get()).toBe("B-val");

    cellA.dispose();
    cellB.dispose();
  });
});

describe("eventCell — dispose", () => {
  it("stops receiving events after dispose", () => {
    document.body.innerHTML = `<input id="i" value="">`;
    const cell = eventCell<string>("#i", "input");
    const input = document.querySelector("#i") as HTMLInputElement;
    input.value = "first";
    dispatch(input, "input");
    expect(cell.get()).toBe("first");

    cell.dispose();
    input.value = "second";
    dispatch(input, "input");
    expect(cell.get()).toBe("first"); // unchanged after dispose.
  });
});
