#!/usr/bin/env node
// scripts/check-prefixes.mjs
//
// Per-repo CI enforcement of ADR 0001 Decided-question #5:
//
//   > Vendor prefix ownership: central registry in `tegmentum:common@0.1.0`,
//   > activated when a second consumer needs the vocabulary. Until then,
//   > prefixes stay in `wit/deps/wasmos-runtime/info.wit`'s standard-names
//   > docstring. Adding a prefix is a PR to that package; collisions caught
//   > in review, plus a per-repo CI check that scans WIT + code for
//   > undeclared prefixes.
//
// This script IS that per-repo CI check for tegmentum/wasmos.
//
// It scans:
//   - wit/**/*.wit
//   - crates/**/src/**/*.rs
//   - examples/**/src/**/*.rs
//
// Skipped:
//   - target/
//   - wit-latest/                     (regenerated mirror; not authoritative)
//   - .git/
//   - node_modules/
//   - files whose header says they are generated (wit-bindgen / cargo-component
//     output — those inherit their prefixes from the WIT that authored them,
//     so they are not a source of drift)
//
// For every hit of the form `<prefix>:<name>` where <prefix> is not in the
// allowed set, we print
//
//   FILE:LINE  UNDECLARED PREFIX '<prefix>' in '<full-token>'
//
// and exit non-zero at end. Zero if everything is declared.
//
// Grammar for a "prefix hit":
//   - The prefix is a lowercase ASCII identifier that may include internal
//     hyphens (`wasmos`, `component-model`, `resource-limits`).
//   - The prefix is followed by a single `:` (NOT `::` — that is a Rust
//     module path).
//   - Immediately after the `:` comes another lowercase identifier
//     character (no whitespace — that would be WIT field syntax like
//     `name: string`, which we intentionally do not match).
//   - The character immediately BEFORE the prefix is not another word
//     character or another `:` — this excludes tokens like `abc:foo`
//     from matching just `bc:foo`, and excludes the tail of a `::a:b::c`
//     Rust construct.
//   - We also skip URL schemes such as `https://`, `ftp://` etc. by
//     rejecting matches whose remainder begins with `//`.
//
// This is deliberately grep-shaped rather than a full parser: WIT / Rust
// have too many syntactic contexts to model exhaustively, but the shape of
// a real prefix use (no space, single colon, lowercase identifier both
// sides) is narrow enough that grep-plus-a-couple-of-guards catches drift
// without a wall of false positives.

import { promises as fs } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(scriptDir, "..");

// ---------------------------------------------------------------------------
// Allowed prefixes.
//
// Source of truth: wit/deps/wasmos-runtime/info.wit's `standard-names`
// docstring, cross-referenced with ADR 0001 Hard Rule #4:
//
//   > Feature/capability names are the union of `wasm:*`, `wasi:*`,
//   > `component-model[:*]`, `wasmos:*`, `resource-limits:*`, `<vendor>:*`
//   > — no new prefixes without an ADR.
//
// Vendor prefixes currently declared in the same docstring:
//   - wasmtime
//   - wamr
//
// The list below is the current union. When a new prefix is added to
// info.wit's standard-names table (in the same PR that introduces the
// name, per Hard Rule #4), extend this list too — the two must move
// together.
// ---------------------------------------------------------------------------
const ALLOWED_PREFIXES = new Set([
  // Capability/feature names — info.wit standard-names table
  "wasm",
  "wasi",
  "component-model",
  "resource-limits",
  "wasmtime",
  "wamr",
  "wasmos",
  // WIT package prefixes present in wit/deps/ — each corresponds to a
  // real `package foo:bar;` declaration. Keep in sync with the packages
  // that ship in this repo; new WIT packages must add their prefix here.
  "host",         // host:bootstrap, host:caps, host:control-plane, host:grants, host:js, host:onnx-runtime, host:wamr, host:wasmtime
  "compose",      // compose:dynlink
  "sys",          // sys:compose
  "tegmentum",    // tegmentum:common
  "browser",      // browser:console
  "wasmcm",       // wasmcm:host (vendored dep)
  "secure-log",   // secure-log:log (external; referenced from wit/drafts/wasmos-audit)
]);

// Illustrative tokens that appear inside docstrings as placeholder examples,
// not as real prefix references. Skipped verbatim. Adding a new entry here
// is a design smell — prefer teaching the scanner a structural rule.
const DOCSTRING_EXAMPLE_TOKENS = new Set([
  "bindings:kv",                     // wit/deps/host-js/features.wit example of a Workers-flavoured cap name
  "namespace:package/interface",     // wit/deps/grants/grants.wit WIT-syntax placeholder
  "sqlink:wasm/dispatch-bridge",     // wit/deps/sys-compose/plan.wit example plug export
  "sqlink:wasm/dispatch-",           //   same, hyphen-wrapped at end of line
  "sqlite:extension/types",          // wit/deps/sys-compose/plan.wit example WIT interface name
]);

// ---------------------------------------------------------------------------
// Filesystem walk.
// ---------------------------------------------------------------------------

const SKIP_DIRS = new Set([
  ".git",
  "target",
  "wit-latest",
  "node_modules",
]);

async function* walk(dir) {
  let entries;
  try {
    entries = await fs.readdir(dir, { withFileTypes: true });
  } catch (err) {
    if (err.code === "ENOENT") return;
    throw err;
  }
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      yield* walk(full);
    } else if (entry.isFile()) {
      yield full;
    }
  }
}

