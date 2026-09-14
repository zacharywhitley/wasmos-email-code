// Tests for `vela add`.
//
// - Pure catalog ops (lookup, formatCatalog) — no filesystem.
// - `add()` against a tmp package.json — verifies mutation shape,
//   idempotency (already-present skipped), and the depRange rule.
// - Rejects unknown catalog names + stub entries (`postgres`).
// - `runAdd(["--list"])` prints the catalog and returns 0.

import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { describe, expect, it, vi } from "vitest";
import {
  add,
  CATALOG,
  formatCatalog,
  lookupCatalogEntry,
  runAdd,
} from "../src/index.js";

function tmpProject(pkg: Record<string, unknown>): string {
  const dir = mkdtempSync(join(tmpdir(), "vela-add-test-"));
  writeFileSync(join(dir, "package.json"), JSON.stringify(pkg, null, 2), "utf8");
  return dir;
}

describe("catalog", () => {
  it("has entries for the strategy-doc sketch commands", () => {
    // docs/vela-strategy.md §4 mentions these four by name.
    for (const name of ["auth", "datatable", "terminal", "postgres"]) {
      expect(lookupCatalogEntry(name)).toBeDefined();
    }
  });

  it("lookupCatalogEntry returns undefined for unknown names", () => {
    expect(lookupCatalogEntry("does-not-exist")).toBeUndefined();
  });

  it("formatCatalog prints every entry name", () => {
    const out = formatCatalog();
    for (const e of CATALOG) {
      expect(out).toContain(e.name);
    }
    expect(out).toContain("vela add");
  });

  it("stub entries have an empty deps list (documented future work)", () => {
    const postgres = lookupCatalogEntry("postgres");
    expect(postgres).toBeDefined();
    expect(postgres!.deps).toEqual([]);
  });
});

describe("add() — package.json mutation", () => {
  it("appends the entry deps and writes back to disk", async () => {
    const dir = tmpProject({ name: "app", dependencies: {} });
    try {
      const r = await add({ name: "auth", projectPath: dir, depRange: "latest" });
      expect(r.wrote).toBe(true);
      expect(Object.keys(r.added).length).toBeGreaterThan(0);
      const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
      expect(pkg.dependencies["@wasmos/auth"]).toBe("latest");
      expect(pkg.dependencies["@vela/identity-local"]).toBe("latest");
      expect(pkg.dependencies["@vela/authz-dev"]).toBe("latest");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("skips deps that are already present (idempotent)", async () => {
    const dir = tmpProject({
      name: "app",
      dependencies: { "@wasmos/auth": "workspace:*" },
    });
    try {
      const r = await add({
        name: "auth",
        projectPath: dir,
        depRange: "workspace",
      });
      expect(r.alreadyPresent).toContain("@wasmos/auth");
      expect(r.added).not.toHaveProperty("@wasmos/auth");
      // Should still add the others (@vela/identity-local + authz-dev + reactive).
      expect(Object.keys(r.added).length).toBeGreaterThan(0);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("dryRun does not write to disk", async () => {
    const dir = tmpProject({ name: "app", dependencies: {} });
    try {
      const before = readFileSync(join(dir, "package.json"), "utf8");
      const r = await add({
        name: "dataset",
        projectPath: dir,
        depRange: "latest",
        dryRun: true,
      });
      expect(r.wrote).toBe(false);
      const after = readFileSync(join(dir, "package.json"), "utf8");
      expect(after).toBe(before);
      // But the returned plan still describes the mutation.
      expect(r.packageJson["dependencies"]).toHaveProperty("@wasmos/dataset");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("workspace depRange writes `workspace:*` for @vela/@wasmos deps", async () => {
    const dir = tmpProject({ name: "app", dependencies: {} });
    try {
      await add({
        name: "dataset",
        projectPath: dir,
        depRange: "workspace",
      });
      const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
      expect(pkg.dependencies["@wasmos/dataset"]).toBe("workspace:*");
      expect(pkg.dependencies["@vela/reactive"]).toBe("workspace:*");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("rich-text uses a real semver for `lexical` regardless of depRange", async () => {
    const dir = tmpProject({ name: "app", dependencies: {} });
    try {
      await add({
        name: "rich-text",
        projectPath: dir,
        depRange: "workspace",
      });
      const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
      expect(pkg.dependencies["lexical"]).toMatch(/^\^0\./);
      expect(pkg.dependencies["@vela/rich-text"]).toBe("workspace:*");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("rejects unknown catalog names with a helpful message", async () => {
    const dir = tmpProject({ name: "app", dependencies: {} });
    try {
      await expect(
        add({ name: "does-not-exist", projectPath: dir }),
      ).rejects.toThrow(/unknown package/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("rejects stub entries (`postgres`) with a note about future work", async () => {
    const dir = tmpProject({ name: "app", dependencies: {} });
    try {
      await expect(
        add({ name: "postgres", projectPath: dir }),
      ).rejects.toThrow(/stub/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("errors clearly when package.json is missing", async () => {
    const dir = mkdtempSync(join(tmpdir(), "vela-add-test-"));
    try {
      await expect(add({ name: "auth", projectPath: dir })).rejects.toThrow(
        /could not read/,
      );
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("runAdd() — bin-side", () => {
  it("`--list` prints the catalog and returns 0", async () => {
    const writes: string[] = [];
    const spy = vi
      .spyOn(process.stdout, "write")
      .mockImplementation((chunk: string | Uint8Array) => {
        writes.push(String(chunk));
        return true;
      });
    try {
      const code = await runAdd([], { list: true });
      expect(code).toBe(0);
      const out = writes.join("");
      expect(out).toContain("vela add");
      for (const e of CATALOG) expect(out).toContain(e.name);
    } finally {
      spy.mockRestore();
    }
  });

  it("returns non-zero + prints error when no package name given", async () => {
    const errs: string[] = [];
    const spy = vi
      .spyOn(console, "error")
      .mockImplementation((...args) => {
        errs.push(args.join(" "));
      });
    try {
      const code = await runAdd([], {});
      expect(code).toBe(1);
      expect(errs.join("\n")).toMatch(/pass a package name/);
    } finally {
      spy.mockRestore();
    }
  });
});
