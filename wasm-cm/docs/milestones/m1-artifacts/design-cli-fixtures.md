# `wasmcm inspect` CLI design & Milestone 1 fixture set

## 1. Default format

The plan §4 sketch is close to right; a few refinements make it grep-friendly and stable:

```
component <path>
  imports (3):
    wasi:cli/environment@0.2.3
    wasi:io/streams@0.2.3
    local:demo/host-log
  exports (2):
    run
    local:demo/api
  core-modules: 2
  nested-components: 0
  canonical-functions: 7
  types: 12
  size: 4832 bytes
```

Rules:

- **Two-space indent, one-level tree.** No box-drawing characters; keeps output diffable and paste-safe.
- **Counted groups use `name (n):`** and enumerate one entry per line, sorted lexicographically. Sorting is deterministic and independent of section-index order, so goldens don't churn.
- **Scalar counts use `name: n`.** No collection means one line, not an empty `name (0):` block.
- **Fully-qualified names** everywhere (`ns:pkg/iface@ver`); `run` and other kebab-case bare names for local exports. Versions render as they appear in the binary — we do not truncate `@0.2.3` to `0.2.x` (the plan's sketch was illustrative). Version pattern matching lives in `--filter`, not in the display.
- **Header line** anchors the output to the input path, so multi-file inspect runs are unambiguous.
- **Trailing newline, no ANSI color** by default; a future `--color=auto` flag can layer on top without breaking pipes.

## 2. `--verbose`

Verbose expands each group into its structural detail — one level deeper, still hierarchical:

```
imports (3):
  wasi:cli/environment@0.2.3
    functions:
      get-environment: func() -> list<tuple<string,string>>
      get-arguments:   func() -> list<string>
    types:
      environment-vars: list<tuple<string,string>>
canonical-functions (7):
  #0 lower  wasi:cli/environment.get-environment
       opts: memory=$mem, realloc=$realloc, string-encoding=utf8
  #1 lift   local:demo/api.greet
       opts: memory=$mem, realloc=$realloc, post-return=$pr, string-encoding=utf8
core-modules (2):
  #0  size=1204 bytes  imports=3  exports=5
  #1  size=  312 bytes  imports=0  exports=1  (adapter: wasi_snapshot_preview1)
aliases (4):
  #0 export instance=0 name="run"        -> func
  #1 outer  ct=1 idx=0                    -> type
  ...
```

Verbose surfaces the four things a component author actually debugs: (a) resolved interface signatures, (b) which canon option set applies to each lift/lower, (c) module sizes and adapter tagging, and (d) alias resolution chains. Everything is derived from the parsed IR — no additional decoding beyond what `validate` already does.

## 3. `--json`

Machine-readable, stable, and versioned. Schema keyed by `"schemaVersion"` so tooling can pin.

```json
{
  "schemaVersion": "1",
  "path": "hello.wasm",
  "size": 4832,
  "component": {
    "imports": [
      { "name": "wasi:cli/environment", "version": "0.2.3", "kind": "instance",
        "functions": [
          { "name": "get-environment",
            "params": [],
            "results": [{ "type": "list", "of": { "type": "tuple", "of": ["string","string"] } }] }
        ] }
    ],
    "exports": [
      { "name": "run", "kind": "func",
        "params": [], "results": [{ "type": "result", "ok": null, "err": null }] }
    ],
    "coreModules":       [ { "index": 0, "size": 1204, "adapter": null },
                           { "index": 1, "size":  312, "adapter": "wasi_snapshot_preview1" } ],
    "nestedComponents":  [],
    "canonicalFunctions":[
      { "index": 0, "kind": "lower", "target": "wasi:cli/environment.get-environment",
        "options": { "memory": 0, "realloc": "$realloc", "stringEncoding": "utf8", "postReturn": null } }
    ],
    "types":             [ /* … */ ],
    "aliases":           [ /* … */ ]
  }
}
```

Design choices:

- **Arrays over maps** for anything ordered in the binary (canonical-functions, core-modules, aliases) so index round-trips.
- **`null` over omission** for optional canon opts, so consumers can distinguish "absent" from "unknown".
- **Type tree is recursive** (`{"type": "list", "of": …}`) rather than a flat interned table in v1; interning gets added in schemaVersion 2 if fixture sizes make it necessary. Keeping v1 tree-shaped means the initial goldens double as human documentation.
- **`--json` is the default machine surface** for `inspect`, `imports`, `exports`, and `validate`.

## 4. Errors and exit codes

- **Exit 0** — successful parse (and validate, when that pass runs).
- **Exit 1** — parse error (malformed module or section).
- **Exit 2** — validation error (well-formed but semantically invalid, e.g. type-mismatch in a canon lift).
- **Exit 64** — usage error (bad flag, missing path). Matches `sysexits.h` `EX_USAGE`.

Rendering:

- Default/verbose: one `error: <one-line summary>` on stderr, optional multi-line `  at section 6 (canon), func #3` context indented two spaces. No partial success — we do not print the partial tree; that avoids ambiguity with pipelines.
- JSON: `{ "schemaVersion": "1", "path": "...", "error": { "code": "parse.invalid-leb128", "message": "…", "offset": 812 } }` on stdout, still exit ≠ 0. Machine consumers can therefore always `JSON.parse` the output regardless of exit code.

Error `code` is a stable dotted namespace (`parse.*`, `validate.*`, `io.*`); the human `message` is not stable.

## 5. Related subcommands

- **`wasmcm validate <path>`** — runs the same decode as `inspect` plus semantic checks (canon options reference live memory/realloc, type indices in range, alias targets exist, resource lifecycles closed). Silent on success (exit 0); errors as in §4. `--json` emits `{ "ok": true }` or the error envelope.
- **`wasmcm imports <path>`** and **`wasmcm exports <path>`** — thin wrappers producing only the corresponding section. Default output is one qualified name per line (pipe-friendly: `wasmcm imports foo.wasm | grep wasi:http`). `--verbose` expands to signatures; `--json` emits the same subtree as `inspect --json`. These exist so users don't need `jq` for the 80% case.
- **`wasmcm inspect --filter <selector>`** (post-M1, mentioned for schema stability) — restrict output to matching import/export names using a glob. Introduce the flag now so goldens don't need re-cutting later.

## 6. Fixture set for Milestone 1

Layout: `tests/fixtures/NN-name/{source.wat,world.wit,component.wasm,inspect.txt,inspect.json}`. Source-of-truth is the `.wat` (and `.wit` where used); `.wasm` and the two golden files are regenerated by `just regenerate-fixtures` against a pinned `wasm-tools` version.

**Build command** — for hand-authored component `.wat`:
```
wasm-tools parse tests/fixtures/03-string-in-out/source.wat \
  -o tests/fixtures/03-string-in-out/component.wasm
```
For core-module + WIT pipeline (used by 10, 11 below):
```
wasm-tools component embed world.wit --world hello core.wasm -o embed.wasm
wasm-tools component new  embed.wasm --adapt wasi_snapshot_preview1=adapter.wasm -o component.wasm
```
No extra tooling beyond `wasm-tools` (pinned) is needed for slots 00-09; slot 10 additionally needs the Bytecode Alliance preview1 adapter (vendored under `tests/fixtures/_toolchain/`), and slot 11 needs `componentize-py` in a separate `just fixtures-heavy` recipe kept out of default CI.

### The 12 seed fixtures

| # | ID | Construct | Source |
|---|---|---|---|
| 00 | `00-empty` | Empty component | `.wat` only |
| 01 | `01-scalar` | `add: func(u32,u32) -> u32` | `.wat` only |
| 02 | `02-multi-param` | 9-arg function (spill past `MAX_FLAT_PARAMS`) | `.wat` only |
| 03 | `03-string-in` | `log: func(string)` | `.wat` + `.wit` |
| 04 | `04-string-out` | `hello: func() -> string` (exercises `post-return`) | `.wat` + `.wit` |
| 05 | `05-list` | `sum: func(list<u32>) -> u32` | `.wat` + `.wit` |
| 06 | `06-record` | `point { x:f32, y:f32 }` param | `.wat` + `.wit` |
| 07 | `07-tuple` | `swap: func(tuple<u32,string>) -> tuple<string,u32>` | `.wat` + `.wit` |
| 08 | `08-variant-option-result` | Combined coverage, adapted from `definedtypes.wast` | `.wat` + `.wit` |
| 09 | `09-flags-enum` | `flags {read,write,exec}`, `enum {red,green,blue}` | `.wat` + `.wit` |
| 10 | `10-nested-records` | record → record → list<record> | `.wat` + `.wit` |
| 11 | `11-two-modules` | Two core modules aliased into one component | `.wat` only |

Slots 00-11 cover plan §26 goldens 00-13 (variant/option/result share slot 08; the plan's "nested-records" is slot 10). A thirteenth slot, `12-wasi-hello-adapter/`, is added under `tests/conformance/large/` and drives the pipeline build; it's not part of the fast lane and does not have a hand-maintained golden — its assertion is "parses, validates, roundtrips".

### Example fixture bodies

**`00-empty/source.wat`**
```
(component)
```
Expected `inspect.txt`:
```
component 00-empty/component.wasm
  imports: 0
  exports: 0
  core-modules: 0
  nested-components: 0
  canonical-functions: 0
  types: 0
  size: 10 bytes
```

**`03-string-in/source.wat`** (abbreviated)
```
(component
  (import "log" (func $log (param "msg" string)))
  (core module $m
    (import "" "log" (func (param i32 i32)))
    (memory (export "mem") 1)
    (func (export "run") (call 0 (i32.const 0) (i32.const 5))))
  (core func $log_lower (canon lower (func $log) (memory $m "mem") (realloc (func $m "cabi_realloc"))))
  (core instance $inst (instantiate $m (with "" (instance (export "log" (func $log_lower))))))
  (func (export "run") (canon lift (core func $inst "run"))))
```
Expected snippet (default):
```
imports (1):
  log
exports (1):
  run
core-modules: 1
canonical-functions: 2
```

**`09-flags-enum/world.wit`**
```
package local:demo;
world w {
  flags perm { read, write, exec }
  enum color { red, green, blue }
  export set-perm: func(p: perm);
  export set-color: func(c: color);
}
```

Verbose output for that fixture prints the discriminant width (`u8`) and flags packing (`u8` bitfield), which is exactly the surface we want under golden control.