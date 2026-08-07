# wasmos-capability-authority-openraft-store

OpenRaft-backed replicated `GrantStore` for
`wasmos-capability-authority` — closes ADR-0022 (Cross-node
capability replication).

## Status

**S1 scaffold — no functional behavior.** Every `GrantStore`
method returns `StoreError::Codec` with a message beginning
`"S1 stub: ..."`. The type + isolated-workspace shape are on
record; S2–S6 land actual Raft-gated behavior.

See `docs/adr/0022-cross-node-capability-replication.md`
§Rollout for the slice plan:

- **S1 (this landing):** scaffolding + trait shape.
- **S2:** mutation vocabulary (`GrantAuthorityMutation` enum,
  serializable error carrier).
- **S3:** Raft node + read-side reader over an inner
  `SqliteGrantStore`.
- **S4:** snapshot support (`snapshot_bytes` +
  `restore_from_snapshot` on the trait; state-machine wire).
- **S5:** production wiring (`openraft-wasm-storage-disk` log +
  `openraft-wasm-continuity-network-http` transport).
- **S6:** bootstrap integration (config-selected between
  `SqliteGrantStore` and `RaftGrantStore`).
- **S7:** migration helper from an existing `SqliteGrantStore`.
- **S8:** `check_linearizable` opt-in Rust surface.

## Why an isolated workspace from day 1

Same rationale as sibling `wasmos-chronos-openraft-store` /
`wasmos-chronos-admin-client` / `wasmos-chronos-girder-
dispatcher`: openraft (git dep) pulls a large graph
(openraft-macros, anyerror, derive_more, tokio-with-timers) that
would inflate every top-level `cargo check --workspace`.
Landing the isolation shape on S1 (before the openraft dep
lands in S3) means every subsequent slice is additive within
this crate — no top-level `Cargo.toml` churn.

## Wiring today

The scaffold's public API is stable across the S1→S6 rollout:

```rust
use std::sync::Arc;
use wasmos_capability_authority::GrantStore;
use wasmos_capability_authority_openraft_store::RaftGrantStore;

// S1: constructor takes no arguments. Every method returns
// StoreError::Codec("S1 stub ..."). Kept as a type-level
// stability commitment for downstream code that wants to start
// referencing `RaftGrantStore` today.
let store: Arc<dyn GrantStore> = Arc::new(RaftGrantStore::new());
```

S3's real constructor will take a `RaftConfig`; call sites
adapt on 0.x bump. Nothing produced today is production-usable.

## Testing

```
cargo test --manifest-path crates/wasmos-capability-authority-openraft-store/Cargo.toml
```

Three tests: every trait method returns the stable stub message,
`Send + Sync` compile-time assertion, and the stub message
carries an `ADR-0022` reference for operator greppability.

## Related

- **ADR-0022** — `docs/adr/0022-cross-node-capability-replication.md`
- **Chronos S6 reference implementation** —
  `crates/wasmos-chronos-openraft-store/` (same shape one layer
  up: `ChronosStore` → this crate's `GrantStore`).
- **ADR-0011** — `docs/adr/0011-capability-authority-procedures.md`
  §Consequences "Cross-node consistency" bullet (the gap ADR-0022
  closes).
