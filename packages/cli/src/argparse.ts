// A small hand-rolled arg parser — the CLI's only structured
// dependency-free way to route subcommands + flags.
//
// Kept intentionally tiny: `commander` / `yargs` / `mri` each pull
// their own conventions in, and the shape we need is just:
//
//   vela <subcommand> [positional...] [--flag[=v] ...]
//
// Flags are `--long` only (short-form aliases are out of scope for
// v0.1 — none of the subcommands here need them). A bare `--flag`
// with no value becomes `true`; `--flag value` or `--flag=value`
// becomes the string. `--` terminates flag parsing so pass-through
// args land in `passthrough` (used by `vela dev -- --port 5555`).

/** Result of [`parseArgs`]. */
export interface ParsedArgs {
  /** The subcommand (first non-flag token), or undefined if none. */
  subcommand?: string;
  /** Positional args after the subcommand, in order. */
  positional: string[];
  /** Long-form flags. `--flag` = `true`; `--flag=v` / `--flag v` = string. */
  flags: Record<string, string | boolean>;
  /** Everything after `--`. Used by `vela dev` to forward Vite args. */
  passthrough: string[];
}

/**
 * Parse a raw `argv.slice(2)` into a subcommand + positional + flags
 * shape. See [`ParsedArgs`] for the schema. Order-insensitive within
 * flags; positional-order preserved.
 */
export function parseArgs(argv: string[]): ParsedArgs {
  const out: ParsedArgs = { positional: [], flags: {}, passthrough: [] };
  if (argv.length === 0) return out;
  out.subcommand = argv[0];
  let i = 1;
  while (i < argv.length) {
    const a = argv[i]!;
    if (a === "--") {
      out.passthrough = argv.slice(i + 1);
      break;
    }
    if (a.startsWith("--")) {
      const rest = a.slice(2);
      const eqIx = rest.indexOf("=");
      if (eqIx >= 0) {
        const k = rest.slice(0, eqIx);
        const v = rest.slice(eqIx + 1);
        out.flags[k] = v;
        i += 1;
        continue;
      }
      const key = rest;
      const next = argv[i + 1];
      if (next !== undefined && !next.startsWith("--") && next !== "--") {
        out.flags[key] = next;
        i += 2;
      } else {
        out.flags[key] = true;
        i += 1;
      }
    } else {
      out.positional.push(a);
      i += 1;
    }
  }
  return out;
}

/**
 * Coerce a flag to a string, or return undefined if unset / bare.
 * Convenience for the "the flag needs a value or nothing" pattern.
 */
export function stringFlag(
  flags: Record<string, string | boolean>,
  key: string,
): string | undefined {
  const v = flags[key];
  return typeof v === "string" ? v : undefined;
}

/** Coerce a flag to a boolean — true iff set (either bare or as "true"). */
export function boolFlag(
  flags: Record<string, string | boolean>,
  key: string,
): boolean {
  const v = flags[key];
  return v === true || v === "true";
}
