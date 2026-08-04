# TPM CRB driver test skeletons

Test skeletons for the CRB kernel driver, corresponding to
`docs/design/nanos-tpm-crb-transport.md` §8.1 in the wasmos
repository.

These are **skeletons only** — they compile against the driver
headers shipped in `../0001-tpm-crb-driver.patch` (and the syscall
ABI in `../0002-tpm-syscall-abi.patch`) but cannot actually run
without a Nanos kernel build environment. That integration is
Nanos-fork-specific and belongs in whichever commit wires the
driver into the target Nanos SHA's Makefile / test harness.

## Layout

| File                 | Purpose                                                           |
|----------------------|-------------------------------------------------------------------|
| `fake_mmio.h`        | Header for the fake-MMIO shim (§8.1 requires this abstraction).   |
| `fake_mmio.c`        | Implementation of a table-driven fake CRB device.                 |
| `test_tpm_crb.c`     | Driver unit tests (state machine, sizing, timeouts, locking, ...) |
| `test_tpm_syscall.c` | Syscall-boundary tests (pointer validation, error mapping).       |

## Coverage checklist (design §8.1)

- [ ] MMIO register encoding + decoding
- [ ] Command-size validation (too small, too large, exactly max)
- [ ] Response-size validation (bounds check before copy)
- [ ] Timeout calculations (locality / readiness / execution / cancel)
- [ ] State transitions (all six edges of the tpm_state enum)
- [ ] Locking (single-in-flight; second caller returns TPM_ERR_BUSY)
- [ ] Malformed response handling (short header, truncated body)
- [ ] Integer overflow in size fields
- [ ] Cancellation (in-flight command aborts within cancel_ns)
- [ ] Recovery after simulated failure (cancel -> revalidate -> READY)

## Placement in a real Nanos tree

When applying the patches to a target Nanos SHA, place these tests
under whichever directory the target uses for kernel unit tests —
commonly `test/kernel/tpm/` or `tests/tpm/`. The tests are written
against a portable C89-ish subset so they compile in most
kernel-test harnesses; add whatever `TEST_MAIN()` / `MU_RUN_TEST()`
macros the target expects.
