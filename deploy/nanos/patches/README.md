# WasmOS-on-Nanos: TPM 2.0 CRB out-of-tree patch set

This directory carries the Phase N2 out-of-tree kernel patches for
Nanos, per **ADR-0019 §Deferred #1** (fork strategy: **Option A —
out-of-tree patches**, ratified in commit `db19646`). The accepting
design is `docs/design/nanos-tpm-crb-transport.md` in this repo; every
patch header cites the specific sections it implements.

The patches are **structural scaffolds**. They were originally
written against plausible Nanos kernel names (`u32`, `bytes`,
`status`, `mutex_new`, `process_copy_from_user`, etc.) — those
have all been reconciled against the actual Nanos API surface in
**[tegmentum/nanos PR #1](https://github.com/tegmentum/nanos/pull/1)**
on branch `wasmos/tpm-crb-transport`, which is the reference
integration and the source of truth for future updates.

If you're re-integrating these patches against a different Nanos
SHA, expect to redo similar reconciliation. The PR's third commit
(`9a483157 feat(tpm): wire TPM 2.0 CRB driver + syscalls into Nanos
build`) enumerates every API-name substitution that was needed.

## Contents

| File                            | Section of design doc | Purpose                                                                       |
|---------------------------------|-----------------------|-------------------------------------------------------------------------------|
| `0001-tpm-crb-driver.patch`     | §4                    | CRB kernel driver — state machine, transport, discovery, recovery, timeouts. |
| `0002-tpm-syscall-abi.patch`    | §5                    | `nanos_tpm_command` + `nanos_tpm_status` syscalls; user-pointer validation.  |
| `tests/README.md`               | §8.1                  | Coverage checklist + placement guidance.                                     |
| `tests/fake_mmio.{h,c}`         | §8.1                  | Fake-MMIO shim so driver unit tests never touch real hardware.               |
| `tests/test_tpm_crb.c`          | §8.1                  | Driver unit test skeletons — sizing, timeouts, locking, recovery.            |
| `tests/test_tpm_syscall.c`      | §5                    | Syscall-boundary unit tests — pointer validation, errno mapping.             |

The test skeletons under `tests/` are intentionally shipped as raw
source files rather than inside a third patch — they are the design's
minimum acceptable coverage bar and must be reviewed as-is, not read
out of a diff. The integrator turns them into a matching
`0003-tpm-crb-tests.patch` when they place them against the target
Nanos tree's test-harness directory.

## Upstream target SHA

**Base:** `nanos` upstream `master`, any SHA at or after the point
where the CRB MMIO register offsets and the ACPI TPM2 table parser
are usable from `kernel/`. If the patches fail to apply cleanly at
a given SHA, the failure is almost certainly at the `+++` paths
(the driver files themselves are all new — hunks are always
additions, so rebase conflicts are rare). Adjust the header paths
before re-running `git am`.

## Applying against a real Nanos checkout

```bash
# 1. Fresh Nanos clone
git clone https://github.com/nanovms/nanos ~/src/nanos
cd ~/src/nanos

# 2. Create a branch for the WasmOS carry patches
git checkout -b wasmos/tpm-crb

# 3. Apply the patches (from the wasmos repo)
WASMOS_REPO=~/src/wasmos
git am "${WASMOS_REPO}/deploy/nanos/patches/0001-tpm-crb-driver.patch"
git am "${WASMOS_REPO}/deploy/nanos/patches/0002-tpm-syscall-abi.patch"

# 4. INTEGRATION STEPS THE PATCHES DELIBERATELY DO NOT INCLUDE
#    ---------------------------------------------------------
#    a) Add kernel/tpm/tpm_crb.c and kernel/tpm/tpm_syscall.c to
#       the target SHA's kernel Makefile / mod list.
#    b) Register nanos_sys_tpm_command / nanos_sys_tpm_status in
#       whatever the target SHA's syscall-dispatch table is.
#    c) Wire kernel init to call:
#           nanos_tpm tpm; nanos_tpm_discover(&tpm, NULL);
#           nanos_tpm_set_default(tpm);
#       ...at whatever init phase runs after the platform's memory
#       and mutex subsystems are alive.
#    d) Place tests/ files under the target SHA's kernel-test
#       directory and add them to whatever the target's test
#       harness reads (µnit, muft, custom).
#    Each of these depends on the target Nanos SHA's conventions
#    and is intentionally OUT of the scaffold.

# 5. Build
make PLATFORM=pc kernel

# 6. Package with ops (see deploy/nanos/ops/ — Agent-A-authored)
```

## What the resulting kernel exports

Once the integration steps above are complete, the kernel exposes
two syscalls to the WasmOS ELF:

```c
long nanos_tpm_command(
    const void *command, size_t command_length,
    void *response, size_t response_capacity,
    size_t *response_length, uint64_t timeout_ns);

long nanos_tpm_status(struct nanos_tpm_status *out);
```

`crates/wasmos-platform-nanos/` (Phase N3) wraps these into a
`SecurityProbe` implementation that slots into `wasmos-security`'s
provider catalogue as `citadel-tpm2-nanos-crb`. Guests continue to
import `wasmos:security/{random,sign,attestation}` — no `tpm.*`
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
(`tpm_crb.c` self-contained under `kernel/tpm/`) to make an
upstream PR straightforward.
