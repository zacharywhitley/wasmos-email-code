# identity-wasm

Umbrella-of-many workspace holding the WasmOS Identity & Authorization
Substrate. Opened 2026-09-28 as Slice B of the IAM consolidation arc.

See `../docs/iam-boundary.md` for the boundary decision that scopes
this umbrella (what is MECHANISM/CLIENT and lives here; what is
SERVER/AUTHORITY and stays in `~/git/tegmentum-iam/` or
`~/git/kanidm-wasm/`).

## Members (Slice B)

- `iam-types` — host-side Rust mirrors of the `wasmos:identity/types`
  WIT contract. Deliberately minimal in Slice B; later slices
  concretise it as consumers materialise.
- `wasmos-identity` — re-export crate. Adds the execution-scoped
  `identity()` accessor design §8 of the substrate design requires.
  Slice B ships the shape; storage backing is placeholder pending
  the HostCallContext seam from
  `runtime/api/wasmos-execution-model`.

## WIT package

`wit/*.wit` defines `package wasmos:identity@0.1.0`. Renamed from
`tegmentum:iam@0.1.0` per Slice A Q3 resolution. Slice B lifts
`types`, `provider`, `authentication`, `directory`, and a reduced
`worlds` file that only declares `minimal-provider` — later slices
extend it as they land their referenced interfaces.

## Later slices

- Slice C (credentials) — `wasmos:identity/credentials` interface,
  credential-provider trait, PKCS#11/TPM adapters
- Slice C.5 (crypto dedup) — Q7 scope expansion; kanidm-crypto-tegmentum
  de-coupling from `kanidm_lib_crypto`; single wasmos JWT/crypto crate
- Slice D (tokens + OIDC) — `wasmos:identity/tokens`,
  `wasmos:identity/keys`, OIDC discovery, JWT verify, token cache
- Slice E (authorization) — `wasmos:authorization/provider` (formerly
  `tegmentum:iam/fortunecookie`), authz-provider trait
- Slice F (workload identity) — component identities, TPM-backed
  attestation
- Slice G (cleanup) — retire duplication in tegmentum-iam; enforce
  the §31 dependency rule (`wasmos-*` never depends on
  `tegmentum-iam-*`) in workspace-verify

## Packaging convention

Same shape as `../tpm-wasm/` and `../pkcs11-wasm/`:
umbrella-of-many with its own `[workspace]` block. The wasmos root
`Cargo.toml` excludes this path from its top-level walk; build
members from within this workspace or via
`cargo <cmd> -p <member> --manifest-path identity-wasm/Cargo.toml`.
