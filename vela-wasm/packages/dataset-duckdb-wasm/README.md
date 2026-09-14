# `@wasmos/dataset-duckdb-wasm`

Browser-side [`@wasmos/dataset`](../dataset/README.md) provider
backed by [`@duckdb/duckdb-wasm`](https://github.com/duckdb/duckdb-wasm)
— a full DuckDB engine compiled to a Worker-hosted wasm module.

Same JS-side `Dataset` interface as the Rust reference in
[`crates/wasmos-dataset-duckdb`](../../crates/wasmos-dataset-duckdb/README.md):
`query` / `subscribe` / `apply`. A consumer that speaks the shipped
`Dataset` shape swaps providers with zero code change.

> **For a WasmOS-native provider using the WIT-typed
> `duckdb:component/database` interface, see
> [`@wasmos/dataset-ducklink`](../dataset-ducklink/README.md).** Both
> satisfy the shipped `Dataset` interface — `dataset-ducklink` is
> architecturally consistent with the rest of the WasmOS component
> story (WIT contract; same wasm binary runs native under wasmtime),
> while `dataset-duckdb-wasm` is the shorter path if the sibling
> DuckLink checkout isn't built yet (`npm install` and you're done —
> no wasi-sdk / DuckDB source dance). Two implementations of the
> same WIT interface is exactly the [D-018] / [D-019] payoff.
>
> [D-018]: ../../docs/decisions.md#d-018
> [D-019]: ../../docs/decisions.md#d-019

## API

```js
import { createDuckDbWasmDataset } from "@wasmos/dataset-duckdb-wasm";

const dataset = await createDuckDbWasmDataset({
    sqlSeed: [
        "CREATE TABLE sales (ts TIMESTAMP, region VARCHAR, amount INTEGER)",
        "INSERT INTO sales VALUES ('2026-08-08 12:00:00', 'us-west', 100)",
    ],
});

// One-shot read.
const snapshot = await dataset.query({
    sql: "SELECT region, SUM(amount) AS revenue FROM sales GROUP BY region",
    parameters: { tag: "positional", val: [] },
});

// Live subscription — first update is the initial snapshot, then a
// poll+diff loop emits DBSP-shaped delta-updates every 250ms.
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

// Tear down the whole engine when done.
await dataset.close();
```

Options:

- `sqlSeed?: string[]` — statements executed in order against the
  fresh connection at boot. Fails fast if any statement errors.
- `bundle?: DuckDbWasmBundleShape` — override the default
  jsDelivr-hosted wasm bundle. Useful for offline / self-hosted
  deployments and for pinning a specific variant
  (`duckdb-mvp.wasm` / `duckdb-eh.wasm` / `duckdb-coi.wasm`). The
  default calls `getJsDelivrBundles() + selectBundle()`.
- `pollIntervalMs?: number` — subscription cadence, default
  `250` ms (matches
  [`crates/wasmos-dataset-duckdb`](../../crates/wasmos-dataset-duckdb/src/duckdb.rs)'s
  `DEFAULT_POLL_INTERVAL`).
- `logger?: { log(entry): void }` — routed into duckdb-wasm's
  `Logger` slot; defaults to a no-op.

## Parameter binding

The WIT surface allows either positional (`?`) or named (`$name`)
parameters. duckdb-wasm's prepared-statement API accepts positional
arguments only, so this package preprocesses `$name` references into
positional `?` and pushes the bound value onto the positional list
in order of appearance. String literals and line/block comments are
respected — a `$` inside a `'...'` literal is NOT rewritten.

Rich Phase-3 cell types:

- `temporal-value` → `Date`
- `list-value` → JS array of scalar equivalents
- `blob-value` → `Uint8Array`
- `decimal-value` → the numeric-literal string (DuckDB parses on cast)

## Subscription semantics

`subscribe(spec)` runs the same poll+diff pattern the DuckDB Rust
reference uses:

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

The four write ops (`insert` / `upsert` / `update` / `delete`) each
lower to a single DuckDB SQL statement. The delta returned by
`apply` is computed by snapshotting the target table before + after
the mutation and running the same `diffDatasets` routine the poll
loop uses — same shape a `subscribe` on that table would observe.

## Testing

The pure-adapter logic (parameter lowering, Arrow → wire-type
conversion, delta computation, subscription lifecycle) is tested
against a mock connection under vitest + happy-dom. The actual
duckdb-wasm Worker boot is exercised end-to-end by
[`examples/vela-dashboard`](../../examples/vela-dashboard/) running
under Vite + a chromium probe — happy-dom does not ship a real
`Worker` that can host duckdb-wasm's wasm module.

## Cross-links

- [`packages/dataset`](../dataset/) — the JS-side `Dataset`
  interface this satisfies.
- [`crates/wasmos-dataset-duckdb`](../../crates/wasmos-dataset-duckdb/) —
  the Rust reference. Same interface, same poll+diff pattern.
- [`examples/vela-dashboard`](../../examples/vela-dashboard/) — the
  demo that wires this provider into a real analytics dashboard.
- [D-018](../../docs/decisions.md#d-018) — the load-bearing
  decision this package composes under.
