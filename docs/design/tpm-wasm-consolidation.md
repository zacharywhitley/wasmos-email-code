# tpm-wasm consolidation into wasmos

**Status:** LANDED 2026-09-25. Subtree at `wasmos/tpm-wasm/`,
submodule at `wasmos/tpm-wasm/libtpms-wasm/vendor/libtpms`
pointing at `github.com/stefanberger/libtpms.git` (pinned v0.10.0).

**Source repos** (all under `~/git/`, `main` branch, kept as
sibling checkouts post-import for historical reference):
`vtpm-wasm` (c880dea), `hwtpm-host` (e5ad6ad), `hwtpm-wasm`
(9fddc2c), `tpm-wit` (32bea1e), `libtpms-wasm` (44e4d09). The
in-tree subtrees are authoritative.

**Target:** `wasmos/tpm-wasm/` — one nested workspace bundling
all five sources under sub-prefixes.

## What is tpm-wasm?

The TPM 2.0 substrate for wasmos:

- **`tpm-wit`** — the WIT package all sibling crates consume
  (`commands`, `config`, `device`, `io`, `lifecycle`, `state`,
  `storage`, `tis`, `types` interfaces + `world.wit`). Pure WIT,
  no Cargo.toml.
- **`vtpm-wasm`** — in-process host that drives the libtpms
  WASM component. Consumes the `ephemeral-tpm` world from
  `tpm-wit/wit`. `wasmtime 46.0.1` + `wasmtime-wasi 46.0.1`.
- **`hwtpm-host`** — in-process host that pass-throughs to a
  physical TPM device (Linux `/dev/tpmrm0` by default via a
  pluggable device handler). Consumes the `hardware-tpm` world.
  Same wasmtime pin.
- **`hwtpm-wasm`** — cdylib wasm guest for the `hardware-tpm`
  world. Bridges the WIT contract to `device.send`. Built with
  `cargo component build --target wasm32-wasip2`.
- **`libtpms-wasm`** — pure C + wasi-sdk-32 Makefile build that
  produces `tpm-ephemeral.component.wasm` (the component the
  `vtpm-wasm` host consumes). No Cargo.toml. See
  `docs/design/nested-native-vendor-pattern.md` for the vendor
  storage rules.

All Rust crates currently pin `wasmtime = "46.0.1"` directly; the
follow-on ADR-0029 arc migrates them onto `wasmos-runtime-api`
(see `Follow-on` below).

## Why one umbrella instead of five nested workspaces

Every prior consolidation into wasmos was 1:1 (one source repo →
one nested workspace at the wasmos root). `tpm-wasm/` departs from
that pattern and bundles five source repos under one umbrella,
because:

1. Every one of the four non-WIT repos embeds `tpm-wit` as a git
   submodule at the same path. A 1:1 layout would leave four
   orphaned `.gitmodules` files and four broken submodule
   pointers scattered across the wasmos tree. Bundling them
   under one umbrella collapses those to a single in-tree copy at
   `tpm-wasm/tpm-wit/` referenced via `../tpm-wit/wit` from each
   sibling.
2. The five repos have no cross-repo cargo path deps in either
   direction (each is a bare `[package]` or a WIT-only /
   Makefile-only repo). Bundling them adds no dep-graph
   complexity that a 1:1 layout would have avoided.
3. The five repos share the same subject matter and evolve
   together; an operator looking for "the TPM stuff" finds it in
   one directory.

The departure is documented at the wasmos root Cargo.toml exclude
entry and here.

## Consolidation shape

- **Five full-history subtree adds**, all executed 2026-09-25
  from the wasmos root:
  ```sh
  git subtree add --prefix=tpm-wasm/tpm-wit       ../tpm-wit       main
  git subtree add --prefix=tpm-wasm/vtpm-wasm     ../vtpm-wasm     main
  git subtree add --prefix=tpm-wasm/hwtpm-host    ../hwtpm-host    main
  git subtree add --prefix=tpm-wasm/hwtpm-wasm    ../hwtpm-wasm    main
  git subtree add --prefix=tpm-wasm/libtpms-wasm  ../libtpms-wasm  main
  ```
  Every commit in each source repo's history is now reachable
  through wasmos's log.

