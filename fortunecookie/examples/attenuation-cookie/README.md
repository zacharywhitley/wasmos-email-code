# attenuation-cookie

End-to-end demo of the [`AttenuationBroker`](../../runtime/crates/fc-broker-attenuation)
from FC-0007. A parent cookie declares a grant surface
(`wasi:filesystem/types@0.2.6` over `/allowed` with ops
`[read, stat, list]`) and the broker mints an attenuated child cookie
narrowed to `/allowed/subdir` and ops `[read]`. Both signers use fixed
Ed25519 seeds, so every byte in the transcript is deterministic across
runs.

## Run

```
cargo run --manifest-path examples/attenuation-cookie/Cargo.toml
```

## What the demo does

1. **Build parent grant surface** — construct a
   `fc_broker_attenuation::GrantSpec` describing the parent's granted
   interface, resource, operations, constraints, and expiry.
2. **Issue and sign the parent cookie** — the grant is encoded into
   the manifest's metadata under `fc.attenuation.grant`. The
   `fc_issuer::issue` pipeline signs it with a fixed Ed25519 key.
3. **Construct the broker** — an `AttenuationBroker` wrapping a
   `Verifier` for the parent (with a `MemoryParentSource` holding the
   parent envelope) and a fresh `Signer` for the child.
4. **Attenuate** — request a narrower child with additional constraints
   `[root = /allowed/subdir, operations = [read]]` and
   `scope_hint = same-host`. The broker verifies the parent, enforces
   FC-0011 monotone attenuation, and signs the child.
5. **Verify the child end-to-end** — a fresh `Verifier` trusting both
   signers and holding the parent envelope in a `MemoryParentSource`
   accepts the child; `delegation_depth == 1` and `delegation_chain`
   names the parent.
6. **Recover the narrowed grant surface** — the child's manifest
   metadata carries the narrowed `GrantSpec` and the scope hint the
   caller requested.
7. **Reject a widening operations request** — `[read, write]` on a
   parent that grants only `[read, stat, list]` yields
   `AttenuationError::NonMonotone`.
8. **Reject a widening root request** — `/other` on a parent rooted at
   `/allowed` yields
   `AttenuationError::NonMonotoneConstraint(NarrowingError::RootEscape { .. })`.
   The wrapped `NarrowingError` implements `Display`, so callers that
   stringify the error still see the same operator-legible message.

The reject paths are the load-bearing invariants: the broker MUST NOT
sign a child that grants more than the parent.
