# ADR 0027 — Bootstrap `LinkerBuilder<HostState>` hook + `internal::*` as permanent low-level surface

- **Status:** Accepted (all four rollout steps landed 2026-08-20)
- **Date:** 2026-08-20
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0022-cm-linker-sharing.md` (the `LinkerBuilder<S>` trait this ADR wires through `bootstrap::init`),
  `docs/adr/ADR-0026-capability-translation.md` §Rollout F.5-F.6 (the scoped-registration + grants-threading path that composes with a caller-supplied builder),
  `src/internal.rs` §"Open question: reconcile the two positions" (the two-candidates block this ADR resolves),
  `src/bootstrap.rs` §"builder-path deprecation" (the fork-audit note this ADR closes),
  `src/lib.rs:1176-1268` (the deprecated `add_to_linker` / `add_all_to_linker` shims whose removal condition this ADR pins),
  `src/component_manager_boot.rs` (`RuntimeLinkerBuilder`, the reference impl the default path uses today)
- **Related memory:** `feedback_wasmos_foundational_correctness.md` — this is a wasmos-runtime API decision; fixing the deprecation posture on the consumer side is out of scope

## Context

Since ADR-0022 Slice C.2b, wasmos has had two disjoint boot paths:

**Path A — `bootstrap::init()` (top-level, spec §2-3 zero-arg).**
Returns a fully-wired `System`. Internally constructs a
`RuntimeLinkerBuilder` (a `LinkerBuilder<HostState>` impl) and hands it
to `ComponentManager::new_with_linker` so every subsequent
`wasmos.components.instantiate` builds a fresh `Linker<HostState>`
pre-populated with the full Layer-1 capability set (plus the ADR-0026
scoped and grants-threaded overloads). The embedder cannot influence
what gets registered on that linker — `RuntimeLinkerBuilder` is a
fixed struct with no extension seam.

**Path B — `add_to_linker` / `add_all_to_linker` + `HostState` + `caps::*`
(deprecated top-level shims; re-exported under `internal::*`).**
The embedder owns the `Linker<HostState>` and the `Store<HostState>`,
picks which `caps::*` invocations it wants, and drives instantiation
itself. This is what every custom-linker consumer uses today — 26
in-tree consumers under `tests/` and `examples/` per the
2026-08-18 fork audit, plus an unknown external population.

The `#[deprecated(since = "0.2.0")]` annotation on the Path B surface
signals "prefer Path A", but Path B has no supported replacement
route: `System` does not expose its underlying `Linker<HostState>`,
and even if it did, wasmtime pins `Linker<T>` and `Store<T>` to the
same `T` at construction — a linker returned after boot cannot be
re-typed. Custom-linker consumers therefore cannot migrate to
Path A. The reframe on 2026-08-15 (git `a7433fc`) removed the "2.0
removal" story from the `#[deprecated]` notes and pointed to
`wasmos_runtime::internal` §"Open question" for the two candidate
resolutions:

- **(a)** Grow `bootstrap::init()` an optional `LinkerBuilder<S>`
  hook so custom-linker consumers can boot through the supported
  API; then Path B can retire.
- **(b)** Un-deprecate `internal::*` as the permanent supported
  low-level surface; keep the crate-root `#[deprecated]` steers
  new callers to `init()`.

Framed as alternatives, the two look mutually exclusive. Working
through the details shows they are not — they address different
layers of the same surface, and the resolution is to adopt both.

### What each candidate actually resolves

(a) fixes the **entry-point** problem: today there is no way to boot
through `init()` and get a `Linker<HostState>` populated with anything
other than the built-in `RuntimeLinkerBuilder` output. Once `init()`
accepts a caller-supplied `Arc<dyn LinkerBuilder<HostState>>`,
consumers who need a custom cap set can implement their own builder
(patterned on `RuntimeLinkerBuilder`) and boot through the supported
API.

(b) fixes the **physical-home** problem: even under (a), a custom
builder's `add_to_linker` body still needs to reach for `caps::*`,
`HostState`, and (for advanced use) `HostData` / `GuestData`. Those
items are `HostState`-shaped primitives, not top-level embedder API —
they belong in a low-level module (`internal::*`) that stays supported
indefinitely, not in a deprecation queue.

The two candidates are complementary. (a) alone leaves
custom-builder authors reaching into `#[deprecated]` items to
populate their builder. (b) alone leaves them without a supported
`init()` path, so they must also skip `System` and drive the
component-manager wiring by hand. Both together give a clean picture:
`bootstrap::init()` is the only supported entry point; `internal::*`
is the permanent low-level toolbox a `LinkerBuilder` impl uses.

