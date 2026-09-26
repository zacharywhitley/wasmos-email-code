# Selector migration arc (2026-09-26)

**Scope:** migrate every wasmos consumer that still names
`wasmos-runtime-wasmtime-{v48,edge}` directly onto
`wasmos-runtime-select`'s `SelectedRuntime` /
`SelectedSyncRuntime` / `SelectedSyncInstance` aliases.

**Rationale:** ADR-0029 §6.5's compile-time gate (`d62768277`)
plus the dual-dep test (`a24d30ab3`) say "the selector IS the
sanctioned facade." The tpm+pkcs11 arc (`331c1338d`) migrated the
first four crates as a pilot. This arc closes the rest — after
which no non-adapter, non-selector-aggregator crate in the
workspace names an adapter directly, and the whole `wasmos-*` /
`fortunecookie/*` / `wasm-*` / `girder` / `tvm-wasm` /
`feature-creature` / `wasm-machine` graph swaps adapters via a
single build-time feature.

## Inventory (post-tpm+pkcs11 pilot)

Real dep-line consumers (17), grouped by migration complexity:

### Trivial (12) — only import `WasmtimeV48Runtime`

Each is a 1-2 line Cargo.toml swap + 1-line `use` rename
(aliasing `SelectedRuntime as WasmtimeV48Runtime` keeps callsite
identifiers stable):

- `crates/wasmos-compose-host`
- `crates/wasmos-sql-compat`
- `crates/wasmos-sqlite` — description explicitly says "honours
  design invariant §35 (no dep on the wasmtime adapter crate)"
  yet declares that dep. Real violation of stated invariant.
- `crates/wasm-cm/hosts/wasmos` — has TODO comment for
  migration; carries the `wasmos-facade-authorized` feature
  manually.
- `wasm-continuity/crates/wasm-continuity-preemption-wasmos`
- `fortunecookie/runtime/crates/security-model-verifier-z3-wasmos`
- `fortunecookie/runtime/crates/security-model-generation-verify`
  (optional dep)
- `fortunecookie/runtime/crates/security-model-predicate-wasmos`
- `examples/v86-with-zerofs`
- `feature-creature/crates/host-wasmtime`
- `wasm-machine/crates/v86-fs-host`
- `wasm-machine/crates/webmachine-execd`

### Moderate (4) — import bridge modules

Use `wasmos_runtime_wasmtime_v48::{async_bridge, sync_bridge,
core_import_bridge}` modules directly. These are NOT currently
re-exported by `wasmos-runtime-select`. Options:

- **(a)** Extend `wasmos-runtime-select/src/lib.rs` to `pub use`
  the bridge modules from the selected adapter. Makes the
  selector a proper superset of the adapter's public surface,
  which is what "sanctioned facade" implies. **Preferred.**
- **(b)** These crates keep their direct dep and get whitelisted
  in the §6.5 test.

Preferred approach is (a); it's a small addition to select's
lib.rs with no downside.

Crates:
- `girder/` + `girder/crates/girder-wasmtime`
- `tvm-wasm/` + `tvm-wasm/crates/tvm-wasmtime`

### Deferred (2) — tvm-wasm

Both tvm-wasm crates share one root cause: the inner
`tvm-wasm/crates/tvm-wasmtime/Cargo.toml` pins its dep via
`wasmos-runtime-wasmtime-v48 = { git = "https://github.com/tegmentum/wasmos.git", tag = "v0.3.2" }`.
The `v0.3.2` wasmos tag PRE-DATES `wasmos-runtime-select`, so
the crate cannot switch to select without a new wasmos release
and a tag bump.

The OUTER `tvm-wasm/Cargo.toml`'s only reference is a
`[patch."https://github.com/tegmentum/wasmos.git"]` section
redirecting the inner crate's git dep to a local path — not a
real consumer dep. When the inner crate's git-tag bumps to a
wasmos version that includes select, this patch entry updates in
lockstep (or retires if the inner crate migrates to the select
git-dep by name).

