/*
 * fake_mmio.c — implementation of the fake CRB register-access shim.
 *
 * Skeleton only: the primitives are all here, but the routines that
 * simulate device state transitions (e.g. clearing CTRL_START after N
 * ticks) are TODOs — an integrator wires them once the target Nanos
 * kernel-test harness's tick / clock model is known.
 */

#include "fake_mmio.h"

/* -------------------------------------------------------------------- */
/* Transcript recording.                                                 */
/* -------------------------------------------------------------------- */

static void record(fake_mmio_state *s, u64 offset, u32 value, bool is_write)
{
    if (s->transcript_len < (sizeof(s->transcript) / sizeof(s->transcript[0]))) {
        fake_mmio_transcript_entry *e = &s->transcript[s->transcript_len++];
        e->offset   = offset;
        e->value    = value;
        e->is_write = is_write;
    }
}

/* -------------------------------------------------------------------- */
/* Register-space helpers.                                               */
/* -------------------------------------------------------------------- */

static u32 rd32(fake_mmio_state *s, u64 off)
{
    if (off + 4 > FAKE_MMIO_REG_TABLE_BYTES) return 0;
    return  ((u32)s->regs[off + 0]      ) |
            ((u32)s->regs[off + 1] <<  8) |
            ((u32)s->regs[off + 2] << 16) |
            ((u32)s->regs[off + 3] << 24);
}

static void wr32(fake_mmio_state *s, u64 off, u32 v)
{
    if (off + 4 > FAKE_MMIO_REG_TABLE_BYTES) return;
    s->regs[off + 0] = (u8)(v      );
    s->regs[off + 1] = (u8)(v >>  8);
    s->regs[off + 2] = (u8)(v >> 16);
    s->regs[off + 3] = (u8)(v >> 24);
}

/* -------------------------------------------------------------------- */
/* Ops-table callbacks.                                                  */
/* -------------------------------------------------------------------- */

static u32 op_read32(void *cookie, u64 off)
{
    fake_mmio_state *s = (fake_mmio_state *)cookie;
    u32 v = rd32(s, off);

    /* Mode-specific dynamic overrides. */
    if (off == CRB_REG_CTRL_STS) {
        switch (s->mode) {
        case FAKE_MMIO_MODE_STUCK_BUSY:
            v |= CRB_CTRL_STS_IDLE; /* never leaves idle */
            break;
        case FAKE_MMIO_MODE_ERROR_LATCHED:
            v |= CRB_CTRL_STS_ERROR;
            break;
        default:
            break;
        }
    }
    if (off == CRB_REG_CTRL_START) {
        /* Simulate command completion after execution_ticks_remaining
         * observations, unless mode says otherwise. */
        if (s->mode == FAKE_MMIO_MODE_STUCK_EXECUTING) {
            v |= CRB_CTRL_START;
        } else if (s->execution_ticks_remaining > 0) {
            s->execution_ticks_remaining--;
            v |= CRB_CTRL_START;
        } else {
            v &= ~CRB_CTRL_START;
        }
    }
    record(s, off, v, false);
    return v;
}

static void op_write32(void *cookie, u64 off, u32 v)
{
    fake_mmio_state *s = (fake_mmio_state *)cookie;
    wr32(s, off, v);
    record(s, off, v, true);

    /* Cross-register side effects. */
    if (off == CRB_REG_LOC_CTRL && (v & CRB_LOC_CTRL_REQ_ACCESS))
        wr32(s, CRB_REG_LOC_STS, CRB_LOC_STS_GRANTED);
    if (off == CRB_REG_CTRL_START && (v & CRB_CTRL_START))
        s->execution_ticks_remaining = 2; /* 2 poll ticks → complete */
}

static u64 op_read64(void *cookie, u64 off)
{
    u32 lo = op_read32(cookie, off);
    u32 hi = op_read32(cookie, off + 4);
    return ((u64)hi << 32) | lo;
}

static void op_write64(void *cookie, u64 off, u64 v)
{
    op_write32(cookie, off,     (u32)(v      ));
    op_write32(cookie, off + 4, (u32)(v >> 32));
}

static void op_read_bytes(void *cookie, u64 off, void *dst, bytes n)
{
    fake_mmio_state *s = (fake_mmio_state *)cookie;
    if (off + n > FAKE_MMIO_BUF_BYTES) n = 0;
    for (bytes i = 0; i < n; ++i)
        ((u8 *)dst)[i] = s->buf[off + i];
}

static void op_write_bytes(void *cookie, u64 off, const void *src, bytes n)
{
    fake_mmio_state *s = (fake_mmio_state *)cookie;
    if (off + n > FAKE_MMIO_BUF_BYTES) n = 0;
    for (bytes i = 0; i < n; ++i)
        s->buf[off + i] = ((const u8 *)src)[i];
}

static void op_mb(void *cookie) { (void)cookie; }

/* -------------------------------------------------------------------- */
/* Public API.                                                           */
/* -------------------------------------------------------------------- */

static crb_mmio_ops fake_ops_singleton;

const crb_mmio_ops *fake_mmio_ops(fake_mmio_state *state)
{
    fake_ops_singleton.read32      = op_read32;
    fake_ops_singleton.write32     = op_write32;
    fake_ops_singleton.read64      = op_read64;
    fake_ops_singleton.write64     = op_write64;
    fake_ops_singleton.read_bytes  = op_read_bytes;
    fake_ops_singleton.write_bytes = op_write_bytes;
    fake_ops_singleton.mb          = op_mb;
    fake_ops_singleton.cookie      = state;
    return &fake_ops_singleton;
}

void fake_mmio_reset(fake_mmio_state *state, fake_mmio_mode mode)
{
    for (u32 i = 0; i < FAKE_MMIO_REG_TABLE_BYTES; ++i) state->regs[i] = 0;
    for (u32 i = 0; i < FAKE_MMIO_BUF_BYTES;       ++i) state->buf [i] = 0;
    state->transcript_len            = 0;
    state->execution_ticks_remaining = 0;
    state->mode = mode;

    /* Plausible ready-to-use CRB device. */
    wr32(state, CRB_REG_INTF_ID_LO,
         CRB_INTF_ID_TYPE_CRB | CRB_INTF_ID_CAP_LOCALITY);
    wr32(state, CRB_REG_CMD_SIZE, 4096);
    wr32(state, CRB_REG_RSP_SIZE, 4096);
    wr32(state, CRB_REG_CTRL_STS, 0);
}

void fake_mmio_seed_response(fake_mmio_state *state,
                             const void *bytes_in, u64 n)
{
    if (n > FAKE_MMIO_BUF_BYTES - CRB_REG_RSP_LOW) return;
    for (u64 i = 0; i < n; ++i)
        state->buf[CRB_REG_RSP_LOW + i] = ((const u8 *)bytes_in)[i];
}
