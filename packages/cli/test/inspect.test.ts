// Tests for `vela inspect`.
//
// The renderer is a pure function over an [`InspectNode`] tree, so
// tests drive it directly with fixture package.json data (no fs
// needed). One integration case reads a real repo example's
// package.json to lock the expected ASCII shape.

import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  buildTree,
  inspectProject,
  renderInspectTree,
  type InspectNode,
} from "../src/index.js";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const REPO_ROOT = join(HERE, "..", "..", "..");

describe("buildTree — grouping", () => {
  it("nests identity providers + authz under @wasmos/auth when present", async () => {
    const tree = await buildTree("app", {
      "@wasmos/auth": "workspace:*",
      "@vela/identity-local": "workspace:*",
      "@vela/authz-dev": "workspace:*",
    });
    expect(tree.children.length).toBe(1);
    const auth = tree.children[0]!;
    expect(auth.name).toBe("@wasmos/auth");
    expect(auth.kind).toBe("auth-runtime");
    const childNames = auth.children.map((c) => c.name);
    expect(childNames).toContain("@vela/identity-local");
    expect(childNames).toContain("@vela/authz-dev");
  });

  it("surfaces standalone identity providers when @wasmos/auth is absent", async () => {
    const tree = await buildTree("app", {
      "@vela/identity-oidc": "workspace:*",
    });
    const names = tree.children.map((c) => c.name);
    expect(names).toContain("@vela/identity-oidc");
  });

  it("elides non-Vela deps (React, lexical, etc.)", async () => {
    const tree = await buildTree("app", {
      "@wasmos/dataset": "workspace:*",
      react: "^18.0.0",
      lexical: "^0.24.0",
    });
    const flat = flatten(tree).map((n) => n.name);
    expect(flat).toContain("@wasmos/dataset");
    expect(flat).not.toContain("react");
    expect(flat).not.toContain("lexical");
  });
});

describe("renderInspectTree — ASCII output", () => {
  it("prints the project name as the root + children with `+--` / ``--` branches", async () => {
    const tree = await buildTree("app", {
      "@wasmos/auth": "workspace:*",
      "@vela/identity-local": "workspace:*",
      "@vela/router": "workspace:*",
    });
    const out = renderInspectTree(tree);
    expect(out.startsWith("app")).toBe(true);
    expect(out).toContain("+-- @wasmos/auth");
    // Router is the last top-level child → `-- prefix.
    expect(out).toContain("`-- @vela/router");
  });

  it("annotates each node with its role", async () => {
    const tree = await buildTree("app", {
      "@wasmos/auth": "workspace:*",
      "@vela/identity-local": "workspace:*",
      "@wasmos/dataset": "workspace:*",
      "@vela/dashboard": "workspace:*",
    });
    const out = renderInspectTree(tree);
    expect(out).toMatch(/@wasmos\/auth\s+\(auth runtime\)/);
    expect(out).toMatch(/@vela\/identity-local\s+\(identity provider\)/);
    expect(out).toMatch(/@wasmos\/dataset\s+\(data primitive\)/);
    expect(out).toMatch(/@vela\/dashboard\s+\(composition/);
  });

  it("prints a helpful hint when the project has no Vela deps", async () => {
    const tree = await buildTree("bare-app", { react: "^18.0.0" });
    const out = renderInspectTree(tree);
    expect(out).toContain("bare-app");
    expect(out).toContain("no Vela-shaped deps");
    expect(out).toContain("vela add");
  });
});

describe("inspectProject — real repo examples", () => {
  it("matches the expected shape for `examples/vela-kanban/`", async () => {
    const kanbanDir = join(REPO_ROOT, "examples", "vela-kanban");
    const tree = await inspectProject(kanbanDir);
    expect(tree.name).toBe("@wasmos/example-vela-kanban");
    const rendered = renderInspectTree(tree);
    // Kanban's known deps (per its package.json):
    //   @wasmos/auth + @vela/identity-local, @wasmos/dataset,
    //   @vela/auth-reactive + @vela/reactive, @vela/router.
    expect(rendered).toContain("@wasmos/auth");
    expect(rendered).toContain("@vela/identity-local");
    expect(rendered).toContain("@wasmos/dataset");
    expect(rendered).toContain("@vela/router");
  });

  it("errors clearly for a missing package.json", async () => {
    const dir = mkdtempSync(join(tmpdir(), "vela-inspect-test-"));
    try {
      await expect(inspectProject(dir)).rejects.toThrow(/could not read/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("errors clearly for malformed package.json", async () => {
    const dir = mkdtempSync(join(tmpdir(), "vela-inspect-test-"));
    try {
      writeFileSync(join(dir, "package.json"), "{bad json", "utf8");
      await expect(inspectProject(dir)).rejects.toThrow(/not valid JSON/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

function flatten(n: InspectNode, out: InspectNode[] = []): InspectNode[] {
  out.push(n);
  for (const c of n.children) flatten(c, out);
  return out;
}
