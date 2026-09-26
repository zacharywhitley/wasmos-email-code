# pkcs11-wasm consolidation into wasmos

**Status:** LANDED 2026-09-25. Subtree at `wasmos/pkcs11-wasm/`.
No vendor submodules (every source repo's build tree comes across
directly; there is no upstream C/C++ vendor tree of the
libtpms-wasm shape).

**Source repos** (all under `~/git/`, `main` branch, kept as
sibling checkouts post-import for historical reference):
`pkcs11-wit` (6cddb09), `pkcs11-wasm-host` (509376b),
`pkcs11-bridge` (e08b1ec), `pkcs11-gateway-adapter` (789929a),
`pkcs11-store-adapter` (07f3fce), `pkcs11-webauthn-adapter`
(4fc114a), `pkcs11-webcrypto-adapter` (93669dd), `pkcs11-x509`
(3bd8c4f). The in-tree subtrees are authoritative.

**Target:** `wasmos/pkcs11-wasm/` — one nested workspace bundling
all eight sources under sub-prefixes.

## What is pkcs11-wasm?

The PKCS#11 substrate for wasmos, organized as a WIT contract
plus a native host + a set of Layer-4 cdylib adapter components:

- **`pkcs11-wit`** — the WIT-only contract package. Nine
  sub-packages (`pkcs11-{buffer,constants,core,crypto,object,
  registry,session,token,util}`, each holding one `.wit`) plus
  `worlds/pkcs11.wit` and a `guest-smoke/` world. Every host and
  adapter below consumes some subset of these interfaces.
- **`pkcs11-wasm-host`** — two sub-projects with independent
  build stories:
    - `host-adapter/` — native binary (`wasmtime 46.0.1` + `libloading`)
      that hosts the `pkcs11:host/pkcs11` world.
    - `guest-smoke/` — cdylib wasm guest exercising the smoke world.
- **`pkcs11-bridge`** — Layer-4 cdylib. `wit-bindgen 0.44`.
  Includes `harness/` with its own `[workspace]` for a native
  wasmtime end-to-end driver.
- **`pkcs11-gateway-adapter`** — Layer-4 cdylib, tunnels PKCS#11
  calls through a wasi-polyfill ws-gateway. Has its own
  `harness/[workspace]` like `pkcs11-bridge`.
- **`pkcs11-store-adapter`** — Layer-2 OSSL_OP_STORE backend
  (Layer-4 cdylib). Maps `pkcs11:` URIs (RFC 7512) to
  `C_FindObjects` walks.
- **`pkcs11-webauthn-adapter`** — Layer-4 cdylib, backs the
  PKCS#11 find/sign/register subset with WebAuthn via a
  `navigator.credentials.*` bridge.
- **`pkcs11-webcrypto-adapter`** — Layer-4 cdylib, backs
  find/sign/verify/encrypt/decrypt/generate/import with
  SubtleCrypto + IndexedDB.
- **`pkcs11-x509`** — own `[workspace]` with `x509-path`
  (pure-Rust, portable X.509 chain-to-anchor validation) as
  member and `x509-path-component` (cdylib wasm) as an excluded
  member built separately.

## Why one umbrella instead of eight nested workspaces

Same rationale as `tpm-wasm/`:

1. `pkcs11-wasm-host` embeds `pkcs11-wit` as a git submodule.
   Bundling the two under one umbrella collapses that submodule
   pointer to a sibling reference (`../../pkcs11-wit/*.wit` from
   the sub-project bindgen calls) instead of leaving an orphaned
   pointer at the wasmos root.
2. The eight repos have no cross-repo cargo path deps in either
   direction. WIT deps are duplicated across each adapter's
   `wit/deps/pkcs11-*/` subtree (the `project_wit_dedup_candidates`
   memory records that cross-workspace WIT dedup was consciously
   left alone), so bundling adds no new dep coupling.
