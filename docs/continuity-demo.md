# Continuity demo — server suspends, browser resumes (partial)

Concrete demonstration of the "server suspends, browser resumes" claim
from [`vision-elena-wasmos.md`](./vision-elena-wasmos.md). The demo
carries a live counter session between two independent substrates by
serialising only a `ContinuityEnvelope` — the runtime-agnostic semantic
snapshot defined in the `wasm-continuity` crate.

## What ships in this session

The demo lands as three example binaries in the sibling
`wasm-continuity` checkout, driven by [`examples/continuity/run-demo.sh`](../examples/continuity/run-demo.sh)
in this repo. Assuming both repos are cloned as siblings under `~/git`:

```sh
./examples/continuity/run-demo.sh
```

Override `WASM_CONTINUITY_DIR` if your checkout is elsewhere.

The script drives three examples, corresponding to two rungs of the
ladder described in the task.

### Ladder step 1 — single-process freeze/restore

Binary: [`wasm-continuity/crates/wasm-continuity-example-counter/examples/single_process_roundtrip.rs`](../../wasm-continuity/crates/wasm-continuity-example-counter/examples/single_process_roundtrip.rs)

- Bootstraps a KV-backed counter workload on a source `Substrate`.
- Increments it five times (value = 5).
- Calls `Substrate::begin_freeze` to produce a `ContinuityEnvelope`.
- Serialises the envelope to canonical JSON.
- Deserialises those bytes on a **fresh** `Substrate`, verifies the
  integrity digest, and rehydrates a `Counter` from the transported
  `LogicalState`.
- Asserts the destination counter value equals the source, and that the
  destination emits the expected lifecycle audit events
  (`HandoffInitiated`, `DestinationAccepted`, `ResourceRebound`,
  `DestinationActivated`).

Sample output (workload id and generation are randomised each run):

```
== continuity demo — single-process freeze/restore ==
  source: increment #1 committed -> value = 1
  ...
  source: increment #5 committed -> value = 5

  frozen: workload=019fca9b-... generation=gen-0 component=kv-counter@0.1.0
  envelope serialised to 3682 JSON bytes
  integrity digest verified on destination side
  restore activated_generation = gen-1 (source was gen-0)

  destination counter value  = 5 (source was 5)
  destination audit events   = 4
    - HandoffInitiated { ... }
    - DestinationAccepted { ... }
    - ResourceRebound { ... profile: "kv", logical_id: "demo" }
    - DestinationActivated { ... activated_generation: Generation(1) }

OK: envelope carried the session across two substrates.
```

### Ladder step 2 — cross-process via disk

Binaries:
[`cross_process_freeze.rs`](../../wasm-continuity/crates/wasm-continuity-example-counter/examples/cross_process_freeze.rs)
+ [`cross_process_restore.rs`](../../wasm-continuity/crates/wasm-continuity-example-counter/examples/cross_process_restore.rs).

The two binaries share **nothing** at runtime — no memory, no substrate,
no workload id, no counter object. The freeze binary bootstraps the
counter, increments it, and writes the sealed envelope to a JSON file.
The restore binary reads only the file: it learns the workload id, the
component identity, the source generation, and the logical state from
what's on disk, then rebuilds an equivalent counter on a fresh
substrate.

Sample restore output:

```
== continuity demo — restore process ==
  reading envelope from /tmp/continuity-envelope-XXXXXX.json
  integrity digest verified
  envelope_version = 2
  workload_id      = 019fca9b-...
  source_generation= gen-0
  component        = kv-counter@0.1.0
  logical_version  = 1
  activated_generation = gen-1
  reconciliations      = 0

  restored counter value = 7
  restored pending?      = false
  destination audit events = 4
    - ...

OK: session moved between two processes with only the file on disk.
```

This is the payoff of the substrate's runtime-agnostic design: the file
on disk is the entire hand-off protocol. A different substrate on a
different machine, in a different language even, could restore the same
counter as long as it interprets the envelope schema (JSON,
`envelope_version = 2`) and can supply a compatible KV profile.

## Ladder step 3 — wasmtime → browser (NOT shipped)

The task's stretch goal is to restore in a browser-hosted WasmOS. That
requires wasm-continuity's substrate + `KvResourceProfile` to run on
`wasm32-unknown-unknown` under a browser host. Two prerequisites are
missing today.

**Gap 1 — no browser engine adapter for wasm-continuity.** The only
engine adapter today is
[`wasm-continuity-preemption-wasmtime`](../../wasm-continuity/crates/wasm-continuity-preemption-wasmtime/src/lib.rs),
which binds a `wasmtime::Linker` (and `wasmtime::component::Linker`) to
the yield/freeze pipeline. Neither elena-wasm nor wasm-continuity
publishes an equivalent adapter that binds against
`WebAssembly.Instance` in the browser. The related crate
[`wasm-continuity-example-form-recovery`](../../wasm-continuity/crates/wasm-continuity-example-form-recovery/)
is built as a component intended for a `runtime-guest` loader; the
loader lives outside wasm-continuity (in the wasm-cm repo) and requires
`wit-js-bindgen` scaffolding not present in this workspace.

**Gap 2 — the counter workload does not build for `wasm32-unknown-unknown`
today.** Its dependency chain (`uuid`, `wasm-continuity-driver`,
`wasm-continuity-kv-backend`) has no explicit wasm target configuration.
`uuid`'s `v4`/`v7` features pull `getrandom`, which needs the `js`/`wasm_js`
backend enabled to build under `wasm32-unknown-unknown`, and the driver's
audit-sink locking + `SystemTime`-based fields would need cfg-gated
alternatives. This is a straightforward day's work but not in this
session's diff.

To close the ladder, either:

- **Path A (minimal, no wasm-cm dependency).** Compile a
  `wasm-bindgen` shim that wraps `Counter::hydrate` + envelope decode
  as a browser-callable `restore_counter(envelopeJson: string) -> u64`.
  Requires cfg-gating the counter's dependency chain for wasm32 and a
  `wasm-pack build` target. This is the smallest concrete step toward
  the showstopper and can land as a Phase 4 milestone.
- **Path B (full runtime-guest lane).** Wire elena-wasm's existing
  `@wasmos/sdk` browser loader against the wasm-cm runtime-guest and
  drive `wasm-continuity-example-form-recovery` (already componentised)
  through it. This lands the substrate wholesale but pulls in the
  wasm-cm/wit-js-bindgen toolchain.

Both paths preserve the envelope shape shipped today; the missing piece
is the browser-side execution surface, not the envelope contract.

## Files touched by this session

In `wasm-continuity`:

- `crates/wasm-continuity-example-counter/examples/single_process_roundtrip.rs`
- `crates/wasm-continuity-example-counter/examples/cross_process_freeze.rs`
- `crates/wasm-continuity-example-counter/examples/cross_process_restore.rs`

In `elena-wasm` (this repo):

- `examples/continuity/run-demo.sh`
- `docs/continuity-demo.md` (this file)
