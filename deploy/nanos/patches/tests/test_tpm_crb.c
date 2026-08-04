/*
 * test_tpm_crb.c — CRB driver unit test skeletons
 *
 * Covers the checklist in docs/design/nanos-tpm-crb-transport.md §8.1.
 * Each test uses the fake-MMIO shim to drive the state machine
 * deterministically. NO actual hardware access.
 *
 * Skeleton only: replace TEST_ASSERT() with whatever the target
 * Nanos test harness uses (µnit, muft, custom); replace TEST(name)
 * with the harness's test-registration macro.
 */

#include "../tpm_crb.h"
#include "fake_mmio.h"

/* Placeholder test-harness macros. */
#define TEST(name)          static void name(void)
#define TEST_ASSERT(cond)   /* TODO: harness-specific assertion */
#define TEST_EQ(a, b)       /* TODO: harness-specific eq assertion */
#define TEST_RUN(name)      name()

/* -------------------------------------------------------------------- */
/* Discovery + interface validation.                                     */
/* -------------------------------------------------------------------- */

TEST(discovery_rejects_zero_command_size)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    /* Corrupt CMD_SIZE. */
    ((u8 *)&s.regs[CRB_REG_CMD_SIZE])[0] = 0;
    ((u8 *)&s.regs[CRB_REG_CMD_SIZE])[1] = 0;
    ((u8 *)&s.regs[CRB_REG_CMD_SIZE])[2] = 0;
    ((u8 *)&s.regs[CRB_REG_CMD_SIZE])[3] = 0;

    nanos_tpm tpm = 0;
    status rc = nanos_tpm_discover(&tpm, fake_mmio_ops(&s));
    TEST_EQ(rc, TPM_ERR_NO_DEVICE);
    TEST_ASSERT(tpm == 0);
}

TEST(discovery_rejects_non_crb_interface)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    /* Type = 0 (invalid) in INTF_ID_LO. */
    s.regs[CRB_REG_INTF_ID_LO] &= ~CRB_INTF_ID_TYPE_MASK;

    nanos_tpm tpm = 0;
    status rc = nanos_tpm_discover(&tpm, fake_mmio_ops(&s));
    TEST_EQ(rc, TPM_ERR_NO_DEVICE);
}

TEST(discovery_accepts_plausible_crb)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    status rc = nanos_tpm_discover(&tpm, fake_mmio_ops(&s));
    TEST_EQ(rc, TPM_ERR_OK);
    TEST_ASSERT(tpm != 0);
    nanos_tpm_destroy(tpm);
}

/* -------------------------------------------------------------------- */
/* Argument validation on transmit.                                      */
/* -------------------------------------------------------------------- */

TEST(transmit_rejects_null_command)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    u8 rsp[64]; bytes rl = 0;
    status rc = nanos_tpm_transmit(tpm, 0, 32, rsp, sizeof(rsp),
                                   &rl, TIMESTAMP_INFINITY);
    TEST_EQ(rc, TPM_ERR_INVAL);
    nanos_tpm_destroy(tpm);
}

TEST(transmit_rejects_undersize_command)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    u8 cmd[4] = {0}, rsp[64]; bytes rl = 0;
    status rc = nanos_tpm_transmit(tpm, cmd, sizeof(cmd),
                                   rsp, sizeof(rsp), &rl, TIMESTAMP_INFINITY);
    TEST_EQ(rc, TPM_ERR_INVAL);
    nanos_tpm_destroy(tpm);
}

TEST(transmit_rejects_oversize_command)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    u8 cmd[8192]; /* > CMD_SIZE=4096 in fake */
    u8 rsp[64]; bytes rl = 0;
    status rc = nanos_tpm_transmit(tpm, cmd, sizeof(cmd),
                                   rsp, sizeof(rsp), &rl, TIMESTAMP_INFINITY);
    TEST_EQ(rc, TPM_ERR_INVAL);
    nanos_tpm_destroy(tpm);
}

