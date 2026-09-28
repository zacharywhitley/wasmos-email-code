---
milestone: M5-p2b-wit-split
date: 2026-07-30
topic: session
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M5-p2a-clock-component
  - M5-p2a-random-component
  - M5-p2a-wasi-tcp-component
followup_milestones:
  - M5-p3-session-component-design
summary: |
  WIT split into three interfaces + two worlds — factors the merged
  `link-component` into shared `interface link` plus per-transport-family
  factories `link-network` (address-dial) and `link-memory` (in-process
  pair). Eliminates the Phase 2a `create-pair` trap and the memory-side
  `connect` stub by letting each concrete component export only the
  world it can honestly implement, enforced by the compiler.
---
# Milestone 5 Phase 2b — split `zenoh:runtime/link` into three interfaces + two worlds

Status: landed. Executes
`docs/milestone-5-p1-link-wit-round-trip.md` §7 open question 2
("split WIT into link + link-memory") in response to the Phase 2a
retro's `create-pair` trap surprise. No upstream patch; submodule
pinned at 1.9.0 untouched.

---

## 1. What Phase 2b proves

Phase 2a's two components (memory, wasi-tcp) both targeted the same
merged `world link-component`, so each had to carry a stub for the
factory it did not support:

* Memory returned `link-error::other` from `connect(address)`.
* Wasi-tcp *trapped* on `create-pair()` because
  `create-pair: func() -> tuple<link, link>` has no error channel to
  return an unsupported-operation through (Phase 2a record §7,
  "Composition surprise").

Both anti-patterns are the same shape: a merged interface listing
factories from multiple transport families forces every impl to
acknowledge factories it doesn't support, and the best it can do is
fail loudly at call time. Phase 2b eliminates the class by splitting
along the natural fault line — the per-endpoint method set is a
shared surface; how to *mint* a link is a transport-family question.
Three interfaces + two worlds; a concrete component targets exactly
the world its transport can honestly implement, and both stubs are
gone. Wire behaviour is byte-identical: `link roundtrip OK`,
`wasi-tcp link roundtrip OK`, `clock roundtrip OK`,
`random roundtrip OK`. The wasi-tcp host and memory host each lost
one probe step (the stub-exercise branches) because the split
removed those calls from the exported surface — the deletions are
enforced by the compiler, not by discipline.

---

## 2. The chosen shape

Three interfaces in `zenoh:runtime@0.1.0`, split across three files
that share the package declaration (same sibling-file convention
`clock.wit` and `random.wit` already use).

**`interface link`** (`wit/zenoh-runtime.wit`) — the shared type
surface: `variant link-error`, `enum reliability`, `enum framing`,
and `resource link` with `mtu` / `local-address` / `remote-address`
/ `reliability` / `framing` / `read` / `write` / `close`. No factory
lives here. Every concrete link component exports this so downstream
consumers get one resource type across transports.

**`interface link-network`** (`wit/link-network.wit`) — address-dial
factory:

```wit
interface link-network {
    use link.{link, link-error};
    connect: func(address: string) -> result<link, link-error>;
}
```

**`interface link-memory`** (`wit/link-memory.wit`) — in-process
pair factory:

```wit
interface link-memory {
    use link.{link};
    create-pair: func() -> tuple<link, link>;
}
```

`tuple<link, link>` still has no error channel, but that's fine now:
an impl that can't support pair-mint does not export
`interface link-memory` at all, so the caller can't ask.

**Two worlds:**

```wit
world link-network-component { export link; export link-network; }
world link-memory-component  { export link; export link-memory;  }
```

Memory component targets `link-memory-component`; wasi-tcp targets
`link-network-component`. Neither declares both factories, so the
error moves from "call fails at runtime with a diagnostic" to "call
doesn't type-check" — the strongest fix WIT can offer.

---

## 3. Why `use link.{link, link-error}` is the right composition tool

wasm-tools 1.254 (WIT 0.2) supports `use <interface>.{<name>, ...};`
inside an `interface` body. That's exactly the primitive needed: it
lets a factory-only interface reference the shared type surface
without copying it, and it makes both interfaces name **the same**
resource in the canonical ABI. The alternative — declaring
`resource link` in both `link-network` and `link-memory` — would
produce two distinct, incompatible resource types; a link returned
from `link-network.connect` could not accept the methods declared on
`interface link.link`. `use` avoids that; the generated bindings
resolve both references to the same component-instance resource
table.