Deferred to a follow-on: cut a new wasmos release after this arc
lands, then bump the git-tag dep in tvm-wasmtime + adjust the
outer patch.

## Exclusions (rationale documented so future audits skip them)

Not part of the arc; the §6.5 dual-dep test's whitelist already
covers self-references but these are additional legitimate
direct-adapter consumers:

- `runtime/wasmtime/v46/Cargo.toml` — v46 adapter self-defining
- `runtime/differential/Cargo.toml` — differential test harness;
  DELIBERATELY names both v48 AND edge adapters to compare them.
  The selector picks one; this needs both.
- `runtime/perf/Cargo.toml` — same rationale as differential.
- `wasm-cm/tests/differential/Cargo.toml` — same rationale.
- `Cargo.toml` root — `[workspace.dependencies]` aggregation, not
  consumption.
- `fortunecookie/runtime/crates/fc-runtime-wasmtime-v48/Cargo.toml`
  — this crate's whole purpose is FC-specific version-pinned
  wasmtime executor logic layered over the wasmos adapter. The
  name pins to `-v48` intentionally per FC's runtime-crate
  convention. Keeps direct dep.

Add these to the §6.5 test's whitelist post-arc — but only after
verifying the arc migrated every other consumer, so the
whitelist stays minimal.

## Slice order

- **Slice 0 (this doc)** — plan, inventory, categorization.
- **Slice 1 — Selector bridge-module re-exports.** Add `pub use`
  for `async_bridge`, `sync_bridge`, `core_import_bridge` in
  `runtime/selector/src/lib.rs`, gated on their adapter's
  presence. Unblocks Slices 3-4.
- **Slice 2 — 12 trivial migrations.** One commit per crate
  (small enough to trace, big enough to trust). Each verifies
  with `cargo check` on the touched crate (or nested workspace).
  Each Cargo.toml drops any manually-carried
  `wasmos-facade-authorized` feature (selector's passthrough
  disarms the gate).
- **Slice 3 — girder + girder/crates/girder-wasmtime.** Uses
  Slice 1's bridge re-exports.
- **Slice 4 — tvm-wasm outer** (COLLAPSED). Investigation
  revealed the outer `tvm-wasm/Cargo.toml`'s only reference is a
  `[patch]` redirect for the inner tvm-wasmtime crate's git dep
  — not a real consumer. The outer has nothing to migrate
  independently; both tvm-wasm crates are deferred together
  until the wasmos release + git-tag bump lands. See Deferred
  section above.
- **Slice 5 — §6.5 test whitelist update.** Add the 5
  legitimate direct-adapter exclusions from the Exclusions
  section to `runtime/selector/tests/no_direct_adapter_dep.rs`'s
  `WHITELIST`. Re-run the test; must stay green.
- **Slice 6 — post-arc verification.** `cargo check --workspace`
  clean; the tpm+pkcs11 smoke (`vtpm-wasm/examples/smoke`)
  still runs green.

Slice 2 can be batched into 2-3 commits if crates share a
nested workspace (e.g. the two `wasm-machine/crates/*` crates
in one commit against `wasm-machine/`), so long as the commit
message enumerates each.

## Deferred follow-on

- `tvm-wasm/crates/tvm-wasmtime`'s git-tag dep bump. Requires a
  new wasmos release cut after this arc lands.

## Cross-references

- Pilot arc: [tpm-pkcs11-adr-0029-plan.md](tpm-pkcs11-adr-0029-plan.md) + memory: `project_adr0029_tpm_pkcs11_arc`
- §6.5 gate landing: `d62768277`
- §6.5 dual-dep test: `runtime/selector/tests/no_direct_adapter_dep.rs`
- State-of-the-abstraction: [state-of-the-abstraction.md](state-of-the-abstraction.md)
