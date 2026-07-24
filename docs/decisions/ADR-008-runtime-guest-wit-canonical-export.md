# ADR-008 — Runtime-Guest Exports the `wasmos:host/embedder` WIT World

- Status: **Accepted** (hybrid transport; ADR scaffold prototype landing
  alongside)
- Date: 2026-07-24
- Depends on: [ADR-002](ADR-002-core-engine-boundary.md),
  [ADR-006](ADR-006-wasmos-embedder-wit-surface.md)
- Related: [ADR-005](ADR-005-webassembly4j-spi.md) (JVM lane's SPI +
  bindgen 2.0 becomes the first embedder to migrate onto the WIT
  surface), `crates/wasmcm-runtime-guest/`,
  `wit/wasmos-host/embedder.wit`,
  `adapters/endive/src/main/java/run/tegmentum/wasmcm/endive/WasmcmRuntimeGuestLoader.java`,
  `hosts/rust-cm/src/embedder.rs`,
  `~/git/wit-js-bindgen/examples/wasmos-embedder/`.

## Context

ADR-006 declared "wasmos is CM-defined everywhere + fold work into the
guest, native surface per embedder is one `wasmos_start` shim." The
tree does not yet embody it at the runtime-guest boundary.
`wasmcm_runtime_guest.wasm` today is a plain `wasm32-unknown-unknown`
cdylib that exports **raw C ABI externs**:

```
wasmcm_abi_version, wasmcm_alloc, wasmcm_free, wasmcm_dispatch,
wasmcm_parse[_v2], wasmcm_instantiate[_v2],
wasmcm_call_export[_v2], wasmcm_register_host_provider,
wasmcm_instantiate_with_imports_v2, wasmcm_host_call,
wasmcm_dispatch_host_func, wasmcm_instance_export_count,
wasmcm_instance_export_name, wasmcm_instance_introspect,
wasmcm_instance_verify_world
```

(sources: `crates/wasmcm-runtime-guest/src/exports.rs`, ~1,510 LOC).

The `wasmos:host/embedder@0.1.0` WIT world declared in
`wit/wasmos-host/embedder.wit` names the shape ADR-006 wants, but
nothing in the tree binds the exports to that WIT. Every embedder
therefore hand-writes a per-language shim from the raw externs up:

- **JVM** — `WasmcmRuntimeGuestLoader.java` is **1,722 LOC**, and even
  after webassembly4j-bindgen 2.0 landed on the JVM side (ADR-005
  §Landed) the loader still owns the raw-extern transport wire.
  Bindgen 2.0 generates the *type* layer (`RuntimeInstance`,
  `HostProvider`, `EmbedderCallbacks`, `Error`, `ErrorCode`,
  `ImportSatisfaction`) and dispatches through the SPI registry, but
  the SPI implementation (`WasmcmEmbedderRuntime`) is a manual
  translation of those method bodies onto `wasmcm_register_host_provider`
  / `wasmcm_instantiate_with_imports_v2` / `wasmcm_call_export_v2` /
  `wasmcm_instance_introspect` calls.
- **Rust CLI** — `hosts/rust-cm/src/embedder.rs` is **1,607 LOC** of
  hand-rolled bindings. Task 31's report captures the exact reason it
  is hand-written and not generated:
  > wit-bindgen 0.36 targets *guest-role* codegen — irrelevant here;
  > the embedder is the host of the runtime-guest blob, not a guest of
  > the embedder WIT. `wasmtime::component::bindgen!` targets
  > *host-role* codegen for a *component-model component*.
  > `wasmcm_runtime_guest.wasm` is a core-wasm module with a stable C
  > ABI (`wasmcm_alloc`, `wasmcm_parse_v2`,
  > `wasmcm_instantiate_with_imports_v2`, `wasmcm_call_export_v2`,
  > `wasmcm_register_host_provider`, …). Component-role bindgen would
  > look for canonical-ABI lifts on `runtime-instance.instantiate` /
  > `.call-export` — those exist as the *conceptual* WIT surface, not
  > on the binary itself.
- **Node / browser** — Task 32's harness at
  `~/git/wit-js-bindgen/examples/wasmos-embedder/` sits skipped with
  an explicit `wasm-cm has not recompiled the runtime-guest as a
  component yet` detection. `wit-js-bindgen` speaks the component
  surface; it cannot generate against a raw-extern core module.

The transport-layer walls were correct as **M8 bootstrap** — they
carved out the shape the JVM sandwich needed with minimal ceremony —
but ADR-006 explicitly labelled them "private plumbing that a
generated Rust/Java/JS surface abstracts over." The current tree still
has embedders reaching for the plumbing.

