#!/usr/bin/env node
// `vela` CLI entry — the shape `bin` in package.json points at.
//
// Subcommands land incrementally in this landing. This commit sets
// up the dispatcher scaffolding + version + legacy init; follow-up
// commits wire `create`, `add`, `dev`, `inspect`.
//
// The dispatch is intentionally exhaustive-switched so an unknown
// subcommand produces a helpful message + non-zero exit rather than
// silently falling through.

import { parseArgs, type ParsedArgs } from "./argparse.js";
import { runInit } from "./init-cmd.js";
import { runVersion } from "./commands/version.js";

/**
 * Route a parsed argv to the right subcommand. Extracted from
 * `main` so tests can drive dispatch without shelling out to node.
 */
export async function dispatch(args: ParsedArgs): Promise<number> {
  if (
    !args.subcommand ||
    args.flags["help"] === true ||
    args.subcommand === "--help" ||
    args.subcommand === "-h" ||
    args.subcommand === "help"
  ) {
    printHelp();
    return 0;
  }
  if (args.subcommand === "--version" || args.subcommand === "-v") {
    return runVersion();
  }
  switch (args.subcommand) {
    case "init":
      return runInit(args);
    case "version":
      return runVersion();
    default:
      console.error(
        `vela: unknown subcommand ${JSON.stringify(args.subcommand)}`,
      );
      console.error("Run `vela --help` for the list of subcommands.");
      return 1;
  }
}

function printHelp(): void {
  console.log(`vela — Vela project CLI.

Usage:
  vela init  [projectName] [flags]       Auth-showcase scaffold.
  vela version                           Print CLI version.
  vela --help                            This help.

More subcommands (create, add, dev, inspect) land in follow-up
commits of the @vela/cli landing — see PLAN.md §14.17.
`);
}

async function main(): Promise<number> {
  const args = parseArgs(process.argv.slice(2));
  return dispatch(args);
}

// The bin exports `dispatch` for tests but only auto-runs when
// invoked directly (i.e. as the node bin). The dist build sets the
// shebang above so `node dist/bin.js` works as an executable too.
const invokedAsBin =
  typeof process !== "undefined" &&
  process.argv[1] !== undefined &&
  (process.argv[1].endsWith("bin.js") ||
    process.argv[1].endsWith("bin.ts") ||
    process.argv[1].endsWith("vela"));

if (invokedAsBin) {
  main().then(
    (code) => process.exit(code),
    (e) => {
      console.error(e);
      process.exit(1);
    },
  );
}
