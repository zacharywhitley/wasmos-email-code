# Nanos TPM 2.0 CRB transport

- **Status:** Accepted (Phase N2 authorized; fork strategy = Option A, out-of-tree patches)
- **Date:** 2026-08-03
- **Companion to:** [ADR-0019 WasmOS as a Nanos unikernel application](../adr/0019-wasmos-on-nanos.md)
- **Repo scope:** The kernel driver + application ABI + swtpm dev
  environment live in a Nanos fork (see §Fork strategy below). This
  document is the wasmos-side specification of what that Nanos fork
  must expose. The wasmos-side integration is
  `crates/wasmos-platform-nanos/` — the `SecurityProbe` wrapper that
  turns the Nanos syscall into a `wasmos-security` provider row.

## 1. Scope

The genuinely-new work ADR-0019 pulls out of the external
"WasmOS on Nanos" proposal:

1. A Nanos kernel driver for the TPM 2.0 Command Response Buffer
   (CRB) interface.
2. An application-facing syscall exposing raw command submission.
3. A swtpm-backed development environment.
4. A tiny `wasmos-platform-nanos` crate that wraps the syscall
   into the `SecurityProbe` shape `wasmos-security` already
   consumes.

**Not covered here:** attestation semantics, node identity, key
policy, PCR allocation, capability enforcement, boot sequence —
those live in wasmos-* crates per ADR-0019's mapping table.

## 2. Layering

```
wasm guest (imports crypto.random / crypto.sign / crypto.attestation)
    │
    ▼
wasmos-security provider row
    citadel-tpm2-nanos-crb  ← same shape as citadel-tpm2 (linux)
    │
    ▼
wasmos-platform-nanos::TpmTransport
    │  syscall wrapper
    │
    ▼  boundary between wasmos user-space and Nanos kernel
    │
Nanos syscall: nanos_tpm_command()
    │
    ▼
Nanos kernel: CRB driver
    │
    ▼
CRB MMIO (0xfed40000 on QEMU x86 default)
    │
    ▼
QEMU tpm-crb frontend
    │
    ▼
swtpm (dev)  |  cloud vTPM (prod)  |  physical TPM (prod, rare)
```

The wasmos-side of this layering already exists conceptually — the
external design's §18 `wasmos:security/tpm` WIT + §19 `tpm.*`
capability vocabulary are what ADR-0019 rejects. Guests use
`wasmos:security/{random,sign,quote,pcr-*}` from the *existing*
`wasmos-security` crate; the provider row that satisfies those
capabilities on Nanos is what this document specifies.

## 3. TPM device choice

**Initial target: TPM 2.0 CRB via QEMU's `tpm-crb` model on x86-64.**

QEMU's CRB implementation exposes a TPM 2.0 command-response MMIO
interface. Its default x86 MMIO region begins at `0xfed40000`. CRB
is preferred over TIS for the initial spike because it maps
cleanly onto a transport abstraction:

```
1. Acquire locality
2. Prepare command
3. Copy command bytes into the command buffer
4. Start execution
5. Wait for completion
6. Read the response
7. Relinquish locality
```

TIS is deferred; it becomes worthwhile for physical TPM passthrough
and ARM configurations, neither of which is initial scope.

## 4. Nanos kernel driver

### 4.1 State machine

```c
typedef enum {
    TPM_STATE_UNINITIALIZED,
    TPM_STATE_DISCOVERED,
    TPM_STATE_STARTING,
    TPM_STATE_READY,
    TPM_STATE_BUSY,
    TPM_STATE_FAILED,
    TPM_STATE_SHUTDOWN
} tpm_state;
```

### 4.2 Driver object

```c
typedef struct nanos_tpm {
    tpm_state state;
    void *mmio_base;
    u64 mmio_length;
    u32 interface_type;
    u32 locality;
    u32 maximum_command_size;
    u32 maximum_response_size;
    mutex command_lock;
    timestamp last_success;
    status last_error;
} *nanos_tpm;
```

### 4.3 Transport operation

```c
status nanos_tpm_transmit(
    nanos_tpm tpm,
    const void *command,
    bytes command_length,
    void *response,
    bytes response_capacity,
    bytes *response_length,
    timestamp deadline
);
```

Required behavior:

- Reject null or malformed buffers.
- Enforce max command / response sizes read from CRB registers at
  discovery time.
