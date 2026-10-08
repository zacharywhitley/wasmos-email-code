# Canonical ABI contract

**Scope.** The lift/lower correctness, memory lifecycle, allocation
rules, and post-return cleanup implemented by
`wasm-cm/crates/wasmcm-canonical`. Covers four orthogonal axes
(design §7); this contract decomposes them per the roadmap §3.1 split.

**Observation envelope.** `contracts/observations.md`. Canonical ABI
operations emit `Call` + `Return` observations for every lift/lower,
`ResourceEffect` for handle translations, `HostEffect` for allocator
invocations, and `Trap` on invalid encodings.

## 1. The four axes

The design splits ABI verification along four orthogonal axes
rather than one monolithic model, because they require different
proof techniques:

| Axis               | Property                                              | Verification method              |
| ------------------ | ----------------------------------------------------- | -------------------------------- |
| Value preservation | `Lift(Lower(v)) ≡ v` modulo representation equivs   | Property-based (proptest + SMT)  |
| Memory safety      | Bounds + alignment + encoding                         | SMT + targeted fuzzing           |
| Lifecycle          | Temp allocations + borrows + post-return cleanup      | **TLA+ (this contract's model)** |
| Failure safety     | Trap + alloc-fail paths produce no unauthorized state | Fuzzing + negative fixtures      |

The TLA+ model in `tla/CanonicalAbiLifecycle.tla` covers the
lifecycle axis. The other three ride on property-based testing
(`abi_props` module in cm-verification) and SMT (Phase 3 Z3 backend).

## 2. Implementation surface

```text
wasm-cm/crates/wasmcm-canonical/
  flat.rs          — flat-ABI (scalars + lift/lower)
  mem.rs           — pointer-ABI (lists/strings/records/variants)
  resource.rs      — ResourceHandle + lift/lower for own<T> / borrow<T>
  value.rs         — the ComponentValue tagged union
  flatten.rs       — type-driven flattening to core-wasm types

Entry points:
  canon::lift_value   — abstract Lift
  canon::lower_value  — abstract Lower
  canon::realloc      — alloc hook (post-return cleanup contract)
```

The post-return cleanup discipline is: every pointer-shaped lower
that calls `realloc` records the allocation in a per-call ledger;
when the component's `post-return` export fires, every ledger entry
must be freed exactly once.

## 3. Lifecycle state

The TLA+ model tracks:

```text
Allocations   : finite set of allocation identities
Call          : current host-call frame
  state       : "entered" | "lowering" | "guest-running" | "lifting" | "post-return" | "returned"
  allocs      : set of Allocations active in this call
  deferred    : set of Allocations the guest asked post-return to free
```

Transitions:

| Transition             | Rust mapping                                     |
| ---------------------- | ------------------------------------------------ |
| `EnterCall`            | host enters the canon-lower frame                |
| `AllocDuringLower`     | `realloc(nullptr, 0, align, new_size)`           |
| `GuestExecute`         | wasm body runs                                   |
| `AllocDuringLift`      | allocation on return-path (e.g. list of bytes)   |
| `GuestReturn`          | guest's return instructions complete             |
| `PostReturnEnter`      | host invokes the `post-return` export            |
| `FreeAllocation`       | post-return calls `realloc(ptr, old, align, 0)`  |
| `ExitCall`             | post-return finishes; frame is destroyed         |
| `TrapDuringLower`      | invalid encoding during lower                    |
| `CleanupAfterTrap`     | host runs trap-induced cleanup                   |

## 4. Invariants

**I1 — AllocLedgerCompletness.** Every allocation made during a
call must be freed exactly once by `ExitCall`. Expressed via a
"freed" set and asserting `allocs = freed` at `ExitCall`.

**I2 — PostReturnOnlyFreesOwnedAllocs.** `FreeAllocation` can only
free an allocation this call ledger owns.

**I3 — NoLeakOnTrap.** A `TrapDuringLower` triggers `CleanupAfterTrap`
which must free every allocation already in the ledger.

**I4 — NoDoubleFree.** An allocation freed once cannot be freed again.

**I5 — LiftRequiresLowerFinished.** The `lifting` state is only
reachable from `guest-running` with a return value, not from
`lowering`.

## 5. Assumptions

1. Memory contents outside the ABI frame are opaque. The model does
   not track byte-level values; it tracks allocation identities and
   their lifecycle.
2. Reallocation (grow/shrink) is modeled as free + alloc. The real
   implementation collapses this to a single `realloc` call when
   the alignment and old-pointer are compatible; the model's
   observation envelope treats both forms as equivalent.
3. Nested calls are not modeled. Reentrant canon-lower within a
   single component-call frame opens with Phase 5 (async).

## 6. Known limitations

- Value-preservation (`Lift(Lower(v)) ≡ v`) is NOT in the TLA+ model.
  It is handled by `cm_verification::abi_props` property tests,
  which iterate representative value shapes against the real
  `wasmcm_canonical::canon::lift_value` and `lower_value`.
- Memory-safety invariants (alignment, bounds) are deferred to
  the Z3 encoding under `verification/component-model/smt/`.
  Phase 3.4 scaffolds the backend; actual SMT problems land as
  individual encoding wins.
