# WasmOS-on-Nanos: TPM 2.0 CRB out-of-tree patch set

This directory carries the out-of-tree Nanos kernel patches that
support ADR-0019 (WasmOS on Nanos) Phases N2 + N3, per **ADR-0019
§Deferred #1** (fork strategy: **Option A — out-of-tree patches**,
ratified in commit `db19646`). The accepting design is
`docs/design/nanos-tpm-crb-transport.md` in this repo; every patch
header cites the specific design sections it implements.

The bundle is regenerated from
**[tegmentum/nanos](https://github.com/tegmentum/nanos)** on branch
`wasmos/tpm-crb-transport` via `git format-patch master..HEAD`. That
branch is the reference integration and the source of truth. If a
patch diverges from what the branch has, the branch wins — re-run
`git format-patch` from a fresh clone rather than editing files here.

## Contents

Applied in the numeric order shown; each patch is atomic and passed
Phase N3 boot verification against QEMU + swtpm.

| # | File                                                             | Design § | Purpose                                                                                          |
|---|------------------------------------------------------------------|----------|--------------------------------------------------------------------------------------------------|
| 1 | `0001-tpm-add-TPM-2.0-CRB-transport-driver.patch`                | §4, §6, §8 | CRB kernel driver — state machine, transport, discovery, recovery, timeouts, MMIO abstraction. |
| 2 | `0002-tpm-add-nanos_tpm_command-nanos_tpm_status-syscalls.patch` | §5       | `nanos_tpm_command` + `nanos_tpm_status` syscalls; user-pointer validation, errno mapping.       |
| 3 | `0003-feat-tpm-wire-TPM-2.0-CRB-driver-syscalls-into-Nanos.patch` | §4, §5   | Reconciles patches 1+2 against the real Nanos API surface; wires the build, syscall dispatch table, and kernel-init sequence. |
| 4 | `0004-feat-tpm-implement-ACPI-TPM2-table-discovery.patch`        | §4.4     | Replaces the QEMU-only fixed `0xFED40000` fallback with real ACPICA-backed TPM2 table lookup.    |
| 5 | `0005-fix-tpm-page-align-ControlAddress-before-map.patch`        | §4.4     | ACPI ControlAddress is CRB-control-area-aligned (`0x40`), not page-aligned; round down + pad, offset register accesses accordingly. |
| 6 | `0006-fix-tpm-correct-locality-offset-relax-interface-type.patch`| §4.4     | Two ACPI-path bugs surfaced in Phase N3 boot verify: wrong locality offset + interface-type check rejected QEMU's `0xF`. |
| 7 | `0007-feat-tpm-issue-TPM2_Startup-TPM_SU_CLEAR-at-driver-i.patch`| §4       | Driver init now issues `TPM2_Startup(CLEAR)` once so userspace consumers don't each have to reinvent the workaround. |
| 8 | `0008-test-tpm-CRB-register-syscall-ABI-unit-tests-design-.patch`| §8.1, §5 | `test/unit/tpm_crb_test` + `test/unit/tpm_syscall_test` — CRB register-abstraction / response-decode / fake-MMIO shim + status-ABI layout / error-mapping. See patch header for the scope note on state-machine coverage. |

The scaffold `tests/` directory that used to live under this path was
superseded by patch 8, which lands the tests as first-class members of
Nanos's own `test/unit/` harness. Read the tests directly out of the
tegmentum/nanos branch:
<https://github.com/tegmentum/nanos/tree/wasmos/tpm-crb-transport/test/unit>
(`tpm_crb_test.c`, `tpm_crb_fake_mmio.{h,c}`, `tpm_syscall_test.c`).

## Regenerating the bundle

```bash
cd /path/to/tegmentum/nanos            # any clone of the fork
git checkout wasmos/tpm-crb-transport
git format-patch master..HEAD -o /path/to/wasmos/deploy/nanos/patches/
```

Do NOT hand-edit the numbered `.patch` files — the branch is the source
of truth. Re-run the command above after every commit that lands on
`wasmos/tpm-crb-transport`.

## Applying against a real Nanos checkout

```bash
# 1. Fresh Nanos clone (upstream, not the fork)
git clone https://github.com/nanovms/nanos ~/src/nanos
cd ~/src/nanos

# 2. Create a branch for the WasmOS carry patches
git checkout -b wasmos/tpm-crb

# 3. Apply the numbered patches in order (from the wasmos repo)
WASMOS_REPO=~/src/wasmos
git am "${WASMOS_REPO}"/deploy/nanos/patches/00*.patch

# 4. Build
make PLATFORM=pc

# 5. Run the tests
make -C test/unit tpm_crb_test tpm_syscall_test
output/test/unit/bin/tpm_crb_test
output/test/unit/bin/tpm_syscall_test

# 6. Package with ops (see deploy/nanos/scripts/)
```

Patches 1–2 are the original scaffolds (2026-08-03 timestamps) written
against plausible Nanos internal names. Patch 3 does the reconciliation
against the real Nanos API surface, so patches 4+ apply on top of the
reconciled tree — the bundle expects to be applied whole, in order.

## What the resulting kernel exports

Once the bundle applies cleanly and the kernel builds, two syscalls are
available to the WasmOS ELF:

```c
long nanos_tpm_command(
    const void *command, size_t command_length,
    void *response, size_t response_capacity,
    size_t *response_length, uint64_t timeout_ns);

long nanos_tpm_status(struct nanos_tpm_status *out);
```

`crates/wasmos-platform-nanos/` (Phase N3) wraps these into a
`SecurityProbe` that emits the `citadel-tpm2-nanos-crb` row into
`wasmos-security`'s catalogue. Guests continue to import
`wasmos:security/{random,sign,attestation,seal,unseal}` — no `tpm.*`
capability namespace is introduced.

## Design invariants the patches preserve

From `docs/design/nanos-tpm-crb-transport.md`:

- **§4.3** — single-in-flight enforcement, distinct transport vs TPM
  error classes, response bounds check BEFORE any byte is copied out
  of the CRB region, temporary-buffer zeroization on release.
- **§4.4** — discovery is ordered (ACPI → platform → manifest →
  fixed-QEMU-address); every path validates interface registers
  before use.
- **§4.5** — recovery is `cancel → reset → revalidate → mark unhealthy`,
  and NEVER reboots the unikernel — TPM failure is a wasmos-side
  policy decision.
- **§4.6** — timeouts are per-instance configurable, not hard-coded
  from swtpm behaviour.
- **§5.2** — argument validation at the syscall boundary; no user
  pointer reaches the MMIO layer.
- **§5.4** — no resource-manager semantics in the kernel; the driver
  is raw single-caller serialized transport, nothing more.
- **§8.1** — the CRB register-access layer is abstracted via a
  `crb_mmio_ops` table so unit tests can inject a fake device.

## Upstreaming

Per ADR-0019 §Deferred #1, this patch set moves to
**Option C (upstream Nanos)** once the driver matures and Nanos
maintainers signal interest. The out-of-tree carry is a
short-to-medium term arrangement; the patches are structured
(`tpm_crb.c` self-contained under `src/tpm/`) to make an upstream PR
straightforward.