Adding another embedder (Python, embedded MCU, `wasmer`, `wasmedge`)
under the current shape means hand-writing another N-hundred-LOC
translator against the same fifteen extern symbols. That is exactly
the drift ADR-006 exists to prevent.

## Options considered

### (a) Recompile the runtime-guest as a real Component Model component

Add a wit-bindgen guest-mode scaffold to `wasmcm-runtime-guest` that
generates trait skeletons from `wit/wasmos-host/embedder.wit`.
Implement `impl embedder::Guest for RuntimeState`, delegating each
method body to the same Rust code the raw externs call today. Drop
the raw externs. Ship a single componentized `.wasm` blob and every
embedder consumes it through generated bindings.

**Pros.** Cleanest expression of the pillars. The blob is one shape,
one wire, generated bindings all the way down. No per-embedder
transport shim ever again.

**Cons.**

1. The JVM lane loses its working sandwich the day this lands. Endive
   is a core-Wasm engine; loading a component blob on it requires
   componentizing on the JVM side (`webassembly4j`'s Component surface
   throws on Endive today per ADR-005 §Endive provider fidelity) or a
   host-side canonical-ABI shim to lift/lower `list<u8>` args in and
   out of the componentized `runtime-instance.call-export`. Neither is
   scoped for the round this ADR closes on.
2. The Rust CLI lane loses its working sandwich the same day, for the
   inverse reason: `hosts/rust-cm/src/embedder.rs` speaks core-wasm
   `wasmtime::Module` + `Linker<HostState>`; a componentized blob
   demands `wasmtime::component::{Linker, Instance}` and generated
   host-role bindings on top. The hand-rolled 1,607 LOC embedder is
   the thing that has to be replaced, not a thing that can survive.
3. The `env::host_*` primitives that satisfy the runtime-guest's
   47-import core-engine surface (`host_compile`, `host_instantiate`,
   `host_call`, `host_memory_*`, ...) do not have a natural home in
   the componentized world — they are the ABI ADR-002 froze between
   the runtime-guest and the underlying core-Wasm engine, and ADR-006
   deliberately named `embedder-callbacks` a **separate**
   guest→embedder path from that core-engine wire. Merging the two
   forces a WIT redesign, not just a build-target flip.

Option (a) is the true north but it is a coordinated multi-embedder
port, not one round of work.

### (b) Accept raw-extern transport as permanent; shim-per-embedder as public API

Freeze the fifteen externs as the ADR-006-blessed transport surface
and let every embedder keep its own translator. Publish the wire
format (already documented in `docs/engine-onboarding.md` and
`README.md`) as a stable ABI with a version bump for breaking changes.

**Pros.** Zero migration cost. Every existing embedder works.

**Cons.** Directly contradicts ADR-006. The "per-embedder shim is
tiny" pillar cannot survive with three-figure LOC shims per language,
each duplicating the same lift/lower/dispatch/introspect logic. Every
new WIT capability on the runtime-guest side (M11+ `stream` / `future`,
resource own/borrow lifecycles, richer errors) requires editing N
shims by hand. The Node lane stays blocked forever because
`wit-js-bindgen` speaks components, not raw externs.

### (c) Hybrid — export both the raw externs AND the WIT world

Keep the raw externs (transport, tested, load-bearing for both current
lanes) and *additively* add wit-bindgen guest-mode scaffolding to the
runtime-guest crate that exports the `wasmos:host/embedder@0.1.0`
world's resource methods. Runtime-guest.wasm has two shapes:

1. **Core module shape** — the existing `.wasm` output. Endive and the
   Rust CLI's core-wasm path continue to load it unchanged. Existing
   tests, existing sandwiches, existing walls all keep working.
2. **Componentized shape** — the same `.wasm`, run through
   `wasm-tools component new` with an adapter, becomes a real
   Component Model component whose exported `embedder-api` resources
   are the WIT-native path Node lane, next-generation JVM lane, and
   next-generation Rust lane consume. The resource method bodies
   delegate to the **same** Rust code the raw externs already call —
   there is one implementation of "instantiate a component," one
   implementation of "register a host provider," etc.; the WIT export
   is a thin wrapper.

**Pros.**

- Zero breakage. Every existing test / sandwich / embedder keeps
  passing.
- The pillar-aligned WIT surface exists and is generated-bindings-
  consumable *today*, so the Node lane (and any future embedder) can
  advance now.
