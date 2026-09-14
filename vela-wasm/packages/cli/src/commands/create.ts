// The `vela create` command.
//
// Given a project name + template flavor, scaffold a directory tree
// under `<cwd>/<name>` (or the absolute path if `<name>` is
// absolute). Detects whether the target path sits inside a pnpm
// workspace; if so, deps carry `workspace:*` — otherwise `latest`.
//
// Interactive prompts (via @clack/prompts) fill in the name and
// template flavor when they're missing from flags. When both are
// supplied the run is fully non-interactive — the CI + scripting
// shape.

import { mkdir, writeFile, access } from "node:fs/promises";
import { dirname, isAbsolute, join, resolve } from "node:path";
import * as clack from "@clack/prompts";
import type { RenderedFile } from "../init.js";
import {
  ALL_TEMPLATES,
  renderTemplate,
  type DepRange,
  type TemplateName,
} from "../templates/index.js";

/** Options passed to [`create`]. */
export interface CreateOptions {
  /** Project name — used as the target directory basename and the
   * package.json `name`. */
  projectName: string;
  /** Which template to render. */
  template: TemplateName;
  /**
   * Where to write. Absolute — pass `resolve(cwd, projectName)` for
   * the "make dir under cwd" case.
   */
  targetPath: string;
  /**
   * Which dep-range flavor to use. `undefined` triggers workspace
   * autodetection at write time.
   */
  depRange?: DepRange;
  /**
   * When set, skip writing to disk and return the rendered file tree
   * instead. `vela create --dry-run` flips this on. Also used by
   * tests to assert the tree without touching the filesystem.
   */
  dryRun?: boolean;
  /** Refuse to write into an existing non-empty directory. Default true. */
  refuseIfExists?: boolean;
}

export interface CreateResult {
  files: RenderedFile[];
  wrote: boolean;
  targetPath: string;
  depRange: DepRange;
}

/** Walk up from `start` looking for a `pnpm-workspace.yaml`. */
export async function findPnpmWorkspaceRoot(
  start: string,
): Promise<string | undefined> {
  let dir = resolve(start);
  const root = resolve("/");
  // Bound the walk to avoid pathological loops on weird FSes.
  for (let i = 0; i < 64; i += 1) {
    try {
      await access(join(dir, "pnpm-workspace.yaml"));
      return dir;
    } catch {
      // continue upwards
    }
    if (dir === root) return undefined;
    const parent = dirname(dir);
    if (parent === dir) return undefined;
    dir = parent;
  }
  return undefined;
}

/**
 * Materialise the project at `opts.targetPath` (or return the rendered
 * tree when `dryRun`). Returns the file list + dep-range used either
 * way so callers can inspect the outcome.
 */
export async function create(opts: CreateOptions): Promise<CreateResult> {
  validate(opts);
  const depRange: DepRange =
    opts.depRange ??
    ((await findPnpmWorkspaceRoot(dirname(opts.targetPath))) !== undefined
      ? "workspace"
      : "latest");
  const files = renderTemplate(opts.template, {
    projectName: opts.projectName,
    depRange,
  });
  if (opts.dryRun) {
    return { files, wrote: false, targetPath: opts.targetPath, depRange };
  }
  if (opts.refuseIfExists !== false) {
    let existed = false;
    try {
      await access(opts.targetPath);
      existed = true;
    } catch {
      /* dir doesn't exist — good */
    }
    if (existed) {
      throw new Error(
        `vela create: target directory ${opts.targetPath} already exists; refusing to overwrite`,
      );
    }
  }
  for (const f of files) {
    const full = join(opts.targetPath, f.path);
    await mkdir(dirname(full), { recursive: true });
    await writeFile(full, f.contents, "utf8");
  }
  return { files, wrote: true, targetPath: opts.targetPath, depRange };
}

