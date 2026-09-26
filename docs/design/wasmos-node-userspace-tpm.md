# wasmos-node userspace TPM integration

**Status:** design. In-flight — landing across 4 slices (see § Slices).

## Motivation

`wasmos-node`'s current TPM path
(`crates/wasmos-node/src/tpm.rs`) is a Nanos-only kernel-driver
probe: `NanosSecurityProbe::probe()` reads syscall-level status
from the Nanos-CRB backend and emits a boot-JSON summary
(`{present, interface, manufacturer, health, provider_id,
provider_count}`). This works on Nanos images with a live CRB
driver but returns `None` (feature off) or an `absent` shape
(feature on, non-Nanos host) elsewhere — every dev host, every
non-Nanos deployment target, every container image.

Post the 2026-09-25 tpm-wasm consolidation + ADR-0029 migration,
wasmos has two userspace TPM host crates in-tree:

- `tpm-wasm/vtpm-wasm/` — in-process software TPM via a libtpms
  WASM component. No hardware needed.
- `tpm-wasm/hwtpm-host/` — userspace host that pass-throughs to a
  real hardware TPM (`/dev/tpmrm0` by default via a pluggable
  `DeviceHandler`).

Neither is used by `wasmos-node` today. Wiring them in gives:

1. **Working TPM on non-Nanos hosts** — dev environments +
   Linux/macOS deployments get a real TPM provider path via
   `hwtpm-host` (real device) or `vtpm-wasm` (software fallback).
2. **Symmetric boot summary** — `TpmSummary` populates
   `present: true` from any live backend, not just Nanos.
3. **Provider registry uniformity** — every backend emits rows
   into the same `wasmos_capability::ProviderRegistry`, so the
   serial-console `providers` JSON subtree describes the actual
   backend regardless of host.

## Proposed shape

A `TpmBackend` trait routes the existing probe surface through a
selectable implementation:

```rust
pub trait TpmBackend: Send {
    /// Short identifier for the boot summary's `engine` field.
    /// Stable per-backend, e.g. `"nanos-crb"`, `"hwtpm-host"`,
    /// `"vtpm-software"`.
    fn engine(&self) -> &'static str;

    /// True iff the backend is available on this host (device
    /// present, component reachable, feature enabled, …).
    /// Called at boot to decide which backend to select.
    fn available(&self) -> bool;

    /// Emit provider rows describing the backend's capabilities —
    /// same shape `NanosSecurityProbe::probe()` returns today.
    /// Empty vec = no capabilities to publish.
    fn probe_rows(&self) -> Vec<wasmos_capability::Provider>;

    /// Condense to the boot-JSON summary shape.
    fn summarize(&self, rows: &[wasmos_capability::Provider]) -> TpmSummary;
}
```

Three implementations, one per feature:

| Backend | Feature | When available |
|---|---|---|
| `NanosSyscallBackend` | `nanos-tpm` (existing) | On Nanos with a live CRB driver reporting `state=Ready` and matching ABI |
| `HwtpmUserspaceBackend` | `hwtpm-userspace` (new) | On Linux with `/dev/tpmrm0` present + accessible + hwtpm-wasm cdylib artifact available at a configured path |
| `VtpmSoftwareBackend` | `vtpm-software` (new) | On any host, with `libtpms` `.component.wasm` reachable at a configured path (`~/git/libtpms-wasm/dist/...` by convention, or `WASMOS_VTPM_COMPONENT`) |

Every impl is behind its own feature flag; the scaffold `cargo
check` path (no features) picks up zero of them and
`select_backend()` returns `None`.

## Boot-time selection precedence

Real hardware wins. Software fallback last:

```
1. hwtpm-userspace  — real hardware TPM via /dev/tpmrm0
2. nanos-syscall    — real hardware TPM via Nanos kernel driver
3. vtpm-software    — software libtpms component (dev / testing)
```

Selection is first-match on `available()`. Only one backend is
active per boot. If none is available, `probe_tpm()` returns
`Some(TpmSummary::absent())` when any feature is enabled, or
`None` when all are off (scaffold path).

