# `@wasmos/dataset-ducklink`

Browser-side [`@wasmos/dataset`](../dataset/README.md) provider
backed by the [DuckLink](https://github.com/tegmentum/ducklink)
wasip2 component (`ducklink_core.wasm`) — the WIT-typed
`duckdb:component/database` interface implemented as a proper
wasm-component, not a browser-specific DuckDB JS wrapper.

## Why this package exists

The sibling [`@wasmos/dataset-duckdb-wasm`](../dataset-duckdb-wasm/)
package wraps `@duckdb/duckdb-wasm` — a Worker-hosted DuckDB build
compiled for the browser. It works, but it's a JS wrapper around a
browser-specific wasm module, not a WasmOS component. The
"provider is one implementation of a WIT-typed dataset ABI" claim
of [D-018] is only half-true: the JS *interface* is WIT-typed,
but the underlying dataset engine is not.

This package retargets onto DuckLink — a pair of WebAssembly
components wrapping the DuckDB C API and exposing it through the
WIT world `duckdb:component/database`. The SAME `ducklink_core.wasm`
binary runs:

- native under [`wasmtime`](https://github.com/bytecodealliance/wasmtime)
  as a wasip2 CLI (`ducklink_cli`), and
- in the browser via wasm-cm's runtime-guest driver
  ([`@tegmentum/wasmos-browser`](https://github.com/tegmentum/wit-js-bindgen/tree/main/examples/wasmos-browser)),
  fed through wit-js-bindgen's `--role runtime-guest` bindings
  (byte-frame codec, no jco, no wasi-polyfill).

That's [D-019]'s "WIT is the contract; wasm is one implementation
strategy" thesis in production — one component, one WIT, two
runtimes.

## API

```js
import { createDuckLinkDataset } from "@wasmos/dataset-ducklink";

const dataset = await createDuckLinkDataset({
    // Default: `/ducklink_core.wasm`. Point at whatever URL your
    // host serves the wasip2 component from.
    corePath: "/ducklink_core.wasm",
    sqlSeed: [
        "CREATE TABLE sales (ts TIMESTAMP, region VARCHAR, amount INTEGER)",
        "INSERT INTO sales VALUES ('2026-08-09 12:00:00', 'us-west', 100)",
    ],
});

// One-shot read.
const snapshot = await dataset.query({
    sql: "SELECT region, SUM(amount) AS revenue FROM sales GROUP BY region",
    parameters: { tag: "positional", val: [] },
});

// Live subscription — first update is the initial snapshot, then a
// poll+diff loop emits DBSP-shaped delta-updates every 250 ms.
const sub = await dataset.subscribe({
    sql: "SELECT * FROM sales WHERE ts BETWEEN $start AND $end",
    parameters: {
        tag: "named",
        val: [
            { name: "start", value: { tag: "temporal-value", val: 0n } },
            { name: "end", value: { tag: "temporal-value", val: BigInt(Date.now()) } },
        ],
    },
});
while (true) {
    const update = await sub.next();
    if (update === null) break;
    // update.tag === "initial" | "delta-update"
}
sub.close();

// Tear down the connection when done.
await dataset.close();
```

Options:

- `corePath?: string` — URL for the wasip2 component; default
  `/ducklink_core.wasm`. The dashboard demo's build script copies
  the file from the sibling DuckLink checkout into `public/`; a
  production deployment might host it on a CDN.
- `sqlSeed?: string[]` — statements executed in order against the
  fresh connection at boot. Fails fast if any statement errors.
- `pollIntervalMs?: number` — subscription cadence, default
  `250` ms (matches
  [`crates/wasmos-dataset-duckdb`](../../crates/wasmos-dataset-duckdb/)'s
  `DEFAULT_POLL_INTERVAL` and the sibling `dataset-duckdb-wasm`).
- `instantiationTimeoutMs?: number` — best-effort upper bound on
  the runtime-guest boot step; default `60_000`.

## How the browser boot works

1. `fetch()` the `ducklink_core.wasm` component bytes.
2. Boot the wasm-cm `wasmcm_runtime_guest.wasm` interpreter via
   [`@tegmentum/wasmos-browser`](https://github.com/tegmentum/wit-js-bindgen/tree/main/examples/wasmos-browser)'s
   `bootRuntimeGuestFromUrl`. Returns a driver speaking the
   runtime-guest C-ABI (`parseComponent` / `registerHostProvider`
   / `registerRouter` / `instantiateWithImports` / `callExport`).
3. Register host providers for every imported interface
   (`wasi:*@0.2.6`, `tvm:memory/*@0.1.0`, `duckdb:extension/*`)
   using the emitted `registerHostProviders(driver, impls)` shim.
   WASI implementations come from
   [`@wasmos/runtime-guest-bridge`](../runtime-guest-bridge/)'s
   `createWasiProviders({ filesystem: { preopens: [{path:'/'}],
   mkdirs: ['/.duckdb'] } })` — writable in-memory `/` preopen +
   pre-created `/.duckdb` directory (DuckDB's non-recursive
   `CreateDirectory` succeeds when it lazily creates its extension
   dir on `LOAD`). Extension-loader hooks + callback-dispatch +
   tvm:memory imports are stubbed (extension loading is a
   follow-up landing).
4. `driver.parseComponent(bytes)` → component handle;
   `driver.instantiateWithImports(componentHandle, imports)` →
   instance handle. Both cross the boundary as tagged byte frames
   through the runtime-guest codec.
5. `bindRuntimeGuest(driver, instanceHandle)` → typed export
   surface. Pull `api["duckdb:component/database"]` off it.
6. Open an in-memory `connection` and run any `sqlSeed`
   statements.
7. Return a `Dataset` handle whose `query` / `subscribe` /
   `apply` lower to the WIT `execute` / `prepare(...).execute(...)`
   verbs.

## Binding generation

The runtime-guest-role JS + TypeScript bindings under
`src/bindings-runtime-guest/` are generated by
[`wit-js-bindgen`](../../justfile) — elena-wasm's uniform binding
generator, the same toolchain that produces the
`@wasmos/protocol` bindings for `browser-ui`, `auth`, `viz`,
`dataset`, `log`, `blob-store`, `rich-text-doc`, and
`notifications`. Regenerate via:

```bash
just gen-ducklink
# or, from this package:
pnpm run generate
```

Points at `~/git/ducklink/wit/core/wit` (overridable via
`DUCKLINK_DIR=...`) and emits
`src/bindings-runtime-guest/libduckdb.runtime-guest.mjs` +
`src/bindings-runtime-guest/libduckdb.runtime-guest.d.mts`.
`--role runtime-guest` produces a self-contained module with the
wasm-cm byte-frame codec inlined; the surface is
`bindRuntimeGuest(driver, instanceHandle) -> api` for the world
exports plus `registerHostProviders(driver, impls)` for the world
imports.

## Parameter binding

The WIT surface allows either positional (`?`) or named (`$name`)
parameters. DuckDB's C-API prepared-statement bind takes
positional dollars (`$1`, `$2`, ...) — the adapter preprocesses
both `?` and `$name` placeholders into `$N` and pushes the bound
values as `duckvalue` variants in the order they appear. String
literals and line/block comments are respected — a `$` inside a
`'...'` literal is NOT rewritten. Numeric `$N` (a DuckDB positional
dollar the caller wrote directly) passes through unchanged.

`list-value` parameters are NOT bindable — DuckDB's
prepared-statement API doesn't accept array params. Callers who
need `IN (...)` should inline the list into the SQL text as
`LIST_VALUE(...)`.

Rich Phase-3 cell types:

- `temporal-value` (millis) → `duckvalue.timestamp` (micros)
- `blob-value` → `duckvalue.blob` (raw `number[]` matching WIT)
- `decimal-value` → `duckvalue.decimal` (parsed into a
  `(lower, upper, width, scale)` two's-complement 128-bit int)

## Subscription semantics

`subscribe(spec)` runs the same poll+diff pattern the DuckDB Rust
reference and the sibling `dataset-duckdb-wasm` use:

1. Execute the query once; buffer the result as the first
   `initial` subscription update.
2. Every `pollIntervalMs`, re-execute and diff against the previous
   snapshot with full-row structural equality — emit a
   `delta-update` when the diff is non-empty.
3. `close()` (or `Symbol.asyncDispose`) cancels the interval,
   removes the subscriber, and wakes any pending `.next()` with
   `null`.

Not a push subscription. A DBSP-native provider (upstream-blocked
follow-up) would replace poll+diff with a native change-stream.

## `apply(spec)`

The four write ops (`insert` / `upsert` / `update` / `delete`)
each lower to a single DuckDB SQL statement executed through the
WIT `execute` verb. The delta returned by `apply` is computed by
snapshotting the target table before + after the mutation and
running the same `diffDatasets` routine the poll loop uses — same
shape a `subscribe` on that table would observe (per the D-018
"deltas emitted by writes are indistinguishable from deltas
discovered by polling" invariant).

## `duckdb:extension` composition path

DuckLink ships 189 loadable component extensions implementing the
`duckdb:extension` WIT world (`spatialproj` composes GDAL,
`jsonfns` autoloads, `httpfs` / `postgres` / `mysql` go through
socket-using extensions, etc.). The dashboard demo uses none of
them today — the plain-query path stubs the extension host
imports the same way DuckLink's `web/run-core.mjs` does. Wiring
extension loading in the browser is a follow-up landing; the
shape (`extension-host.mjs`) is already worked out in DuckLink's
sibling repo.

## Prerequisites

The `ducklink_core.wasm` component is a **build-time
dependency**. The elena-wasm workspace does not vendor it.
Options:

1. **Sibling checkout (recommended for local dev):** clone
   [`github.com/tegmentum/ducklink`](https://github.com/tegmentum/ducklink)
   next to elena-wasm and build the core:
   ```bash
   cd ~/git/ducklink && make core
   ```
   The vela-dashboard demo's build script (`build-dashboard.mjs`)
   copies the built wasm from `~/git/ducklink/web/public/` (or the
   `target/wasm32-wasip2/release/` output) into
   `examples/vela-dashboard/public/`. Overridable via
   `DUCKLINK_DIR=/other/path`.
2. **Prebuilt binary distribution:** a future landing may publish
   `ducklink_core.wasm` as an npm asset or a CDN download; today
   the sibling checkout is the path.

## Testing

The pure-adapter logic (parameter lowering, WIT → wire-type
conversion, diff, subscription lifecycle) is tested against a
mock `DuckLinkDatabase` under vitest + happy-dom. The actual
wasip2 boot is exercised end-to-end by
[`examples/vela-dashboard`](../../examples/vela-dashboard/)
running under Vite + a chromium probe — happy-dom does not ship
the JSPI + real `WebAssembly.instantiate` a 40 MB wasip2 component
wants.

## Current runtime state

- **Build-time pipeline is clean.** `wit-js-bindgen --role
  runtime-guest` generates the byte-frame-codec-speaking JS +
  TypeScript bindings; `just gen-ducklink` regenerates them from
  the sibling DuckLink checkout; the `Dataset` adapter
  (`makeDuckLinkDatasetFromDatabase`) is fully unit-tested against
  a mock `DuckLinkDatabase` (23 vitest cases green).
- **The vela-dashboard demo builds cleanly and serves
  `/ducklink_core.wasm` from `public/` at runtime.** The build
  script copies the wasm from the sibling checkout at build time.
- **The boot chain no longer depends on jco or wasi-polyfill.**
  The DuckLink core rides on wasm-cm's portable runtime-guest
  interpreter (`@tegmentum/wasmos-browser`) instead. This side-
  steps the earlier
  `exception refs not supported without the exception handling
  feature` failure that jco 1.27's transpile hit against a
  wasi-sdk 33 core — the runtime-guest interpreter parses the
  raw component bytes itself and needs no jco transpile step.
- **End-to-end boot depends on `@wasmos/runtime-guest-bridge`**
  (`file:` link to the W1b worktree) — the shared WASI byte-frame
  provider + resource-lifecycle bridge. When that package lands,
  `pnpm install` at the workspace root wires it in and the
  dashboard boots end-to-end. See the port PR's cover note for
  the exact bridge API surface this consumes
  (`createWasiProviders`).

## Hot-path codec cost

The runtime-guest byte-frame codec is verbose by design (per the
codec-gap investigation
[docs/investigations/runtime-guest-codec-vs-ducklink.md](../../docs/investigations/runtime-guest-codec-vs-ducklink.md)):
records / variants / enums / flags carry their labels on the wire
so the guest can service export calls without a shared type
table. That verbosity matters for DuckLink's columnar
`callback-dispatch.call-scalar-batch-col` path, where a 27-arm
`column` variant travels over the wire on every batch.

Micro-bench (`pnpm run bench:codec`) on a 2020-era MacBook Pro
against representative shapes:

| shape          | rows      | wire size | encode        | decode       |
|----------------|----------:|----------:|--------------:|-------------:|
| int32          | 1,000     | 12.8 KiB  | 970 us        | 125 us       |
| int32          | 100,000   | 1.24 MiB  | 97 ms         | 4.7 ms       |
| int32          | 1,000,000 | 12.4 MiB  | 1.22 s        | 75 ms        |
| text (short)   | 100,000   | 2.09 MiB  | 136 ms        | 15 ms        |
| text (short)   | 1,000,000 | 21.8 MiB  | 1.84 s        | 252 ms       |
| text (long)    | 100,000   | 11.3 MiB  | 150 ms        | 21 ms        |

Per-row cost is dominated by encoding (~1 us/row) not decoding
(~75-250 ns/row). At DuckDB's default vector size (2048 rows/batch),
one int32-batch round-trip costs ~2 ms encode + 150 us decode.

**The dashboard demo does not exercise this path** — the columnar
hot path is only hit when a host-provided scalar/table/aggregate
UDF is registered through DuckDB's extension system, which
requires the `duckdb:extension` composition landing (deferred).
For the demo's plain-query workload (single-digit aggregation
queries per session over tables of hundreds to thousands of
rows), total codec cost is under 100 ms per session.

**Recommendation: go all-in on runtime-guest** (plan-doc option
ii). The `dataset-duckdb-wasm` sibling remains as the browser-only
DuckDB-JS wrapper path when a caller has no need for WIT-shaped
extension composition. If a future landing exposes the hot
columnar path to end-user workloads and profiling shows the
codec is the bottleneck, the fix is at the emitter (typed-array
bulk-copy for primitive columns) rather than at the codec —
wit-js-bindgen-side follow-up, no wasm-cm change.

## Comparison with `@wasmos/dataset-duckdb-wasm`

Both satisfy the shipped `Dataset` interface. Consumers pick:

| Property | `dataset-ducklink` | `dataset-duckdb-wasm` |
|---|---|---|
| WIT-typed | Yes (`duckdb:component/database`) | No (JS wrapper) |
| Runs native under wasmtime | Yes (same `.wasm` binary) | No (browser-only build) |
| Build-time dependency | DuckLink sibling checkout | `@duckdb/duckdb-wasm` npm |
| Faster to bootstrap | No | Yes |
| Recommended for new work | Yes | Only when a sibling DuckLink checkout is impractical |

**`dataset-ducklink` is the recommended path.** `dataset-duckdb-
wasm` remains as the shorter path when the sibling checkout isn't
available (e.g. an npm-install-only environment).

## Cross-links

- [`packages/dataset`](../dataset/) — the JS-side `Dataset`
  interface this satisfies.
- [`packages/dataset-duckdb-wasm`](../dataset-duckdb-wasm/) — the
  sibling browser-only-DuckDB provider satisfying the SAME
  interface.
- [`crates/wasmos-dataset-duckdb`](../../crates/wasmos-dataset-duckdb/) —
  the Rust reference. Same interface, same poll+diff pattern.
- [`examples/vela-dashboard`](../../examples/vela-dashboard/) — the
  demo that wires this provider into a real analytics dashboard.
- [D-018](../../docs/decisions.md#d-018) — the WIT-portable
  dataset ABI decision this package composes under.
- [D-019](../../docs/decisions.md#d-019) — the "WIT is the
  contract; wasm is one implementation strategy" thesis this
  package exemplifies.

[D-018]: ../../docs/decisions.md#d-018
[D-019]: ../../docs/decisions.md#d-019