- Permit only one in-flight command (serialize via `command_lock`).
- Use a monotonic deadline; distinguish transport-vs-TPM response
  errors in the return code.
- Clear temporary buffers after use when they may contain sensitive
  values.
- Never expose kernel memory through a short or malformed TPM
  response — bounds-check `response_length` against
  `response_capacity` before writing.

### 4.4 Discovery

For the initial x86 QEMU prototype, the driver may use the
standard CRB MMIO location `0xfed40000` after validating the
device interface. **Production discovery MUST prefer:**

1. ACPI TPM2 table.
2. Platform-provided device description.
3. Explicit Nanos boot manifest.
4. Fixed QEMU dev address as a **final fallback only**.

The driver MUST NOT blindly access the expected MMIO range without
validating that a TPM interface is present (interface identifier
register, revision register, capabilities register).

### 4.5 Recovery

On timeout or malformed hardware state:

1. Attempt CRB cancellation when supported.
2. Reset driver-local state.
3. Revalidate interface registers.
4. Mark the TPM unhealthy if recovery fails.
5. Reject subsequent operations until explicit reinitialization.
6. Notify user-space via the syscall return (see §5.3).

The driver MUST NOT reboot the unikernel automatically on TPM
failure. TPM unavailability is a policy decision that wasmos-*
crates own.

### 4.6 Timeouts

Separate limits for:

- Locality acquisition
- Command readiness
- Command execution
- Cancellation
- Recovery

Timeout values MUST be configurable per driver instance and MUST
NOT be hard-coded from observed swtpm behavior — real TPMs are
often materially slower on some commands (key generation, hash
operations over large data).

## 5. Application ABI

### 5.1 Decision (pinning external design's Q1)

**Dedicated syscall.** Not `/dev/tpm0`.

Rationale:

- Minimal API surface (one syscall, six arguments).
- Clear ownership (kernel serializes; no file-descriptor lifetime).
- No fake filesystem semantics.
- Direct mapping to wasmos-side `TpmTransport` trait.
- Argument validation happens at the syscall boundary, not
  scattered across `open` / `read` / `write` / `ioctl` sequences.

The external design's Q1 called this an open decision. This doc
closes it: syscall.

### 5.2 Syscall signature

```c
long nanos_tpm_command(
    const void *command,
    size_t command_length,
    void *response,
    size_t response_capacity,
    size_t *response_length,
    uint64_t timeout_ns
);
```

Return values:

- `0` on success; `*response_length` set to the actual response
  size (which the caller must validate against the TPM response
  code embedded in the response body).
- `-EINVAL` on malformed buffers, oversized command, oversized
  response capacity request.
- `-ENOTSUP` if the TPM is not initialized.
- `-ETIMEDOUT` on deadline exceeded.
- `-EIO` on transport / hardware failure.
- `-EAGAIN` on driver-busy (single-in-flight enforcement rejects
  simultaneous callers).

### 5.3 Health notification

A separate syscall (`nanos_tpm_status`) returns the driver's
health without submitting a command:

```c
long nanos_tpm_status(struct nanos_tpm_status *out);

struct nanos_tpm_status {
    uint32_t state;              // matches tpm_state enum values
    uint32_t interface_type;     // 1 = CRB, 2 = TIS (future)
    uint64_t last_success_ns;    // monotonic timestamp
    uint32_t last_error_class;
    uint32_t max_command_size;
    uint32_t max_response_size;
};
```

This is what `wasmos-platform-nanos` polls to feed
`SecurityProbe`'s `probe()` output — the wasmos-security probe
never triggers a real TPM command just to check presence.

### 5.4 No resource manager in the kernel

The external design's §15.4 correctly identified that
`/dev/tpmrm0`-shaped resource management belongs above the kernel.
This doc pins that: the Nanos kernel exposes raw single-caller
serialized transport. Session management, transient-object flushing,
loaded-key rotation — all of that lives in wasmos-side code
(`wasmos-security` + its `citadel-*` provider crates).

## 6. wasmos-platform-nanos crate

A new small crate at `crates/wasmos-platform-nanos/`:

```
crates/wasmos-platform-nanos/
├── Cargo.toml
└── src/
    ├── lib.rs          — re-exports
    ├── syscall.rs      — thin wrapper over nanos_tpm_command / _status
    └── security.rs     — implements wasmos_security::SecurityProbe
```

