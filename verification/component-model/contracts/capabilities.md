# Capability authority contract

**Scope.** The invariant that a component's effective authority at
any point in time is bounded by the authority it was legitimately
granted, under grants + delegation + revocation + resource transfer.
Does **not** model the TegmentumIAM internals (ADR-0021 covers
those) — this contract models the *resulting authority transitions*.

**Observation envelope.** `contracts/observations.md` §6 defines the
capability-effect sub-alphabet this contract reasons over:
`CapabilityGrant`, `CapabilityDelegate`, `CapabilityRevoke`,
`CapabilityExercise`, `CapabilityTransfer`.

**Specification.** `tla/CapabilityAuthority.tla`.

**Manifest.** `manifests/capability-authority.yaml`.

## 1. The core invariant

For every component C at every time t:

```math
Authority(C, t) ⊆ Grant(C, t)
```

Where:
- `Authority(C, t)` is the set of (capability, operation) pairs the
  component is permitted to exercise.
- `Grant(C, t)` is the set reachable via legitimate grants and
  attenuating delegations from grants.

A component acquires authority by one of three routes:

1. **Direct grant.** Host policy grants `(capability, op-set)` at
   instantiation time or later. Grant is explicit.
2. **Delegation from another component.** Component A delegates
   some *subset* of its own grant to component B. Delegation is
   attenuating — B cannot receive authority A does not have.
3. **Resource-transfer attached authority.** When an owning handle
   is transferred, its attached capability-attenuation moves with
   it. The invariant that attenuation strictly bounds the recipient's
   authority holds under the ADR-0021 attenuation rule.

A component loses authority by:

4. **Revocation.** Host policy or granting component revokes some
   or all of a grant. The revocation path depends on whether the
   capability contract supports revocation at all (I3 below).

## 2. Transitions

| Model transition         | Observable                                      |
| ------------------------ | ----------------------------------------------- |
| `GrantAuthority`         | `CapabilityGrant(c, cap, ops)`                  |
| `DelegateAuthority`      | `CapabilityDelegate(from, to, cap, ops)`        |
| `RevokeAuthority`        | `CapabilityRevoke(c, cap, ops)`                 |
| `ExerciseAuthority`      | `CapabilityExercise(c, cap, op)`                |
| `TransferAuthority`      | `CapabilityTransfer(from, to, cap, attenuation)`|
| `AttemptUnauthorized`    | observable only as `Trap(Unauthorized)`         |

## 3. Invariants

**I1 — AuthorityIsBounded.** The core invariant above.
`authority[c] ⊆ grant[c]` at every state.

**I2 — DelegationIsAttenuating.** For every delegation step,
`delegated_ops ⊆ grant[from]`. A component cannot delegate authority
it does not have. This is the structural anti-amplification rule.

**I3 — RevocationHonored.** For capabilities whose contract declares
them revocable, `authority[c, cap] ⊆ current_grant[c, cap]` after
every revocation (i.e. no stale authority survives revocation). For
non-revocable capabilities, revocation has no effect — the state
machine refuses the `RevokeAuthority` transition at the operation
boundary.

**I4 — NoConfusedDeputy.** The capability-effect observation records
both the exercising component and the authority owner. The invariant
is: whenever `CapabilityExercise(c, cap, op)` is emitted, the
operation is permitted by `authority[c]` — not by `authority[y]` for
any other y. A component that holds authority cannot be duped into
exercising it on behalf of an unauthorized caller.

**I5 — TransferPreservesAttenuation.** For every
`TransferAuthority(from, to, cap, attenuation)` step, after the
transfer `authority[to, cap] ⊆ attenuation ∩ authority[from, cap]`.
Transfer narrows, never broadens.

## 4. Assumptions

1. **Finite universe.** Components, Capabilities, Operations are
   small finite sets. Three cfg tiers (small/medium/stress).
2. **Grants are explicit.** No implicit authority. The initial state
   has empty grants for every component; `GrantAuthority` is the
   only entry point.
3. **Delegation chains are bounded.** The model's `MaxDelegationDepth`
   constant bounds how long a chain of A→B→C→… delegations can
   grow. Infinite chains are not reachable because each step is a
   discrete transition and the model has a finite universe.
4. **Revocation is atomic.** `RevokeAuthority` revokes a specific
   `(c, cap, ops)` triple in one step. Real implementations may
   drain in-flight exercises; that drain is not modeled here.
5. **No reentrancy during exercise.** `ExerciseAuthority` is atomic;
   the authority check and the operation happen in one step.

## 5. Verification tiers

| Tier     | Components | Caps | Ops | Grants | MaxDelegDepth | Use                 |
| -------- | ---------- | ---- | --- | ------ | ------------- | ------------------- |
| `small`  | 2          | 2    | 2   | 2      | 1             | PR tier             |
| `medium` | 3          | 3    | 3   | 3      | 2             | CI standard         |
| `stress` | 4          | 3    | 3   | 4      | 3             | Nightly / release   |

## 6. Known limitations

- The model abstracts the IAM policy evaluator as an oracle: given
  a `(subject, capability, operation)` triple, it returns Permit /
  Deny. The real policy evaluator is in TegmentumIAM; its own
  internal correctness is out of scope for this contract.
- Rate-limited capabilities are not modeled. A capability that
  degrades over use is a different invariant (`uses_remaining >= 0`),
  outside the Authority ⊆ Grant frame.
- Capability-handle translation across cross-component calls rides
  on the resource-lifecycle contract. This contract assumes handle
  identity preservation; a defect in resource-lifecycle would
  propagate here.