The precedence assumes a host with a real TPM prefers hardware
even when a software fallback is configured. A `WASMOS_TPM_PREFER`
env var (values: `hwtpm`, `nanos`, `vtpm`) overrides the
precedence for testing.

## Config surface

New env vars (all optional; features gate the effect):

- `WASMOS_HWTPM_COMPONENT` — path to the hwtpm-wasm cdylib
  (default: probes standard locations under `~/git/` first, then
  `/usr/lib/wasmos/hwtpm_wasm.wasm`).
- `WASMOS_HWTPM_DEVICE` — TPM device path (default:
  `/dev/tpmrm0`).
- `WASMOS_VTPM_COMPONENT` — path to `tpm-ephemeral.component.wasm`
  (default: `~/git/libtpms-wasm/dist/tpm-ephemeral.component.wasm`
  and a couple of standard install locations).
- `WASMOS_TPM_PREFER` — override backend precedence.

None of these are required for the existing Nanos boot path.

## Summary shape extension

`TpmSummary` gains one optional field:

```rust
pub struct TpmSummary {
    // … existing fields …
    /// Which backend the summary came from. `"nanos-crb"` when the
    /// Nanos syscall backend selected; `"hwtpm-host"` on the Linux
    /// userspace path; `"vtpm-software"` on the software fallback.
    /// Absent (`None`) only when `present == false` AND no backend
    /// was even attempted (all features off — scaffold path).
    pub engine: Option<String>,
}
```

Test compat: existing tests that assert against the
`TpmSummary::absent()` shape keep passing — `absent()` sets
`engine: None`.

The JSON shape gains a `"engine"` field; `summary_to_json` writes
it as a null when `None`, matching the other optional fields.

## What's NOT in scope

- **Runtime TPM operations** — no `sign`, `seal`, `attestation
  quote`, `random`, `unseal` methods on the trait. Provider rows
  ADVERTISE those capabilities; a downstream consumer that
  actually executes TPM commands (a future
  `wasmos_runtime::bootstrap::System` composer, an attestation
  service) reaches into the backend directly through
  vtpm-wasm/hwtpm-host's public API. This design just gets the
  backends wired into the boot pipeline + selection story.
- **Windows / macOS device probing** — hwtpm-userspace is
  Linux-only for now (LinuxTpmDevice). A future TbsDevice / macOS
  shim can plug in as an alternate `DeviceHandler` without
  changing the trait.
- **Backend switching mid-run** — one boot, one backend. If the
  device disappears mid-run, that's a runtime error the operator
  handles.

## Slices

Ordered smallest-first with a working commit after each:

1. **Design doc** (this file) + task tracker entries.
2. **`TpmBackend` trait + `NanosSyscallBackend`** (wraps the
   existing probe) + `TpmSummary::engine` field. `probe_tpm`
   routes through the trait. Behavior identical for
   the existing `nanos-tpm` feature; new field is `None` unless
   a backend claims it.
3. **`VtpmSoftwareBackend`** behind new `vtpm-software` feature.
   Optional dep on `vtpm-wasm` + `wasmos-runtime-wasmtime-v48`
   (sync-facade). Probes by loading the component + calling
   `get-version` — non-zero return = present.
4. **`HwtpmUserspaceBackend`** behind new `hwtpm-userspace`
   feature. Optional dep on `hwtpm-host` +
   `wasmos-runtime-wasmtime-v48`. Probes by opening
   `/dev/tpmrm0` via `LinuxTpmDevice`, loading hwtpm-wasm cdylib,
   calling `init` + `get-version`.
5. **Selector + provider-registry wiring** — `select_backend()`
   walks the precedence, calls `probe_rows()` on the winner,
   registers into the local `ProviderRegistry`. `render_json`'s
   `tpm` + `providers` fields both populate from the selected
   backend.

Every slice keeps the scaffold `cargo check -p wasmos-node`
green (no features) and preserves the existing test shape.

## Verification

- Per slice: `cargo check -p wasmos-node` (no features);
  `cargo check -p wasmos-node --features nanos-tpm`; `cargo test
  -p wasmos-node` (all combinations).
