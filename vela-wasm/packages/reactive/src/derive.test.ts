// @vela/reactive — derive tests.
//
// Covers per D-014 constraints + coordinator brief:
//   - single-dep propagation (typing into #a updates #out).
//   - multi-dep propagation.
//   - dep chain: derive whose output is another derive's input via
//     compute (proves the graph doesn't stop at one hop).
//   - target as NodeList (many targets, one write per).
//   - target as Element (framework-ref path).
//   - dispose() unregisters and stops future updates.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { derive } from "./derive.js";
import { compute } from "./compute.js";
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

describe("derive — single dep", () => {
  it("writes initial value on registration", () => {
    setupDom(`<input id="a" value="hello"><output id="out"></output>`);
    derive("#out", ["#a"], ({ "#a": a }) => `got: ${String(a)}`);
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("got: hello");
  });

  it("updates target when the dep dispatches input", () => {
    setupDom(`<input id="a" value=""><output id="out"></output>`);
    derive("#out", ["#a"], ({ "#a": a }) => String(a).toUpperCase());
    flushSync();
    dispatchInput(document.querySelector("#a")!, "hi");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("HI");
  });
});

describe("derive — multi dep", () => {
  it("combines multiple selectors", () => {
    setupDom(
      `<input id="q" value="3"><input id="p" value="4"><output id="t"></output>`,
    );
    derive("#t", ["#q", "#p"], ({ "#q": q, "#p": p }) =>
      String(Number(q) * Number(p)),
    );
    flushSync();
    expect(document.querySelector("#t")!.textContent).toBe("12");

    dispatchInput(document.querySelector("#q")!, "5");
    flushSync();
    expect(document.querySelector("#t")!.textContent).toBe("20");

    dispatchInput(document.querySelector("#p")!, "6");
    flushSync();
    expect(document.querySelector("#t")!.textContent).toBe("30");
  });
});

describe("derive — dep chain via compute", () => {
  // Proves the graph's propagate() reaches beyond direct dependents.
  it("propagates through a compute middleman", () => {
    setupDom(`<input id="a" value="2"><output id="out"></output>`);
    const squared = compute(["#a"], ({ "#a": a }) => Number(a) ** 2);
    derive("#out", [squared], ({ [squared.get() === 4 ? "compute:1deps" : "compute:1deps"]: v }) =>
      String(v),
    );
    // The label lookup above is brittle; use the more idiomatic
    // path — derive receives the {key: value} map keyed by the cell's
    // label ("compute:1deps"). Verify by grabbing via Object.values.
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("4");

    dispatchInput(document.querySelector("#a")!, "5");
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("25");
  });

  it("derive callback receives compute values keyed by cell label", () => {
    setupDom(`<input id="a" value="10"><output id="out"></output>`);
    const doubled = compute(["#a"], ({ "#a": a }) => Number(a) * 2);
    let receivedKeys: string[] = [];
    derive("#out", [doubled], (values) => {
      receivedKeys = Object.keys(values);
      return String(Object.values(values)[0]);
    });
    flushSync();
    expect(receivedKeys).toEqual(["compute:1deps"]);
    expect(document.querySelector("#out")!.textContent).toBe("20");
  });
});

describe("derive — target shapes", () => {
  it("writes to every element in a NodeList", () => {
    setupDom(
      `<input id="src" value="hi"><span class="t"></span><span class="t"></span>`,
    );
    derive(".t", ["#src"], ({ "#src": s }) => String(s));
    flushSync();
    const spans = document.querySelectorAll(".t");
    expect(spans[0]!.textContent).toBe("hi");
    expect(spans[1]!.textContent).toBe("hi");
  });

  it("accepts a resolved Element as target", () => {
    setupDom(`<input id="a" value="x"><output id="o"></output>`);
    const target = document.querySelector("#o")!;
    derive(target, ["#a"], ({ "#a": a }) => `[${String(a)}]`);
    flushSync();
    expect(target.textContent).toBe("[x]");
  });
});

describe("derive — dispose", () => {
  it("stops updating after dispose()", () => {
    setupDom(`<input id="a" value="1"><output id="o"></output>`);
    const handle = derive("#o", ["#a"], ({ "#a": a }) => String(a));
    flushSync();
    expect(document.querySelector("#o")!.textContent).toBe("1");

    handle.dispose();
    dispatchInput(document.querySelector("#a")!, "999");
    flushSync();
    expect(document.querySelector("#o")!.textContent).toBe("1");
  });
});

describe("derive — authoring failures are synchronous", () => {
  it("throws when the target selector matches nothing", () => {
    setupDom(`<input id="a" value="x">`);
    expect(() => derive("#nope", ["#a"], () => "")).toThrow(
      /target selector '#nope' matched no element/,
    );
  });

  it("throws when a dep selector matches nothing", () => {
    setupDom(`<output id="o"></output>`);
    expect(() => derive("#o", ["#missing"], () => "")).toThrow(
      /selector '#missing' matched no element/,
    );
  });
});