3. The eight repos share subject matter (all are pieces of the
   PKCS#11 substrate); an operator looking for "the PKCS#11 stuff"
   finds it in one directory.

Departure from precedent documented at the wasmos root
Cargo.toml exclude entry and here.

## Consolidation shape

- **Eight full-history subtree adds**, all executed 2026-09-25
  from the wasmos root:
  ```sh
  for r in pkcs11-wit pkcs11-wasm-host pkcs11-bridge \
           pkcs11-gateway-adapter pkcs11-store-adapter \
           pkcs11-webauthn-adapter pkcs11-webcrypto-adapter \
           pkcs11-x509; do
      git subtree add --prefix=pkcs11-wasm/$r ../$r main
  done
  ```
  Every commit in each source repo's history is now reachable
  through wasmos's log.

- **No vendor submodules.** None of the eight repos brings its
  own upstream C/C++ source tree (unlike `libtpms-wasm` in the
  tpm-wasm sibling). The `nested-native-vendor-pattern` doc's
  storage rules simply don't apply here.

## Wiring commit

`pkcs11-wasm-host` was the only imported tree with a nested
submodule pointer:

- `pkcs11-wasm/pkcs11-wasm-host/.gitmodules` (nested — never
  reached wasmos's own submodule config) removed.
- `pkcs11-wasm/pkcs11-wasm-host/wit` orphan gitlink removed.
- WIT-path redirects for host-adapter and guest-smoke:

| File | Before | After |
|---|---|---|
| `pkcs11-wasm-host/host-adapter/src/lib.rs` | `path: [ "../wit/pkcs11-*/*.wit" … ]` | `path: [ "../../pkcs11-wit/pkcs11-*/*.wit" … ]` |
| `pkcs11-wasm-host/guest-smoke/src/lib.rs`  | same shape | same redirect |
| `pkcs11-wasm-host/docs/wasmtime-integration.md` | `cp -r ../wit/*` | `cp -r ../../pkcs11-wit/*` |

The other seven crates each vendor their own
`wit/deps/pkcs11-*/` subset and were left untouched, per the
prior workspace-isolation boundary decision recorded in
`project_wit_dedup_candidates`.

## Outward path-dep retargeting on import

**None.** Every imported crate is a bare `[package]` (or, for
`pkcs11-x509`, an own `[workspace]`) with only wit-bindgen /
wasmtime / thin native deps. No cross-repo cargo path deps.

## Inward path-dep retargeting on consumers

**None.** The pre-import inventory found zero external sibling
consumers of any of these eight repos. The only sibling repo hit
in the grep (`fijivm/Cargo.toml:131`) was a comment string, not
a cargo dep.

## Nested workspace shape

`wasmos/pkcs11-wasm/Cargo.toml` declares `members = []` with
every sub-project under `exclude`, because each sub-project has
its own build story:

```toml
[workspace]
resolver = "2"
members = []
exclude = [
    "pkcs11-wit",             # pure WIT, no Cargo.toml
    "pkcs11-wasm-host",       # no root Cargo.toml (host-adapter/ + guest-smoke/)
    "pkcs11-bridge",          # cdylib + own [workspace] in harness/
    "pkcs11-gateway-adapter", # cdylib + own [workspace] in harness/
    "pkcs11-store-adapter",   # cdylib
    "pkcs11-webauthn-adapter",# cdylib
    "pkcs11-webcrypto-adapter",# cdylib
    "pkcs11-x509",            # own [workspace] with x509-path
]
```

Build individual crates with:

```sh
cargo <cmd> --manifest-path pkcs11-wasm/<name>/Cargo.toml
# or, for the two harnesses and pkcs11-x509 (own workspaces):
cargo <cmd> --manifest-path pkcs11-wasm/pkcs11-bridge/harness/Cargo.toml
cargo <cmd> --manifest-path pkcs11-wasm/pkcs11-gateway-adapter/harness/Cargo.toml
cargo <cmd> --manifest-path pkcs11-wasm/pkcs11-x509/Cargo.toml
```

There is no umbrella-level `cargo build --workspace` here — a
workspace walk from `pkcs11-wasm/` intentionally does nothing.

## Follow-on — LANDED

The ADR-0029 migration completed same session as consolidation
(2026-09-25). See [[project_adr0029_tpm_pkcs11_arc]] for the
per-slice commit trail:

- `pkcs11-bridge/harness` and `pkcs11-gateway-adapter/harness`
  both migrated (Slice 2a `7fb165d1f` + Slice 2b `24b84b2cf`;
  bridge harness got a Priority-3 typed_export refactor
  `93f1323bf` + lib+bin split with async example smoke
  `78cd637d7`).
- `pkcs11-wasm-host/host-adapter` — the `wasmtime = "46.0.1"`
  dep declaration turned out to be stale (no wasmtime types
  used in src); dropped in Slice 0 (`f0287db38`). host-adapter
  is guest-side wit-bindgen only.
- Also fixed the pre-existing pkcs11-wit drift in host-adapter
  (`5a74bf8d2` — AttributeValue/AttributePayload collapse + 4
  dual-op session methods removed) so it now compiles.
- Bridge lib.rs gained: `slot-any=true` URI attr, Ed25519/Ed448
  detection + SPKI construction (mirrored upstream in sibling
  `~/git/pkcs11-bridge/` as `03ba42e`).

**WIT dedup done** — the cross-workspace-isolation boundary the
prior `project_wit_dedup_candidates` guidance protected went
away when the 8 source repos landed under one umbrella. 36
duplicate WIT trees (7 clean packages × 4 adapters + 1
pkcs11-crypto × 4 adapters) replaced with relative symlinks to
central `pkcs11-wit/`. Only `pkcs11-gateway-adapter/wit/deps/
pkcs11-tunnel/` remains as legitimate local-only (no central
peer). Verified all 5 adapters + pkcs11-x509 cdylib rebuild
clean post-symlink.

## Verification

- `cargo metadata --no-deps --format-version=1` at wasmos root:
  exit 0.
- `cargo metadata --no-deps --format-version=1` at
  `wasmos/pkcs11-wasm/`: exit 0.
- `cargo test` across all pkcs11-wasm sub-projects: 4 tests pass
  across 4 sub-projects (gateway-adapter 2, x509 1, host-adapter
  1); 0 failures.
- `cargo build --target wasm32-wasip2 --release` on all 6 cdylibs
  (pkcs11-{bridge,gateway,store,webauthn,webcrypto}-adapter +
  pkcs11-x509/x509-path-component): all clean.
- Real-runtime smoke:
  - `pkcs11-gateway-adapter/harness` — parse-validate on the
    built adapter, both sync (`src/main.rs`) and async paths.
  - `pkcs11-bridge/harness` — full 5-step end-to-end SoftHSM
    smoke against the composed 3-layer stack (bridge + provider
    + softhsm2, `wac plug`'d together), with real signature
    verification for all 5 supported signature-algorithm
    combinations:
    - RSA-2048 + RSA-PKCS1-SHA256
    - RSA-2048 + RSA-PSS-SHA256 (`SIG_MECH=rsa-pss`)
    - ECDSA-P256 + SHA-256
    - ECDSA-P384 + SHA-256
    - ECDSA-P521 + SHA-256
    - Ed25519 (via keystore-pkcs11 bootstrapping)
    Both sync (`src/main.rs`) and async
    (`examples/smoke_async.rs`) driver paths validated.

Token bootstrap via `~/git/softhsm-wasm/keystore-pkcs11` (with a
compile fix in `ca1f163` upstreamed to that sibling), consumed
by the bridge harness through the shared `TOKENS_DIR` env var.
