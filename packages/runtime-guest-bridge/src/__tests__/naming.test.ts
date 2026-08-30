import { describe, expect, it } from "vitest";
import { parseWitFlatName, safeIdent, toLowerCamel } from "../naming.js";

// The transforms must line up 1:1 with wit-js-bindgen's `names::safe_ident`
// (kebab → heck::ToLowerCamelCase → JS-reserved suffix). If either side
// drifts, `impls[iface][key]` lookups from the emitter's registerHostProviders
// silently miss and every host call routes into the `default:` throw arm.

describe("toLowerCamel", () => {
  it.each([
    ["get-environment", "getEnvironment"],
    ["read-via-stream", "readViaStream"],
    ["monotonic-clock", "monotonicClock"],
    ["already", "already"],
    ["already-lowercase", "alreadyLowercase"],
    ["read", "read"],
    ["stat-at", "statAt"],
    // heck lowercases fully-uppercase segments, so ALL-CAPS-like WIT
    // identifiers become one lowerCamel word.
    ["a", "a"],
    ["initial-cwd", "initialCwd"],
    ["", ""],
  ])("%s → %s", (input, expected) => {
    expect(toLowerCamel(input)).toBe(expected);
  });
});

describe("safeIdent", () => {
  it("passes through non-reserved names via lowerCamel", () => {
    expect(safeIdent("get-environment")).toBe("getEnvironment");
    expect(safeIdent("stat-at")).toBe("statAt");
  });

  it("appends `_` for names that collide with JS reserved words", () => {
    // wit-js-bindgen names.rs lists `arguments` and `eval` as
    // strict-mode-reserved. DuckLink actually has a param named
    // `arguments` — regression check.
    expect(safeIdent("arguments")).toBe("arguments_");
    expect(safeIdent("eval")).toBe("eval_");
    expect(safeIdent("class")).toBe("class_");
    expect(safeIdent("static")).toBe("static_");
  });

  it("does not suffix a name that only *contains* a reserved word", () => {
    expect(safeIdent("classy-thing")).toBe("classyThing");
    expect(safeIdent("evaluate")).toBe("evaluate");
  });
});

describe("parseWitFlatName", () => {
  it("classifies bare identifiers as free functions", () => {
    expect(parseWitFlatName("get-environment")).toEqual({
      kind: "free",
      witName: "get-environment",
    });
  });

  it("classifies [method]<res>.<fn> names", () => {
    expect(parseWitFlatName("[method]descriptor.read-via-stream")).toEqual({
      kind: "method",
      witName: "[method]descriptor.read-via-stream",
      resource: "descriptor",
      method: "read-via-stream",
    });
  });

  it("classifies [static]<res>.<fn> names", () => {
    expect(parseWitFlatName("[static]counter.zero")).toEqual({
      kind: "static",
      witName: "[static]counter.zero",
      resource: "counter",
      method: "zero",
    });
  });

  it("classifies [constructor], [resource-drop], [resource-new], [resource-rep]", () => {
    expect(parseWitFlatName("[constructor]counter").kind).toBe("constructor");
    expect(parseWitFlatName("[resource-drop]descriptor").kind).toBe("resource-drop");
    expect(parseWitFlatName("[resource-new]descriptor").kind).toBe("resource-new");
    expect(parseWitFlatName("[resource-rep]descriptor").kind).toBe("resource-rep");
  });

  it("throws when a bracketed method/static name is missing its `.<fn>`", () => {
    expect(() => parseWitFlatName("[method]descriptor")).toThrow(/malformed/);
    expect(() => parseWitFlatName("[static]counter")).toThrow(/malformed/);
  });

  it("treats unknown bracket markers as free (forward-compat)", () => {
    // If wit-js-bindgen adds a new marker, older bridge versions should
    // still forward the name instead of silently dropping it.
    expect(parseWitFlatName("[future-marker]foo").kind).toBe("free");
  });
});
