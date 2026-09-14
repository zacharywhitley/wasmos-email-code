// Tests for `vela create`.
//
// - Pure `renderTemplate` calls per template + per depRange — no
//   filesystem, no prompts. Verifies the golden file set + core
//   package.json invariants (name, deps, ports).
// - `create()` end-to-end into a tmp dir — verifies the tree
//   actually lands on disk and matches the pure-render output.
// - `create()` refuses to overwrite an existing directory.
// - Byte-for-byte comparison against
//   `examples/cli-scaffold-smoke/` — the committed known-good shape.

import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  ALL_TEMPLATES,
  create,
  renderTemplate,
  type TemplateName,
} from "../src/index.js";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const REPO_ROOT = join(HERE, "..", "..", "..");
const FIXTURE_DIR = join(REPO_ROOT, "examples", "cli-scaffold-smoke");

function makeTmp(): string {
  return mkdtempSync(join(tmpdir(), "vela-create-test-"));
}

describe("renderTemplate — every flavor", () => {
  it("renders each of the seven templates without throwing", () => {
    for (const t of ALL_TEMPLATES) {
      const files = renderTemplate(t, {
        projectName: "my-app",
        depRange: "workspace",
      });
      expect(files.length).toBeGreaterThan(3);
      const paths = files.map((f) => f.path);
      expect(paths).toContain("package.json");
      expect(paths).toContain("vite.config.mjs");
      expect(paths).toContain("index.html");
      expect(paths).toContain("src/main.mjs");
      expect(paths).toContain("README.md");
      expect(paths).toContain(".gitignore");
    }
  });

  it("carries the project name into package.json + index.html title", () => {
    for (const t of ALL_TEMPLATES) {
      const files = renderTemplate(t, {
        projectName: "my-app",
        depRange: "workspace",
      });
      const pkg = JSON.parse(
        files.find((f) => f.path === "package.json")!.contents,
      );
      expect(pkg.name).toBe("my-app");
      expect(pkg.type).toBe("module");
      const html = files.find((f) => f.path === "index.html")!.contents;
      expect(html).toContain("<title>my-app");
    }
  });

  it("workspace depRange writes `workspace:*` for Vela deps", () => {
    const files = renderTemplate("kanban", {
      projectName: "app",
      depRange: "workspace",
    });
    const pkg = JSON.parse(
      files.find((f) => f.path === "package.json")!.contents,
    );
    expect(pkg.dependencies["@wasmos/dataset"]).toBe("workspace:*");
    expect(pkg.dependencies["@vela/router"]).toBe("workspace:*");
  });

  it("latest depRange writes `latest` for Vela deps + real semver for `lexical`", () => {
    const files = renderTemplate("cms", {
      projectName: "app",
      depRange: "latest",
    });
    const pkg = JSON.parse(
      files.find((f) => f.path === "package.json")!.contents,
    );
    expect(pkg.dependencies["@wasmos/dataset"]).toBe("latest");
    // `lexical` is a real npm dep that gets pinned even under `latest`.
    expect(pkg.dependencies["lexical"]).toMatch(/^\^0\.\d+\.\d+$/);
  });

  it("minimal template ships no Vela deps at all", () => {
    const files = renderTemplate("minimal", {
      projectName: "app",
      depRange: "latest",
    });
    const pkg = JSON.parse(
      files.find((f) => f.path === "package.json")!.contents,
    );
    // Dependencies map is either empty or an empty object literal —
    // the minimal template must run with just `vite`.
    expect(Object.keys(pkg.dependencies || {}).length).toBe(0);
    expect(pkg.devDependencies.vite).toBeDefined();
  });

  it("notion template wires the two loro-crdt vite plugins", () => {
    const files = renderTemplate("notion", {
      projectName: "app",
      depRange: "workspace",
    });
    const cfg = files.find((f) => f.path === "vite.config.mjs")!.contents;
    expect(cfg).toContain('import wasm from "vite-plugin-wasm"');
    expect(cfg).toContain('import topLevelAwait from "vite-plugin-top-level-await"');
    const pkg = JSON.parse(
      files.find((f) => f.path === "package.json")!.contents,
    );
    expect(pkg.devDependencies["vite-plugin-wasm"]).toBeDefined();
    expect(pkg.devDependencies["vite-plugin-top-level-await"]).toBeDefined();
  });

  it("dashboard template pulls in @vela/dashboard + visualization stack", () => {
    const files = renderTemplate("dashboard", {
      projectName: "app",
      depRange: "workspace",
    });
    const pkg = JSON.parse(
      files.find((f) => f.path === "package.json")!.contents,
    );
    expect(pkg.dependencies["@vela/dashboard"]).toBeDefined();
    expect(pkg.dependencies["@wasmos/visualization"]).toBeDefined();
    expect(pkg.dependencies["@wasmos/visualization-ir"]).toBeDefined();
  });
});