## Decision

**Adopt both candidates together.**

### (a) Grow `bootstrap` a `LinkerBuilder<HostState>` hook

Introduce `BootstrapOptions` and `init_with(options)`. `init()` becomes
`init_with(BootstrapOptions::default()).await`. `BootstrapOptions` is
`#[non_exhaustive]` and carries an optional
`Arc<dyn LinkerBuilder<HostState>>`; `None` means "use the default
`RuntimeLinkerBuilder`" (bit-for-bit today's behaviour).

```rust
// src/bootstrap.rs

use std::sync::Arc;
use wasmos_component_manager::LinkerBuilder;
#[allow(deprecated)]
use crate::HostState;

/// Configuration for [`init_with`]. `#[non_exhaustive]` so new
/// bootstrap knobs land without a source-breaking change. Construct
/// with [`BootstrapOptions::default`] and mutate the fields you care
/// about, or use the builder-chain helpers below.
#[non_exhaustive]
#[derive(Default)]
pub struct BootstrapOptions {
    /// Custom `LinkerBuilder<HostState>` the bootstrap uses in place
    /// of the built-in [`crate::component_manager_boot::RuntimeLinkerBuilder`].
    /// `None` = use the default (today's behaviour).
    pub linker_builder: Option<Arc<dyn LinkerBuilder<HostState>>>,
}

impl BootstrapOptions {
    /// Attach a custom linker builder. Chain-style helper for the
    /// common case; the field is `pub` for callers who prefer
    /// struct literal syntax.
    #[must_use]
    pub fn with_linker_builder(
        mut self,
        builder: Arc<dyn LinkerBuilder<HostState>>,
    ) -> Self {
        self.linker_builder = Some(builder);
        self
    }
}

/// Zero-argument entry — unchanged surface. Delegates to
/// [`init_with`] with the default options so the spec §2-3
/// zero-arg contract stays intact.
pub async fn init() -> Result<System, InitError> {
    init_with(BootstrapOptions::default()).await
}

/// Options-carrying entry. The one place a custom
/// `LinkerBuilder<HostState>` enters the boot sequence — internally
/// this is what `ComponentManager::new_with_linker` receives.
pub async fn init_with(options: BootstrapOptions) -> Result<System, InitError> {
    // ... existing body ...
    // At the CM-wiring step, replace:
    //     RuntimeLinkerBuilder::shared()
    // with:
    //     options.linker_builder.unwrap_or_else(RuntimeLinkerBuilder::shared)
}
```

Constraints and why:

- **`S` is pinned to `HostState`, not generic.** `System`'s fields
  (`SqlService`, `ComponentManager`, `RuntimeLaneDispatcher`, the
  ADR-0026 router) all reference `HostState` directly; making
  `System<S>` generic is a several-thousand-line refactor across
  every boot module. Consumers who need a genuinely different `S`
  use `internal::*` directly and drive `ComponentManager` by hand —
  that is Path B's permanent role after this ADR.
- **The hook is an optional `Arc<dyn LinkerBuilder<HostState>>`, not a
  concrete `RuntimeLinkerBuilder`.** Consumers can wrap the default
  (compose their own caps on top of the full Layer-1 set) or replace
  it entirely.
- **Options struct, not another parallel entry.** Grepping the current
  code shows two knobs likely to land soon — a `LaneDispatcher`
  override for lane routing tests, and an audit-sink override — so
  the shape that scales is the options struct, not
  `init_with_linker_builder(x)` + `init_with_linker_and_dispatcher(x, y)`
  + etc. The `#[non_exhaustive]` attribute keeps additive fields
  from being source-breaking.

### (b) Un-deprecate `internal::*` as the permanent low-level surface

Drop `#[deprecated]` on the `internal::*` re-exports. Keep the
`#[deprecated]` on the crate-root aliases (`crate::add_to_linker`,
`crate::HostState`, etc.) so the deprecation continues to steer new
callers toward `init_with`, but stop pretending the low-level items
themselves are on a removal path.

Rewrite the seven `#[deprecated] note = ...` strings on the crate-root
aliases to reflect the new posture:

```rust
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default() \
            .with_linker_builder(my_builder)) for custom-linker \
            embedding, or wasmos_runtime::internal::add_to_linker \
            for the permanent low-level API. The crate-root re-export \
            is retained as a steer to new callers; internal::* is the \
            supported low-level home."
)]
pub fn add_to_linker<T: Send + 'static>(...) { ... }
```

