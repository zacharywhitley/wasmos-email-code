/*
 * fake_mmio.h — CRB register-access fake for driver unit tests
 *
 * Corresponds to design doc §8.1 in
 * docs/design/nanos-tpm-crb-transport.md — "The CRB register layer
 * MUST be abstracted so tests can substitute a fake MMIO
 * implementation — real hardware in unit tests is a non-starter."
 *
 * The fake stores register values in an in-memory table and records a
 * transcript of every access, so tests can:
 *
 *   - Assert on the exact sequence of writes issued by the driver.
 *   - Simulate a device that never asserts CTRL_STS_IDLE (to test
 *     timeouts).
 *   - Simulate a device that returns a truncated response header (to
 *     test bounds checking).
 *   - Simulate CRB_CTRL_STS_ERROR to exercise the recovery path.
 */

#ifndef _TESTS_FAKE_MMIO_H_
#define _TESTS_FAKE_MMIO_H_

#include "../tpm_crb_mmio.h"

#define FAKE_MMIO_REG_TABLE_BYTES 0x1000
#define FAKE_MMIO_BUF_BYTES       0x4000

typedef enum {
    FAKE_MMIO_MODE_NORMAL,
    FAKE_MMIO_MODE_STUCK_BUSY,       /* CTRL_STS_IDLE never clears */
    FAKE_MMIO_MODE_STUCK_EXECUTING,  /* CTRL_START never clears */
    FAKE_MMIO_MODE_ERROR_LATCHED,    /* CTRL_STS_ERROR always set */
    FAKE_MMIO_MODE_TRUNCATED_RESPONSE, /* response header size=0 */
    FAKE_MMIO_MODE_OVERSIZED_RESPONSE, /* response header size > max */
} fake_mmio_mode;

typedef struct fake_mmio_transcript_entry {
    u64  offset;
    u32  value;
    bool is_write;
} fake_mmio_transcript_entry;

typedef struct fake_mmio_state {
    u8  regs[FAKE_MMIO_REG_TABLE_BYTES];
    u8  buf [FAKE_MMIO_BUF_BYTES];
    fake_mmio_mode mode;
    u32 execution_ticks_remaining;

    /* Transcript ring — grows monotonically until reset. */
    fake_mmio_transcript_entry transcript[1024];
    u32 transcript_len;
} fake_mmio_state;

/* Construct a fake ops table backed by `state`. The returned pointer
 * is valid for the lifetime of `state`. */
const crb_mmio_ops *fake_mmio_ops(fake_mmio_state *state);

/* Reset the fake to a plausible ready-to-transmit CRB device:
 *   - INTF_ID_LO reports CRB with locality supported.
 *   - CMD_SIZE / RSP_SIZE = 4096.
 *   - LOC_STS = granted on any LOC_CTRL request-access write.
 *   - CTRL_STS = idle.
 * Then applies the given mode. */
void fake_mmio_reset(fake_mmio_state *state, fake_mmio_mode mode);

/* Test helpers to prime response data before the driver reads it. */
void fake_mmio_seed_response(fake_mmio_state *state,
                             const void *bytes, u64 n);

#endif /* _TESTS_FAKE_MMIO_H_ */
