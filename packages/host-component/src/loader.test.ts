import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  fetchManifest,
  loadHostComponent,
  UnsupportedIsolationError,
} from "./loader.js";
import { ManifestError } from "./manifest.js";
import { AdapterError } from "./adapter.js";
import { fileURLToPath, pathToFileURL } from "node:url";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

// Fixture-driven loader test: write a manifest + entrypoint into a
// tmp dir, then load through the real fetch/import path (fetch is
// stubbed to return the tmp manifest so we exercise the whole
// pipeline, including `URL` resolution + dynamic import).

let tmp: string;

beforeEach(() => {
  tmp = mkdtempSync(join(tmpdir(), "host-component-loader-"));
});

afterEach(() => {
  rmSync(tmp, { recursive: true, force: true });
  vi.restoreAllMocks();
});

function stubFetch(manifest: object): void {
  const globalObj = globalThis as unknown as {
    fetch?: (...args: unknown[]) => Promise<Response>;
  };
  globalObj.fetch = vi.fn(async () =>
    new Response(JSON.stringify(manifest), {
      status: 200,
      headers: { "content-type": "application/json" },
    }),
  );
}

const validManifest = {
  name: "js-host-log-fixture",
  world: "wasmos:log/log-implementer@0.1.0",
  entrypoint: "./fixture-ext.mjs",
  target: "browser-js",
  isolation: "trusted-realm",
  capabilities: { required: ["wasmos:log/log@0.1.0"] },
};

describe("fetchManifest", () => {
  it("fetches + parses a valid manifest", async () => {
    stubFetch(validManifest);
    const m = await fetchManifest("https://example.test/wasmos-extension.json");
    expect(m.name).toBe("js-host-log-fixture");
  });

  it("throws ManifestError on a non-OK fetch", async () => {
    const globalObj = globalThis as unknown as {
      fetch?: (...args: unknown[]) => Promise<Response>;
    };
    globalObj.fetch = vi.fn(async () =>
      new Response("not found", { status: 404, statusText: "Not Found" }),
    );
    await expect(
      fetchManifest("https://example.test/missing.json"),
    ).rejects.toBeInstanceOf(ManifestError);
  });
});

describe("loadHostComponent — happy path", () => {
  it("loads a valid trusted-realm host component end-to-end", async () => {
    // Write a minimal extension implementing the log world.
    const extPath = join(tmp, "fixture-ext.mjs");
    writeFileSync(
      extPath,
      `export const buffer = [];
export function write(level, message) {
  buffer.push({ level, message });
}
`,
      "utf-8",
    );
    stubFetch(validManifest);
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
    );
    expect(component.manifest.name).toBe("js-host-log-fixture");
    expect(component.implementation.kind).toBe("host");
    if (component.implementation.kind === "host") {
      expect(component.implementation.world).toBe(
        "wasmos:log/log-implementer@0.1.0",
      );
    }
    component.adapter.invoke("write", ["info", "loaded and dispatched"]);
    // Read the module's exported buffer through the same specifier
    // the loader imported so we assert on the same module identity.
    const specifier = pathToFileURL(extPath).href;
    const mod = (await import(specifier)) as { buffer: unknown[] };
    expect(mod.buffer).toEqual([
      { level: "info", message: "loaded and dispatched" },
    ]);
    // Silence the unused-import lint on fileURLToPath — the import
    // is there for future test cases that need the reverse
    // conversion (a caller passing a filesystem path in).
    void fileURLToPath;
  });
});

describe("loadHostComponent — isolation gates", () => {
  it("throws UnsupportedIsolationError for isolation: worker", async () => {
    stubFetch({ ...validManifest, isolation: "worker" });
    await expect(
      loadHostComponent("https://example.test/wasmos-extension.json", tmp),
    ).rejects.toBeInstanceOf(UnsupportedIsolationError);
  });

  it("throws UnsupportedIsolationError for isolation: portable-wasm", async () => {
    stubFetch({ ...validManifest, isolation: "portable-wasm" });
    try {
      await loadHostComponent(
        "https://example.test/wasmos-extension.json",
        tmp,
      );
      throw new Error("expected throw");
    } catch (err) {
      expect(err).toBeInstanceOf(UnsupportedIsolationError);
      expect((err as UnsupportedIsolationError).phaseLandingIn).toBe(
        "phase-3",
      );
    }
  });

  it("throws AdapterError for target: wasm in Phase-1", async () => {
    stubFetch({ ...validManifest, target: "wasm" });
    await expect(
      loadHostComponent("https://example.test/wasmos-extension.json", tmp),
    ).rejects.toBeInstanceOf(AdapterError);
  });
});
