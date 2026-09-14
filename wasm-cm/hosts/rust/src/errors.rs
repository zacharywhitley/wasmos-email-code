//! Error taxonomy matching wasm-cm-host-shim (JS) and the Java Endive
//! shim exactly. Value discriminators are load-bearing — runtime-guest
//! reads them out of the error slot; a rename here silently breaks
//! decoding on the guest side.

/// Ok — no error.
pub const HOST_OK: u32 = 0;
/// Bytes did not parse as a valid module.
pub const HOST_ERR_MALFORMED: u32 = 1;
/// Argument shape wasn't accepted (bad flags, missing name, ...).
pub const HOST_ERR_INVALID: u32 = 2;
/// Instantiate failed because imports don't match.
pub const HOST_ERR_UNLINKABLE: u32 = 3;
/// Instantiate failed for reasons other than link-time (start-func trap, ...).
pub const HOST_ERR_UNINSTANTIABLE: u32 = 4;
/// Compilation of a validated module failed inside the engine.
pub const HOST_ERR_COMPILE: u32 = 5;
/// Runtime trap during a call; `sub` carries the trap code.
pub const HOST_ERR_TRAP: u32 = 6;
/// Feature isn't wired.
pub const HOST_ERR_UNSUPPORTED: u32 = 7;
/// Handle looked up doesn't exist or is the wrong kind.
pub const HOST_ERR_INVALID_HANDLE: u32 = 8;
/// Something at the OS/IO boundary failed.
pub const HOST_ERR_IO: u32 = 9;

/// Trap sub-codes for HOST_ERR_TRAP. Match wasm-cm-runtime-guest's
/// trap-code enum discriminators.
pub const HOST_TRAP_UNREACHABLE: u32 = 0;
/// Load or store outside memory bounds.
pub const HOST_TRAP_MEMORY_OUT_OF_BOUNDS: u32 = 1;
/// Table access outside bounds.
pub const HOST_TRAP_TABLE_OUT_OF_BOUNDS: u32 = 2;
/// call_indirect signature mismatch.
pub const HOST_TRAP_INDIRECT_CALL_TYPE_MISMATCH: u32 = 3;
/// Integer division by zero.
pub const HOST_TRAP_INTEGER_DIVIDE_BY_ZERO: u32 = 4;
/// Integer overflow on a trapping op.
pub const HOST_TRAP_INTEGER_OVERFLOW: u32 = 5;
/// f32/f64 → int conversion out of range.
pub const HOST_TRAP_INVALID_CONVERSION_TO_INTEGER: u32 = 6;
/// Null reference dereferenced.
pub const HOST_TRAP_NULL_REFERENCE: u32 = 7;
/// GC / reference cast failed.
pub const HOST_TRAP_CAST_FAILURE: u32 = 8;
/// Stack overflow.
pub const HOST_TRAP_STACK_OVERFLOW: u32 = 9;
/// Cooperative interrupt fired.
pub const HOST_TRAP_INTERRUPTED: u32 = 10;
/// Everything else — engine-classifiable but not one of the above.
pub const HOST_TRAP_OTHER: u32 = 11;

/// Value-type discriminators in the args/results frame. Match
/// runtime-guest's `host_imports.rs::HOST_VT_*` constants.
pub const HOST_VT_I32: u32 = 0;
/// 64-bit integer.
pub const HOST_VT_I64: u32 = 1;
/// 32-bit float.
pub const HOST_VT_F32: u32 = 2;
/// 64-bit float.
pub const HOST_VT_F64: u32 = 3;
/// 128-bit SIMD vector.
pub const HOST_VT_V128: u32 = 4;
/// Function reference.
pub const HOST_VT_FUNCREF: u32 = 5;
/// External reference (host slot id).
pub const HOST_VT_EXTERNREF: u32 = 6;

/// Host-side error type that can flow through Rust before it's written
/// into a runtime-guest error slot.
#[derive(Debug, Clone)]
pub struct HostError {
    /// One of the `HOST_ERR_*` constants above.
    pub tag: u32,
    /// Trap-code sub-tag when `tag == HOST_ERR_TRAP`; 0 otherwise.
    pub sub: u32,
    /// Human message. Not part of the ABI — currently NOT written to
    /// guest memory (msg_ptr stays 0).
    pub message: String,
}

impl HostError {
    /// New error with tag + message; `sub` defaults to 0.
    #[must_use]
    pub fn new(tag: u32, message: impl Into<String>) -> Self {
        Self {
            tag,
            sub: 0,
            message: message.into(),
        }
    }

    /// New trap error with an explicit trap-code sub-tag.
    #[must_use]
    pub fn trap(sub: u32, message: impl Into<String>) -> Self {
        Self {
            tag: HOST_ERR_TRAP,
            sub,
            message: message.into(),
        }
    }
}