The `Removal conditional (not scheduled)` clause disappears: with (a)
providing a real migration path AND (b) confirming the low-level
items stay indefinitely under `internal::*`, there is no removal
question left to condition on.

Update `src/internal.rs` module docs: strike §"Open question", replace
with §"Design" pointing at this ADR. The re-exports lose their
`#[allow(deprecated)]` shell (the underlying items are still
`#[deprecated]` at the crate root; only the `internal::` route is the
supported one).

### What the seven Path-B items look like after this ADR

| Item | Crate-root state | `internal::` state | Notes |
| --- | --- | --- | --- |
| `add_to_linker` | `#[deprecated]` (steer) | permanent supported | Consumers should call from inside a custom `LinkerBuilder::add_to_linker` or from `internal::` |
| `add_all_to_linker` | `#[deprecated]` (steer) | permanent supported | Same as above |
| `HostState` | `#[deprecated]` (steer) | permanent supported | Every `LinkerBuilder<HostState>` impl names this type; retiring it is not on the table |
| `GuestStoreState` | `#[deprecated]` (steer) | permanent supported | Referenced by the store-state field the builder populates |
| `HostData` | `#[deprecated]` (steer) | permanent supported | bindgen-generated resource-table wrapper; advanced use only |
| `GuestData` | `#[deprecated]` (steer) | permanent supported | Same as `HostData` |
| `caps` | `#[deprecated]` (steer) | permanent supported | Custom builders call `caps::*` inside their `add_to_linker` body |

## Rollout

The rollout is small enough to land in one branch, but breaking out
the steps makes reviewing easier and lets the fork audit's 26
consumers move over a few at a time.

**Step 1 — `BootstrapOptions` + `init_with` (additive).**
Land `bootstrap::BootstrapOptions` and `bootstrap::init_with`. Keep
`init()` verbatim, now defined as `init_with(BootstrapOptions::default())`.
No consumer changes required. Add a unit test that a custom
`LinkerBuilder<HostState>` handed to `init_with` reaches the CM's
`new_with_linker` — the observable proof is the `System` boots and
subsequent `wasmos.components.instantiate` produces a linker whose
extra caps registered.

**Step 2 — Un-deprecate `internal::*`; rewrite the seven notes.**
Remove `#[deprecated]` from the `internal::*` re-exports; rewrite the
seven crate-root `#[deprecated] note = "..."` strings to the shape
above. Update `src/internal.rs` module docs to strike §"Open question"
and cite this ADR. Update `src/bootstrap.rs` §"builder-path
deprecation" module doc to point at `init_with` as the resolved
answer. No behavioural change; docs + attributes only.

**Step 3 — Migrate in-tree consumers.**
For each of the 26 consumers under `tests/` and `examples/`, decide:
- If they legitimately need a hand-driven `Store<HostState>` (workflow
  tests, dispatcher tests) — leave them on `internal::*`; the
  un-deprecation makes this a clean import instead of an
  `#[allow(deprecated)]`. These consumers stay on the low-level API
  permanently.
- If they just wanted "wasmos booted with the default cap set" —
  migrate to `init_with(BootstrapOptions::default())` or plain
  `init()` and let `System` drive.
Do this in commit-per-consumer batches so a bisect can pin a
regression to a single migration.

**Step 4 — Physical relocation (landed 2026-08-20; turned out to be
required for the ADR promise, not optional).**

**Discovery during Step 3:** `pub use crate::X` where `X` is
`#[deprecated]` propagates the deprecation through the alias — rustc
reports the ORIGINAL name in warnings and follows re-exports
transparently. Stripping `#![allow(deprecated)]` from a caller of
`use wasmos_runtime::internal::HostState;` still produced 6+
deprecation warnings pointing at `wasmos_runtime::HostState`.

Only inverting the ownership — definition in `internal.rs`, alias at
crate root — makes `internal::*` imports warning-free.  So Step 4 was
promoted from optional to required and landed in four sub-commits:

- **Step 4a** — `HostData`, `GuestData` (small marker structs).
  Pattern-proof commit; empirically verified that consumers via
  `internal::HostData` become warning-free while other items remain
  deprecated.
- **Step 4b** — `add_to_linker`, `add_all_to_linker` (top-level fns
  calling `caps::*`).  Same shape as 4a.
