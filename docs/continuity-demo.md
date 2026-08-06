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

### Ladder step 3 — wasmtime → browser restore

Closes the ladder via **Path A** from the gap notes below: a
`wasm-bindgen` shim in the sibling wasm-continuity checkout compiled
for `wasm32-unknown-unknown`, driven by a Vite dev-server example page
in this repo.

Crate:
[`wasm-continuity-example-counter-wasm`](../../wasm-continuity/crates/wasm-continuity-example-counter-wasm/src/lib.rs).
Wraps `Substrate::restore` + `Counter::hydrate` behind a single
JS-visible `restore(envelopeBytes: Uint8Array)` export. The Rust
`restore_counter` function performs the same pipeline
[`cross_process_restore.rs`](../../wasm-continuity/crates/wasm-continuity-example-counter/examples/cross_process_restore.rs)
runs on the native lane (integrity-check → `Substrate::restore` on a
fresh registry with `KvResourceProfile` registered → decode
`CounterState` → `Counter::hydrate`), then returns the restored counter
value, activated generation, source generation, workload id,
component, pending flag, and destination-side audit event count as a
plain JS object.

Example: [`examples/continuity-browser/`](../examples/continuity-browser/).
The dev server on port 5185 serves the wasm-pack `pkg/` output from
the sibling wasm-continuity checkout plus a fixture envelope
(`fixtures/counter-envelope.json`) frozen once by
`cross_process_freeze -- <path> 7`. Boot flow:

1. Dynamic `import()` of the shim's JS module.
2. `await init()` boots the WebAssembly module (via wasm-bindgen).
3. `fetch()` pulls the envelope JSON.
4. `restore(bytes)` runs the substrate restore inside the browser and
   returns the object above.
5. The page renders the restored value, workload id, and generation
   transition.

Run it with `just example-continuity-browser` (depends on
`build-continuity-restore-wasm`, which shells out to `wasm-pack build
--target web --release` in the wasm-continuity crate). The Playwright
spec [`continuity-browser.spec.ts`](../tests/browser/continuity-browser.spec.ts)
asserts the round-trip: restored value = 7, `gen-0 → gen-1`,
`kv-counter@0.1.0`, four destination audit events, zero
reconciliations, no page/console errors.

### Gap notes preserved for step 3

The two prerequisites that were open before this session:

**Gap 1 — no browser engine adapter for wasm-continuity.** The only
engine adapter shipping is
[`wasm-continuity-preemption-wasmtime`](../../wasm-continuity/crates/wasm-continuity-preemption-wasmtime/src/lib.rs).
Path A dodges this because the counter workload runs *inside* the
same shim as the substrate itself — no separate guest instance to
adapt. Path B (below) dodges it a different way — the substrate lives
*inside* the componentised guest, so the JS side only talks to the
guest's own WIT-declared freeze/restore exports. A future
`WebAssembly.Instance`-driving engine adapter binding a
browser-hosted `Substrate` to arbitrary out-of-guest workloads is
still open and would be the right way to bring source-side freezes
of *other* guest shapes into the browser.

**Gap 2 — the counter workload didn't build for
`wasm32-unknown-unknown`.** Closed by the new shim crate: `uuid`'s
`rng-getrandom` feature routes through `getrandom` 0.3+0.4 with the
`wasm_js` backend enabled (the substrate's happy restore path never
actually consumes randomness, but the linker still needs the symbols
resolved). The driver's `SystemTime`-based `JsonlAuditSink` compiles
on `wasm32-unknown-unknown` and is simply unused in the browser
lane — the shim wires up a `VecAuditSink` instead.

