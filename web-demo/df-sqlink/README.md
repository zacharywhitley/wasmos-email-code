# df-sqlink

Browser-ready JCO transpile of the SQLink CLI component
(`sqlite_cli.component.wasm`). The package metadata for the
WasmMachine registry lives at `../../packages/sqlink.json`.

## Files

- `sqlink.core.wasm`  the core module extracted from the
  component (~1.8 MiB; libsqlite3 + cli logic + WASI shims).
- `sqlink.js`  JS bindings produced by jco; exports a `run`
  function matching `wasi:cli/run@0.2.6`.
- `sqlink.d.ts`  TypeScript definitions for the bindings.
- `interfaces/`  per-interface .d.ts files (WASI p2 + the
  SQLink contract imports `extension-loader`, `dispatch`,
  `metadata`, `http`, `policy`, `types`).
- `demo.html`  minimal browser demo (see below).

## Rebuilding

From the sqlite-wasm repo root, with the cli already built
(`make cli-release`):

```bash
jco transpile \
  cli/target/wasm32-wasip2/release/sqlite_cli.component.wasm \
  -o /Users/zacharywhitley/git/v86/web-demo/df-sqlink \
  --name sqlink
```

## Imports the component expects

`sqlink.js` declares imports for these worlds; a host must
satisfy them before calling `run`:

- WASI p2: `wasi:cli/*` (stdin/stdout/stderr/environment/exit/
  terminal-*), `wasi:clocks/*`, `wasi:filesystem/{preopens,types}`,
  `wasi:io/{error,poll,streams}`.
- SQLink: `sqlite:wasm/extension-loader@0.1.0`,
  `sqlite:wasm/dispatch`, `sqlite:extension/{http,metadata,policy,types}`.

The SQLink-side imports can be stubbed (return "not supported")
for a no-`.load` demo  the cli still drives a full embedded
SQLite session against stdin.

## Demo page (`demo.html`)

A working minimum-viable page: an `<textarea>` for SQL, a Run
button, and a `<pre>` for output. Loads `sqlink.js`, hands it a
WASI shim that feeds the textarea contents to stdin and captures
stdout. No persistent DB  each Run is a fresh `:memory:`
session.

The interactive REPL variant (xterm.js + character-at-a-time
stdin streaming) is left as a follow-up; the contract is the
same, only the stdin pump changes.