- Migration is per-lane and opt-in: JVM's `WasmcmRuntimeGuestLoader`
  keeps working while its follow-up rewrites onto the componentized
  path; Rust CLI's `embedder.rs` keeps working while it does the
  same. No coordinated multi-embedder flag day.
- The WIT world becomes the *forcing function* for future runtime
  capabilities — new features land on the WIT first, then flow to
  every embedder via bindgen. The raw externs stop growing (Wall N+1
  goes on the WIT side, not the extern side).

**Cons.**

- Two exported surfaces means two things to keep in sync when a
  runtime-guest capability changes. Mitigation: the WIT resource
  method bodies delegate directly to the same underlying Rust
  functions the raw externs call — a shared implementation, not two
  parallel ones. The externs become "the C ABI transport;" the WIT
  methods become "the CM transport;" both bottom-out in
  `RuntimeState::*` on the guest side.
- The guest blob grows by the wit-bindgen scaffold size — cabi_realloc,
  canonical-ABI lift/lower for four records + one enum + two
  resources + one interface's three functions. Order-of-magnitude
  estimate: 10–30 KB of pre-strip codegen, dwarfed by the ~1 MB
  runtime.
- We commit to keeping the raw externs around until every embedder
  has migrated onto the WIT path (or forever, as fallback transport).
  The "when do the externs get retired" question is deferred (see
  §Deferred).

## Decision

**Adopt option (c) — hybrid.**

`wasmcm_runtime_guest.wasm` grows an additive wit-bindgen guest-mode
scaffold that exports the `wasmos:host/embedder@0.1.0` WIT world's
resource methods. The existing raw externs stay unchanged. Both wire
shapes bottom-out in the same `RuntimeState::*` functions — the WIT
resource methods are thin adapters over the same Rust code the raw
externs already call, not a parallel implementation.

The core-module `.wasm` blob is the primary build artifact and the
one the JVM sandwich + Rust sandwich load today. Running
`wasm-tools component new` on that blob (with a suitable adapter)
produces the componentized shape the WIT path consumes.

## Consequences

### Per-embedder migration

Each existing embedder plans an independent transition from raw-extern
transport to WIT-generated bindings. Nothing forces the schedule; the
raw externs stay indefinitely as a fallback transport.

**JVM lane migrates first.** webassembly4j-bindgen 2.0 already emits
the `RuntimeInstance` / `HostProvider` / `EmbedderCallbacks` /
`Error` / `ErrorCode` / `ImportSatisfaction` types from the same WIT.
Task 30's `wasmcm_instance_introspect` and `wasmcm_instance_verify_world`
externs are already in place, so `WasmcmEmbedderRuntime`'s
`TODO(bindgen 2.x)` markers for `introspect` / `verify-world`
collapse the day it swaps its dispatch backend from raw-extern to
componentized WIT. Migration is:

1. Componentize `wasmcm_runtime_guest.wasm` via `wasm-tools component new`.
2. Load the componentized blob on webassembly4j's Component surface
   (requires `wasmtime4j-provider` in Endive's absence, or an
   Endive-native component-loading capability once one lands).
3. Point `WasmcmEmbedderRuntime` at the generated Java bindings for
   `embedder-api`; delete the raw-extern dispatch bodies.

Expected LOC delta: `WasmcmRuntimeGuestLoader` collapses from 1,722
LOC to ~200 LOC of pure componentize-and-load boot shim.

