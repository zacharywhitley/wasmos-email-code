# Resource lifecycle contract

**Scope.** The resource-ownership state machine implemented by
`wasm-cm/crates/wasmcm-resources` and the runtime layer that pairs
each `ResourceTable` with a component instance. Covers owning handles,
borrow leases, transfer across component instances, destruction, and
generational stale-handle protection. Does **not** cover the canonical
ABI itself, destructor dispatch into guest code (one layer up in the
runtime), or cross-type resource aliasing (not yet in production).

**Observation envelope.** `contracts/observations.md`. In particular,
§3 defines when table operations emit a `ResourceEffect` and when they
are internal.

**Specification.** `tla/ResourceLifecycle.tla`.

**Manifest.** `manifests/resource-lifecycle.yaml`.

## 1. Implementation surface

The Rust implementation this contract specifies is:

```text
wasm-cm/crates/wasmcm-resources/src/lib.rs
  ResourceTable::new(rep, owner)
  ResourceTable::new_own(rep_value)         -> ResourceHandle
  ResourceTable::drop_own(h)                -> rep_value
  ResourceTable::drop_own_by(h, caller)     -> rep_value, owner-checked
  ResourceTable::rep(h)                     -> rep_value, read-only
  ResourceTable::entry_mut(h)               -> &mut ResourceEntry
  ResourceTable::owning_instance_of(h)      -> InstanceOwner
  ResourceTable::begin_lend(h, caller)      -> rep_value, owner-checked
  ResourceTable::end_lend(h)                -> ()
```