**Path B (runtime-guest lane) — shipped as `examples/form-recovery-b`.**
The [`wasm-continuity-example-form-recovery`](../../wasm-continuity/crates/wasm-continuity-example-form-recovery/)
componentised guest is now driven end-to-end through the browser
by [`examples/form-recovery-b/`](../examples/form-recovery-b/) on
port 5194. The demo boots `@tegmentum/wasmos-browser`'s
`bootRuntimeGuestFromUrl` for the wasmcm runtime-guest core module,
hands the form-recovery `.wasm` (built by `just build-form-recovery`
which shells out to `cargo component build --release` in the sibling
wasm-continuity checkout) to `bootComponentGuestFromUrl`, then
drives the `wasm-continuity:form-recovery/form` WIT surface
(`set-title` / `set-body` / `set-priority` / `set-cursor` /
`snapshot` / `hydrate` / `read-*`) via the runtime-guest's raw
C-ABI `driver.callExport` — no wasm-bindgen in the lane. The
Playwright spec at [`tests/browser/form-recovery-b.spec.ts`](../tests/browser/form-recovery-b.spec.ts)
walks the golden path (mount → populate → freeze → destroy → restore
→ verify) and asserts field-level round-trip through a genuinely
fresh guest instance — Destroy discards the current instance handle
and Restore stands up a new one from the same componentHandle so the
hydrate lands against a `Form::default()` state, not a
checkpoint-in-place round-trip.

The `bootComponentGuest` API was added on wit-js-bindgen commit
`0ae8371` (branch `feat/component-guest-loader`), later refined on
subsequent branches; the elena-wasm consumer picks it up via the
`link:../../../wit-js-bindgen/examples/wasmos-browser` dep in
`examples/form-recovery-b/package.json`, so whichever branch is
checked out under `~/git/wit-js-bindgen` is what the demo sees. If
that branch is not yet merged to wit-js-bindgen `main` when this
demo runs, the local checkout must be on a branch that contains the
`0ae8371` commit (any of `feat/component-guest-loader`,
`feat/shutdown-boot-bundle`, or the eventual merge).

**Path A (wasm-bindgen lane) freeze half — landed and running in
the browser.** The `wasm-continuity-example-counter-wasm` shim was
extended in wasm-continuity `a9779f2` + `fc30688` with
`bootstrap()` / `increment()` / `value()` / `freeze()` exports so
the browser can *originate* envelopes, not just consume them.
Initial attempt at wiring the elena-wasm demo hit a shim panic —
`WorkloadId::new` called `Uuid::now_v7`, which needs
`std::time::SystemTime`, which panics on
`wasm32-unknown-unknown`. Diagnosed by installing
`console_error_panic_hook` in the shim; fixed in wasm-continuity
`3a5c606` by falling back to `Uuid::new_v4` on that target. The
elena-wasm continuity-browser example (port 5185) now includes a
Ladder-Step-4 section with Bootstrap / +1 / Freeze / Restore
buttons, and `tests/browser/continuity-browser.spec.ts` covers the
full bootstrap → increment × 5 → freeze → restore roundtrip.

## Files touched by this session

In `wasm-continuity`:

- `crates/wasm-continuity-example-counter/examples/single_process_roundtrip.rs`
- `crates/wasm-continuity-example-counter/examples/cross_process_freeze.rs`
- `crates/wasm-continuity-example-counter/examples/cross_process_restore.rs`
- `crates/wasm-continuity-example-counter-wasm/` (new — Path A shim)

In `elena-wasm` (this repo):

- `examples/continuity/run-demo.sh`
- `examples/continuity-browser/` (new — the browser restore demo)
- `examples/form-recovery-b/` (new — Path B runtime-guest lane)
- `tests/browser/continuity-browser.spec.ts` (new)
- `tests/browser/form-recovery-b.spec.ts` (new)
- `tests/browser/playwright.config.ts` (added 5185 + 5194
  webServer entries)
- `justfile` (added `build-continuity-restore-wasm`,
  `example-continuity-browser`, `build-form-recovery`,
  `example-form-recovery-b`, and the new deps on `test-browser`)
- `docs/continuity-demo.md` (this file)
