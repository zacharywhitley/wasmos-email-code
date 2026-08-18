# wasmosctl

Operator control-plane CLI for wasmos. The first subcommand set is
`wasmosctl audit ...`, which drives the `wasmos:secure-log@0.1.0`
control interface (ADR-0020) against a caller-supplied
`wasmos-secure-log-admin` `.wasm` component.

## When to use this crate

Operators reading, verifying, or administering the sealed audit
substrate. Two paths for that already exist —
`docs/design/wasmos-audit-ops.md` §6 documents both — and this CLI is
the *preferred* one once the provider component is available:

1. **`wasmosctl audit ...` (this crate).** Loads a composed
   `wasmos-secure-log-admin.wasm` and calls into the ADR-0020
   control-plane interface with typed arguments and results. Decodes
   the CBOR envelope; prints hashes in hex; distinct exit code (3)
   for `AuditError::IntegrityViolation` so batch scripts can branch
   on "chain broke" vs generic error.
2. **Direct SQL / secure-log Rust API (fallback).** Documented in
   the audit-ops runbook §6b + §6c for the window before the
   provider component ships, and as a rescue path when the provider
   is otherwise unavailable.

Application components do NOT use this crate. They emit audit events
via `wasmos:audit@0.1.0/audit.append` (ADR-0016), which is a
write-only, schema-constrained surface. Holding the
`wasmos:secure-log/control` capability is operator-only per the WIT
file header — see ADR-0020 §Load-bearing invariants #5.

## Bindgen shape: wasmtime host-side, not `wit-bindgen` guest

Same layering as `crates/wasmos-chronos-admin-client/`:
`wit-bindgen::generate!` produces GUEST bindings; this crate uses
`wasmtime::component::bindgen!` to load a `.wasm` component and
CALL INTO its exports from Rust. The bindgen root is
`wit/wasmosctl-audit-world/world.wit` — a local package aggregating
the exports of the upstream `wasmos:secure-log/admin-provider` world,
assuming a pre-composed input (all `secure-log:log/*` imports already
satisfied inside the loaded `.wasm`).

## Prerequisite: a real wasmos-secure-log-admin `.wasm` component

The `wasmos-secure-log-admin.wasm` component that satisfies
`world admin-provider` does not yet exist in this workspace. Until
it lands, every subcommand exits with `AuditError::ProviderMissing`
(exit code 2) and a pointer to ADR-0020. This crate ships the
bindgen expansion + typed wrappers so the CLI shape is committed and
reviewed, and every future caller (control-plane services,
integration test harnesses, additional operator tools) targets the
same public surface once the provider component ships.

## Subcommands

```sh
wasmosctl audit list-streams [--tenant=X]
wasmosctl audit head              --tenant=X --stream=Y
wasmosctl audit tail              --tenant=X --stream=Y [--count=N]
wasmosctl audit read              --tenant=X --stream=Y --seqno=N
wasmosctl audit verify            --tenant=X --stream=Y --from=A --to=B
wasmosctl audit close-segment     --tenant=X --stream=Y
wasmosctl audit list-segments     --tenant=X --stream=Y
wasmosctl audit create-stream <name> --tenant=X --tier=<public|protected|highly-restricted> [--description=...]
wasmosctl audit deprecate-stream  --tenant=X --stream=Y
wasmosctl audit verify-segment-signature  --segment-id=N
wasmosctl audit verify-checkpoint-chain   --tenant=X --stream=Y
```

Global flags (any `audit` subcommand):

| Flag | Env override | Meaning |
| ---- | ------------ | ------- |
| `--provider <path.wasm>` | `WASMOS_SECURE_LOG_ADMIN` | Fully-composed `wasmos-secure-log-admin.wasm`. Required. |
| `--store-config <str>`   | `WASMOS_SECURE_LOG_CONFIG`| Secure-log store locator (typically the SQLite path). Passed verbatim to `control.open(config)`. |

`--store-config` is applied implicitly before each subcommand so
operators don't need to construct the ADR-0020 "MUST be called once
before any other operation" ordering by hand.

Exit codes:

| Code | Meaning |
| ---- | ------- |
| 0    | success |
| 1    | generic operator error (bad arguments, wrong stream, etc.) |
| 2    | provider component missing / unreadable — see ADR-0020 §Consequences |
| 3    | `AuditError::IntegrityViolation` — chain hash / inclusion proof / checkpoint signature failed to verify. **Evidence of tampering or bit-rot. MUST NOT be swallowed.** |

The `AuditError` taxonomy is populated by the provider component from
`wasmos:secure-log/types.control-error` — a wit variant. The upstream
substrate now surfaces its own `secure-log:log/types.log-error`
variant (ADR-0020 §Vendored substrate), so the provider's
`LogError → ControlError` bridge is a direct variant-match: no
substring parsing on bare-string diagnostics between the two layers.

## Build

```sh
cargo check --manifest-path crates/wasmosctl/Cargo.toml
cargo test  --manifest-path crates/wasmosctl/Cargo.toml
```

The crate has its own `[workspace]` root (see `Cargo.toml`), so it is
EXCLUDED from the top-level `cargo build --workspace` walk. Same
isolation rationale as `crates/wasmos-chronos-admin-client/`.

## Example

```sh
# Inventory streams under acme-prod.
wasmosctl audit \
  --provider /opt/wasmos/wasmos-secure-log-admin.wasm \
  --store-config /var/lib/wasmos/audit.sqlite3 \
  list-streams --tenant=acme-prod

# Verify the last 1000 entries of the chronos stream.
wasmosctl audit verify \
  --provider /opt/wasmos/wasmos-secure-log-admin.wasm \
  --store-config /var/lib/wasmos/audit.sqlite3 \
  --tenant=acme-prod \
  --stream=audit:wasmos.chronos \
  --from=1 --to=1000

# Read one entry pretty-printed.
wasmosctl audit read \
  --provider /opt/wasmos/wasmos-secure-log-admin.wasm \
  --store-config /var/lib/wasmos/audit.sqlite3 \
  --tenant=acme-prod \
  --stream=audit:wasmos.chronos \
  --seqno=1234
```

## Related

- `wit/deps/wasmos-secure-log/control.wit` — the ADR-0020 WIT
  contract this crate binds to (vendored under
  `wit/wasmosctl-audit-world/deps/` here).
- `docs/adr/ADR-0020-wasmos-secure-log-control-plane.md` — the
  WIT-stabilization ADR this crate is the reference consumer for.
- `docs/adr/ADR-0016-wasmos-audit-v1.md` — the sibling ADR pinning the
  write path (`wasmos:audit@0.1.0`); the WIT header enforces the
  strict split between the two capabilities.
- `docs/design/wasmos-audit-ops.md` — the operator runbook; §6
  documents the read-path preference for this CLI and the fallbacks.
- `docs/design/enforce-migration.md` — §4 Step 2 uses this CLI to
  inventory shadow-denied audit events.
- `crates/wasmos-chronos-admin-client/` — the sibling host-side
  bindgen precedent this crate mirrors.
- `crates/wasmos-audit-provider/` — the guest-side sibling for the
  ADR-0016 write path; that crate SATISFIES a WIT world, this one
  CONSUMES one.
