# ADR-0029 migration: tpm-wasm + pkcs11-wasm follow-on arc

**Status:** planning. No code moved yet. Follow-on to the tpm-wasm
+ pkcs11-wasm consolidations (2026-09-25). Mirrors the pattern of
the completed fc-*-wasmtime arc
([[project_adr0029_fc_wasmtime_arc]]).

## Scope

Four crates currently pin `wasmtime = "46.0.1"` directly and need
to migrate onto `wasmos-runtime-api` per ADR-0029:

| Crate | Path | LoC | Shape |
|---|---|---|---|
| `vtpm-wasm` | `tpm-wasm/vtpm-wasm/src/*.rs` | ~383 | Shape A (in-process host: Engine + Store + Component + bindgen! `ephemeral-tpm`) |
| `hwtpm-host` | `tpm-wasm/hwtpm-host/src/*.rs` | ~406 | Shape A + Shape B fragment (`device` interface imported by guest) |
| `pkcs11-bridge/harness` | `pkcs11-wasm/pkcs11-bridge/harness/src/main.rs` | 165 | Shape A + Shape B fragment (`HostPin` via `bindgen!({with:…})`) |
| `pkcs11-gateway-adapter/harness` | `pkcs11-wasm/pkcs11-gateway-adapter/harness/src/main.rs` | 44 | Shape A trivial (entry-point smoke) |

**Out of scope: `pkcs11-wasm-host/host-adapter`.** Despite
declaring `wasmtime = "46.0.1"` in Cargo.toml, its 5792 LoC of
Rust source have **zero** references to any wasmtime type
(verified via grep). It is a guest-side `wit-bindgen` consumer,
not a wasmtime consumer. The stale wasmtime dep gets dropped in
a separate `chore(deps)` commit — not part of this arc.

Shapes recap:

- **Shape A** — in-process wasmtime host that constructs
  `Engine`/`Store`/`Component`/`Linker` and drives guest exports.
  Migration retires `bindgen!` in favor of
  `wasmos_runtime_api::Runtime::instantiate` + `typed_export`.
  Template: `fc-runtime-wasmtime-v48` Slices 4-6
  (`6896cae91`…`6ceea9186`).
- **Shape B** — pure host binding of an imported WIT interface.
  Migration replaces `impl X::Host for State` blocks with
  `#[host_iface(sync)] impl X { … }`. Template:
  `fc-broker-attenuation-host` pilot (`05f78e76c`).

## Slices

Four slices, ordered from smallest / safest to largest.

### Slice 0 — audit doc