Verified end-to-end: `wasm-tools component wit` on the built
wasi-tcp component prints
`interface link-network { use link.{link, link-error}; ... }`, and
the memory component prints `use link.{link};`.

---

## 4. Three-interface design and the future ws-browser component

Plan-doc §6 Phase 2 lists a browser-ws component alongside wasi-tcp.
Phase 2b's split makes it mechanical: copy the wasi-tcp component
crate, swap `zenoh-wasm-link-wasi-tcp` → `zenoh-wasm-link-ws-browser`
in `[dependencies]`, rename the `use`/`impl` bodies. **Keep
`world = "link-network-component"`.** No WIT edit — the interface
already covers address-based dial, and `ws://…` / `wss://…` is a
valid impl-defined address in the opaque-string contract.

The payoff of the three-interface split is naming the transport
*family* (address-dial vs pair-mint), not the specific transport.
Any future transport that fits one family slots into the existing
world with zero WIT edits; a transport that fits neither adds one
new interface + world without disturbing the existing components.

---

## 5. wasmtime bindgen wrinkles

**World selection.** Before: both hosts passed `world:
"link-component"` and got a `LinkComponent` binding with a single
`zenoh_runtime_link()` accessor. After: `m5p1-host` passes
`world: "link-memory-component"` → `LinkMemoryComponent` with
`zenoh_runtime_link()` (per-endpoint methods) + `zenoh_runtime_
link_memory()` (`create-pair`). `m5p2a-wasi-tcp-host` mirrors with
`link-network-component` → `LinkNetworkComponent` +
`zenoh_runtime_link_network()`. cargo-component's WIT loader picks
whichever world the crate names in its `[package.metadata.
component.target]` block.

**Two `Guest` traits per component.** wit-bindgen 0.41 (bundled with
cargo-component 0.21) generates one `Guest` trait per exported
interface, so a two-interface world needs two `impl <iface>::Guest
for Component` blocks. Rust namespaces them by the generated module
path; both `lib.rs` files alias them (`Guest as LinkGuest`, `Guest
as LinkMemoryGuest` / `LinkNetworkGuest`) purely for readability.
`bindings::export!(Component with_types_in bindings)` discovers both
impls via module scan; no macro edit needed.

**Resource type lives only on `link`.** The `type Link = ...;`
associated-type binding lives on `LinkGuest` only. The factory
`Guest` impls carry only the factory function — a direct
consequence of `use link.{link}`: the factory interfaces borrow the
resource, they don't own it.

---

## 6. Deferred to Phase 3+

* `interface link-listener` (bind/accept) if a Phase-3 need to
  compose a wasi-tcp *server* surfaces. wasi-tcp today only dials.
* Phase 3's session component will `import link` (the shared type
  surface), not `import link-network` — it writes bytes over any
  link, doesn't need to know how it was minted.

---

## 7. Retro — surprises

**Trap-stub eliminated as expected.** The `panic!(...)` body in the
wasi-tcp component is gone; the memory component's
`connect(...) -> Err(LinkError::Other(...))` body is gone. Both
hosts' probe branches for those stubs are gone too. The delete
cascade is compiler-enforced — the generated bindings for each new
world have no accessor for the excluded factory.

**wasm-tools 1.254 `use interface.{a, b}` syntax works as
documented; no gotchas.** One momentary readability wart:
`use link.{link, link-error};` uses the *interface* name on the left
and the *type* name on the right, and both are spelled `link`. No
ambiguity (interfaces and types live in different namespaces) but a
reader has to parse the dot. Renaming would ripple through the
whole surface for no functional gain.

**ws-browser shape came out obvious, not decision-shaped.** The
open question at the start of Phase 2b was whether browser WebSocket
would need a third factory interface (`wss://…` vs `host:port`
address grammars). It doesn't — `link-network`'s contract is
"opaque impl-defined address string", and both grammars satisfy it.
So a future ws-browser component targets `world link-network-
component` unchanged. That's the strongest signal Phase 2b picked
the right fault line: a future transport in the same family costs
zero WIT edits.