function validate(opts: CreateOptions): void {
  if (!opts.projectName || !/^[a-z0-9][a-z0-9-]*$/.test(opts.projectName)) {
    throw new Error(
      `vela create: projectName must be kebab-case (got ${JSON.stringify(opts.projectName)})`,
    );
  }
  if (!(ALL_TEMPLATES as readonly string[]).includes(opts.template)) {
    throw new Error(
      `vela create: unknown template ${JSON.stringify(opts.template)}; expected one of ${ALL_TEMPLATES.join(", ")}`,
    );
  }
  if (!isAbsolute(opts.targetPath)) {
    throw new Error(
      `vela create: targetPath must be absolute (got ${JSON.stringify(opts.targetPath)})`,
    );
  }
}

/**
 * Bin-side entry — parses flags, drives prompts, calls [`create`].
 * Returns a process exit code.
 */
export async function runCreate(
  positional: string[],
  flags: Record<string, string | boolean>,
  cwd: string = process.cwd(),
): Promise<number> {
  let projectName =
    (positional[0] as string | undefined) ??
    (typeof flags["name"] === "string" ? (flags["name"] as string) : undefined);
  let template: TemplateName | undefined = parseTemplateFlag(flags["template"]);
  const dryRun = flags["dry-run"] === true || flags["dry-run"] === "true";

  const nonInteractive = Boolean(projectName && template);
  if (!nonInteractive) {
    clack.intro("vela create");
    if (!projectName) {
      const p = await clack.text({
        message: "Project name",
        placeholder: "my-vela-app",
        validate: (v) =>
          /^[a-z0-9][a-z0-9-]*$/.test(v)
            ? undefined
            : "kebab-case only (lowercase, digits, hyphens; must start with a letter or digit)",
      });
      if (clack.isCancel(p)) {
        clack.cancel("cancelled");
        return 1;
      }
      projectName = p;
    }
    if (!template) {
      const p = await clack.select({
        message: "Template",
        options: ALL_TEMPLATES.map((t) => ({
          value: t,
          label: t + (t === "minimal" ? "  (default — smallest)" : ""),
        })),
        initialValue: "minimal",
      });
      if (clack.isCancel(p)) {
        clack.cancel("cancelled");
        return 1;
      }
      template = p as TemplateName;
    }
  }

  if (!projectName || !template) {
    console.error("vela create: missing required inputs");
    return 1;
  }

  const targetPath = isAbsolute(projectName)
    ? projectName
    : resolve(cwd, projectName);
  const projectBasename = targetPath.split(/[\\/]/).pop() ?? projectName;

  try {
    const result = await create({
      projectName: projectBasename,
      template,
      targetPath,
      dryRun,
    });
    if (dryRun) {
      console.log(`vela create --dry-run — would write ${result.files.length} files to ${targetPath}:`);
      for (const f of result.files.sort((a, b) => a.path.localeCompare(b.path))) {
        console.log(`  ${f.path}`);
      }
      console.log(`(deps use ${result.depRange})`);
    } else {
      console.log(`\nScaffolded ${projectBasename} at ${targetPath}`);
      console.log(`  template   ${template}`);
      console.log(`  deps       ${result.depRange}`);
      console.log("");
      console.log("Next:");
      console.log(`  cd ${projectBasename}`);
      console.log("  pnpm install");
      console.log("  pnpm dev");
    }
    if (!nonInteractive) clack.outro("done");
    return 0;
  } catch (e) {
    console.error(`vela create: ${(e as Error).message}`);
    return 1;
  }
}

function parseTemplateFlag(
  raw: string | boolean | undefined,
): TemplateName | undefined {
  if (raw === undefined || raw === true || raw === false) return undefined;
  if (!(ALL_TEMPLATES as readonly string[]).includes(raw)) {
    throw new Error(
      `unknown template ${JSON.stringify(raw)}; expected one of ${ALL_TEMPLATES.join(", ")}`,
    );
  }
  return raw as TemplateName;
}
