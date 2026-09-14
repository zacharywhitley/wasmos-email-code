#!/usr/bin/env node
// vela-viz-ir — the D-018 Phase-3 visualization-IR compiler CLI.
//
// Usage:
//   vela-viz-ir <input.viz>          # writes compiled JSON to stdout
//   vela-viz-ir <input.viz> --pretty # pretty-printed JSON
//   vela-viz-ir -                    # read from stdin
//
// When the input file's top-level construct is a `dashboard { ... }`
// block, the CLI compiles it as a dashboard. Any panels referenced by
// name resolve against sibling `.viz` files in the SAME directory as
// the dashboard file (or, for stdin, only against the imports
// declared inside the dashboard). Each import's `path` is resolved
// relative to the dashboard file's directory.
//
// The default output extension convention:
//   input `foo.viz`            → `foo.compiled.json`      (visualization)
//   input `foo.dashboard.viz`  → `foo.dashboard.compiled.json` (dashboard)
//   input `foo.viz` (dashboard body) → `foo.compiled.json`
// But this CLI writes to stdout — the extension convention is for
// build-pipeline consumers redirecting the output.
//
// Exit codes:
//   0 — compiled successfully
//   1 — usage error
//   2 — parse error
//   3 — validate / compile error

import { readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, isAbsolute, join, resolve } from "node:path";
import {
    compileDashboard,
    compileSource,
    MapDashboardResolver,
    parseTopLevel,
    VizIrCompileError,
    VizIrParseError,
} from "../dist/index.js";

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
    let top;
    try {
        top = parseTopLevel(source);
    } catch (err) {
        if (err instanceof VizIrParseError) {
            console.error(err.display(source));
            process.exit(2);
        }
        throw err;
    }

    let compiled;
    if (top.kind === "visualization") {
        compiled = compileSource(source);
    } else {
        // Dashboard — build a resolver from siblings + imports.
        const resolver = buildDashboardResolver(input, top.dashboard);
        compiled = compileDashboard(top.dashboard, resolver);
    }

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

function buildDashboardResolver(inputPath, dashboardAst) {
    const resolver = new MapDashboardResolver();

    // Determine the base directory. Stdin input has no directory — we
    // rely entirely on the dashboard's own `import` clauses.
    const baseDir = inputPath === "-" ? null : dirname(resolve(inputPath));

    // 1. Consume explicit imports first. Each import binds an alias.
    for (const imp of dashboardAst.imports) {
        const importPath = baseDir
            ? (isAbsolute(imp.path) ? imp.path : join(baseDir, imp.path))
            : imp.path;
        let importSource;
        try {
            importSource = readFileSync(importPath, "utf-8");
        } catch (err) {
            console.error(
                `vela-viz-ir: cannot read imported panel ${importPath}: ${err && err.message ? err.message : err}`,
            );
            process.exit(1);
        }
        let cv;
        try {
            cv = compileSource(importSource);
        } catch (err) {
            const label = `imported panel ${importPath}`;
            if (err instanceof VizIrParseError) {
                console.error(`${label}: ${err.display(importSource)}`);
                process.exit(2);
            }
            if (err instanceof VizIrCompileError) {
                console.error(`${label}: ${err.display(importSource)}`);
                process.exit(3);
            }
            throw err;
        }
        resolver.insert(imp.alias, cv);
    }

    // 2. When we have a directory, ALSO auto-discover sibling `.viz`
    //    files and register each by the visualization's declared
    //    name. Explicit imports take precedence (already inserted).
    if (baseDir) {
        let entries;
        try {
            entries = readdirSync(baseDir);
        } catch {
            entries = [];
        }
        for (const entry of entries) {
            if (!entry.endsWith(".viz")) continue;
            const full = join(baseDir, entry);
            if (full === resolve(inputPath)) continue;
            let stat;
            try {
                stat = statSync(full);
            } catch {
                continue;
            }
            if (!stat.isFile()) continue;
            let src;
            try {
                src = readFileSync(full, "utf-8");
            } catch {
                continue;
            }
            let sibTop;
            try {
                sibTop = parseTopLevel(src);
            } catch {
                continue; // Skip unparseable siblings — they are not our concern.
            }
            if (sibTop.kind !== "visualization") continue;
            try {
                const cv = compileSource(src);
                if (!resolver.resolve(cv.name)) {
                    resolver.insert(cv.name, cv);
                }
            } catch {
                continue; // Skip broken siblings — validation only fires on refs.
            }
        }
    }

    return resolver;
}

function printUsage() {
    process.stderr.write(`vela-viz-ir <input.viz> [--pretty]\n`);
    process.stderr.write(`  <input.viz>   path to a .viz source (or '-' for stdin);\n`);
    process.stderr.write(`                accepts either a 'visualization' or 'dashboard' file\n`);
    process.stderr.write(`  --pretty      emit pretty-printed JSON\n`);
    process.stderr.write(`  --help, -h    print this message\n`);
}
