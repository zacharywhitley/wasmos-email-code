// The `vela add <package>` command.
//
// Appends deps from the in-repo catalog (`../catalog.ts`) to the
// current project's `package.json`. Never reaches the network unless
// `--install` is passed (in which case it shells out to `pnpm
// install` in the project directory).
//
// `--list` prints the catalog and exits 0 without touching anything.
//
// The version range for appended deps: `workspace:*` when a
// pnpm-workspace.yaml sits above the project (elena-wasm workspace),
// otherwise `latest`. Same rule as `vela create` — same rationale.

import { readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { spawn } from "node:child_process";
import {
  CATALOG,
  formatCatalog,
  lookupCatalogEntry,
  type CatalogEntry,
} from "../catalog.js";
import { findPnpmWorkspaceRoot } from "./create.js";

/** Options passed to [`add`]. */
export interface AddOptions {
  /** Friendly name from the catalog (`auth`, `dataset`, …). */
  name: string;
  /** Absolute path to the project root (contains package.json). */
  projectPath: string;
  /** Force a specific version range. Defaults to workspace-detect. */
  depRange?: "workspace" | "latest";
  /**
   * When set, skip writing to disk and return the mutation plan
   * instead. Used by tests + `--dry-run`.
   */
  dryRun?: boolean;
}

export interface AddResult {
  entry: CatalogEntry;
  /** The deps that were newly added (already-present deps are skipped). */
  added: Record<string, string>;
  /** Deps the catalog would add but which were already in package.json. */
  alreadyPresent: string[];
  /** The full package.json content after the mutation. */
  packageJson: Record<string, unknown>;
  wrote: boolean;
}

/**
 * Perform the add. Reads `package.json`, appends missing deps from
 * the catalog entry, and (unless `dryRun`) writes it back.
 */
export async function add(opts: AddOptions): Promise<AddResult> {
  const entry = lookupCatalogEntry(opts.name);
  if (!entry) {
    const known = CATALOG.map((e) => e.name).join(", ");
    throw new Error(
      `vela add: unknown package ${JSON.stringify(opts.name)}; known: ${known}`,
    );
  }
  if (entry.deps.length === 0) {
    // e.g. `postgres` — documented stub.
    throw new Error(
      `vela add: ${entry.name} is a stub (${entry.description})`,
    );
  }
  const pkgPath = join(opts.projectPath, "package.json");
  let pkgRaw: string;
  try {
    pkgRaw = await readFile(pkgPath, "utf8");
  } catch (e) {
    throw new Error(
      `vela add: could not read ${pkgPath} — run from your project root (${(e as Error).message})`,
    );
  }
  let pkg: Record<string, unknown>;
  try {
    pkg = JSON.parse(pkgRaw) as Record<string, unknown>;
  } catch (e) {
    throw new Error(
      `vela add: ${pkgPath} is not valid JSON (${(e as Error).message})`,
    );
  }
  const range =
    opts.depRange ??
    ((await findPnpmWorkspaceRoot(opts.projectPath)) !== undefined
      ? "workspace"
      : "latest");
  const rangeString = range === "workspace" ? "workspace:*" : "latest";

  const currentDeps: Record<string, string> = {
    ...(pkg["dependencies"] as Record<string, string> | undefined),
  };
  const added: Record<string, string> = {};
  const alreadyPresent: string[] = [];
  for (const dep of entry.deps) {
    if (dep in currentDeps) {
      alreadyPresent.push(dep);
    } else {
      // `lexical` doesn't take workspace: — always a real semver.
      const useRange = dep === "lexical" ? "^0.24.0" : rangeString;
      currentDeps[dep] = useRange;
      added[dep] = useRange;
    }
  }
  pkg["dependencies"] = sortObjectKeys(currentDeps);
  if (!opts.dryRun) {
    await writeFile(pkgPath, JSON.stringify(pkg, null, 2) + "\n", "utf8");
  }
  return {
    entry,
    added,
    alreadyPresent,
    packageJson: pkg,
    wrote: !opts.dryRun,
  };
}

function sortObjectKeys(
  input: Record<string, string>,
): Record<string, string> {
  const keys = Object.keys(input).sort();
  const out: Record<string, string> = {};
  for (const k of keys) out[k] = input[k]!;
  return out;
}

/**
 * Bin-side entry — parses flags, drives the add (or --list), and
 * optionally shells out to `pnpm install`. Returns a process exit
 * code.
 */
export async function runAdd(
  positional: string[],
  flags: Record<string, string | boolean>,
  cwd: string = process.cwd(),
): Promise<number> {
  if (flags["list"] === true || flags["list"] === "true") {
    process.stdout.write(formatCatalog());
    return 0;
  }
  const name = positional[0];
  if (!name) {
    console.error("vela add: pass a package name (or --list to see the catalog)");
    return 1;
  }
  const projectPath = resolve(cwd);
  const dryRun = flags["dry-run"] === true || flags["dry-run"] === "true";
  try {
    const result = await add({ name, projectPath, dryRun });
    const addedCount = Object.keys(result.added).length;
    if (addedCount === 0) {
      console.log(
        `vela add ${name}: nothing to add — all ${result.alreadyPresent.length} deps already present.`,
      );
    } else {
      console.log(`vela add ${name}: appended ${addedCount} dep(s) to package.json:`);
      for (const [k, v] of Object.entries(result.added)) {
        console.log(`  + ${k}@${v}`);
      }
      if (result.alreadyPresent.length > 0) {
        console.log(
          `  (${result.alreadyPresent.length} already present: ${result.alreadyPresent.join(", ")})`,
        );
      }
    }
    if (flags["install"] === true || flags["install"] === "true") {
      const code = await runPnpmInstall(projectPath);
      if (code !== 0) {
        console.error(`vela add: pnpm install exited ${code}`);
        return code;
      }
    } else if (addedCount > 0 && !dryRun) {
      console.log("");
      console.log("Next: run `pnpm install` (or pass --install to shell out for you).");
    }
    return 0;
  } catch (e) {
    console.error(`vela add: ${(e as Error).message}`);
    return 1;
  }
}

function runPnpmInstall(cwd: string): Promise<number> {
  return new Promise((resolvePromise, rejectPromise) => {
    const child = spawn("pnpm", ["install"], {
      cwd,
      stdio: "inherit",
      shell: process.platform === "win32",
    });
    child.on("error", rejectPromise);
    child.on("close", (code) => resolvePromise(code ?? 1));
  });
}