describe("create() — writes to disk", () => {
  it("materialises the file tree at targetPath", async () => {
    const dir = makeTmp();
    try {
      const target = join(dir, "app");
      const r = await create({
        projectName: "app",
        template: "minimal",
        targetPath: target,
      });
      expect(r.wrote).toBe(true);
      expect(existsSync(join(target, "package.json"))).toBe(true);
      expect(existsSync(join(target, "src", "main.mjs"))).toBe(true);
      expect(existsSync(join(target, ".gitignore"))).toBe(true);
      const pkg = JSON.parse(readFileSync(join(target, "package.json"), "utf8"));
      expect(pkg.name).toBe("app");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("dryRun does not touch the filesystem", async () => {
    const dir = makeTmp();
    try {
      const target = join(dir, "app");
      const r = await create({
        projectName: "app",
        template: "minimal",
        targetPath: target,
        dryRun: true,
      });
      expect(r.wrote).toBe(false);
      expect(existsSync(target)).toBe(false);
      expect(r.files.length).toBeGreaterThan(3);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("refuses to overwrite an existing target directory", async () => {
    const dir = makeTmp();
    try {
      const target = join(dir, "app");
      await create({
        projectName: "app",
        template: "minimal",
        targetPath: target,
      });
      await expect(
        create({
          projectName: "app",
          template: "minimal",
          targetPath: target,
        }),
      ).rejects.toThrow(/already exists/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("validates project name is kebab-case", async () => {
    const dir = makeTmp();
    try {
      await expect(
        create({
          projectName: "My Cool App",
          template: "minimal",
          targetPath: join(dir, "app"),
        }),
      ).rejects.toThrow(/kebab-case/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("rejects an unknown template", async () => {
    const dir = makeTmp();
    try {
      await expect(
        create({
          projectName: "app",
          template: "nonesuch" as TemplateName,
          targetPath: join(dir, "app"),
        }),
      ).rejects.toThrow(/unknown template/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("requires an absolute targetPath", async () => {
    await expect(
      create({
        projectName: "app",
        template: "minimal",
        targetPath: "relative/path",
      }),
    ).rejects.toThrow(/absolute/);
  });
});

describe("create() ↔ cli-scaffold-smoke fixture parity", () => {
  it("`vela create --template minimal cli-scaffold-smoke` matches the committed fixture byte-for-byte", () => {
    const files = renderTemplate("minimal", {
      projectName: "cli-scaffold-smoke",
      depRange: "latest",
    });
    for (const f of files) {
      const fixturePath = join(FIXTURE_DIR, f.path);
      const actual = readFileSync(fixturePath, "utf8");
      expect(actual, `fixture ${f.path} drifted from renderer`).toBe(
        f.contents,
      );
    }
  });

  it("the fixture directory contains exactly the paths the renderer produces (no orphaned files)", () => {
    const files = renderTemplate("minimal", {
      projectName: "cli-scaffold-smoke",
      depRange: "latest",
    });
    const renderedPaths = new Set(files.map((f) => f.path));
    for (const p of listRelativeFiles(FIXTURE_DIR)) {
      // README.md at the fixture-dir root is also renderer-produced;
      // the fixture may include no extras. If this test fails, either
      // the fixture has drift or the renderer removed a file.
      expect(renderedPaths, `fixture has orphan path ${p}`).toContain(p);
    }
  });
});

function listRelativeFiles(dir: string, prefix = ""): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    // Skip pnpm-created artifacts — the fixture dir sits inside the
    // workspace so `pnpm install` hoists a `node_modules/` under it.
    // Same rationale for `dist/` (from any accidental build).
    if (name === "node_modules" || name === "dist") continue;
    const abs = join(dir, name);
    const rel = prefix ? `${prefix}/${name}` : name;
    if (statSync(abs).isDirectory()) {
      out.push(...listRelativeFiles(abs, rel));
    } else {
      out.push(rel);
    }
  }
  return out;
}