- **libtpms vendor submodule.**
  `wasmos/tpm-wasm/libtpms-wasm/vendor/libtpms` →
  `github.com/stefanberger/libtpms.git`, pinned at `v0.10.0`
  (`17f253a7`), registered in wasmos's `.gitmodules`. Follows
  the `nested-native-vendor-pattern` doc:
  `vendor/openssl/` and `vendor/wasi-sdk-32/` stay gitignored
  and are fetched by `libtpms-wasm/scripts/{fetch,setup-wasi-sdk}.sh`.

- **Submodule pointer cleanup.** Post-import, four `.gitmodules`
  files (nested inside imported trees — they never reached
  wasmos's root submodule config) were removed, and two orphan
  `tpm-wit` gitlinks (`vtpm-wasm/tpm-wit`, `libtpms-wasm/wit`)
  were `git rm`'d. The `hwtpm-host` and `hwtpm-wasm`
  `.gitmodules` referenced a `tpm-wit` submodule but never
  committed a gitlink; only the config file needed removal.

## Wiring commit (`29419b675`)

WIT-path redirects on import:

| File | Before | After |
|---|---|---|
| `tpm-wasm/vtpm-wasm/src/bindings.rs` | `path: "tpm-wit/wit"` | `path: "../tpm-wit/wit"` |
| `tpm-wasm/hwtpm-host/src/bindings.rs` | `path: "tpm-wit/wit"` | `path: "../tpm-wit/wit"` |
| `tpm-wasm/hwtpm-wasm/src/lib.rs` | `path: "tpm-wit/wit"` | `path: "../tpm-wit/wit"` |
| `tpm-wasm/libtpms-wasm/scripts/build-component.sh` | `WIT="${ROOT}/wit/wit"` | `WIT="${ROOT}/../tpm-wit/wit"` |

## Outward path-dep retargeting on import

**None.** Every imported crate is a bare `[package]` with only
`wasmtime` / `wasmtime-wasi` / `wit-bindgen` deps; no cross-repo
path deps.

## Inward path-dep retargeting on consumers

**None.** The pre-import inventory found zero external sibling
consumers of any of these five repos. `crates/wasmos-node/src/tpm.rs`
and `crates/wasmos-security/src/{providers,tpm}.rs` mention TPM
concepts by name (string constants, docstrings) but do not
cargo-depend on any of the imported crates.

## Nested workspace shape

`wasmos/tpm-wasm/Cargo.toml`:

```toml
[workspace]
resolver = "2"
members = [
    "vtpm-wasm",
    "hwtpm-host",
]
exclude = [
    "hwtpm-wasm",    # cdylib guest, wasm32-wasip2 target
    "libtpms-wasm",  # C + wasi-sdk Makefile, no Cargo.toml
    "tpm-wit",       # pure WIT, no Cargo.toml
]
```

The two members are host-side crates that build for the host
triple. Everything else is excluded because it either builds for
a different target (`hwtpm-wasm`), builds via a different
toolchain (`libtpms-wasm`), or is not Cargo-shaped at all
(`tpm-wit`).

## Follow-on

`vtpm-wasm` and `hwtpm-host` currently pin `wasmtime = "46.0.1"`
directly. Per project decision (recorded in the
`project_runtime_abstraction_adr_0029` memory), all TPM/PKCS11
crates migrate onto `wasmos-runtime-api` per ADR-0029 — the same
arc that migrated `fc-*-wasmtime` in the FortuneCookie tree.
Tracked as a separate arc, not part of this consolidation.

When the migration lands, `tpm-wasm/Cargo.toml` will gain a
`[patch."https://github.com/tegmentum/wasmos.git"]` block matching
the tvm-wasm pattern.

## Verification

- `cargo metadata --no-deps --format-version=1` at wasmos root:
  exit 0 (outer workspace still parses with `tpm-wasm` in
  `exclude = [...]`).
- `cargo metadata --no-deps --format-version=1` at
  `wasmos/tpm-wasm/`: exit 0 (umbrella workspace parses,
  two members enumerated correctly, three excludes honored).
- No `cargo build` at import time — the ADR-0029 arc will
  bring the wasmtime pin in line, and the imported crates
  already built against wasmtime 46 in their sibling checkouts.
