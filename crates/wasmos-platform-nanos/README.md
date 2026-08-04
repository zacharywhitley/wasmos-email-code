# wasmos-platform-nanos

Phase N3 of [ADR-0019 — WasmOS as a Nanos unikernel application][adr].
The wasmos-side of [`docs/design/nanos-tpm-crb-transport.md`][design] §6:
a tiny SecurityProbe-shaped wrapper that surfaces the Nanos-kernel
TPM 2.0 CRB syscalls as an ordinary
[`wasmos-security`][wasmos-security] provider catalogue row
(`citadel-tpm2-nanos-crb`).

[adr]: ../../docs/adr/0019-wasmos-on-nanos.md
[design]: ../../docs/design/nanos-tpm-crb-transport.md
[wasmos-security]: ../wasmos-security/

## What it does

- Wraps the two Nanos syscalls the companion design pins in §5:
  - `nanos_sys_tpm_command` — submit a TPM 2.0 command, receive a
    response.
  - `nanos_sys_tpm_status` — read the driver's health snapshot
    without submitting a command.
- Converts kernel errno returns into a typed
  `TpmSyscallError` (`InvalidArgument`, `NotSupported`, `TimedOut`,
  `Io`, `Again`, `Unknown(i64)`).
- Reads the kernel's status snapshot and, when the TPM is
  `TPM_STATE_READY`, emits one `wasmos_capability::Provider` row per
  `crypto.*` capability the Nanos-CRB backend claims:
  `crypto.attestation` (primary), `crypto.sign`, `crypto.random`,
  `crypto.seal`, `crypto.unseal`. `crypto.verify` cross-lists via
  `provides` (every signer verifies its own algorithm).
- Discriminates provenance by inspecting the manufacturer tag:
  a real hardware TPM (`STMicro`, `Infineon`, `Nuvoton`, …) yields
  `ProviderProvenance::HardwareBacked`; a swtpm-backed dev
  environment (manufacturer starts with `SWTPM` / `IBM SWTPM`) yields
  `ProviderProvenance::SoftwareFallback` so the resolver's rank pass
  ranks a real chip above the dev backing when both are visible. The
  trust set (`HardwareBacked + NonExtractableKey + Attestable +
  Persistent`) does NOT change — swtpm exposes the full TPM 2.0
  semantics through CRB.

## What it does NOT do

- No key policy (which keys sign what, provisioning, rotation) —
  `wasmos-security` + the sibling `citadel-*` crates own that.
- No PCR management, quote composition, or evidence envelope shape —
  that is Phase N4 (`crates/wasmos-attestation-graph/`, to be
  created).
- No Startup / session management / transient-object cleanup —
  every TPM 2.0 command lives above this crate's transport surface.
- No `tpm.*` capability namespace — guests continue to import
  `crypto.random` / `crypto.sign` / `crypto.attestation`. ADR-0019
  is explicit that adding a `tpm.*` vocabulary would re-couple
  workloads to a specific backend.
- No WIT interface — the whole point of §N3 is TPM stays behind
  `crypto.*`.

## How to test locally (no TPM required)

Every current CI + developer host is not Nanos, so the syscalls do
not exist. On any target other than `target_os = "nanos"` the
wrappers return `TpmSyscallError::NotSupported` unconditionally, and
`NanosSecurityProbe::probe()` yields an empty `Vec<Provider>` — the
resolver falls through to the sibling `citadel-*` / `fc-*` rows in
`wasmos-security`'s catalogue.

Unit tests exercise every branch (ready, non-ready states, every
`TpmSyscallError` variant, swtpm-vs-hardware manufacturer
discrimination, cross-listed `provides` set, ABI-version mismatch
rejection) via the pure `probe_from_status(...)` driver — the real
syscall is never invoked from a test.

```sh
cargo check -p wasmos-platform-nanos
cargo test  -p wasmos-platform-nanos
cargo clippy -p wasmos-platform-nanos --all-targets -- -D warnings
```

Or via the workspace `justfile`:

```sh
just check-nanos-platform
```

## How to test end-to-end (Nanos + swtpm + QEMU)

Requires:

1. The Nanos-side kernel patches applied to a Nanos fork. Scaffold +
   apply recipe:
   [`deploy/nanos/patches/README.md`](../../deploy/nanos/patches/README.md).
   The two patch files pin the CRB driver (`0001-tpm-crb-driver.patch`)
   and the syscall ABI (`0002-tpm-syscall-abi.patch`) per the
   companion design §4 and §5.
2. A `wasmos-nanos-node` ELF built with the `wasmtime-engine`
   feature and this crate registered on its bootstrap.
3. swtpm + QEMU on the host. Launcher scripts in
   [`deploy/nanos/scripts/`](../../deploy/nanos/scripts/).

Exit criterion (ADR-0019 Phase N3):

> `just dev-nanos-node --with-tpm` produces randoms + signatures
> from a swtpm-backed CRB device via the standard `crypto.*`
> capabilities.

That end-to-end path composes across every phase — this crate is the
one piece that lives in the wasmos tree; the kernel piece is the
tegmentum/nanos PR that ADR-0019 §Deferred #1 authorised as an
out-of-tree patch carry.

## Syscall numbers are placeholders

Until the Nanos-side integration lands, the syscall numbers in
[`src/syscall.rs`](src/syscall.rs) (`SYSCALL_TPM_COMMAND = 450`,
`SYSCALL_TPM_STATUS = 451`) are chosen from the 400+ range which is
empty in Linux's syscall table (Nanos uses the Linux ABI where it
can). When the tegmentum/nanos PR pins concrete numbers, both
constants must be updated to match. Track:

- Kernel-side integration + real syscall numbers:
  <https://github.com/tegmentum/nanos> (out-of-tree fork carrying
  the patches in [`deploy/nanos/patches/`](../../deploy/nanos/patches/)).
- Upstream target: nanovms/nanos, once the CRB driver matures per
  ADR-0019 §Deferred #1 (Option C — upstream Nanos).

## Where this fits

- ADR-0019 §Phased-implementation-N3 is the load-bearing spec for
  this crate.
- Companion design [`docs/design/nanos-tpm-crb-transport.md`][design]
  covers the kernel-side transport shape.
- The sibling `wasmos-security` crate's catalogue documentation
  (`crates/wasmos-security/src/lib.rs` top-level doc, "Trust
  properties" table) lists the new row alongside its sibling
  `citadel-*` / `fc-*` rows and references this crate as the
  implementation.
- Phase N4 (`crates/wasmos-attestation-graph/`, to be created)
  consumes the `crypto.attestation` capability this crate provides
  to bind the node's TPM identity to the delivery-layer manifest
  signature.
