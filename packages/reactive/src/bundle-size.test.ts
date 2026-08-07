// @vela/reactive — bundle-size guardrail.
//
// D-014 constrains this package to ≤25 KB gzipped after
// tree-shaking. This suite:
//   1. Bundles four entry shapes with esbuild (`--minify --format=esm`):
//        - the whole triad from the package root,
//        - just `derive`,
//        - just `effect`,
//        - just `compute`.
//   2. Gzips each result and reports the size to stdout.
//   3. Asserts each is under the budget.
//
// Sizes are printed so a PR body can capture the actual number.
// esbuild is fetched from the pnpm store — no lockfile change; it's
// already a transitive dep of `vite` / `vitest`.

import { spawnSync } from "node:child_process";
import {
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
  existsSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import { describe, expect, it } from "vitest";

// ≤25 KB gzipped for the full triad; individual primitives even
// smaller. This is a hard budget from D-014 and PLAN.md §14.4.A.
const BUDGET_FULL = 25 * 1024;
const BUDGET_SINGLE = 10 * 1024;

const HERE = dirname(fileURLToPath(import.meta.url));
const PKG_ROOT = resolve(HERE, "..");

function findEsbuildBinary(): string | null {
  // Walk up from packages/reactive until we hit the workspace's
  // node_modules/.pnpm entry.
  let dir = PKG_ROOT;
  for (let i = 0; i < 6; i += 1) {
    const pnpm = join(dir, "node_modules", ".pnpm");
    if (existsSync(pnpm)) {
      // Prefer the newest installed esbuild.
      const entries = readdirSync(pnpm)
        .filter((n: string) => n.startsWith("esbuild@"))
        .sort();
      const latest = entries[entries.length - 1];
      if (latest) {
        const bin = join(pnpm, latest, "node_modules", "esbuild", "bin", "esbuild");
        if (existsSync(bin)) return bin;
      }
    }
    dir = dirname(dir);
  }
  return null;
}

function bundleAndGzip(entrySrc: string, esbuildPath: string): { rawBytes: number; gzipBytes: number; out: string } {
  const tmp = mkdtempSync(join(tmpdir(), "vela-reactive-bundle-"));
  const entryFile = join(tmp, "entry.mjs");
  const outFile = join(tmp, "bundle.mjs");
  writeFileSync(entryFile, entrySrc, "utf8");
  const result = spawnSync(
    esbuildPath,
    [
      entryFile,
      "--bundle",
      "--minify",
      "--format=esm",
      "--platform=browser",
      "--target=es2022",
      `--outfile=${outFile}`,
      "--log-level=error",
    ],
    { encoding: "utf8" },
  );
  if (result.status !== 0) {
    rmSync(tmp, { recursive: true, force: true });
    throw new Error(`esbuild failed: ${result.stderr}`);
  }
  const bundle = readFileSync(outFile);
  const gz = gzipSync(bundle, { level: 9 });
  rmSync(tmp, { recursive: true, force: true });
  return { rawBytes: bundle.length, gzipBytes: gz.length, out: outFile };
}

function pkgSubpathEntry(subpath: string, imports: string): string {
  // Import directly from the package's built dist — the package.json
  // subpath resolution isn't reachable from a scratch dir without
  // pulling in the whole workspace, so we point esbuild at the
  // compiled JS files by absolute path.
  const target = subpath === "." ? "dist/index.js" : `dist/${subpath}.js`;
  const abs = resolve(PKG_ROOT, target);
  return `import { ${imports} } from ${JSON.stringify(abs)};\n` +
    `globalThis.__vela = { ${imports} };\n`;
}

describe("bundle size", () => {
  it("has esbuild available; the whole triad is under 25 KB gzipped", () => {
    const esbuild = findEsbuildBinary();
    if (!esbuild) {
      throw new Error(
        "esbuild not found in workspace node_modules — run pnpm install first",
      );
    }
    if (!existsSync(resolve(PKG_ROOT, "dist", "index.js"))) {
      throw new Error(
        "dist/index.js missing — run `pnpm -F @vela/reactive build` before this test",
      );
    }

    const full = bundleAndGzip(
      pkgSubpathEntry(".", "derive, effect, compute"),
      esbuild,
    );
    // eslint-disable-next-line no-console
    console.log(
      `[bundle-size] full triad: raw=${full.rawBytes}B  gzip=${full.gzipBytes}B  budget=${BUDGET_FULL}B`,
    );
    expect(full.gzipBytes).toBeLessThanOrEqual(BUDGET_FULL);
  });

  it("single-primitive imports are well under budget", () => {
    const esbuild = findEsbuildBinary();
    if (!esbuild) throw new Error("esbuild not found");
    if (!existsSync(resolve(PKG_ROOT, "dist", "derive.js"))) {
      throw new Error("dist/derive.js missing — run build first");
    }

    const cases: Array<[string, string]> = [
      ["derive", "derive"],
      ["effect", "effect"],
      ["compute", "compute"],
    ];
    for (const [subpath, symbol] of cases) {
      const r = bundleAndGzip(pkgSubpathEntry(subpath, symbol), esbuild);
      // eslint-disable-next-line no-console
      console.log(
        `[bundle-size] ${subpath}: raw=${r.rawBytes}B  gzip=${r.gzipBytes}B  budget=${BUDGET_SINGLE}B`,
      );
      expect(r.gzipBytes).toBeLessThanOrEqual(BUDGET_SINGLE);
    }
  });
});