- **Step 4c** — `caps` module (493 lines).  Mechanical `super::` →
  `crate::` fixup on interior call sites; the `#![allow(deprecated)]`
  at the top of `internal.rs` silences references to still-deprecated
  crate-root items the caps bodies reach for.
- **Step 4d** — `HostState` + `GuestStoreState` (heaviest — 121 +
  32-line structs with 183 + 30-line inherent impls, plus 62 + 14
  trait impls that stay in `lib.rs`).  Six previously-private HostState
  fields (`table`, `linker_table`, `gc_table`, `stores`, `wasi`,
  `wasi_table`) + four GuestStoreState fields promoted to
  `pub(crate)` so trait impls in a different module can still access
  them.  Bindgen! resolves `HostState` via the crate-root `pub use`
  re-export (silenced by `#![allow(deprecated)]` at the top of
  `lib.rs`).

Result: every one of the seven items has its real definition in
`internal.rs`.  Crate-root aliases stay as `#[deprecated] pub use`
migration steers; they can be removed entirely in a future major
bump if anyone still cares.  Nothing in `internal::*` triggers a
deprecation warning for callers.

## Rejected alternatives

**Make `bootstrap::init` accept `LinkerBuilder<S>` generic over `S`.**
Every `System` field is `HostState`-typed. Threading a fresh `S`
through `SqlService`, `ComponentManager`, `RuntimeLaneDispatcher`,
`WasmosCapabilityRouter`, and every boot module below them is a
several-thousand-line refactor for a use case (`S ≠ HostState`) that
zero known consumers ask for. If a real consumer surfaces, they
already have `internal::*` — they can build the whole pipeline by
hand with their own `S`. This ADR's cost-benefit puts the generic
path on the "only when a real consumer needs it" list.

**Add `init_with_linker_builder(x)` as the entry, no options struct.**
Immediate hook count is 1, but 2 more are visible (`LaneDispatcher`
override, audit-sink override); on a `init_with_linker_and_dispatcher(x, y)`
trajectory the surface bloats within a release. `BootstrapOptions`
absorbs the second and third knob without a new entry point. The
`#[non_exhaustive]` attribute plus `Default` implementation costs one
extra line at every call site vs. the flat function — worth it.

**Expose `System::linker_mut() -> &mut Linker<HostState>`.**
Wasmtime consumes the linker at instantiate time; there is no persistent
linker on `System` to hand out. The CM builds a fresh `Linker<HostState>`
per `instantiate` call via `LinkerBuilder::add_to_linker`. The seam
was already `LinkerBuilder<S>` by ADR-0022's design; growing a
`linker_mut()` accessor would put the wasmos-runtime side into an
inconsistent state where the CM's fresh-linker-per-call invariant
breaks. Custom caps go through the builder.

**Physically move the definitions in step 2, not step 4.** The
`internal.rs` module doc already argues against this: `wasmos-runtime`'s
`lib.rs` is ~5000 lines of intricately-interoperating bindgen! + Host
impls; moving the definitions is churn several times larger than the
deprecation signal itself. The re-export pattern already carries the
architectural intent. Step 4 fires only if migration counts make the
crate-root aliases look truly vestigial.

## Consequences

**Positive.**
- Custom-linker consumers get a supported migration path
  (`init_with(...).with_linker_builder(...)`) with no `#[allow(deprecated)]`
  in sight.
- The deprecation posture on Path B stops being conditional. Removal
  of `internal::*` is now off the table — the story is stable and
  predictable.
- Downstream ADRs (0022, 0026) already speak `LinkerBuilder<HostState>`;
  this ADR makes it the primary embedder-facing knob rather than an
  internals-only trait.

**Negative.**
- `BootstrapOptions` is another concept in the boot vocabulary. Kept
  minimal (`#[non_exhaustive]`, one field to start) to hold cost down.
- Un-deprecating `internal::*` gives up any future "remove
  `HostState` and shape everything around a narrower type" refactor
  without another ADR to reverse this one. Acceptable trade — that
  refactor has never been on any concrete roadmap.
- Consumers who read only the `#[deprecated]` note (not the module
  doc) may miss that `internal::*` is now the supported low-level home.
  The rewritten note explicitly names both routes to mitigate.

**Neutral.**
- `RuntimeLinkerBuilder` stays the default. Consumers who want to
  extend rather than replace the built-in cap set can wrap it in
  their own `LinkerBuilder<HostState>` impl that calls
  `RuntimeLinkerBuilder::new().add_to_linker(linker)?` first, then
  layers more registrations on top.
