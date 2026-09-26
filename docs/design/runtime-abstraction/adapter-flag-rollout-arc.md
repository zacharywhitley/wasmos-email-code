# Consumer adapter-flag scaffolding arc — roadmap §A3 (2026-09-26)

**Scope:** `roadmap-post-second-adapter.md` §A3. One-slice arc.
Roll out the vtpm-wasm feature pattern (`14537f9e0`) to four
wasmos-internal consumers so a future adapter swap is a one-line
Cargo feature toggle from the consumer side. Zero source changes;
scaffolding lands inert until an adapter is chosen.

**Rationale:** vtpm-wasm's Cargo.toml on 2026-09-26 pinned the
adapter-flag pattern:
```
[features]
default = ["adapter-wasmtime-lts"]
adapter-wasmtime-lts = ["wasmos-runtime-select/wasmtime-lts"]
adapter-wamr-cm      = ["wasmos-runtime-select/wamr-cm"]

[dependencies]
wasmos-runtime-select = { …, default-features = false, features = ["sync-facade"] }
```
The pattern is generic. Rolling it out to the remaining migrated-
via-selector-arc crates means the moment §A1a (WASI in wamr-cm)
closes, every consumer's adapter swap is a build-time toggle.

## Target crates (4)

Per roadmap §A3:

1. **`tpm-wasm/hwtpm-host`** — sync consumer, uses
   `sync-facade`. Pattern applies verbatim from vtpm-wasm.
2. **`pkcs11-wasm/pkcs11-bridge/harness`** — sync consumer,
   uses `sync-facade`. Pattern applies verbatim.
3. **`pkcs11-wasm/pkcs11-gateway-adapter/harness`** — async
   consumer, no `sync-facade`. Parse-only path (only exercises
   `Runtime::compile_component`); WASI-free per roadmap §A3
   "Side finding," first candidate for positive cross-adapter
   falsification.
4. **`wasm-cm/hosts/wasmos`** — provider crate; its `wasmos-runtime-
   select` dep was dev-only (integration tests). Promoted to
   `optional = true` regular dep so `[features]` can gate it;
   the non-test build path leaves the dep disabled. WASI-free
   per roadmap §A3 "Side finding."

## Not in scope

- **vtpm-wasm** — already has the scaffolding as of `14537f9e0`.
  This arc doesn't touch it.
- **Source portability across adapters** — A3's scope is Cargo
  scaffolding only. Real cross-adapter compile portability
  requires runtime-constructor shape unification (see friction
  ledger entry filed during this arc — "SelectedRuntime::new
  shape diverges across adapters"). Deferred to its own
  follow-on.
- **tvm-wasm** — external git-dep, still pinned to a pre-select
  wasmos tag (per selector-migration-arc deferred item). Waits
  on a wasmos release cut.

## Verification

- `cargo check -p hwtpm-host` (from tpm-wasm workspace) →
  clean under default (`adapter-wasmtime-lts`) and under
  `--no-default-features --features adapter-wamr-cm`.
- `cargo check -p pkcs11-bridge-harness` (from
  pkcs11-bridge/harness workspace) → clean under both features.
- `cargo check -p pkcs11-gateway-adapter-harness` — clean under
  default. Fails under `adapter-wamr-cm` due to
  cross-adapter-constructor divergence (documented in the
  friction ledger); scaffolding still lands because A3 is
  Cargo-only.
- `cargo check -p wasmcm-host-wasmos --features
  adapter-wasmtime-lts` (from wasm-cm workspace) → clean.
- `cargo test -p wasmcm-host-wasmos --features
  adapter-wasmtime-lts --test e2e` → 14/14 pass unchanged.

## Discovered friction (filed to ledger)

- **`SelectedRuntime::new` shape diverges across adapters** —
  `WasmtimeV48Runtime::new(RuntimeConfig) -> RuntimeResult<Self>`
  vs `WamrCmRuntime::new() -> Self`. Consumer code that reaches
  for `SelectedRuntime::new(RuntimeConfig::default())?` compiles
  under one adapter but not the other. Filed as its own ledger
  entry (`docs/design/database-api/friction-ledger.md`).
  Three candidate resolutions: trait-level factory, adapter-
  inherent shape normalization, or selector-level helper.
  Preferred: trait-level factory.

## Slices

- **Slice 0 (this doc)** — plan + target list + discovered
  friction.
- **Slice 1 (this arc's only code slice)** — the 4 Cargo.toml
  edits + friction-ledger entry.

## Cross-references

- Post-second-adapter roadmap: `roadmap-post-second-adapter.md` §A3
- Precedent commit: `14537f9e0` (vtpm-wasm scaffolding + wamr-cm
  type-only import fix, since superseded upstream by roadmap §A2).
- Selector migration arc: `selector-migration-arc.md`
- Friction ledger: `docs/design/database-api/friction-ledger.md`