function matchesScanScope(absPath) {
  const rel = path.relative(repoRoot, absPath);
  if (rel.startsWith("..")) return false;
  // wit/**/*.wit
  if (rel.startsWith("wit" + path.sep) && rel.endsWith(".wit")) return true;
  // crates/**/src/**/*.rs
  if (
    rel.startsWith("crates" + path.sep) &&
    rel.endsWith(".rs") &&
    rel.split(path.sep).includes("src")
  ) {
    return true;
  }
  // examples/**/src/**/*.rs
  if (
    rel.startsWith("examples" + path.sep) &&
    rel.endsWith(".rs") &&
    rel.split(path.sep).includes("src")
  ) {
    return true;
  }
  return false;
}

// Header markers that identify a file as generated bindings. cargo-component
// / wit-bindgen output starts with a "DO NOT EDIT" or "@generated" banner in
// the first handful of lines.
function looksGenerated(head) {
  return (
    /DO NOT EDIT/i.test(head) ||
    /@generated/.test(head) ||
    /Generated by `?wit-bindgen`?/i.test(head) ||
    /Generated by `?cargo[- ]component`?/i.test(head)
  );
}

// ---------------------------------------------------------------------------
// Prefix scanner.
//
// The regex matches a `<prefix>:<name>` where:
//   - the prefix is [a-z][a-z0-9-]*      (lowercase identifier, hyphens ok)
//   - the following character is `:`
//   - the character after `:` is [a-z0-9_]  (rules out `::`, whitespace,
//     WIT field syntax like `name: string`)
//   - a negative lookbehind on `[A-Za-z0-9_:]` guards against matches
//     starting in the middle of a longer word or after another colon
//     (so `std::io::foo` is untouched)
//
// The `g` flag lets us walk every match in a line.
// ---------------------------------------------------------------------------
const PREFIX_RE =
  /(?<![A-Za-z0-9_:])([a-z][a-z0-9-]*):([a-z0-9_][A-Za-z0-9_./-]*)/g;

function findHitsInLine(line) {
  const hits = [];
  // Strip URLs so schemes like https:// don't cause false positives.
  // We do this by replacing them with equal-length spaces to preserve
  // column semantics (not that we surface columns, but it keeps future
  // extensions honest).
  const scrubbed = line.replace(/[a-z][a-z0-9+.-]*:\/\/\S*/g, (m) =>
    " ".repeat(m.length),
  );
  for (const m of scrubbed.matchAll(PREFIX_RE)) {
    const prefix = m[1];
    const rest = m[2];
    hits.push({ prefix, token: `${prefix}:${rest}` });
  }
  return hits;
}

// ---------------------------------------------------------------------------
// Main.
// ---------------------------------------------------------------------------

async function main() {
  const allowedHits = [];
  const undeclaredHits = [];
  const scanned = [];

  for await (const abs of walk(repoRoot)) {
    if (!matchesScanScope(abs)) continue;
    let contents;
    try {
      contents = await fs.readFile(abs, "utf8");
    } catch {
      continue;
    }
    // Cheap generated-file guard: peek at the first ~30 lines.
    const head = contents.split(/\r?\n/, 30).join("\n");
    if (looksGenerated(head)) continue;

    scanned.push(abs);

    const lines = contents.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      const hits = findHitsInLine(lines[i]);
      for (const hit of hits) {
        const rec = {
          file: path.relative(repoRoot, abs),
          line: i + 1,
          prefix: hit.prefix,
          token: hit.token,
        };
        // Skip explicit docstring-example tokens (short list, kept in this
        // file next to ALLOWED_PREFIXES).
        if (DOCSTRING_EXAMPLE_TOKENS.has(hit.token)) continue;
        // Skip anything whose tail is an ellipsis — universally an
        // illustrative "example, not a real reference" marker in
        // docstrings (e.g. `blake3:abc...`).
        if (hit.token.endsWith("...")) continue;
        if (ALLOWED_PREFIXES.has(hit.prefix)) {
          allowedHits.push(rec);
        } else {
          undeclaredHits.push(rec);
        }
      }
    }
  }

  // Emit undeclared hits in the required format on stdout. This is the
  // machine-actionable part.
  for (const h of undeclaredHits) {
    process.stdout.write(
      `${h.file}:${h.line}  UNDECLARED PREFIX '${h.prefix}' in '${h.token}'\n`,
    );
  }

  // Summary on stderr so a `2>/dev/null` still leaves the failure list
  // clean for downstream tooling.
  const uniqueUndeclared = new Set(undeclaredHits.map((h) => h.prefix));
  const uniqueAllowed = new Set(allowedHits.map((h) => h.prefix));
  process.stderr.write(
    `\nscanned ${scanned.length} files under wit/, crates/, examples/\n`,
  );
  process.stderr.write(
    `allowed-prefix hits:    ${allowedHits.length} (${[...uniqueAllowed]
      .sort()
      .join(", ") || "none"})\n`,
  );
  process.stderr.write(
    `undeclared-prefix hits: ${undeclaredHits.length} (${[...uniqueUndeclared]
      .sort()
      .join(", ") || "none"})\n`,
  );

  if (undeclaredHits.length > 0) {
    process.stderr.write(
      "\nfailure: undeclared prefixes found. Either add the prefix to\n" +
        "wit/deps/wasmos-runtime/info.wit's standard-names table (per ADR\n" +
        "0001 Hard Rule #4, in the same PR that introduces the name) and\n" +
        "extend ALLOWED_PREFIXES in scripts/check-prefixes.mjs, or change\n" +
        "the token to use an already-declared prefix.\n",
    );
    process.exit(1);
  }
}

await main();
