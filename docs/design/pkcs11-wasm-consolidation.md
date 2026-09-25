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

## Follow-on

`pkcs11-wasm-host/host-adapter`, `pkcs11-bridge/harness`, and
`pkcs11-gateway-adapter/harness` all pin `wasmtime = "46.0.1"`
directly. Per project decision, they migrate onto
`wasmos-runtime-api` per ADR-0029 as part of the same follow-on
arc as tpm-wasm. Tracked as a separate arc, not part of this
consolidation.

WIT dedup across the seven cdylib crates' `wit/deps/pkcs11-*/`
copies is also a follow-on candidate; recheck
`project_wit_dedup_candidates` for the current disposition —
prior guidance was to leave cross-workspace-isolation duplicates
alone.

## Verification

- `cargo metadata --no-deps --format-version=1` at wasmos root:
  exit 0 (outer workspace parses with `pkcs11-wasm` in
  `exclude = [...]`).
- `cargo metadata --no-deps --format-version=1` at
  `wasmos/pkcs11-wasm/`: exit 0 (empty-members umbrella parses,
  every exclude honored, no sub-project accidentally picked up
  as a virtual member).
- No `cargo build` at import time — the ADR-0029 arc will bring
  the wasmtime pin in line, and each crate already built against
  wasmtime 46 / wit-bindgen 0.44 in its sibling checkout.