- End-of-arc: an integration test that builds a temp libtpms
  component reference, sets `WASMOS_VTPM_COMPONENT`, and runs the
  boot summary path — expects `engine: Some("vtpm-software")` +
  `present: true` + `provider_count > 0`.

## Status (2026-09-26)

**COMPLETE.** All 5 slices landed + 2 follow-on refinements.

| Slice | Commit | Notes |
|---|---|---|
| 0 (this doc) | `be634ffa8` | Design + task tracker |
| 1 (trait + Nanos backend) | `9ceba5dae` | `TpmBackend` trait + `NanosSyscallBackend` + `TpmSummary.engine` field |
| 3 (VtpmSoftware) | `bc61fcd7a` | `VtpmSoftwareBackend` via vtpm-wasm + libtpms; discovery walks env / `$HOME/git/libtpms-wasm/dist/` / cwd. Trust: `SoftwareBacked + ExtractableKey + Ephemeral` |
| 4 (HwtpmUserspace) | `ef8698e7f` | `HwtpmUserspaceBackend` via hwtpm-host + `LinuxTpmDevice` + hwtpm-wasm cdylib. Trust: `HardwareBacked + NonExtractableKey + Attestable + Persistent` |
| 5 (wiring) | `b8063ece9` | Internal `_tpm-any` umbrella feature (all three backend features imply it) so shared JSON / probe code gates on "any TPM backend" instead of listing each disjunction. Fixed a fallback-path lie (was tagging `engine=nanos-crb` regardless of features; now `None` when absent). |

Note: Slice 2 was skipped in numbering — Slice 1's commit rolled the `TpmSummary` extension into the same landing.

### Post-arc refinements

| Commit | What |
|---|---|
| `bb9aafd3e` | `wasmos-platform-nanos`: cast at `libc::syscall` boundary (Linux `c_long` vs Darwin `c_int`) + gate real dispatch to `target_os = "linux"`. `wasmos-node --features nanos-tpm` now compiles + tests on macOS dev hosts. |
| `db15dfee0` | `WASMOS_TPM_PREFER` honored — values `hwtpm`/`nanos`/`vtpm` try that backend first (fall through on miss); `none` short-circuits to `None` (forces absent-summary path for tests). Env-mutating tests take a shared `crate::test_env::ENV_LOCK` mutex for parallel safety. |
| `331c1338d` | 4 wasmos-internal harnesses (`vtpm-wasm`, `hwtpm-host`, `pkcs11-bridge/harness`, `pkcs11-gateway-adapter/harness`) migrated from direct `wasmos-runtime-wasmtime-v48` deps onto `wasmos-runtime-select`'s `SelectedRuntime` / `SelectedSyncRuntime` / `SelectedSyncInstance` type aliases. Confirms the ADR-0029 §6.5 gate (`d62768277`) does its job. |

### Feature × host matrix

Full lib test matrix green: default (19), `nanos-tpm` (24), `vtpm-software` (22), `hwtpm-userspace` (22), all three (24).

| Feature | Compiles on macOS | Compiles on Linux | Real hardware needed |
|---|---|---|---|
| default (no TPM) | yes | yes | no |
| `nanos-tpm` | yes (dispatches to NotSupported stub) | yes (real syscall dispatch) | on Nanos only |
| `vtpm-software` | yes | yes | no (needs built libtpms component in the discovery path) |
| `hwtpm-userspace` | yes (discovery returns None: no `/dev/tpmrm0`) | yes | `/dev/tpmrm0` + hwtpm-wasm cdylib |

## Cross-references

- Consolidated TPM crates: [tpm-wasm-consolidation.md](tpm-wasm-consolidation.md)
- ADR-0029 migration: [runtime-abstraction/tpm-pkcs11-adr-0029-audit.md](runtime-abstraction/tpm-pkcs11-adr-0029-audit.md)
- Nested-vendor pattern (libtpms build): [nested-native-vendor-pattern.md](nested-native-vendor-pattern.md)
- Boot-integration coverage: `tests/nanos-boot-integration/tests/boot_smoke.rs` (asserts `tpm.engine == "nanos-crb"` on the golden path + `tpm.engine == null` on the no-TPM path)
