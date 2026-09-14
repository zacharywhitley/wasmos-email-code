// Tests for `vela version`.
//
// Trivial — the interesting bit is that the version comes from the
// CLI's own package.json (not a compiled-in constant), so `pnpm
// version bump` stays in sync.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";
import { readCliVersion, runVersion } from "../src/index.js";

const HERE = fileURLToPath(new URL(".", import.meta.url));

describe("readCliVersion", () => {
  it("matches the CLI package.json's `version` field exactly", async () => {
    const pkgPath = join(HERE, "..", "package.json");
    const pkg = JSON.parse(readFileSync(pkgPath, "utf8")) as { version: string };
    const v = await readCliVersion();
    expect(v).toBe(pkg.version);
  });
});

describe("runVersion", () => {
  it("prints `vela <version> (node <v>, <plat>)` and returns 0", async () => {
    const writes: string[] = [];
    const spy = vi
      .spyOn(process.stdout, "write")
      .mockImplementation((chunk: string | Uint8Array) => {
        writes.push(String(chunk));
        return true;
      });
    try {
      const code = await runVersion();
      expect(code).toBe(0);
      const out = writes.join("");
      expect(out).toMatch(/^vela \d+\.\d+\.\d+ \(node v\d+\.\d+\.\d+, \w+\)/);
    } finally {
      spy.mockRestore();
    }
  });
});
