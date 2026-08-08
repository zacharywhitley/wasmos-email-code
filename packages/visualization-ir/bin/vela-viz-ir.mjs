#!/usr/bin/env node
// vela-viz-ir — the D-018 Phase-3 visualization-IR compiler CLI.
//
// Usage:
//   vela-viz-ir <input.viz>          # writes compiled JSON to stdout
//   vela-viz-ir <input.viz> --pretty # pretty-printed JSON
//   vela-viz-ir -                    # read from stdin
//
// Exit codes:
//   0 — compiled successfully
//   1 — usage error
//   2 — parse error
//   3 — validate / compile error

import { readFileSync } from "node:fs";
import { compileSource, VizIrCompileError, VizIrParseError } from "../dist/index.js";

const args = process.argv.slice(2);
if (args.length === 0 || args.includes("--help") || args.includes("-h")) {
    printUsage();
    process.exit(args.length === 0 ? 1 : 0);
}

const pretty = args.includes("--pretty");
const positional = args.filter((a) => !a.startsWith("--"));
if (positional.length !== 1) {
    console.error("vela-viz-ir: expected exactly one input path (or '-' for stdin)");
    printUsage();
    process.exit(1);
}
const input = positional[0];

let source;
try {
    source = input === "-"
        ? readFileSync(0, "utf-8")  // fd 0 = stdin
        : readFileSync(input, "utf-8");
} catch (err) {
    console.error(`vela-viz-ir: cannot read ${input}: ${err && err.message ? err.message : err}`);
    process.exit(1);
}

try {
    const compiled = compileSource(source);
    const json = pretty ? JSON.stringify(compiled, null, 2) : JSON.stringify(compiled);
    process.stdout.write(json + "\n");
    process.exit(0);
} catch (err) {
    if (err instanceof VizIrParseError) {
        console.error(err.display(source));
        process.exit(2);
    }
    if (err instanceof VizIrCompileError) {
        console.error(err.display(source));
        process.exit(3);
    }
    console.error(`vela-viz-ir: ${err && err.message ? err.message : err}`);
    process.exit(1);
}

function printUsage() {
    process.stderr.write(`vela-viz-ir <input.viz> [--pretty]\n`);
    process.stderr.write(`  <input.viz>   path to a .viz source (or '-' for stdin)\n`);
    process.stderr.write(`  --pretty      emit pretty-printed JSON\n`);
    process.stderr.write(`  --help, -h    print this message\n`);
}
