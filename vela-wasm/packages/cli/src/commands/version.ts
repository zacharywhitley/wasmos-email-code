// The `vela version` command.
//
// Reads the CLI package's own `package.json` and prints the version
// + a couple of sanity fields (Node version, platform). Kept
// intentionally cheap.
//
// The version lookup walks up from this file to find the CLI's
// own package.json — same technique as the runtime uses. Prefer
// this to a compile-time inlined constant so `pnpm version patch`
// updates + the CLI stays in sync automatically.

import { readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

/**
 * Read the CLI's own package.json version. Not memoized — the CLI
 * is a short-lived process so the read cost is trivial.
 */
export async function readCliVersion(): Promise<string> {
  // src/commands/version.ts sits under dist/commands/version.js after
  // build. Both cases walk up two levels to the package root.
  const candidate = join(HERE, "..", "..", "package.json");
  const raw = await readFile(candidate, "utf8");
  const pkg = JSON.parse(raw) as { version?: string };
  if (typeof pkg.version !== "string" || pkg.version.length === 0) {
    throw new Error("vela version: package.json has no version");
  }
  return pkg.version;
}

/**
 * Bin-side entry. Prints one line: `vela <version> (node <v>, <plat>)`.
 * Returns exit code.
 */
export async function runVersion(): Promise<number> {
  try {
    const v = await readCliVersion();
    process.stdout.write(
      `vela ${v} (node ${process.version}, ${process.platform})\n`,
    );
    return 0;
  } catch (e) {
    console.error(`vela version: ${(e as Error).message}`);
    return 1;
  }
}