The `SecurityProbe` implementation reports:

- Available: yes iff `nanos_tpm_status` returns a `state` of
  `TPM_STATE_READY`.
- Provider row: extends `citadel-tpm2` with provenance
  `HardwareBacked` (or `SoftwareFallback` if the deployment
  identifies its swtpm backing as such) and trust properties
  `HardwareBacked + NonExtractableKey + Attestable + Persistent` —
  matching the existing `citadel-tpm2` row from
  `wasmos-security`'s doc table.
- Transport: the `nanos_tpm_command` syscall wrapper.

The crate's dep graph is deliberately minimal — no `wasmtime`, no
`hyper`, no `serde`. Just `libc` (for the syscall numbers), the
existing `wasmos-security` crate, and `wasmos-capability`.

## 7. swtpm development environment

### 7.1 Start swtpm

```bash
#!/usr/bin/env bash
set -euo pipefail
NODE_ID="${1:-node-1}"
STATE_DIR="${WASMOS_TPM_ROOT:-.state/tpm}/${NODE_ID}"
SOCKET="${STATE_DIR}/swtpm.sock"
mkdir -p "${STATE_DIR}"
rm -f "${SOCKET}"
exec swtpm socket \
  --tpm2 \
  --tpmstate dir="${STATE_DIR}" \
  --ctrl type=unixio,path="${SOCKET}" \
  --log level=20
```

### 7.2 QEMU arguments

```
-chardev socket,id=chrtpm,path=.state/tpm/node-1/swtpm.sock \
-tpmdev emulator,id=tpm0,chardev=chrtpm \
-device tpm-crb,tpmdev=tpm0
```

### 7.3 Nanos startup ownership

A conventional VM firmware would call `TPM2_Startup(TPM_SU_CLEAR)`
before the OS boots. A directly-booted Nanos image MUST NOT assume
this happened — wasmos-side code issues the startup sequence on
first initialization:

```
Discover interface
    │
Acquire transport
    │
Send TPM2_Startup(TPM_SU_CLEAR)
    │
    ├── Success ───────────────► Continue
    │
    └── Already initialized ───► Continue
    │
    └── Transport failure ─────► Apply boot policy
```

The startup call lives in `wasmos-security`'s Nanos-CRB provider
row initialization — not in the Nanos kernel driver. Distinguish:

- Transport unavailable
- TPM not initialized
- TPM already initialized
- TPM failure mode
- Unsupported command
- Authorization failure

For graceful shutdown, wasmos requests the appropriate TPM
shutdown when compatible with the deployment's state and
migration policy — again from wasmos-side code, not the kernel.

## 8. Testing strategy

### 8.1 Nanos driver unit tests

- MMIO register encoding + decoding.
- Command-size validation.
- Response-size validation.
- Timeout calculations.
- State transitions.
- Locking.
- Malformed response handling.
- Integer overflow.
- Cancellation.
- Recovery after simulated failure.

The CRB register layer MUST be abstracted so tests can substitute
a fake MMIO implementation — real hardware in unit tests is a
non-starter.

### 8.2 Nanos + swtpm integration tests

Under QEMU + swtpm:

1. Discover CRB device.
2. Execute TPM startup.
3. Request TPM capabilities.
4. Request random bytes.
5. Read PCR values.
6. Extend an allocated test PCR.
7. Read the changed PCR.
8. Create and load a transient signing key.
9. Sign a digest.
10. Verify the signature outside the guest.
11. Force a timeout.
12. Recover or report deterministic failure.
13. Reboot and confirm persistent TPM state (via the swtpm state
    directory).

### 8.3 wasmos-side conformance test

Once `wasmos-platform-nanos` is landed, the existing
`wasmos-security` test surface runs against the Nanos-CRB provider
row unmodified — the whole point of the capability-provider
architecture is that a new row is a drop-in.

## 9. Fork strategy for Nanos

Three options:

**Option A: out-of-tree patches**
- `deploy/nanos/patches/*.patch` carried in this repo
- Build recipe: `git clone nanos && git am patches/*.patch && make`
- Upstream when the driver matures
- Pro: no vendored copy of Nanos in this repo
- Con: patch rot when Nanos main moves

**Option B: vendored snapshot**
- `deploy/nanos/vendored/` contains a copy of a specific Nanos SHA
- Build recipe uses the vendored copy directly
- Pro: reproducible builds
- Con: repo size, harder to track upstream