TEST(transmit_rejects_undersize_response_capacity)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    u8 cmd[16] = {0}; u8 rsp[4]; bytes rl = 0;
    status rc = nanos_tpm_transmit(tpm, cmd, sizeof(cmd),
                                   rsp, sizeof(rsp), &rl, TIMESTAMP_INFINITY);
    TEST_EQ(rc, TPM_ERR_INVAL);
    nanos_tpm_destroy(tpm);
}

/* -------------------------------------------------------------------- */
/* Response bounds check (defends against short/malformed response).    */
/* -------------------------------------------------------------------- */

TEST(transmit_rejects_truncated_response_header)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_TRUNCATED_RESPONSE);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    /* Seed a header whose declared responseSize is 4 (< 10 = header). */
    u8 short_hdr[10] = { 0x80, 0x01, 0, 0, 0, 4, 0, 0, 0, 0 };
    fake_mmio_seed_response(&s, short_hdr, sizeof(short_hdr));

    u8 cmd[16] = {0}; u8 rsp[128]; bytes rl = 0;
    status rc = nanos_tpm_transmit(tpm, cmd, sizeof(cmd),
                                   rsp, sizeof(rsp), &rl, TIMESTAMP_INFINITY);
    TEST_EQ(rc, TPM_ERR_TRANSPORT);
    nanos_tpm_destroy(tpm);
}

TEST(transmit_rejects_response_larger_than_capacity)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    /* Header claims 128 bytes; caller offers 32 bytes of capacity. */
    u8 big_hdr[10] = { 0x80, 0x01, 0, 0, 0, 128, 0, 0, 0, 0 };
    fake_mmio_seed_response(&s, big_hdr, sizeof(big_hdr));

    u8 cmd[16] = {0}; u8 rsp[32]; bytes rl = 0;
    status rc = nanos_tpm_transmit(tpm, cmd, sizeof(cmd),
                                   rsp, sizeof(rsp), &rl, TIMESTAMP_INFINITY);
    TEST_EQ(rc, TPM_ERR_INVAL);
    nanos_tpm_destroy(tpm);
}

/* -------------------------------------------------------------------- */
/* Timeouts.                                                             */
/* -------------------------------------------------------------------- */

TEST(transmit_times_out_when_device_stuck)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_STUCK_EXECUTING);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    /* Very short execution deadline. */
    nanos_tpm_timeouts t = {
        .locality_ns  = 10 * 1000 * 1000,
        .readiness_ns = 10 * 1000 * 1000,
        .execution_ns = 5  * 1000 * 1000,
        .cancel_ns    = 5  * 1000 * 1000,
        .recovery_ns  = 5  * 1000 * 1000,
    };
    (void)nanos_tpm_configure(tpm, &t);

    u8 cmd[16] = {0}; u8 rsp[128]; bytes rl = 0;
    status rc = nanos_tpm_transmit(tpm, cmd, sizeof(cmd),
                                   rsp, sizeof(rsp), &rl,
                                   now() + t.execution_ns);
    TEST_EQ(rc, TPM_ERR_TIMEDOUT);
    nanos_tpm_destroy(tpm);
}

TEST(configure_rejects_zero_timeouts)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    nanos_tpm_timeouts t = { 0 };
    status rc = nanos_tpm_configure(tpm, &t);
    TEST_EQ(rc, TPM_ERR_INVAL);
    nanos_tpm_destroy(tpm);
}

/* -------------------------------------------------------------------- */
/* Locking / single-in-flight enforcement.                               */
/* -------------------------------------------------------------------- */

TEST(second_concurrent_call_returns_busy)
{
    /* Skeleton: exercises single-in-flight guarantee. Requires the
     * target harness's threading primitives — start thread A into
     * transmit, wait for it to block on the mutex, then call from
     * thread B and expect TPM_ERR_BUSY. */
    /* TODO(harness): wire the threading model. */
}