Each `ResourceTable` is `(instance_owner, rep_type)`-scoped. A
multi-component world holds a map `InstanceOwner → ResourceTable`
per resource type. Cross-component transfer in the model moves an
entry between two tables; the production path for that is one layer
up (the runtime's cross-component call machinery) and will be
exercised through the replay adapter once the runtime seam is wired.

The handle layout is 16-bit generation in the high bits, 16-bit slot
in the low bits. `MAX_SLOTS = 65_536`, bounded by the slot ordinal.
Generation wrap is 2^16 recycles of the same slot — see §5 for the
assumption this introduces.

## 2. Abstract state

The TLA+ model represents state as:

```text
Resources :  finite set of logical resource identities
Handles   :  finite set of handle identities
Instances :  finite set of component instances
Scopes    :  finite set of borrow scopes (nestable)

live       : Resources → BOOL
owner      : Resources → Instances ∪ {None}
handles    : Resources → SUBSET Handles
handleKind : Handles → {owned, borrowed}
handleOf   : Handles → Resources
holder     : Handles → Instances
valid      : Handles → BOOL
scope      : Handles → Scopes ∪ {None}       \* only for borrowed handles
active     : Scopes → BOOL
lendCount  : Handles → Nat                    \* only for owned handles
```

**Abstraction mapping to Rust.** A model `Resource` is a logical
identity across its whole lifetime; it may pass through several
`(table, slot, generation)` triples via transfer. A model `Handle`
corresponds to one specific `ResourceHandle` value with its generation
baked in. `holder[h]` is the `InstanceOwner` of the table from which
the handle was minted. `lendCount[h]` corresponds to
`ResourceEntry::num_lends` on the owning handle.

## 3. Transitions

| Model operation       | Rust mapping                                            | Trap kinds                                   |
| --------------------- | ------------------------------------------------------- | -------------------------------------------- |
| `CreateResource`      | `new ResourceTable` + `new_own(rep)`                    | `TableFull`                                  |
| `TransferOwnership`   | `drop_own_by(h, from)` + `new_own` into recipient table | `WrongOwner`, `OutstandingBorrows`, `StaleHandle` |
| `BorrowResource`      | `begin_lend(h, caller)`                                 | `WrongOwner`, `StaleHandle`                  |
| `ReleaseBorrow`       | `end_lend(h)`                                           | `BorrowUnderflow`, `StaleHandle`             |
| `DropOwnedHandle`     | `drop_own_by(h, caller)`                                | `WrongOwner`, `OutstandingBorrows`, `StaleHandle` |
| `UseResource(read)`   | `rep(h)`                                                | `StaleHandle`, `SlotOutOfBounds`             |
| `UseResource(write)`  | `entry_mut(h)` for state mutations                      | `StaleHandle`, `SlotOutOfBounds`             |
| `ReuseHandleSlot`     | internal: free-list pop in `new_own`                    | — (not externally invoked)                   |

Not modeled in this iteration:

- Destructor dispatch via guest `(dtor $f)`. Observable per
  `contracts/observations.md` §5, but the destructor-callback shape
  lives in the runtime crate; this contract will extend when that
  seam gets a replay hook.
- Cross-type aliasing / resource polymorphism.
- Reentrant host callbacks during destruction.

## 4. Invariants

Six core invariants, declared as TLA+ `INVARIANT` directives in
`tla/ResourceLifecycle.cfg`. Each has a counterpart test in the
mutation-test suite that proves TLC detects the violation when the
model is deliberately broken.

**I1 — UniqueOwnership.** For every live owned resource there is
exactly one valid owning handle whose `holder` is the resource's
`owner`.

```tla
UniqueOwnership ==
  \A r \in Resources :
    live[r] =>
      Cardinality({ h \in Handles :
        valid[h] /\ handleKind[h] = "owned"
                 /\ handleOf[h] = r }) = 1
```

**I2 — NoUseAfterDrop.** Every valid handle refers to a live
resource.

```tla
NoUseAfterDrop ==
  \A h \in Handles :
    valid[h] => live[handleOf[h]]
```

**I3 — BorrowLifetime.** Every valid borrowed handle sits inside an
active scope whose owning resource is still live.

```tla
BorrowLifetime ==
  \A h \in Handles :
    (valid[h] /\ handleKind[h] = "borrowed") =>
      /\ scope[h] # None
      /\ active[scope[h]]
      /\ live[handleOf[h]]
```

**I4 — TransferInvalidation.** After `TransferOwnership(r, from, to)`,
no handle minted in `from`'s table for `r` remains valid.

**I5 — NoDoubleDrop.** A resource transitions from `live=TRUE` to
`live=FALSE` at most once per lifecycle instance. Reused slot/generation
pairs for a *fresh* resource identity do not count.

**I6 — FailureAtomicity.** A `TransferOwnership` or `DropOwnedHandle`
that returns an error leaves `(live, owner, valid, lendCount)`
unchanged from the pre-call state.

## 5. Assumptions

Each must appear in the manifest's `assumptions:` block and in the
reports produced by any verification run.

1. **Finite universe.** `Resources`, `Handles`, `Instances`, `Scopes`
   are small finite sets at model-check time. The bounds are the
   `small`/`medium`/`stress` cfg sizes. Verification results do not
   generalize past the stress bound without a separate implementation
   refinement argument.
2. **Bounded generation.** The 16-bit generation counter is assumed to
   not wrap during a verification run. Wrap would require 65_536
   recycles of the same slot while a caller retains a stale handle.
   The model assumes `generation ∈ [0, 65_535)` and does not explore
   wrap collisions. Breaking this assumption in production would
   require widening `ResourceHandle` to 64 bits.
3. **One table per `(instance, rep_type)`.** The model uses one
   abstract table per owner. Multi-resource-type scenarios are
   checked by running independent model instances per resource type.
4. **No destructor side effects.** Destruction in this model is a
   pure state transition from `live=TRUE` to `live=FALSE` with the
   slot reclaimed. Destructor-callback side effects enter the model
   when the runtime adapter grows that seam.
5. **Owner authority monotonicity.** An instance's `InstanceOwner`
   value is stable across the modeled scope. Reconfiguration /
   restart is out of scope.

## 6. Verification tiers

Three cfg sizes, each a separate TLC run:

| Tier     | Resources | Handles | Instances | Scopes | Intended use                     |
| -------- | --------- | ------- | --------- | ------ | -------------------------------- |
| `small`  | 2         | 3       | 2         | 2      | PR verification, < 60 s          |
| `medium` | 3         | 5       | 3         | 3      | CI standard, < 10 min            |
| `stress` | 4         | 7       | 4         | 4      | Nightly / release, < 60 min      |

A larger tier is not strictly more informative — symmetry reduction
and partial-order reduction make smaller tiers cover most unique
behavior. Tiers exist for defense in depth, not scope expansion.

## 7. Known limitations

- The model does **not** verify that `rep` values round-trip through
  core-WASM `i32`/`i64`. That is the Canonical ABI contract's job.
- The model does **not** verify dtor dispatch semantics. See §3.
- Cross-table transfer is modeled as a single atomic move. The
  production path is two operations (`drop_own_by` + recipient
  `new_own`) and the atomicity assumption is enforced by the runtime
  wrapping both in a single host-call frame. If that wrapping ever
  loosens, this contract must be revisited.
- `lendCount` overflow is not modeled. The Rust implementation uses
  `saturating_add`; the model treats `lendCount` as unbounded `Nat`.
  The gap is acceptable at verification time because real counts
  cannot approach `u32::MAX` without pathological behavior.
