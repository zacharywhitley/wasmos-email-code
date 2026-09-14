// The `vela init` command implementation.
//
// Two entry points:
// - `init(opts)` — the top-level orchestration used by the bin. Runs
//   the interactive prompt when fields are missing, then materialises
//   the project on disk (or, when `dryRun`, returns the rendered file
//   tree without touching the filesystem).
// - `renderProject(opts)` — pure function: takes the fully-resolved
//   options and returns the file tree as `RenderedFile[]`. The unit
//   test drives this to assert the golden shape without spinning up a
//   real filesystem or the interactive prompt.
//
// The templates themselves live in `./templates.ts` — one per
// identity provider plus a "combined" template that mounts all
// selected providers on one axum server and adds a `<select>` in the
// frontend for the user to choose the flow.

import { mkdir, writeFile } from "node:fs/promises";
import { dirname, join, relative, resolve } from "node:path";
import { spawn } from "node:child_process";
import { renderCombinedTemplate, renderProviderTemplate } from "./templates.js";

/**
 * The four Phase-1 identity providers per PLAN.md §14.4.B. `local`
 * is the default because it's the only one that runs with zero
 * external configuration.
 */
export const ALL_PROVIDERS = [
  "local",
  "passkeys",
  "oidc",
  "enterprise-sso",
] as const;
export type ProviderName = (typeof ALL_PROVIDERS)[number];

/**
 * The authorization providers. `dev` is the Phase-1 default; the
 * FortuneCookie option is documented in the interactive picker with a
 * "coming soon" label (Phase-2 landing per D-016).
 */
export const ALL_AUTHZ = ["dev", "fortunecookie"] as const;
export type AuthzName = (typeof ALL_AUTHZ)[number];

/** Options passed to [`init`] / [`renderProject`]. */
export interface InitOptions {
  /** Target directory name (relative to cwd) + package.json name. */
  projectName: string;
  /** Which identity providers to wire. At least one required. */
  providers: ProviderName[];
  /** Which authorization provider to wire. Exactly one. */
  authz: AuthzName;
  /**
   * Skip the `pnpm install` step after scaffolding. Defaults to
   * `false` for interactive runs; the CLI's `--no-install` flag flips
   * this to `true` for CI + scripting.
   */
  noInstall?: boolean;
  /**
   * When set, skip writing to disk and return the rendered file tree
   * instead. The `vela init --dry-run` CLI flag flips this on; the
   * golden-path unit test uses it to assert the tree shape.
   */
  dryRun?: boolean;
}

/**
 * One file the scaffolder will (or would) write. Kept flat so the
 * caller can sort / diff / snapshot without traversing a nested tree.
 */
export interface RenderedFile {
  /** Path relative to the project root — always POSIX-style. */
  path: string;
  /** File contents. Executable bits + line-ending normalisation are
   * out of scope for Phase-1. */
  contents: string;
}

/**
 * Materialise the project at `targetDir/<projectName>` (or return the
 * rendered tree when `dryRun`). Returns the rendered file list either
 * way so tests + callers can inspect the outcome.
 */
export async function init(
  opts: InitOptions,
  targetDir: string = process.cwd(),
): Promise<{ files: RenderedFile[]; wrote: boolean; projectPath: string }> {
  validateOptions(opts);
  const files = renderProject(opts);
  const projectPath = resolve(targetDir, opts.projectName);
  if (opts.dryRun) {
    return { files, wrote: false, projectPath };
  }
  for (const file of files) {
    const full = join(projectPath, file.path);
    await mkdir(dirname(full), { recursive: true });
    await writeFile(full, file.contents, "utf8");
  }
  if (!opts.noInstall) {
    await runPnpmInstall(projectPath);
  }
  return { files, wrote: true, projectPath };
}

/**
 * Pure render — the file tree produced for `opts`. No filesystem or
 * network I/O. Deterministic; unit-testable.
 */
export function renderProject(opts: InitOptions): RenderedFile[] {
  validateOptions(opts);
  if (opts.providers.length === 1) {
    return renderProviderTemplate(
      opts.projectName,
      opts.providers[0]!,
      opts.authz,
    );
  }
  return renderCombinedTemplate(
    opts.projectName,
    opts.providers,
    opts.authz,
  );
}

function validateOptions(opts: InitOptions): void {
  if (!opts.projectName || !/^[a-z0-9][a-z0-9-]*$/.test(opts.projectName)) {
    throw new Error(
      `vela init: projectName must be a kebab-case slug (got ${JSON.stringify(opts.projectName)})`,
    );
  }
  if (opts.providers.length === 0) {
    throw new Error("vela init: at least one identity provider required");
  }
  for (const p of opts.providers) {
    if (!ALL_PROVIDERS.includes(p)) {
      throw new Error(
        `vela init: unknown provider ${JSON.stringify(p)}; expected one of ${ALL_PROVIDERS.join(", ")}`,
      );
    }
  }
  if (!ALL_AUTHZ.includes(opts.authz)) {
    throw new Error(
      `vela init: unknown authz ${JSON.stringify(opts.authz)}; expected one of ${ALL_AUTHZ.join(", ")}`,
    );
  }
  if (opts.authz === "fortunecookie") {
    throw new Error(
      "vela init: @vela/authz-fortunecookie is a Phase-2 landing (see PLAN.md §14.4.C). Pass --authz dev for now.",
    );
  }
}

function runPnpmInstall(cwd: string): Promise<void> {
  return new Promise((resolvePromise, rejectPromise) => {
    const child = spawn("pnpm", ["install"], {
      cwd,
      stdio: "inherit",
      shell: process.platform === "win32",
    });
    child.on("error", rejectPromise);
    child.on("close", (code) => {
      if (code === 0) resolvePromise();
      else rejectPromise(new Error(`pnpm install exited with code ${code}`));
    });
  });
}

/**
 * Convenience for the CLI + tests — pretty-print a rendered tree for
 * `--dry-run` output.
 */
export function summarizeTree(files: RenderedFile[], root: string): string {
  const sorted = [...files].sort((a, b) => a.path.localeCompare(b.path));
  const lines: string[] = [`${root}/`];
  for (const f of sorted) {
    lines.push(`  ${relative(".", f.path)}`);
  }
  return lines.join("\n");
}
