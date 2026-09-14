// @vela/reactive — `<vela-reactive>` custom element tests.
//
// Coverage per PLAN.md §14.4.A Phase-2:
//   - Definition side-effect: importing the module registers the tag.
//   - Default deriver: `<vela-reactive dep="#a">` writes `#a`'s value
//     into the element's textContent.
//   - Named deriver via `as`: registers a function on
//     window.vela.derivers and the element renders through it.
//   - Multi-dep with comma-separated selectors + whitespace tolerance.
//   - Attribute mutation: changing `dep` or `as` rewires without a
//     page reload.
//   - Disconnection tears down the graph node so subsequent dep
//     changes don't reach the removed element.
//   - Missing deriver throws with a clear message.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import "./vela-reactive-element.js";
import { installGlobal } from "./bootstrap.js";
import { flushSync, __resetSchedulerForTests } from "./scheduler.js";
import { __resetDomCellCacheForTests } from "./dom-cell.js";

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

describe("<vela-reactive> — registration", () => {
  it("defines the tag when the module is imported", () => {
    expect(customElements.get("vela-reactive")).toBeDefined();
  });
});

describe("<vela-reactive> — default deriver", () => {
  it("writes the single dep value into textContent on first flush", () => {
    document.body.innerHTML = `
      <input id="a" value="hello">
      <vela-reactive id="r" dep="#a"></vela-reactive>
    `;
    flushSync();
    expect(document.querySelector("#r")!.textContent).toBe("hello");
  });

  it("updates textContent when the dep dispatches input", () => {
    document.body.innerHTML = `
      <input id="a" value="one">
      <vela-reactive id="r" dep="#a"></vela-reactive>
    `;
    flushSync();
    dispatchInput(document.querySelector("#a")!, "two");
    flushSync();
    expect(document.querySelector("#r")!.textContent).toBe("two");
  });
});

describe("<vela-reactive> — named deriver via as", () => {
  it("looks up `as FN` on window.vela.derivers", () => {
    installGlobal().derivers["multiply"] = (values) =>
      String(Number(values["#q"]) * Number(values["#p"]));
    document.body.innerHTML = `
      <input id="q" value="3">
      <input id="p" value="4">
      <vela-reactive id="r" dep="#q,#p" as="multiply"></vela-reactive>
    `;
    flushSync();
    expect(document.querySelector("#r")!.textContent).toBe("12");

    dispatchInput(document.querySelector("#q")!, "5");
    flushSync();
    expect(document.querySelector("#r")!.textContent).toBe("20");
  });

  it("tolerates whitespace around comma-separated deps", () => {
    installGlobal().derivers["join"] = (values) =>
      Object.values(values).join("|");
    document.body.innerHTML = `
      <input id="a" value="x">
      <input id="b" value="y">
      <vela-reactive id="r" dep="  #a ,  #b  " as="join"></vela-reactive>
    `;
    flushSync();
    expect(document.querySelector("#r")!.textContent).toBe("x|y");
  });
});

describe("<vela-reactive> — attribute mutation rewires", () => {
  it("changing `dep` swaps the dependencies", () => {
    document.body.innerHTML = `
      <input id="a" value="A">
      <input id="b" value="B">
      <vela-reactive id="r" dep="#a"></vela-reactive>
    `;
    flushSync();
    expect(document.querySelector("#r")!.textContent).toBe("A");

    document.querySelector("#r")!.setAttribute("dep", "#b");
    flushSync();
    expect(document.querySelector("#r")!.textContent).toBe("B");
  });

  it("changing `as` swaps the deriver", () => {
    installGlobal().derivers["upper"] = (values) =>
      String(values["#a"]).toUpperCase();
    installGlobal().derivers["lower"] = (values) =>
      String(values["#a"]).toLowerCase();
    document.body.innerHTML = `
      <input id="a" value="MiXeD">
      <vela-reactive id="r" dep="#a" as="upper"></vela-reactive>
    `;
    flushSync();
    expect(document.querySelector("#r")!.textContent).toBe("MIXED");

    document.querySelector("#r")!.setAttribute("as", "lower");
    flushSync();
    expect(document.querySelector("#r")!.textContent).toBe("mixed");
  });
});

describe("<vela-reactive> — disconnection cleanup", () => {
  it("removing the element stops updates from reaching it", () => {
    document.body.innerHTML = `
      <input id="a" value="1">
      <vela-reactive id="r" dep="#a"></vela-reactive>
    `;
    flushSync();
    const el = document.querySelector("#r")!;
    expect(el.textContent).toBe("1");

    el.remove();
    dispatchInput(document.querySelector("#a")!, "999");
    flushSync();
    // Element is detached; whatever textContent it holds is
    // irrelevant, but the graph node MUST have been disposed so no
    // "removed but still updating" pathology.
    expect(el.textContent).toBe("1");
  });
});

describe("<vela-reactive> — authoring failures are synchronous", () => {
  it("throws when the named deriver is not registered", () => {
    // Attach synchronously so the throw surfaces on connectedCallback.
    const el = document.createElement("vela-reactive");
    el.setAttribute("dep", "#a");
    el.setAttribute("as", "missing");
    document.body.innerHTML = `<input id="a" value="x">`;
    expect(() => document.body.appendChild(el)).toThrow(
      /deriver 'missing' not found/,
    );
  });
});