**Rust CLI lane migrates second.** `hosts/rust-cm/src/embedder.rs`
(1,607 LOC) becomes `wasmtime::component::bindgen!` output + a
~150 LOC `wasmos_start` shim. The scaffold's `EmbedderCallbacks`
impl (`sandwich.rs`'s `TestCallbacks` today) becomes the host-role
implementation of `embedder-callbacks`; every raw-extern host closure
(`host_compile`, `host_instantiate`, `host_call`, `host_memory_*`,
etc.) becomes a private detail of the runtime-guest that no embedder
code touches. Task 31's report explicitly names the barrier
(`wasmtime::component::bindgen!` needs a component blob to generate
against); this ADR removes it.

**Node lane comes online.** Task 32's harness at
`~/git/wit-js-bindgen/examples/wasmos-embedder/` detects
"wasm-cm has not recompiled runtime-guest as a component" today. With
the componentized blob available, `wit-js-bindgen` generates
JavaScript bindings for the `embedder-api` resources against the
componentized runtime-guest and the Node embedder becomes end-to-end
runnable — no per-embedder shim beyond the JS `wasmos_start`.

### On the runtime-guest side

`crates/wasmcm-runtime-guest/`:

- New dependency on `wit-bindgen = "0.36"` (matches the version
  pinned by `wasi-p2-rs/crates/wasi-p2-*-cm/`).
- New module `guest.rs` (or `wit_export.rs`) holding the
  `wit_bindgen::generate!` invocation plus `impl Guest for
  RuntimeState`-shaped types. Each method body delegates to the
  underlying Rust in `RuntimeState`, `wasmcm_runtime::Runtime`, or
  the shared helper functions the raw externs call (e.g.
  `err_of_runtime` for error mapping stays one function).
- No changes to `exports.rs` — the raw externs stay verbatim.
- No changes to `host_imports.rs` for the componentization pass;
  `embedder-callbacks` maps onto a **new** set of imports that map
  onto (or reuse) the existing `wasmcm_host_call` transport. Whether
  the componentized blob imports `embedder-callbacks.host-call` as a
  WIT function OR keeps importing `env.wasmcm_host_call` as a raw
  extern is a build-target choice at `wasm-tools component new` time.

### On the raw-extern surface

Unchanged. The fifteen `wasmcm_*` exports and forty-seven `env::host_*`
imports keep their current wire format. No version bump, no rename,
no removal. Consumers of the raw externs (JVM's Endive lane today,
Rust CLI's wasmtime lane today) see no observable change.

### On the WIT world

Unchanged as an interface. The declared `wasmos:host/embedder@0.1.0`
world in `wit/wasmos-host/embedder.wit` gets a real implementation
behind it — that is the whole point — but the interface shape does
not move.

### On the build recipe

The core-module build recipe (`cargo build -p wasmcm-runtime-guest
--target wasm32-unknown-unknown --release`) is unchanged. A new
`justfile` recipe `build-runtime-guest-component` runs
`wasm-tools component new` on the core-module output to produce the
componentized blob and emits it alongside as
`wasmcm_runtime_guest.component.wasm`. Both artifacts are shipped.

### Deterministic build posture

Guest blob SHA-256 across two clean rebuilds must stay stable —
`wit-bindgen 0.36`'s generated code is deterministic (verified in
the wasi-p2-rs sibling repo's clocks / random / io / cli / filesystem
componentizations), and the runtime-guest's release profile
(`opt-level = "z"`, `lto = true`, `panic = "abort"`, `strip = true`)
already produces stable byte-for-byte output.

## Deferred (explicitly not decided here)

- **When (or whether) the raw externs get retired.** This ADR
  commits to keeping them around until every currently-planned
  embedder has migrated. Retirement is a follow-on ADR that fires
  once the JVM + Rust + Node lanes all consume the WIT path and a
  reasonable deprecation window has elapsed. The externs may stay
  forever as a fallback transport for engines that cannot host a
  Component Model component — that path stays open by construction.
- **Whether `embedder-callbacks.host-call` supersedes `env.wasmcm_host_call`
  in the componentized blob.** The prototype landing with this ADR
  imports both (the WIT import is the "official" path, the raw
  extern remains available). A future round measures whether the
  raw-extern path can be retired in the componentized blob without
  regressing any embedder — Node lane is the natural bellwether
  since it has no raw-extern history.
- **Whether `RuntimeInstance` in the componentized blob wraps a
  process-scoped `RuntimeState` singleton (matching today's
  raw-extern shape) or a per-resource instance.** The prototype
  chooses the singleton because it matches the existing wiring; the
  WIT resource semantics permit per-resource state and a future
  round may switch if a use case demands it (e.g. multi-tenant
  embedder runs).
- **The `wasm-tools component new` adapter.** wasi-p2-rs uses
  `wasi_snapshot_preview1.wasm` for its wasi-shimmed core modules.
  The runtime-guest imports `env.host_*`, not preview1; the
  componentization adapter is the identity (no shim). Whether that
  survives contact with `wasm-tools component new` invariants is
  a build-target question the scaffold surfaces (or defers with a
  TODO if it does not).
- **`InstanceHandleGuest` u32 vs. WIT resource identity.** Today
  the raw externs mint `u32` handles into `RuntimeState`; WIT
  resources have their own generational identity via wit-bindgen's
  own/borrow lifecycle. The prototype bridges the two by having each
  WIT resource method carry a `u32` slot id inside; a future round
  may lean harder on wit-bindgen's resource lifecycle once bindgen
  0.36's own/borrow story stabilises (per ADR-005 §Resources are the
  caveat).
- **Whether the `wasmcm-cli` tools (inspect / validate / wit /
  subtype) collapse into `wasmcm-tools.component.wasm`'s WIT surface
  the same way.** ADR-006 called this out as follow-on; this ADR
  does not preempt it.
