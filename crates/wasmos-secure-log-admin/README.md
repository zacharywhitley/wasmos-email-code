# wasmos-secure-log-admin

wasm32-wasip2 `cdylib` satisfying the
`wasmos:secure-log@0.1.0/admin-provider` WIT world (ADR-0020). Imports
`secure-log:log/{log, encoder, checkpoint}`; exports
`wasmos:secure-log/{types, control}`.

The provider is the wasmos-native layer over the raw `secure-log:log`
substrate — the read-and-administer half of the audit story
(`wasmos:audit@0.1.0` covers the write half). On the wire it:

- **Rewrites `stream-id`.** Callers pass a wasmos-native
  `stream-id { tenant, name }` record; the provider joins them as
  `"<tenant>:<name>"` for the underlying substrate call. Matches the
  stream layout the wasmos-audit provider writes at
  (`docs/design/wasmos-audit-ops.md` §1), so admin reads compose
  1-to-1 with wasmos-audit-sealed records.
- **Enforces `open()`-first ordering.** ADR-0020 §Load-bearing
  invariants #6 — every op past `open` fails as
  `invalid("store not opened")` if `open(config)` was never called.
- **Classifies bare-string errors.** `secure-log:log` returns
  `Result<T, string>`; the provider buckets each diagnostic into the
  five `control-error` variants (`not-authorized` / `not-found` /
  `integrity-violation` / `invalid` / `backend`). The classifier
  (`src/classifier.rs`) is exhaustively unit-tested on native; the
  wasm-side glue (`src/lib.rs`'s `component::lift_error`) bridges
  the pure enum to the WIT variant.
- **Deliberately does NOT expose `append`.** Per ADR-0020
  §Load-bearing invariants #1 the control plane omits any
  content-write path; audit content enters only through
  `wasmos:audit@0.1.0`.

See `docs/adr/0020-wasmos-secure-log-control-plane.md` for the
interface contract; `src/lib.rs`'s module rustdoc for the mapping
table (WIT op → substrate primitive → error-classification arm) and
the list of ops that degrade to `invalid("...")` because the vendored
`secure-log:log@0.1.0` has no matching primitive today.

## Build

```sh
cargo build \
    --manifest-path crates/wasmos-secure-log-admin/Cargo.toml \
    --target wasm32-wasip2 \
    --release
```

The `wasm32-wasip2` target emits a WASI Preview 2 *component*, not a
core module, so no separate `wasm-tools component new` step is
needed. Inspect the emitted world:

```sh
wasm-tools component wit \
    crates/wasmos-secure-log-admin/target/wasm32-wasip2/release/wasmos_secure_log_admin.wasm
```

It should import `secure-log:log/{log,encoder,checkpoint}@0.1.0` (plus
standard WASI preview-2 baggage) and export
`wasmos:secure-log/{types,control}@0.1.0`.

## Compose with a secure-log runtime component

The provider's `secure-log:log/{log, encoder, checkpoint}` imports
need a concrete component to satisfy them. `~/git/secure-log/`'s
`secure-log-core-signing` world exports all three interfaces (see
that repo's README for per-backend components: file / sqlite /
remote).

```sh
# 1. Build the provider (this crate).
cargo build \
    --manifest-path crates/wasmos-secure-log-admin/Cargo.toml \
    --target wasm32-wasip2 --release

# 2. Plug the substrate underneath.
wac plug \
    --plug ~/git/secure-log/dist/secure-log-file.component.wasm \
    crates/wasmos-secure-log-admin/target/wasm32-wasip2/release/wasmos_secure_log_admin.wasm \
    -o dist/wasmos-secure-log-admin.composed.wasm

# 3. Hand the composed .wasm to wasmosctl.
wasmosctl audit \
    --provider dist/wasmos-secure-log-admin.composed.wasm \
    --store-config /var/lib/wasmos/audit.sqlite3 \
    list-streams
```

The composed component still exports `wasmos:secure-log/{types,
control}@0.1.0` — that's the surface `wasmosctl audit` binds against
per ADR-0020.

**Prerequisites:** the secure-log component you plug in must be a
valid WASI Preview 2 component (built with `wasm-tools component
new` if the upstream ships a core module) and its exported world
must satisfy `secure-log:log@0.1.0/{log, encoder, checkpoint}`.
Recipes for building each of the `secure-log-*` backends live in
that repo's `README.md`.

## What's out of scope at v0.1

Three WIT control-plane operations return
`invalid("stream lifecycle not exposed via secure-log:log interface
at v0.1")` because the vendored `secure-log:log@0.1.0` has no
matching primitive today:

- `create-stream(policy)` — streams come into existence lazily on
  first `append`; there is no admin-side stream-create primitive in
  the substrate. `tier` and `description` are validated but not yet
  persisted.
- `list-streams(tenant)` — no `list_streams` primitive on the
  substrate. Fixing this in v0.2 needs either a `stream-list`
  primitive from upstream or a direct-SQL path the WIT deliberately
  does not grant.
- `deprecate-stream(stream)` — soft-delete needs the same
  substrate-side lifecycle grow.

All the other operations — `open`, `read-entry`, `read-range`,
`stream-head`, `close-segment`, `list-segments`, `read-segment`,
`verify-chain`, `build-inclusion-proof`, `verify-inclusion-proof`,
`sign-segment`, `verify-segment-signature`,
`verify-checkpoint-chain` — are full pass-throughs to the substrate.

TODO(structured-secure-log-errors): the classifier is a best-effort
substring bucket over `secure-log:log`'s bare-string diagnostics.
When a future substrate ships proper error kinds, the classifier
gets replaced with a total match on the substrate's variant. The WIT
surface (`control-error`) stays unchanged; only the mapping function
inside the wasm impl swaps.

## Native tests

```sh
cargo test --manifest-path crates/wasmos-secure-log-admin/Cargo.toml
```

These exercise the classifier bucket ordering + case-insensitivity
+ integrity-first priority. The wasm-only `component` module is
`#[cfg(target_family = "wasm")]`-gated so `cargo check` on native
compiles the crate as a stubbed cdylib. End-to-end smoke against a
live composed component belongs in a downstream harness alongside
the `wasmosctl audit` binary; it does not live here.

## Notes on the wit-bindgen macro shape

`src/lib.rs` invokes `wit_bindgen::generate!` with `path: "wit"` and
`world: "admin-provider-impl"`. `wit/world.wit` declares a small
wrapper package (`wasmos:secure-log-admin-impl@0.1.0`) whose
`admin-provider-impl` world `include`s the upstream
`wasmos:secure-log/admin-provider@0.1.0` world verbatim. The
`include` keeps the upstream interface paths
(`wasmos:secure-log/{types, control}`,
`secure-log:log/{log, encoder, checkpoint}`) intact — the emitted
bindings satisfy the upstream `admin-provider` world identically, so
a downstream `wac plug` can substitute the produced component
wherever the upstream world is expected. WIT deps
(`wasmos-secure-log`, `secure-log`) are locally copied into
`wit/deps/` rather than symlinked so `cargo build` works without
repo layout assumptions — same pattern as
`crates/wasmos-audit-provider/`.
