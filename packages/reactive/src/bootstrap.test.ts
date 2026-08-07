// @vela/reactive — declarative bootstrap tests.
//
// Grammar coverage: legal forms parse; malformed inputs throw with
// a clear message; the scanner honors registered functions on
// window.vela.{derivers,effects,computers}.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  installGlobal,
  parseDsl,
  scanDeclarative,
} from "./bootstrap.js";
import { flushSync, __resetSchedulerForTests } from "./scheduler.js";
import { __resetDomCellCacheForTests } from "./dom-cell.js";

beforeEach(() => {
  __resetSchedulerForTests();
  __resetDomCellCacheForTests();
  // Clobber any prior `vela` global from a previous test.
  delete (globalThis as { vela?: unknown }).vela;
});

afterEach(() => {
  document.body.innerHTML = "";
  document.head.innerHTML = "";
  __resetSchedulerForTests();
  delete (globalThis as { vela?: unknown }).vela;
});

describe("parseDsl — grammar", () => {
  it("parses `TARGET from DEP`", () => {
    expect(parseDsl("#out from #a")).toEqual({
      target: "#out",
      deps: ["#a"],
      fn: undefined,
    });
  });

  it("parses multi-dep with commas", () => {
    expect(parseDsl("#t from #q,#p")).toEqual({
      target: "#t",
      deps: ["#q", "#p"],
      fn: undefined,
    });
  });

  it("parses `as FN` suffix", () => {
    expect(parseDsl("#t from #q,#p as multiply")).toEqual({
      target: "#t",
      deps: ["#q", "#p"],
      fn: "multiply",
    });
  });

  it("tolerates whitespace around commas and keywords", () => {
    expect(parseDsl("  #t   from   #q ,  #p   as   mul  ")).toEqual({
      target: "#t",
      deps: ["#q", "#p"],
      fn: "mul",
    });
  });

  it("supports attribute selectors as deps", () => {
    expect(parseDsl("output[name=t] from input[name=q],input[name=p]")).toEqual({
      target: "output[name=t]",
      deps: ["input[name=q]", "input[name=p]"],
      fn: undefined,
    });
  });

  it("throws on missing 'from'", () => {
    expect(() => parseDsl("#out #a,#b")).toThrow(/expected 'TARGET from/);
  });

  it("throws on empty dep list", () => {
    expect(() => parseDsl("#out from  ")).toThrow(/empty dependency list|expected 'TARGET from/);
  });
});

describe("scanDeclarative — data-derive", () => {
  it("wires a data-derive attribute using the default deriver", () => {
    document.body.innerHTML = `
      <input id="a" value="hi">
      <div id="marker" data-derive="#out from #a"></div>
      <output id="out"></output>
    `;
    scanDeclarative();
    flushSync();
    expect(document.querySelector("#out")!.textContent).toBe("hi");
  });

  it("looks up an `as FN` name on window.vela.derivers", () => {
    document.body.innerHTML = `
      <input id="q" value="3">
      <input id="p" value="4">
      <div data-derive="#t from #q,#p as multiply"></div>
      <output id="t"></output>
    `;
    installGlobal().derivers["multiply"] = (values) =>
      String(Number(values["#q"]) * Number(values["#p"]));
    scanDeclarative();
    flushSync();
    expect(document.querySelector("#t")!.textContent).toBe("12");
  });

  it("throws if the named deriver is not registered", () => {
    document.body.innerHTML = `
      <input id="a" value="x">
      <div data-derive="#o from #a as missing"></div>
      <output id="o"></output>
    `;
    expect(() => scanDeclarative()).toThrow(
      /derive function 'missing' not found/,
    );
  });
});

describe("scanDeclarative — data-effect + data-compute", () => {
  it("wires a data-effect", () => {
    document.body.innerHTML = `
      <input id="a" value="1">
      <div data-effect="_ from #a as logger"></div>
    `;
    let seen: unknown = null;
    installGlobal().effects["logger"] = (values) => {
      seen = values["#a"];
    };
    scanDeclarative();
    flushSync();
    expect(seen).toBe("1");
  });

  it("wires a data-compute and stashes the cell on window.vela.cells", () => {
    document.body.innerHTML = `
      <input id="n" value="4">
      <div data-compute="squared from #n as square"></div>
    `;
    installGlobal().computers["square"] = (values) => Number(values["#n"]) ** 2;
    scanDeclarative();
    const cell = installGlobal().cells["squared"];
    expect(cell).toBeDefined();
    expect(cell!.get()).toBe(16);
  });
});
