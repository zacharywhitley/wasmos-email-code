/*
 * test_tpm_syscall.c — syscall-boundary unit test skeletons
 *
 * Covers argument validation, errno mapping, and the no-user-pointer
 * invariant in docs/design/nanos-tpm-crb-transport.md §5.
 *
 * Skeleton only: driven by a mock `process` object whose
 * process_copy_from_user / process_copy_to_user hooks record every
 * copy so the test can assert that the syscall never touches user
 * memory outside a validated range.
 */

#include "../tpm_syscall.h"
#include "../tpm_crb.h"
#include "fake_mmio.h"

/* Placeholder harness macros; see test_tpm_crb.c for context. */
#define TEST(name)          static void name(void)
#define TEST_ASSERT(cond)   /* TODO */
#define TEST_EQ(a, b)       /* TODO */
#define TEST_RUN(name)      name()

/* Nanos errno mirrors. */
#define ERR_EINVAL      22
#define ERR_ENOTSUP     95
#define ERR_ETIMEDOUT  110
#define ERR_EIO          5
#define ERR_EAGAIN      11
#define ERR_EFAULT      14

/* Mock process object. Skeleton — actual layout comes from the target
 * Nanos SHA's `process` struct; this test file simply expects the same
 * helpers (`process_check_user_range`, `process_copy_from_user`,
 * `process_copy_to_user`) to be overridable at test link time. */
typedef struct mock_process {
    u32 copies_in;
    u32 copies_out;
    u32 range_checks;
    boolean fault_next_check;
} mock_process;

/* -------------------------------------------------------------------- */
/* nanos_sys_tpm_command                                                 */
/* -------------------------------------------------------------------- */

TEST(command_returns_einval_on_null_command_ptr)
{
    mock_process p = { 0 };
    u8 rsp[64]; u64 rl;
    long rc = nanos_sys_tpm_command((process)&p, 0, 16,
                                    rsp, sizeof(rsp), &rl, 0);
    TEST_EQ(rc, -ERR_EINVAL);
}

TEST(command_returns_einval_on_null_response_ptr)
{
    mock_process p = { 0 };
    u8 cmd[16]; u64 rl;
    long rc = nanos_sys_tpm_command((process)&p, cmd, sizeof(cmd),
                                    0, 64, &rl, 0);
    TEST_EQ(rc, -ERR_EINVAL);
}

TEST(command_returns_einval_on_zero_command_length)
{
    mock_process p = { 0 };
    u8 cmd[16], rsp[64]; u64 rl;
    long rc = nanos_sys_tpm_command((process)&p, cmd, 0,
                                    rsp, sizeof(rsp), &rl, 0);
    TEST_EQ(rc, -ERR_EINVAL);
}

TEST(command_returns_einval_on_absurd_command_length)
{
    mock_process p = { 0 };
    u8 cmd[16], rsp[64]; u64 rl;
    long rc = nanos_sys_tpm_command((process)&p, cmd, 1024 * 1024,
                                    rsp, sizeof(rsp), &rl, 0);
    TEST_EQ(rc, -ERR_EINVAL);
}

TEST(command_returns_enotsup_when_default_unset)
{
    nanos_tpm_set_default(0);
    mock_process p = { 0 };
    u8 cmd[16], rsp[64]; u64 rl;
    long rc = nanos_sys_tpm_command((process)&p, cmd, sizeof(cmd),
                                    rsp, sizeof(rsp), &rl, 0);
    TEST_EQ(rc, -ERR_ENOTSUP);
}

TEST(command_returns_efault_when_user_range_invalid)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));
    nanos_tpm_set_default(tpm);

    mock_process p = { .fault_next_check = true };
    u8 cmd[16], rsp[64]; u64 rl;
    long rc = nanos_sys_tpm_command((process)&p, cmd, sizeof(cmd),
                                    rsp, sizeof(rsp), &rl, 0);
    TEST_EQ(rc, -ERR_EFAULT);
    nanos_tpm_destroy(tpm);
}

TEST(command_zeroes_scratch_after_return)
{
    /* Structural test: assert that the syscall's kernel scratch
     * buffers do not retain command / response bytes after the call
     * returns. Requires an allocator that can inspect freed regions
     * (e.g. a debug allocator with a tail-guard). */
    /* TODO(harness): plug the debug allocator. */
}

/* -------------------------------------------------------------------- */
/* Error-mapping table.                                                  */
/* -------------------------------------------------------------------- */

TEST(error_mapping_covers_every_driver_error)
{
    /* Structural check: every TPM_ERR_* value defined in tpm_crb.h has
     * a case in map_driver_error(). If the driver adds a new error
     * class the test must be updated in the same commit. */
    /* TODO(harness): pull the enum size at compile time. */
}

/* -------------------------------------------------------------------- */
/* nanos_sys_tpm_status                                                  */
/* -------------------------------------------------------------------- */

TEST(status_returns_einval_on_null_out)
{
    mock_process p = { 0 };
    long rc = nanos_sys_tpm_status((process)&p, 0);
    TEST_EQ(rc, -ERR_EINVAL);
}

TEST(status_returns_uninit_snapshot_when_default_unset)
{
    nanos_tpm_set_default(0);
    mock_process p = { 0 };
    struct nanos_tpm_status_abi out;
    long rc = nanos_sys_tpm_status((process)&p, &out);
    TEST_EQ(rc, 0);
    TEST_EQ(out.state, TPM_STATE_UNINITIALIZED);
    TEST_EQ(out.interface_type, TPM_INTERFACE_UNKNOWN);
}

TEST(status_reports_ready_after_successful_discovery)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));
    nanos_tpm_set_default(tpm);

    mock_process p = { 0 };
    struct nanos_tpm_status_abi out;
    long rc = nanos_sys_tpm_status((process)&p, &out);
    TEST_EQ(rc, 0);
    TEST_EQ(out.interface_type, TPM_INTERFACE_CRB);
    TEST_EQ(out.max_command_size, 4096);
    TEST_EQ(out.max_response_size, 4096);
    nanos_tpm_destroy(tpm);
    nanos_tpm_set_default(0);
}

/* -------------------------------------------------------------------- */
/* Registration.                                                         */
/* -------------------------------------------------------------------- */

void tests_tpm_syscall_register(void)
{
    TEST_RUN(command_returns_einval_on_null_command_ptr);
    TEST_RUN(command_returns_einval_on_null_response_ptr);
    TEST_RUN(command_returns_einval_on_zero_command_length);
    TEST_RUN(command_returns_einval_on_absurd_command_length);
    TEST_RUN(command_returns_enotsup_when_default_unset);
    TEST_RUN(command_returns_efault_when_user_range_invalid);
    TEST_RUN(command_zeroes_scratch_after_return);
    TEST_RUN(error_mapping_covers_every_driver_error);
    TEST_RUN(status_returns_einval_on_null_out);
    TEST_RUN(status_returns_uninit_snapshot_when_default_unset);
    TEST_RUN(status_reports_ready_after_successful_discovery);
}
