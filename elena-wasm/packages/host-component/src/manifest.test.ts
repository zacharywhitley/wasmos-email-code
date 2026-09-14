import { describe, expect, it } from "vitest";
import {
  ManifestError,
  parseManifest,
  WASMOS_EXTENSION_MANIFEST_SCHEMA,
} from "./manifest.js";

// A fully-valid manifest — every test case that mutates a single
// field starts from this so the diff between "happy path" and
// "failure" is localised to the one thing the test is exercising.
const validManifest = {
  name: "js-host-log",
  world: "wasmos:log/log-implementer@0.1.0",
  entrypoint: "./extension.mjs",
  target: "browser-js",
  isolation: "trusted-realm",
  capabilities: {
    required: ["wasmos:log/log@0.1.0"],
  },
};

describe("parseManifest — happy path", () => {
  it("returns a fully-typed manifest for the canonical Phase-1 shape", () => {
    const parsed = parseManifest(validManifest);
    expect(parsed.name).toBe("js-host-log");
    expect(parsed.world).toBe("wasmos:log/log-implementer@0.1.0");
    expect(parsed.entrypoint).toBe("./extension.mjs");
    expect(parsed.target).toBe("browser-js");
    expect(parsed.isolation).toBe("trusted-realm");
    expect(parsed.capabilities.required).toEqual(["wasmos:log/log@0.1.0"]);
  });

  it("accepts every valid isolation mode so Phase-2/3 schemas stay stable", () => {
    for (const isolation of ["trusted-realm", "worker", "portable-wasm"]) {
      const m = parseManifest({ ...validManifest, isolation });
      expect(m.isolation).toBe(isolation);
    }
  });

  it("accepts an empty capabilities.required list", () => {
    const m = parseManifest({
      ...validManifest,
      capabilities: { required: [] },
    });
    expect(m.capabilities.required).toEqual([]);
  });

  it("accepts wasm as a valid target (Phase-3 opt-in surface)", () => {
    const m = parseManifest({ ...validManifest, target: "wasm" });
    expect(m.target).toBe("wasm");
  });
});

describe("parseManifest — failure modes", () => {
  it("rejects a non-object root", () => {
    expect(() => parseManifest(null)).toThrow(ManifestError);
    expect(() => parseManifest("string")).toThrow(ManifestError);
    expect(() => parseManifest([])).toThrow(ManifestError);
    expect(() => parseManifest(42)).toThrow(ManifestError);
  });

  it("rejects an unknown top-level field", () => {
    try {
      parseManifest({ ...validManifest, extraField: 1 });
      throw new Error("expected throw");
    } catch (err) {
      expect(err).toBeInstanceOf(ManifestError);
      expect((err as ManifestError).field).toBe("extraField");
    }
  });

  it("rejects a missing name", () => {
    const { name: _name, ...rest } = validManifest;
    expect(() => parseManifest(rest)).toThrow(/name/);
  });

  it("rejects an empty name", () => {
    expect(() => parseManifest({ ...validManifest, name: "" })).toThrow(
      /name/,
    );
  });

  it("rejects a non-string world", () => {
    try {
      parseManifest({ ...validManifest, world: 42 });
      throw new Error("expected throw");
    } catch (err) {
      expect((err as ManifestError).field).toBe("world");
    }
  });

  it("rejects an unknown target value", () => {
    try {
      parseManifest({ ...validManifest, target: "browser-wasm" });
      throw new Error("expected throw");
    } catch (err) {
      expect((err as ManifestError).field).toBe("target");
    }
  });

  it("rejects an unknown isolation value", () => {
    try {
      parseManifest({ ...validManifest, isolation: "iframe" });
      throw new Error("expected throw");
    } catch (err) {
      expect((err as ManifestError).field).toBe("isolation");
    }
  });

  it("rejects a non-object capabilities", () => {
    try {
      parseManifest({ ...validManifest, capabilities: "wasmos:log/log@0.1.0" });
      throw new Error("expected throw");
    } catch (err) {
      expect((err as ManifestError).field).toBe("capabilities");
    }
  });

  it("rejects a non-array capabilities.required", () => {
    try {
      parseManifest({
        ...validManifest,
        capabilities: { required: "wasmos:log/log@0.1.0" },
      });
      throw new Error("expected throw");
    } catch (err) {
      expect((err as ManifestError).field).toBe("capabilities.required");
    }
  });

  it("rejects a non-string capabilities.required entry", () => {
    try {
      parseManifest({
        ...validManifest,
        capabilities: { required: ["wasmos:log/log@0.1.0", 42] },
      });
      throw new Error("expected throw");
    } catch (err) {
      expect((err as ManifestError).field).toBe(
        "capabilities.required[1]",
      );
    }
  });

  it("rejects an unknown capabilities field", () => {
    try {
      parseManifest({
        ...validManifest,
        capabilities: { required: [], granted: [] },
      });
      throw new Error("expected throw");
    } catch (err) {
      expect((err as ManifestError).field).toBe("capabilities.granted");
    }
  });
});

describe("WASMOS_EXTENSION_MANIFEST_SCHEMA", () => {
  it("exposes a draft-2020-12 schema constant with required fields", () => {
    expect(WASMOS_EXTENSION_MANIFEST_SCHEMA.$schema).toBe(
      "https://json-schema.org/draft/2020-12/schema",
    );
    // Six required top-level fields — mirrors the parser's checks.
    expect(WASMOS_EXTENSION_MANIFEST_SCHEMA.required).toEqual([
      "name",
      "world",
      "entrypoint",
      "target",
      "isolation",
      "capabilities",
    ]);
    // Loader rejects additionalProperties per the parseManifest
    // path — schema mirrors it so IDE tooling flags the typo too.
    expect(WASMOS_EXTENSION_MANIFEST_SCHEMA.additionalProperties).toBe(false);
  });
});