/* -------------------------------------------------------------------- */
/* Integer overflow guards.                                              */
/* -------------------------------------------------------------------- */

TEST(transmit_rejects_length_overflow)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    u8 cmd[16] = {0}; u8 rsp[64]; bytes rl = 0;
    status rc = nanos_tpm_transmit(tpm, cmd, (bytes)-1,
                                   rsp, sizeof(rsp), &rl, TIMESTAMP_INFINITY);
    TEST_EQ(rc, TPM_ERR_INVAL);
    nanos_tpm_destroy(tpm);
}

/* -------------------------------------------------------------------- */
/* Cancellation + recovery.                                              */
/* -------------------------------------------------------------------- */

TEST(recover_after_latched_error_returns_ready)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_ERROR_LATCHED);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    /* Force one failing transmit to move state to FAILED. */
    u8 cmd[16] = {0}; u8 rsp[64]; bytes rl = 0;
    (void)nanos_tpm_transmit(tpm, cmd, sizeof(cmd),
                             rsp, sizeof(rsp), &rl, TIMESTAMP_INFINITY);
    /* Clear the latch, then recover. */
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    status rc = nanos_tpm_recover(tpm);
    TEST_EQ(rc, TPM_ERR_OK);
    nanos_tpm_destroy(tpm);
}

TEST(recover_marks_unhealthy_when_interface_gone)
{
    fake_mmio_state s;
    fake_mmio_reset(&s, FAKE_MMIO_MODE_NORMAL);
    nanos_tpm tpm = 0;
    (void)nanos_tpm_discover(&tpm, fake_mmio_ops(&s));

    /* Kill the interface identifier — recovery must fail. */
    s.regs[CRB_REG_INTF_ID_LO] = 0;
    status rc = nanos_tpm_recover(tpm);
    TEST_EQ(rc, TPM_ERR_UNHEALTHY);

    /* Follow-up transmits must be rejected. */
    u8 cmd[16] = {0}; u8 rsp[64]; bytes rl = 0;
    rc = nanos_tpm_transmit(tpm, cmd, sizeof(cmd),
                            rsp, sizeof(rsp), &rl, TIMESTAMP_INFINITY);
    TEST_EQ(rc, TPM_ERR_UNHEALTHY);
    nanos_tpm_destroy(tpm);
}

/* -------------------------------------------------------------------- */
/* State-transition table (design doc §4.1).                             */
/* -------------------------------------------------------------------- */

TEST(state_transitions_uninit_to_ready_via_discover)
{
    /* UNINIT -> DISCOVERED via nanos_tpm_discover().
     * DISCOVERED -> READY on first successful transmit (or on
     * explicit reinitialize). */
    /* TODO(harness): assert intermediate states by peeking through
     * nanos_tpm_get_health(). */
}

/* -------------------------------------------------------------------- */
/* Registration table for the harness.                                   */
/* -------------------------------------------------------------------- */

void tests_tpm_crb_register(void)
{
    TEST_RUN(discovery_rejects_zero_command_size);
    TEST_RUN(discovery_rejects_non_crb_interface);
    TEST_RUN(discovery_accepts_plausible_crb);
    TEST_RUN(transmit_rejects_null_command);
    TEST_RUN(transmit_rejects_undersize_command);
    TEST_RUN(transmit_rejects_oversize_command);
    TEST_RUN(transmit_rejects_undersize_response_capacity);
    TEST_RUN(transmit_rejects_truncated_response_header);
    TEST_RUN(transmit_rejects_response_larger_than_capacity);
    TEST_RUN(transmit_times_out_when_device_stuck);
    TEST_RUN(configure_rejects_zero_timeouts);
    TEST_RUN(second_concurrent_call_returns_busy);
    TEST_RUN(transmit_rejects_length_overflow);
    TEST_RUN(recover_after_latched_error_returns_ready);
    TEST_RUN(recover_marks_unhealthy_when_interface_gone);
    TEST_RUN(state_transitions_uninit_to_ready_via_discover);
}