**Option C: require upstream first**
- Land the CRB driver as an upstream PR before this project ships
- Wait
- Pro: no fork burden
- Con: schedule dependency on external maintainers

**Phase N2 implements Option A.** The scaffold lives at
[`deploy/nanos/patches/`](../../deploy/nanos/patches/):

- `0001-tpm-crb-driver.patch` — CRB driver per §4.
- `0002-tpm-syscall-abi.patch` — syscall ABI per §5.
- `tests/` — driver + syscall unit test skeletons per §8.1, wired
  through a fake-MMIO shim so tests never touch real hardware.
- `deploy/nanos/scripts/{swtpm-launch,qemu-launch-with-tpm,integration-test}.sh`
  — swtpm dev environment per §7 and integration-test scaffold
  per §8.2.

See [`deploy/nanos/patches/README.md`](../../deploy/nanos/patches/README.md)
for the apply recipe and the Nanos-fork-specific integration steps
(Makefile / syscall-table / init-order wiring) the patches
deliberately leave to the integrator.

Move to Option B if patch rot becomes real. Move to Option C when
upstream signals interest — the patches are structured
(`kernel/tpm/` self-contained, no cross-tree touches) to make an
upstream PR straightforward.

## 10. Ops (disk-image builder) integration

The external design's §23.3 Phase B proposes declarative TPM
configuration in Ops:

```json
{
  "RunConfig": {
    "TPM": {
      "Model": "crb",
      "Backend": "emulator",
      "Socket": ".state/tpm/node-1/swtpm.sock"
    }
  }
}
```

Backends: `emulator`, `passthrough`, `managed`, `none`.

**This is a separate upstream ask to the Ops project.** Not
required for Phase N2 — a wrapper script that adds QEMU flags to
Ops's generated command line is sufficient for development.

## 11. Observability

`wasmos-platform-nanos` exposes a non-secret status through the
existing wasmos-security probe surface:

```rust
struct TpmStatus {
    available: bool,
    required: bool,
    interface: Option<String>,      // "crb" | "tis"
    manufacturer: Option<String>,
    firmware_version: Option<String>,
    health: TpmHealth,
    last_success: Option<Timestamp>,
    last_error_class: Option<String>,
}
```

Metrics (via the existing `wasmos-metrics` crate):

```
wasmos_tpm_commands_total{transport="nanos-crb"}
wasmos_tpm_command_failures_total
wasmos_tpm_command_duration_seconds
wasmos_tpm_timeouts_total
wasmos_tpm_resets_total
```

Never expose raw authorization values, private key material, or
unsealed secrets through diagnostics.

## 12. Migration semantics

The external design's §26 correctly identified the coupling
constraints. Restating for the Nanos target:

- **swtpm-backed nodes**: VM state, wasmos persistent state, and
  swtpm state are all coupled — migrate together or not at all.
  QEMU's save/restore/migration semantics apply per the QEMU TPM
  documentation.
- **Physical TPM passthrough**: node is not freely migratable.
  Control plane reports `identity.mobility = fixed`.
- **Cloud vTPM**: mobility is provider-specific. `SecurityProbe`
  reports actual capability.
- **Continuity envelope**: workload state is migratable per the
  existing wasm-continuity envelope format. Node TPM identity is
  NOT part of the envelope. A workload moving to a new node
  acquires a new node attestation but retains its workload
  identity — the boundary is well-defined in
  `crates/wasmos-continuity-provider/` today.

## 13. What this document deliberately doesn't cover

- **PCR allocation policy** — belongs in `wasmos-attestation-graph`
  (ADR-0019 Phase N4).
- **Attestation evidence format** — belongs in
  `wasmos-attestation-graph`.
- **Node identity provisioning flow** — belongs in
  `wasmos-security` extension; a `NodeIdentityService` is the
  Phase N4 crate.
- **Key hierarchy management** — belongs in `citadel` (external
  crate that already implements this for Linux TPM providers).
- **Capability grants for TPM operations** — ADR-0011/0012
  cover the enforcement + naming grammar. The
  `citadel-tpm2-nanos-crb` row is what receives the grants.
- **Control-plane trust root distribution** — orthogonal, per
  ADR-0017.

Everything on this list has a home already; this document is
strictly the "raw bytes reach the TPM" layer.
