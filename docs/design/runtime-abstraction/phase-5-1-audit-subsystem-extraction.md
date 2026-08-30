# Phase 5.1 — audit subsystem extraction (`wasmos-audit-boot`, `wasmos-audit-secure-log`)

**Status:** design landed 2026-08-28. Execution deferred to a concrete embedder-demand trigger (per Phase 4.8's escape-hatch discipline).
**Preceded by:** [Phase 4.2 transitive-consumer coupling inventory](./inventory-phase-4-transitive-consumers.md), [Phase 4.3 SqlService extraction](./phase-4-3-sql-service-extraction.md), [Phase 4.5 wasmos-daemon reclassification](../../adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md).

## Why this is a Phase 5 not a Phase 4

Phase 4.8 reclassified `wasmos-runtime` (root) as *the wasmtime distribution of the wasmos runtime*, closing the workspace-addressable mechanical drain. Individual subsystem extractions were named as a *Phase 5+ quality-of-life follow-up* gated on concrete embedder demand — same trigger discipline as ADR-0022 §Option B.

The audit subsystem is the most likely first Phase 5 trigger because Phase 4.2's inventory identified `wasmos-daemon` as the only workspace consumer that had a production `[dependencies]` on `wasmos-runtime` (the others were dev-dep-only). `wasmos-daemon`'s coupling is specifically `audit_boot::*` + `audit_secure_log::SecureLogAdapter` + `bootstrap::init`. Extracting `audit_boot` + `audit_secure_log` lets any future embedder use the audit machinery without booting the full wasmos-runtime — a real compile-time and reuse win — WITHOUT actually draining any `MIGRATION_EXCEPTIONS` entry (wasmos-daemon is now on `ADAPTER_ALLOWLIST` per Phase 4.5; the extraction is engineering hygiene, not a drain).

## Subsystem shape today

Two source files in `src/`:

| File | Lines | External deps | Wasmtime? |
|---|---:|---|---|
| `src/audit_secure_log.rs` | 240 | `secure_log`, `secure_log_sqlite`, `wasmos_audit` | **None** — pure. |
| `src/audit_boot.rs` | 679 | `wasmos_audit`, `crate::audit_secure_log::SecureLogAdapter`, `crate::configuration::SystemConfiguration` | **Transitively yes**, via `SystemConfiguration`. |

**Public API each exposes** (what consumers reach for):

- `wasmos_runtime::audit_boot::{DEFAULT_AUDIT_TENANT, AUDIT_STORAGE_PATH_ENV_VAR, stream_id, load_audit_storage_path, load_audit_tenant, build_audit_wiring, AuditWiring, SQL_SERVICE_COMPONENT_ID, CHRONOS_COMPONENT_ID, CAPABILITY_AUTHORITY_COMPONENT_ID}` — used by wasmos-daemon (src + tests), wasmos-runtime bootstrap, root integration tests.
- `wasmos_runtime::audit_secure_log::SecureLogAdapter` — used by wasmos-daemon src.

**Downstream consumer footprint** (grep of `wasmos_runtime::audit_boot|audit_secure_log`):
- `src/bootstrap/mod.rs` — internal use via `crate::audit_boot::{...}`.
- `crates/wasmos-daemon/src/audit.rs` — production use.
- `crates/wasmos-daemon/tests/audit.rs` — test use.
- `crates/wasmos-sql/src/service.rs` — doc-comment references only (no imports).
- `tests/audit_e2e_seal_and_read.rs` — test use.

## Blocker — `SystemConfiguration` coupling

`src/audit_boot.rs` has two publicly-exported functions with signatures over `&SystemConfiguration`:

```rust
pub fn load_audit_storage_path(cfg: &SystemConfiguration) -> Option<String>
pub fn load_audit_tenant(cfg: &SystemConfiguration) -> String
pub fn build_audit_wiring(cfg: &SystemConfiguration) -> AuditWiring
```

And `SystemConfiguration` lives at `src/configuration.rs` — which itself pulls `wasmtime::component::{Component, Linker, ResourceTable}` + `wasmtime::{Engine, Store}` + `wasmtime_wasi::WasiCtx` at its top. So `SystemConfiguration` is deeply wasmtime-coupled and can't be extracted.

**Extracting `audit_boot` with its current signatures would just move the wasmtime dep to the new crate** — the extraction wouldn't produce a wasmtime-free crate, it'd produce a wasmtime-coupled `wasmos-audit-boot` crate. That defeats the point.

## Design decision — refactor the public API to avoid `SystemConfiguration`

Both `SystemConfiguration`-taking functions read exactly two fields:

- `load_audit_storage_path` — reads `cfg.body` (raw JSON bytes) + `cfg.content_type` and parses `audit.storage_path` out of them.
- `load_audit_tenant` — same shape for `audit.tenant`.
- `build_audit_wiring` — calls the above two plus wires the `SecureLogAdapter`.

Refactor to take the extracted values instead:

```rust
// Before:
pub fn load_audit_storage_path(cfg: &SystemConfiguration) -> Option<String>
pub fn load_audit_tenant(cfg: &SystemConfiguration) -> String
pub fn build_audit_wiring(cfg: &SystemConfiguration) -> AuditWiring

// After (Phase 5.1):
pub fn parse_storage_path_from_body(body: &[u8], content_type: &str) -> Option<String>  // already exists at src/audit_boot.rs:217
pub fn parse_tenant_from_body(body: &[u8], content_type: &str) -> String                 // new; sibling to parse_storage_path_from_body
pub fn build_audit_wiring(storage_path: Option<&str>, tenant: &str) -> AuditWiring        // takes extracted values
```

`SystemConfiguration`-typed convenience wrappers stay in `wasmos-runtime` as one-line shims that extract the fields and forward to the extracted crate. Every existing `wasmos_runtime::audit_boot::build_audit_wiring(&cfg)` call site keeps working via the shim.

This preserves backward compatibility while making the extracted crate genuinely wasmtime-free.

## Extraction scope

**Phase 5.1a — `wasmos-audit-secure-log` (independent).** Move `src/audit_secure_log.rs` verbatim into a new `crates/wasmos-audit-secure-log/` crate. Zero coupling refactor needed. Shim in `wasmos-runtime` re-exports `SecureLogAdapter`. wasmos-daemon updates its dep + import.

**Phase 5.1b — `wasmos-audit-boot` (depends on the API refactor).** Refactor the three `SystemConfiguration`-taking fns as above. Move `src/audit_boot.rs` into `crates/wasmos-audit-boot/`. Shim in `wasmos-runtime` provides the `SystemConfiguration`-taking convenience wrappers. wasmos-daemon updates its dep + import.

## Phase 5.1a execution (when triggered)

1. Create `crates/wasmos-audit-secure-log/` with:
   - `Cargo.toml` — deps: `wasmos-audit`, `secure_log`, `secure_log_sqlite` (peer-repo path). No wasmtime.
   - `src/lib.rs` = the moved contents of `src/audit_secure_log.rs`.
2. Add `wasmos-audit-secure-log = { path = "crates/wasmos-audit-secure-log", version = "0.1.0" }` to `[workspace.dependencies]`.
3. Add `wasmos-audit-secure-log = { workspace = true }` to `wasmos-runtime`'s Cargo.toml.
4. Replace `src/audit_secure_log.rs` with a 3-line re-export shim: `pub use wasmos_audit_secure_log::*;`.
5. Update `crates/wasmos-daemon/Cargo.toml` [dependencies]: swap `wasmos-runtime` → `wasmos-audit-secure-log` for the `SecureLogAdapter` usage — but wasmos-daemon still needs `wasmos-runtime` for `bootstrap::init`, so keep both and just import from the new crate.
6. Update `crates/wasmos-daemon/src/audit.rs` import: `use wasmos_runtime::audit_secure_log::SecureLogAdapter` → `use wasmos_audit_secure_log::SecureLogAdapter`.
7. Verify: dep-check tests pass, workspace check clean, daemon tests pass.
8. Commit as Phase 5.1a.

**Drain effect:** none — wasmos-daemon is already on `ADAPTER_ALLOWLIST`. The extraction is engineering hygiene (compile-time win for wasmos-daemon, reuse for future embedders).

## Phase 5.1b execution (when triggered)

1. Land the API refactor in `src/audit_boot.rs` first: split each `SystemConfiguration`-taking fn into a `_from_body(body, content_type)` variant that takes primitives, and a `SystemConfiguration`-taking wrapper that extracts + forwards. Land as a separate commit so the refactor's semantics can be reviewed independent of the extraction mechanics.
2. Create `crates/wasmos-audit-boot/` with:
   - `Cargo.toml` — deps: `wasmos-audit`, `wasmos-audit-secure-log`. No wasmtime, no `wasmos-runtime`.
   - `src/lib.rs` = the moved `_from_body` fns + `stream_id` + constants + `AuditWiring` + component-id constants.
3. Add `wasmos-audit-boot = { path = "crates/wasmos-audit-boot", version = "0.1.0" }` to `[workspace.dependencies]`.
4. Wasmos-runtime `src/audit_boot.rs` becomes a shim that:
   - `pub use wasmos_audit_boot::*` for the extracted surface.
   - Retains the `SystemConfiguration`-taking wrappers as convenience one-liners over the `_from_body` variants.
5. Update wasmos-runtime `bootstrap/mod.rs` to call the same wrappers — no source change needed.
6. Update wasmos-daemon: swap dep, swap `use` paths. `use wasmos_runtime::audit_boot::{DEFAULT_AUDIT_TENANT, stream_id, AUDIT_STORAGE_PATH_ENV_VAR}` → `use wasmos_audit_boot::{...}`.
7. Update the tests: `tests/audit_e2e_seal_and_read.rs`, `crates/wasmos-daemon/tests/audit.rs`.
8. Verify, commit as Phase 5.1b.

**Drain effect:** none directly, same as 5.1a. Cumulative effect after both land: wasmos-daemon's `[dependencies]` on `wasmos-runtime` becomes narrower (just `bootstrap::init`); a future extraction of the bootstrap entry point could drain wasmos-daemon entirely — but that's beyond the audit-subsystem scope.

## Trigger for execution

Per Phase 4.8's discipline: land these when a concrete embedder asks for one of the two audit crates without the full wasmos-runtime bootstrap. Candidates:

- An embedder building an audit-only sink (e.g., a compliance-only daemon that receives audit events and does not run wasm at all).
- An out-of-repo runtime distribution (WAMR/browser) that wants to reuse the audit boot wiring without the wasmtime distribution.
- A CI tool that wants to inspect `SecureLog` files without booting a runtime.

Absent a concrete trigger, the code stays where it is. The Phase 4.8 allowlist entry for wasmos-daemon keeps the dep-check green regardless.

## Non-goals

- Not moving `bootstrap::init`. Bootstrap is intrinsically wasmtime-coupled (it spins up a `wasmtime::Engine`); extracting it would just move the wasmtime dep to a new crate. Bootstrap stays in `wasmos-runtime` as part of the wasmtime distribution.
- Not moving `configuration::SystemConfiguration`. Deeply wasmtime-coupled (uses `wasmtime::component::{Component, Linker, ResourceTable}` at its top). Stays in `wasmos-runtime`.
- Not touching the audit sink surface (`wasmos_audit::AuditSink` etc.). That crate is already independent.
