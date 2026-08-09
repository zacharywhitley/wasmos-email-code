// The `vela dev` command.
//
// Thin wrapper around `vite dev`. Spawns Vite in the current project
// directory + prints a banner. Doesn't reimplement any dev-server
// logic — the whole point of the strategy sketch is that "vela dev"
// = "vite dev with a nicer front door".
//
// Discovers Vite via `pnpm exec vite` (works whenever Vite is in
// the project's node_modules, which every `vela create` template
// pins as a devDependency). Falls back to `npx vite` if pnpm isn't
// on PATH.

import { spawn } from "node:child_process";
import { access } from "node:fs/promises";
import { join, resolve } from "node:path";

/** Options passed to [`dev`]. */
export interface DevOptions {
  /** Absolute path to the project root. */
  projectPath: string;
  /** Override the Vite dev-server port. */
  port?: number;
  /** Override the host (default: whatever vite's default is). */
  host?: string;
  /** Additional args to forward to Vite verbatim. */
  passthrough?: string[];
  /**
   * Runner: which command to exec. Defaults to `pnpm exec vite`,
   * falls back to `npx vite`. Exposed so tests can inject a mock.
   */
  runner?: (
    argv: string[],
    opts: { cwd: string },
  ) => Promise<number>;
}

/**
 * Run the dev server. Returns the child's exit code. Never throws —
 * failures are reported via stderr + a non-zero return.
 */
export async function dev(opts: DevOptions): Promise<number> {
  const viteConfig = join(opts.projectPath, "vite.config.mjs");
  const viteConfigTs = join(opts.projectPath, "vite.config.ts");
  const viteConfigJs = join(opts.projectPath, "vite.config.js");
  let cfg: string | undefined;
  for (const c of [viteConfig, viteConfigJs, viteConfigTs]) {
    try {
      await access(c);
      cfg = c;
      break;
    } catch {
      /* try next */
    }
  }
  if (!cfg) {
    console.error(
      `vela dev: no vite.config.mjs/.ts/.js found in ${opts.projectPath}`,
    );
    return 1;
  }

  const args: string[] = [];
  if (opts.host !== undefined) args.push("--host", opts.host);
  if (opts.port !== undefined) args.push("--port", String(opts.port), "--strictPort");
  if (opts.passthrough) args.push(...opts.passthrough);

  const banner = opts.port
    ? `vela dev — starting Vite on http://localhost:${opts.port}`
    : `vela dev — starting Vite in ${opts.projectPath}`;
  process.stderr.write(`${banner}\n`);

  const runner = opts.runner ?? defaultRunner;
  return runner(args, { cwd: opts.projectPath });
}

async function defaultRunner(
  viteArgs: string[],
  { cwd }: { cwd: string },
): Promise<number> {
  // Prefer the local `node_modules/.bin/vite` binary — no shell,
  // no wrapping package manager, no side-effect installs. Falls
  // back to `pnpm exec vite` (which handles the case where the
  // caller uses pnpm's `shamefully-hoist=false` layout), and
  // finally `npx --no-install vite`.
  const localVite = join(cwd, "node_modules", ".bin", "vite");
  const attempts: [string, string[]][] = [
    [localVite, viteArgs],
    // Skip pnpm's verifyDepsBeforeRun (pnpm 10+ default) so `vela
    // dev` never triggers an unexpected re-install as a side effect.
    ["pnpm", ["--config.verify-deps-before-run=false", "exec", "vite", ...viteArgs]],
    ["npx", ["--no-install", "vite", ...viteArgs]],
  ];
  for (const [cmd, args] of attempts) {
    const code = await tryRun(cmd, args, cwd);
    if (code !== -1) return code;
  }
  console.error("vela dev: could not locate a Vite runner (tried node_modules/.bin/vite, pnpm exec, npx --no-install).");
  return 1;
}

function tryRun(cmd: string, args: string[], cwd: string): Promise<number> {
  return new Promise((res) => {
    const child = spawn(cmd, args, {
      cwd,
      stdio: "inherit",
      shell: process.platform === "win32",
    });
    let notFound = false;
    child.on("error", (e) => {
      const err = e as NodeJS.ErrnoException;
      if (err.code === "ENOENT") {
        notFound = true;
        res(-1);
      } else {
        res(1);
      }
    });
    child.on("close", (code) => {
      if (notFound) return; // already resolved -1
      res(code ?? 1);
    });
  });
}

/**
 * Bin-side entry — parses flags and drives [`dev`]. Returns exit
 * code.
 */
export async function runDev(
  positional: string[],
  flags: Record<string, string | boolean>,
  passthrough: string[],
  cwd: string = process.cwd(),
): Promise<number> {
  const port = typeof flags["port"] === "string" ? Number(flags["port"]) : undefined;
  const host =
    typeof flags["host"] === "string"
      ? (flags["host"] as string)
      : flags["host"] === true
        ? "0.0.0.0"
        : undefined;
  const projectPath = positional[0]
    ? resolve(cwd, positional[0])
    : resolve(cwd);
  return dev({
    projectPath,
    port,
    host,
    passthrough,
  });
}
