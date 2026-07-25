# ADR-011 — Native-CM Pass-Through Embedders

- Status: **Accepted** (embedder-strategy refinement)
- Date: 2026-07-25
- Depends on: [ADR-006](ADR-006-wasmos-embedder-wit-surface.md),
  [ADR-008](ADR-008-runtime-guest-wit-canonical-export.md)
- Related: `hosts/rust-cm/`, `hosts/rust/`,
  wasmtime issue [#13976](https://github.com/bytecodealliance/wasmtime/issues/13976),
  Task 65's wasmtime Store re-entry ceiling.

## Context

ADR-006 defined a single `wasmos:host/embedder@0.1.0` WIT world.
Each embedder writes a small `wasmos_start` native shim plus
generated bindings that consume the world. ADR-008 clarified that
`wasmcm_runtime_guest.wasm` exports both a raw C-ABI transport and
the same WIT surface, so embedders can consume via either wire.

Implicit in both ADRs: every embedder consumes the same portable
`wasmcm_runtime_guest.wasm`. That works uniformly and is the right
answer for engines that lack native Component Model support (Node
via jco, Endive/JVM, WAMR, MCU targets).

But wasmtime **already implements the Component Model natively.**
When we consume the componentized runtime-guest through wasmtime's
`wasmtime::component::*` API, we are asking wasmtime to run our
portable CM emulation on top of its own native CM implementation.

Consequences observed:

- **Task 65** — wasmtime Store re-entry deadlock. The runtime-guest
  needs to re-enter itself (host callback → dispatch-host-callback
  → guest re-entry). Wasmtime's Component API forbids synchronous
  re-entry of the same `Store` from a `WitHostFunction` body. The
  raw-extern lane on Endive doesn't have this constraint because
  Endive is core-only; it never sees the CM re-entry pattern at all.
- **Wasmtime issue #13976** — `get_core_export` doesn't exist,
  blocking hosts/rust-cm's earlier path. Filed for the runtime-guest-
  on-wasmtime case specifically.
- **Performance overhead** — wasmtime's native CM is compiled to
  Cranelift-optimized machine code. Running our runtime-guest on top
  adds an interpreter (our CM implementation) between wasmtime and
  the application component. No user of wasmtime-with-native-CM
  wants this.

The circularity is the diagnosis: **if the engine has native CM,
running WasmCM's runtime-guest on top of it is architecturally
weaker than using its native CM directly.**

## Decision

**Split embedders into two categories:**

- **Portable-CM embedders** consume `wasmcm_runtime_guest.wasm` via
  the WIT (or raw-extern) surface. This is what ADR-006/008
  currently document. Continuing category.
  - Node/browser (jco is CM emulation in JS, not "native CM")
  - JVM / Endive (Endive is core-only)
  - WAMR, MCU targets, any future core-only engine
- **Native-CM pass-through embedders** implement
  `wasmos:host/embedder@0.1.0` as a thin pass-through to the
  underlying engine's native CM. No runtime-guest involvement.
  - **wasmtime** (today's only native-CM engine)
  - Other engines that add native CM support later (potentially
    WAMR-Micro post-CM-support, browser engines if
    WebAssembly.Component ever lands natively)

**The WIT surface is identical in both categories.** Downstream
consumers of generated bindings do not know or care which category
their embedder is on. ADR-006's tiny-native-surface directive holds.

**Concrete implementation shape for wasmtime pass-through:**

```rust
// hosts/rust-cm/src/embedder.rs (post-ADR-011)
impl HostEmbedderApi for Embedder {
    fn instantiate(
        &mut self,
        bytes: Vec<u8>,
        imports: Vec<ImportSatisfaction>,
    ) -> Result<RuntimeInstance, Error> {
        let component = wasmtime::component::Component::from_binary(
            &self.engine, &bytes
        )?;
        let mut linker = wasmtime::component::Linker::new(&self.engine);
        for imp in imports {
            imp.provider.wire_into(&mut linker, &imp.interface_name)?;
        }
        let instance = linker.instantiate(&mut self.store, &component)?;
        Ok(RuntimeInstance { instance, store_id: ... })
    }

    fn call_export(&mut self, name: String, args: Vec<u8>)
        -> Result<Vec<u8>, Error> { ... }
    // etc.
}
```

Total ~200-300 LOC replacing the current ~1900 LOC that consumed
the componentized runtime-guest. Wasmtime does the CM work; we
translate WIT-surface calls to wasmtime API calls.

## Rationale

**The pillars actually endorse this.** Pillar 1 (CM-defined
everywhere) says the *host surface* is CM-defined. It doesn't
mandate that the CM *implementation* is our runtime-guest. If
wasmtime supplies a native CM implementation that satisfies the
same WIT surface, we get pillar 1 for free — better, actually,
because we don't add an interpretation layer.

Pillar 2 (fold work into guest) says "as much host-side work as
possible" ships as guest Wasm. Under the pass-through, wasmtime IS
doing the guest-work-hosting; we didn't add any host-side CM
implementation. Pillar 2 holds.

Pillar 3 (tiny native surface) explicitly permits per-embedder
`wasmos_start` shims. A pass-through shim satisfies this too — it's
still one function, still writes to the WIT surface, still
consumes generated bindings for everything above the shim.

**Circularity is the tell.** Running our CM interpretation on top
of wasmtime's native CM makes wasmtime carry both roles. Every
observed constraint (Task 65 Store re-entry, issue #13976
`get_core_export`, latent performance overhead) is downstream of
that circularity. Removing it removes the class of problem.

**Portable-CM lanes keep their reason to exist.** Node without
native CM, JVM with Endive, MCU targets — all need the
runtime-guest. It's the whole reason WasmCM exists. This ADR
doesn't threaten those lanes; it just names when the runtime-guest
isn't the right tool.

**hosts/rust today** duplicates work between the two Rust lanes:
- `hosts/rust-cm` = attempted to be the wasmtime-native-CM
  consumer via component API (but consumed runtime-guest, hit
  Store re-entry deadlock)
- `hosts/rust` = wasmtime-core-Linker consumer, binds WIT-namespaced
  module names against runtime-guest — the portable-CM path via
  wasmtime as a core engine

Under ADR-011:
- **`hosts/rust-cm`** becomes the pass-through — production
  wasmtime consumer, no runtime-guest.
- **`hosts/rust`** stays — becomes an explicit *testing lane* that
  proves the portable runtime-guest works when wasmtime is treated
  as a core-only engine (validates the runtime-guest for the
  benefit of embedders that don't have native CM).

The two Rust lanes now have distinct architectural roles.

## Consequences

**Positive:**

- Task 65's wasmtime Store re-entry ceiling disappears for
  hosts/rust-cm. Pass-through never re-enters — wasmtime's native
  CM handles re-entry internally.
- Wasmtime issue #13976 (`get_core_export`) becomes low priority.
  Filed for a use case ADR-011 says wasn't the right architecture.
  Fine to leave open; not blocking us.
- hosts/rust-cm LOC drops dramatically (~1900 → ~200-300).
- Sandwich `elapsed > 0` for Rust likely comes with the rewrite —
  wasmtime's native CM handles the sandwich cleanly.
- Two Rust lanes have unambiguous roles: production
  (hosts/rust-cm pass-through) vs testing (hosts/rust portable-CM).
- Precedent for future native-CM engines: if browser WebAssembly.Component
  ever lands, the browser embedder is a pass-through, not a
  wasmcm-runtime-guest port.

**Negative:**

- hosts/rust-cm's existing ~1900 LOC gets replaced. The current
  code isn't fully wasted — its lessons informed Task 61A/61B
  wire designs — but that code goes away.
- Two Rust embedders is potentially confusing. Docs need to name
  the roles clearly. "hosts/rust-cm = native CM pass-through
  production consumer; hosts/rust = portable-CM validation lane."
- Category assignment for future engines isn't always obvious.
  A wamr-with-experimental-CM lane might straddle both.

**Neutral:**

- ADR-006/008 status unchanged. This ADR refines the embedder
  strategy under those ADRs; doesn't revise them.
- Node/JVM/MCU lanes unaffected — still portable-CM.
- No change to WIT surface, wire protocols, or componentization.

## Deferred

- Exact wire from generated bindings to wasmtime component API
  calls. Probably wasmtime::component::bindgen! for the WIT world
  types + hand-written pass-through bodies. Own follow-on when
  hosts/rust-cm rewrite lands.
- Whether hosts/rust ("portable-CM validation lane") should be
  renamed to something like hosts/rust-portable to make the roles
  clearer. Cosmetic follow-on.
- How to test-cover "the runtime-guest works on wasmtime-as-core"
  systematically now that hosts/rust owns that mandate. Small
  test-organization follow-on.
- Whether wasmtime issue #13976 should be closed by us with a
  "we no longer need this per ADR-011" comment, or left open for
  other users. Author's lean: leave open, they may still want it.