Land this document at
`docs/design/runtime-abstraction/tpm-pkcs11-adr-0029-audit.md`
(mirror of `4c69b8fe`'s fc audit): per-crate surface inventory,
what deletes vs. what replaces, the wasmos-runtime-api entry
points each crate consumes, and the pre-migration test baseline.
Also drop the stale `wasmtime` dep from
`pkcs11-wasm-host/host-adapter/Cargo.toml` in this commit as a
housekeeping side effect (it's not a migration — just deleting a
lie).

### Slice 1 — pilot: hwtpm-host `device` interface (Shape B)

Smallest Shape-B surface across the four crates. Migrate the
`device::Host for WasmState` impl in
`tpm-wasm/hwtpm-host/src/device.rs` to
`#[host_iface(sync)] impl DeviceHost { fn open / send / close }`
in a new `hwtpm-host-device` module. Keep the rest of hwtpm-host
on `bindgen!` for now — only the `device` interface flips. Adds
a `[patch."https://github.com/tegmentum/wasmos.git"]` block to
`tpm-wasm/Cargo.toml` for `wasmos-runtime-api` (path back to
`../runtime/api`). Proves the tpm-wit → host_iface + WitBridge
combination on a small surface before touching engine
construction.

### Slice 2 — both PKCS11 harnesses together (Shape A trivial + small)

`pkcs11-bridge/harness/src/main.rs` (165 LoC, Shape A + Shape B
`HostPin`) and `pkcs11-gateway-adapter/harness/src/main.rs`
(44 LoC, Shape A trivial) migrated end-to-end following the
Slice 4→5→6 pattern from fc-runtime-wasmtime-v48:
- Stage a parallel `wasmos_install` module.
- Move `HostPin` (bridge) to `#[host_iface]`, wire via
  `HostImports`.
- Replace `Engine::new` + `Store` + guest export invocations with
  `WasmtimeRuntime::default().instantiate(...)` +
  `Runtime::typed_export("harness", ..., ...)`.
- Retire `bindgen!` blocks entirely.
- Adds `[patch."github.com/tegmentum/wasmos.git"]` block to
  `pkcs11-wasm/Cargo.toml` (currently `members = []`; adding the
  patch block does not require upgrading to real members).

Both harnesses ship together because they exercise
`Runtime::typed_export` on the smallest possible surfaces (44 and
165 LoC), giving fast feedback on the export-side plumbing before
committing to the larger TPM hosts. If Slice 2 surfaces
`wasmos-runtime-api` gaps, they're cheaper to fix here than in
Slice 3.

### Slice 3 — TPM hosts together (Shape A × 2)

`vtpm-wasm/src/*.rs` and `hwtpm-host/src/*.rs` migrated in
lockstep (they share the same `tpm-wit` world layout — `ephemeral-tpm`
and `hardware-tpm` — and identical Shape-A engine construction).
Full Slice 4→5→6 for both:
- Retire `bindgen!({ path: "../tpm-wit/wit", world: "…" })` in
  favor of `Runtime::instantiate` + `typed_export`.
- vtpm-wasm has an empty `Host for WasmState` block (its `types`
  interface is data-only) — no additional Shape-B work needed.
- hwtpm-host consumes the `DeviceHost` module from Slice 1
  directly via its `install_on(HostImports)`.
- Both entry points expose a `WasmtimeRuntime::default()` (or a
  caller-supplied `Runtime`) so downstream consumers can inject
  either v46-sync or v48-sync.

## What does NOT change

- The nested workspace shape (`tpm-wasm/` and `pkcs11-wasm/`
  stay as-is).
- The consolidation docs (`docs/design/{tpm-wasm,pkcs11-wasm}-consolidation.md`)
  land the follow-on cross-reference to this plan doc but no
  structural change.
- The vendor submodule (`tpm-wasm/libtpms-wasm/vendor/libtpms`)
  is untouched — libtpms-wasm's C build isn't a wasmtime
  consumer.
- `hwtpm-wasm` (cdylib guest) is untouched — it's a
  `wit-bindgen` guest, not a wasmtime host.

## Post-arc state

- All four crates depend on `wasmos-runtime-api` + a specific
  `wasmos-runtime-wasmtime-v{46,48}-{sync,async}` adapter.
- Zero `use wasmtime::…` remain in any of the four crates.
- `[patch."github.com/tegmentum/wasmos.git"]` blocks in both
  nested Cargo.toml files pointing at `../runtime/api` and the
  chosen adapter (mirroring the tvm-wasm pattern).
- `wasmtime = "46.0.1"` dep declaration dropped from every
  affected `Cargo.toml`; the runtime type escape is entirely
  behind `wasmos-runtime-wasmtime-v*-*`.

## Open decisions before Slice 1

1. **Pin v46-sync or step to v48-sync at pilot time?** Every
   imported crate is currently on 46. Both adapters exist per
   the `project_adr0029_fc_wasmtime_arc` memory (`4c69b8fe`
   mirrored additions across v46-sync/v48-sync/v48-async). fc-*
   ultimately unified on v48. Recommend stepping to v48-sync now
   so we don't do the same "consolidate on v48 later" migration
   twice.
2. **Fold in the pkcs11-wit `object.handle → object.get-handle`
   drift?** Per
   `project_pkcs11_wasm_consolidation` follow-on note, the
   dropped submodule pointer (`6feed5ed`) predates the rename
   commit. If host-adapter fails to build against the newer
   in-tree pkcs11-wit, this arc is the natural place to fix it —
   or defer as its own micro-arc since host-adapter is out of
   scope for the ADR-0029 migration proper.
3. **Verification bar per slice.** fc-*-wasmtime landed each
   slice with `cargo check --workspace` green on both wasmos root
   and the touched nested workspace. Recommend the same here.

## Verification

- Per slice: `cargo check --workspace` at wasmos root + at the
  touched nested workspace (`tpm-wasm/` for Slices 1/3,
  `pkcs11-wasm/` for Slice 2) exit 0.
- End of arc: `cargo build --workspace` at both nested workspaces
  exit 0. No `wasmtime::` references remain in the four target
  crates (grep gate).
