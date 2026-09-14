export const HOST_OK = 0;
export const HOST_ERR_MALFORMED = 1;
export const HOST_ERR_INVALID = 2;
export const HOST_ERR_UNLINKABLE = 3;
export const HOST_ERR_UNINSTANTIABLE = 4;
export const HOST_ERR_COMPILE = 5;
export const HOST_ERR_TRAP = 6;
export const HOST_ERR_UNSUPPORTED = 7;
export const HOST_ERR_INVALID_HANDLE = 8;
export const HOST_ERR_IO = 9;

export const HOST_TRAP_UNREACHABLE = 0;
export const HOST_TRAP_MEMORY_OUT_OF_BOUNDS = 1;
export const HOST_TRAP_TABLE_OUT_OF_BOUNDS = 2;
export const HOST_TRAP_INDIRECT_CALL_TYPE_MISMATCH = 3;
export const HOST_TRAP_INTEGER_DIVIDE_BY_ZERO = 4;
export const HOST_TRAP_INTEGER_OVERFLOW = 5;
export const HOST_TRAP_INVALID_CONVERSION_TO_INTEGER = 6;
export const HOST_TRAP_NULL_REFERENCE = 7;
export const HOST_TRAP_CAST_FAILURE = 8;
export const HOST_TRAP_STACK_OVERFLOW = 9;
export const HOST_TRAP_INTERRUPTED = 10;
export const HOST_TRAP_OTHER = 11;

export const HOST_VT_I32 = 0;
export const HOST_VT_I64 = 1;
export const HOST_VT_F32 = 2;
export const HOST_VT_F64 = 3;
export const HOST_VT_V128 = 4;
export const HOST_VT_FUNCREF = 5;
export const HOST_VT_EXTERNREF = 6;

export class HostError extends Error {
    constructor(tag, message = "", trapCode = 0) {
        super(message);
        this.tag = tag;
        this.trapCode = trapCode;
    }
}

// Error slot layout in guest memory:
//   u32 tag | u32 sub (trap-code or 0) | u32 msg_ptr | u32 msg_len
// 16 bytes total. Written via host_scratch_write_* — we write directly.
export function writeErrSlot(memView, errPtr, tag, message = "", sub = 0) {
    if (errPtr === 0) return;
    memView.setUint32(errPtr + 0, tag, true);
    memView.setUint32(errPtr + 4, sub, true);
    // For MVP we don't allocate a message buffer in guest memory —
    // the tag alone is enough to disambiguate. Message pointer stays 0.
    memView.setUint32(errPtr + 8, 0, true);
    memView.setUint32(errPtr + 12, message.length, true);
}
