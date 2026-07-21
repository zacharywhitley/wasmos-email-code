//! Wire format for wasmos-daemon <-> wasmos-client RPC.
//!
//! The codec is deliberately hand-rolled instead of relying on serde
//! or protobuf so that RPC values and in-process values (defined by
//! the `tegmentum:runtime` WIT) can be encoded bit-identically. When
//! WIT grows a new value shape (option, result, record, variant), we
//! add a tag here and both sides pick it up — no schema-negotiation
//! footwork, no lossy JSON hop.
//!
//! ## Frame layout
//!
//! ```text
//! | u32 LE length | payload (length bytes)                             |
//! ```
//!
//! `length` counts only the payload. Max frame size is enforced by the
//! reader (default 64 MiB, override per-transport). The payload is:
//!
//! ```text
//! | u8 msg_type | u32 LE corr_id | u8 method_tag | method-specific body |
//! ```
//!
//! `msg_type` is one of:
//!   - `0x01` request
//!   - `0x02` response (success)
//!   - `0x03` error
//!   - `0x04` event (server-initiated stream, no corr_id required by
//!            semantics but the wire slot is present for framing)
//!
//! Requests use `method_tag` to name the operation. Responses reuse
//! the same tag as an assertion — mismatched tag = protocol error.
//! Errors carry a portable `Error` payload matching `tegmentum:runtime
//! /types.error`.
//!
//! ## Value codec
//!
//! Values (`tegmentum:runtime/types.value`) are `u8 tag + payload`:
//!
//! ```text
//! 0x00 VNull
//! 0x01 VI32    (i32  LE, 4 bytes)
//! 0x02 VI64    (i64  LE, 8 bytes)
//! 0x03 VF32    (f32  LE, 4 bytes)
//! 0x04 VF64    (f64  LE, 8 bytes)
//! 0x05 VString (u32 LE len + utf8 bytes)
//! 0x06 VBytes  (u32 LE len + raw bytes)
//! ```
//!
//! Tags `0x10..=0x1F` are reserved for compound types the WIT will
//! grow into: `option`, `result`, `list`, `record`, `variant`,
//! `enum`, `tuple`, resource-handle. Adding a new tag is a compatible
//! change so long as senders default to unknown-tag → protocol error
//! and never mint a compound tag against an old peer without prior
//! feature negotiation. Feature negotiation lives in the
//! `authenticate` handshake (see `HandshakeAck::features`).
//!
//! ## WIT invariant (drift guard)
//!
//! This codec is the hand-maintained wire mirror of five types in
//! the `tegmentum:runtime@0.1.0` package's `types` interface. The
//! canonical WIT source lives at
//! `wit/deps/tegmentum-runtime/types.wit` (repo-relative). Rust
//! types on the left, WIT declarations on the right:
//!
//! | Rust                | WIT                             |
//! |---------------------|---------------------------------|
//! | `Value`             | `variant value`                 |
//! | `Error`             | `record error`                  |
//! | `ErrorKind`         | `enum error-kind`               |
//! | `Capability`        | `record capability`             |
//! | `ResourceLimits`    | `record resource-limits`        |
//!
//! Nothing in the compile graph enforces this mirror — no codegen,
//! no shared crate. The two files are kept in step by discipline.
//! After the Phase 2 repo split the WIT source moves out of this
//! repo entirely, so the discipline gets weaker; that is precisely
//! why we care about a drift guard now.
//!
//! Rules:
//!
//! 1. **Adding a variant arm, enum case, or record field here**
//!    requires the matching addition in `types.wit`. The reverse
//!    also holds: a WIT change without a codec change silently
//!    drops data on the wire.
//! 2. **Deleting or reordering a variant arm / enum case** is a
//!    wire-breaking change — the byte tags in this file (`value_tag`,
//!    `ErrorKind as u8`) are stable ABI. Only do it under a
//!    protocol version bump, not as a routine refactor.
//! 3. **Renaming** on the Rust side is a codec-only change so long
//!    as the tag byte stays put; the tag is the wire ABI, the Rust
//!    identifier is not.
//!
//! A drift-guard test (see `tests::wit_types_mirror_matches_wit_source`)
//! reads `types.wit` at test time and fails loudly if any
//! codec-mirrored variant / enum case is not mentioned in the WIT
//! source. That is intentionally the weakest useful check — it
//! catches "someone deleted the WIT arm and forgot to update the
//! codec (or vice versa)" and not much else, but that is the
//! specific silent-drift bug the split makes likelier.

#![deny(missing_docs)]
#![allow(clippy::result_large_err)]

use std::io::Cursor;

pub mod frame;

/// Codec error surface. Distinct from `Error` (which is the portable
/// application-layer error). A `CodecError` means "we could not
/// serialize / deserialize" and is fatal to the message — the
/// connection can survive if the transport peels off the bad frame
/// and continues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// The reader ran out of bytes mid-decode.
    UnexpectedEof,
    /// A tag or discriminant we don't recognize. When bumping the
    /// protocol version, prefer to add a new tag rather than repurpose
    /// an old one so this stays a clean signal.
    UnknownTag(u8),
    /// A length prefix would push us past the transport's max frame
    /// size or past the end of the payload buffer.
    LengthOverflow,
    /// Bytes claimed to be UTF-8 aren't.
    InvalidUtf8,
    /// The message header advertises one `method_tag`, but a peer
    /// expected a different one. This is a wire-shape bug: unequal
    /// implementations, or a mis-routed frame.
    UnexpectedMethodTag {
        /// Tag we saw on the wire.
        got: u8,
        /// Tag the caller was expecting for the current operation.
        want: u8,
    },
    /// Message-type byte outside the {request, response, error, event}
    /// set.
    InvalidMsgType(u8),
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CodecError::UnexpectedEof => write!(f, "unexpected end of frame"),
            CodecError::UnknownTag(t) => write!(f, "unknown tag 0x{t:02x}"),
            CodecError::LengthOverflow => write!(f, "length prefix overflows buffer"),
            CodecError::InvalidUtf8 => write!(f, "invalid UTF-8 in string"),
            CodecError::UnexpectedMethodTag { got, want } => {
                write!(f, "method-tag mismatch: got 0x{got:02x}, want 0x{want:02x}")
            }
            CodecError::InvalidMsgType(m) => write!(f, "invalid msg_type byte 0x{m:02x}"),
        }
    }
}

impl std::error::Error for CodecError {}

/// Message type discriminant (byte 0 of the payload).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum MsgType {
    Request = 0x01,
    Response = 0x02,
    Error = 0x03,
    Event = 0x04,
}

impl MsgType {
    /// Convert a byte to a `MsgType` or return `InvalidMsgType`. This
    /// is the single fallible step in message-header decode.
    pub fn from_u8(v: u8) -> Result<MsgType, CodecError> {
        match v {
            0x01 => Ok(MsgType::Request),
            0x02 => Ok(MsgType::Response),
            0x03 => Ok(MsgType::Error),
            0x04 => Ok(MsgType::Event),
            other => Err(CodecError::InvalidMsgType(other)),
        }
    }
}

/// RPC method tags. Assigned in ranges to keep the wire self-
/// documenting when someone reads a hexdump:
///
/// - `0x01..=0x0F`: session lifecycle (auth, bye, session-attach)
/// - `0x10..=0x1F`: runtime resource
/// - `0x20..=0x2F`: component resource
/// - `0x30..=0x3F`: instance resource
/// - `0x40..=0x4F`: invoke + jobs
/// - `0x50..=0x5F`: info + capabilities
/// - `0x80..=0xFF`: admin (crossing session boundaries; require
///                  `admin` scope on the token)
///
/// Numbers are stable — don't renumber. Add new tags at the end of
/// their range.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum MethodTag {
    Authenticate = 0x01,
    Bye = 0x02,

    RuntimeNew = 0x10,
    RuntimeDrop = 0x11,

    ComponentFromBytes = 0x20,
    ComponentDrop = 0x21,

    InstanceFromComponent = 0x30,
    InstanceDrop = 0x31,

    InvokeAwait = 0x40,
    /// Start a background invocation. Returns a job handle right away;
    /// the guest keeps running on the daemon while the client detaches,
    /// polls, awaits, or cancels via the tags below.
    InvokeSubmit = 0x41,
    /// Non-blocking peek at a job's current `JobState`.
    JobPoll = 0x42,
    /// Block until the job reaches a terminal state, then return that
    /// state.
    JobAwait = 0x43,
    /// Cooperatively interrupt a running job. Signals cancellation via
    /// engine epoch bump; the guest traps at its next epoch check.
    JobCancel = 0x44,
    /// Tell the daemon the client is walking away from the job — the
    /// daemon keeps the job running and holds the result until it's
    /// awaited by any client on the same session.
    JobDetach = 0x45,

    GetInfo = 0x50,
    // Reserved: Supports=0x51.

    // Admin (0x80..=0xFF). Every admin method requires the token to
    // carry the `admin` scope — the server checks before dispatch.
    ListSessions = 0x80,
    SessionInspect = 0x81,
    SessionClose = 0x82,
    DaemonStatus = 0x83,
    // Reserved for later admin methods: ListJobs=0x84, JobInspect,
    // JobCancelAdmin.
    /// Revoke a token by its `jti` (16 raw bytes on the wire).
    /// Persists to the daemon's revocation denylist. Requires `admin`.
    TokenRevoke = 0x85,
}

impl MethodTag {
    /// Convert a byte to a `MethodTag`. Unknown tags surface as
    /// `CodecError::UnknownTag` — that's what makes forward-compat
    /// adds safe: an older peer sees the new tag and cleanly refuses
    /// instead of misinterpreting.
    pub fn from_u8(v: u8) -> Result<MethodTag, CodecError> {
        match v {
            0x01 => Ok(MethodTag::Authenticate),
            0x02 => Ok(MethodTag::Bye),
            0x10 => Ok(MethodTag::RuntimeNew),
            0x11 => Ok(MethodTag::RuntimeDrop),
            0x20 => Ok(MethodTag::ComponentFromBytes),
            0x21 => Ok(MethodTag::ComponentDrop),
            0x30 => Ok(MethodTag::InstanceFromComponent),
            0x31 => Ok(MethodTag::InstanceDrop),
            0x40 => Ok(MethodTag::InvokeAwait),
            0x41 => Ok(MethodTag::InvokeSubmit),
            0x42 => Ok(MethodTag::JobPoll),
            0x43 => Ok(MethodTag::JobAwait),
            0x44 => Ok(MethodTag::JobCancel),
            0x45 => Ok(MethodTag::JobDetach),
            0x50 => Ok(MethodTag::GetInfo),
            0x80 => Ok(MethodTag::ListSessions),
            0x81 => Ok(MethodTag::SessionInspect),
            0x82 => Ok(MethodTag::SessionClose),
            0x83 => Ok(MethodTag::DaemonStatus),
            0x85 => Ok(MethodTag::TokenRevoke),
            other => Err(CodecError::UnknownTag(other)),
        }
    }
}

/// Value tags (byte 0 of a value payload). Compound tags are reserved
/// but not implemented in MVP; they land as the WIT grows.
#[allow(missing_docs)]
pub mod value_tag {
    pub const V_NULL: u8 = 0x00;
    pub const V_I32: u8 = 0x01;
    pub const V_I64: u8 = 0x02;
    pub const V_F32: u8 = 0x03;
    pub const V_F64: u8 = 0x04;
    pub const V_STRING: u8 = 0x05;
    pub const V_BYTES: u8 = 0x06;
    // 0x10..=0x1F reserved for compound (option, result, list, record,
    // variant, tuple, resource-handle).
}

/// Portable value. Mirrors `tegmentum:runtime/types.value` — every
/// variant in the WIT MUST have a corresponding arm here so no
/// round-trip lossiness sneaks in.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub enum Value {
    VNull,
    VI32(i32),
    VI64(i64),
    VF32(f32),
    VF64(f64),
    VString(String),
    VBytes(Vec<u8>),
}

/// Portable error taxonomy. Mirrors `tegmentum:runtime/types.error-
/// kind`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ErrorKind {
    NotFound = 0,
    AlreadyExists = 1,
    PermissionDenied = 2,
    ResourceExhausted = 3,
    InvalidArgument = 4,
    Internal = 5,
}

impl ErrorKind {
    /// Decode from wire byte. Unknown discriminants are a protocol
    /// bug; refuse instead of guessing.
    pub fn from_u8(v: u8) -> Result<ErrorKind, CodecError> {
        match v {
            0 => Ok(ErrorKind::NotFound),
            1 => Ok(ErrorKind::AlreadyExists),
            2 => Ok(ErrorKind::PermissionDenied),
            3 => Ok(ErrorKind::ResourceExhausted),
            4 => Ok(ErrorKind::InvalidArgument),
            5 => Ok(ErrorKind::Internal),
            other => Err(CodecError::UnknownTag(other)),
        }
    }
}

/// Portable application error. Mirrors `tegmentum:runtime/types.
/// error`. Carried in the body of an `Error` message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Error {
    pub message: String,
    pub kind: ErrorKind,
}

/// Portable capability grant. Mirrors `tegmentum:runtime/types.
/// capability`. `scope`'s absence = the whole capability with no
/// further narrowing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Capability {
    pub name: String,
    pub scope: Option<String>,
}

/// Portable resource-limits record. Mirrors `tegmentum:runtime/types.
/// resource-limits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(missing_docs)]
pub struct ResourceLimits {
    pub max_memory_bytes: Option<u64>,
    pub cycle_budget: Option<u64>,
}

/// Portable runtime-info record. Mirrors `tegmentum:runtime/info.
/// runtime-info`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct RuntimeInfo {
    pub name: String,
    pub version: String,
    pub features: Vec<String>,
}

/// One row of `wasmosctl sessions list`. Carries enough for a
/// human-readable table without leaking any interior handle values —
/// admins care about the shape of a session, not its handle-space
/// layout.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct SessionSummary {
    pub name: String,
    pub runtimes: u32,
    pub components: u32,
    pub instances: u32,
}

/// Response body for `DaemonStatus`. Kept intentionally small — this
/// call is expected to be cheap and unauthenticated-in-spirit (a health
/// probe), so no per-session iteration goes into it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct DaemonStatus {
    pub daemon_version: String,
    pub session_count: u32,
    pub uptime_seconds: u64,
}

/// Wire tags for `JobState`. Reserved values slot into the same
/// pattern used elsewhere (unknown → protocol error).
#[allow(missing_docs)]
pub mod job_state_tag {
    pub const RUNNING: u8 = 0x00;
    pub const FINISHED: u8 = 0x01;
    pub const FAILED: u8 = 0x02;
    pub const CANCELLED: u8 = 0x03;
}

/// State of a submitted job. Mirrors the daemon-side job state
/// machine: a job starts as `Running` and reaches exactly one terminal
/// state (`Finished`, `Failed`, or `Cancelled`) from which it never
/// leaves.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub enum JobState {
    Running,
    Finished(Vec<Value>),
    Failed(Error),
    Cancelled,
}

/// Encode a `JobState`.
pub fn write_job_state(w: &mut Writer, s: &JobState) {
    match s {
        JobState::Running => w.u8(job_state_tag::RUNNING),
        JobState::Finished(vs) => {
            w.u8(job_state_tag::FINISHED);
            w.list(vs, |w, v| write_value(w, v));
        }
        JobState::Failed(e) => {
            w.u8(job_state_tag::FAILED);
            write_error(w, e);
        }
        JobState::Cancelled => w.u8(job_state_tag::CANCELLED),
    }
}

/// Decode a `JobState`.
pub fn read_job_state(r: &mut Reader<'_>) -> Result<JobState, CodecError> {
    match r.u8()? {
        job_state_tag::RUNNING => Ok(JobState::Running),
        job_state_tag::FINISHED => Ok(JobState::Finished(r.list(read_value)?)),
        job_state_tag::FAILED => Ok(JobState::Failed(read_error(r)?)),
        job_state_tag::CANCELLED => Ok(JobState::Cancelled),
        other => Err(CodecError::UnknownTag(other)),
    }
}

/// Opaque handle to a daemon-side resource. Type is enforced by the
/// method: `RuntimeNew` returns a handle only usable as a runtime
/// arg, etc. The daemon rejects mis-typed handles with
/// `InvalidArgument`. u64 gives head-room for handle-per-request
/// designs later without a wire change.
pub type Handle = u64;

// -----------------------------------------------------------------------------
// Low-level primitives — LE readers/writers over a byte buffer.
// -----------------------------------------------------------------------------

/// A read cursor over a payload slice. Wraps `std::io::Cursor` to
/// avoid the noise of matching Vec/Slice everywhere and to funnel
/// EOF into `CodecError::UnexpectedEof`.
pub struct Reader<'a> {
    cur: Cursor<&'a [u8]>,
}

impl<'a> Reader<'a> {
    /// Wrap a byte slice for decoding.
    pub fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { cur: Cursor::new(buf) }
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], CodecError> {
        let buf = *self.cur.get_ref();
        let start = self.cur.position() as usize;
        let end = start.checked_add(n).ok_or(CodecError::LengthOverflow)?;
        if end > buf.len() {
            return Err(CodecError::UnexpectedEof);
        }
        self.cur.set_position(end as u64);
        Ok(&buf[start..end])
    }

    /// Decode a `u8`.
    pub fn u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.read_bytes(1)?[0])
    }

    /// Decode a `u32` (little-endian).
    pub fn u32(&mut self) -> Result<u32, CodecError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Decode a `u64` (little-endian).
    pub fn u64(&mut self) -> Result<u64, CodecError> {
        let b = self.read_bytes(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    /// Decode an `i32` (little-endian).
    pub fn i32(&mut self) -> Result<i32, CodecError> {
        Ok(self.u32()? as i32)
    }

    /// Decode an `i64` (little-endian).
    pub fn i64(&mut self) -> Result<i64, CodecError> {
        Ok(self.u64()? as i64)
    }

    /// Decode an `f32` (IEEE 754 little-endian).
    pub fn f32(&mut self) -> Result<f32, CodecError> {
        Ok(f32::from_bits(self.u32()?))
    }

    /// Decode an `f64` (IEEE 754 little-endian).
    pub fn f64(&mut self) -> Result<f64, CodecError> {
        Ok(f64::from_bits(self.u64()?))
    }

    /// Decode a length-prefixed byte string (`u32 LE len + bytes`).
    pub fn bytes(&mut self) -> Result<Vec<u8>, CodecError> {
        let n = self.u32()? as usize;
        Ok(self.read_bytes(n)?.to_vec())
    }

    /// Decode a length-prefixed UTF-8 string.
    pub fn string(&mut self) -> Result<String, CodecError> {
        let raw = self.bytes()?;
        String::from_utf8(raw).map_err(|_| CodecError::InvalidUtf8)
    }

    /// Decode `option<T>` — a leading `u8` presence byte (`0` = none,
    /// `1` = some) followed by the inner payload.
    pub fn option<T>(&mut self, f: impl FnOnce(&mut Reader<'a>) -> Result<T, CodecError>) -> Result<Option<T>, CodecError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(f(self)?)),
            other => Err(CodecError::UnknownTag(other)),
        }
    }

    /// Decode `list<T>` — `u32 LE count` then `count` copies of the
    /// inner encoding.
    pub fn list<T>(&mut self, mut f: impl FnMut(&mut Reader<'a>) -> Result<T, CodecError>) -> Result<Vec<T>, CodecError> {
        let n = self.u32()? as usize;
        let mut out = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            out.push(f(self)?);
        }
        Ok(out)
    }

    /// Return `true` if the cursor has consumed the whole payload.
    pub fn is_at_end(&self) -> bool {
        (self.cur.position() as usize) == self.cur.get_ref().len()
    }
}

/// A write buffer for encoders. Just a typed wrapper around a `Vec`.
#[derive(Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    /// Create an empty writer.
    pub fn new() -> Writer {
        Writer::default()
    }

    /// Create a writer with a pre-sized backing buffer.
    pub fn with_capacity(cap: usize) -> Writer {
        Writer { buf: Vec::with_capacity(cap) }
    }

    /// Encode a `u8`.
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Encode a `u32` (little-endian).
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Encode a `u64` (little-endian).
    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Encode an `i32` (little-endian).
    pub fn i32(&mut self, v: i32) {
        self.u32(v as u32);
    }

    /// Encode an `i64` (little-endian).
    pub fn i64(&mut self, v: i64) {
        self.u64(v as u64);
    }

    /// Encode an `f32` (IEEE 754 little-endian).
    pub fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }

    /// Encode an `f64` (IEEE 754 little-endian).
    pub fn f64(&mut self, v: f64) {
        self.u64(v.to_bits());
    }

    /// Encode a length-prefixed byte string.
    pub fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.buf.extend_from_slice(v);
    }

    /// Encode a length-prefixed UTF-8 string.
    pub fn string(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }

    /// Encode an `option<T>` with a presence byte.
    pub fn option<T>(&mut self, v: &Option<T>, f: impl FnOnce(&mut Writer, &T)) {
        match v {
            None => self.u8(0),
            Some(inner) => {
                self.u8(1);
                f(self, inner);
            }
        }
    }

    /// Encode a `list<T>` with a `u32` count prefix.
    pub fn list<T>(&mut self, items: &[T], mut f: impl FnMut(&mut Writer, &T)) {
        self.u32(items.len() as u32);
        for item in items {
            f(self, item);
        }
    }

    /// Consume the writer, returning the accumulated bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Borrow the current bytes without consuming.
    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    /// Append raw bytes (no length prefix). Used when stitching a
    /// header writer onto a body writer.
    pub fn extend_from_slice(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }
}

// -----------------------------------------------------------------------------
// Value / Error / Capability / ResourceLimits / RuntimeInfo codecs.
// -----------------------------------------------------------------------------

/// Encode a `Value`.
pub fn write_value(w: &mut Writer, v: &Value) {
    match v {
        Value::VNull => w.u8(value_tag::V_NULL),
        Value::VI32(x) => {
            w.u8(value_tag::V_I32);
            w.i32(*x);
        }
        Value::VI64(x) => {
            w.u8(value_tag::V_I64);
            w.i64(*x);
        }
        Value::VF32(x) => {
            w.u8(value_tag::V_F32);
            w.f32(*x);
        }
        Value::VF64(x) => {
            w.u8(value_tag::V_F64);
            w.f64(*x);
        }
        Value::VString(s) => {
            w.u8(value_tag::V_STRING);
            w.string(s);
        }
        Value::VBytes(b) => {
            w.u8(value_tag::V_BYTES);
            w.bytes(b);
        }
    }
}

/// Decode a `Value`.
pub fn read_value(r: &mut Reader<'_>) -> Result<Value, CodecError> {
    match r.u8()? {
        value_tag::V_NULL => Ok(Value::VNull),
        value_tag::V_I32 => Ok(Value::VI32(r.i32()?)),
        value_tag::V_I64 => Ok(Value::VI64(r.i64()?)),
        value_tag::V_F32 => Ok(Value::VF32(r.f32()?)),
        value_tag::V_F64 => Ok(Value::VF64(r.f64()?)),
        value_tag::V_STRING => Ok(Value::VString(r.string()?)),
        value_tag::V_BYTES => Ok(Value::VBytes(r.bytes()?)),
        other => Err(CodecError::UnknownTag(other)),
    }
}

/// Encode an `Error`.
pub fn write_error(w: &mut Writer, e: &Error) {
    w.string(&e.message);
    w.u8(e.kind as u8);
}

/// Decode an `Error`.
pub fn read_error(r: &mut Reader<'_>) -> Result<Error, CodecError> {
    let message = r.string()?;
    let kind = ErrorKind::from_u8(r.u8()?)?;
    Ok(Error { message, kind })
}

/// Encode a `Capability`.
pub fn write_capability(w: &mut Writer, c: &Capability) {
    w.string(&c.name);
    w.option(&c.scope, |w, s| w.string(s));
}

/// Decode a `Capability`.
pub fn read_capability(r: &mut Reader<'_>) -> Result<Capability, CodecError> {
    let name = r.string()?;
    let scope = r.option(|r| r.string())?;
    Ok(Capability { name, scope })
}

/// Encode a `ResourceLimits`.
pub fn write_resource_limits(w: &mut Writer, l: &ResourceLimits) {
    w.option(&l.max_memory_bytes, |w, x| w.u64(*x));
    w.option(&l.cycle_budget, |w, x| w.u64(*x));
}

/// Decode a `ResourceLimits`.
pub fn read_resource_limits(r: &mut Reader<'_>) -> Result<ResourceLimits, CodecError> {
    let max_memory_bytes = r.option(|r| r.u64())?;
    let cycle_budget = r.option(|r| r.u64())?;
    Ok(ResourceLimits { max_memory_bytes, cycle_budget })
}

/// Encode a `RuntimeInfo`.
pub fn write_runtime_info(w: &mut Writer, i: &RuntimeInfo) {
    w.string(&i.name);
    w.string(&i.version);
    w.list(&i.features, |w, f| w.string(f));
}

/// Decode a `RuntimeInfo`.
pub fn read_runtime_info(r: &mut Reader<'_>) -> Result<RuntimeInfo, CodecError> {
    let name = r.string()?;
    let version = r.string()?;
    let features = r.list(|r| r.string())?;
    Ok(RuntimeInfo { name, version, features })
}

/// Encode a `SessionSummary`.
pub fn write_session_summary(w: &mut Writer, s: &SessionSummary) {
    w.string(&s.name);
    w.u32(s.runtimes);
    w.u32(s.components);
    w.u32(s.instances);
}

/// Decode a `SessionSummary`.
pub fn read_session_summary(r: &mut Reader<'_>) -> Result<SessionSummary, CodecError> {
    let name = r.string()?;
    let runtimes = r.u32()?;
    let components = r.u32()?;
    let instances = r.u32()?;
    Ok(SessionSummary { name, runtimes, components, instances })
}

/// Encode a `DaemonStatus`.
pub fn write_daemon_status(w: &mut Writer, s: &DaemonStatus) {
    w.string(&s.daemon_version);
    w.u32(s.session_count);
    w.u64(s.uptime_seconds);
}

/// Decode a `DaemonStatus`.
pub fn read_daemon_status(r: &mut Reader<'_>) -> Result<DaemonStatus, CodecError> {
    let daemon_version = r.string()?;
    let session_count = r.u32()?;
    let uptime_seconds = r.u64()?;
    Ok(DaemonStatus { daemon_version, session_count, uptime_seconds })
}

// -----------------------------------------------------------------------------
// Frame header helpers.
// -----------------------------------------------------------------------------

/// Byte size of a header on the wire. Kept as a const so readers
/// that peel off the body without holding a live `Reader` (like the
/// client's demux loop) don't hardcode a magic number.
pub const HEADER_LEN: usize = 6;

/// Header bytes at the start of every payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Message type.
    pub msg_type: MsgType,
    /// Correlation id — echoed back in a response so the client can
    /// pair request with reply on a multiplexed connection.
    pub corr_id: u32,
    /// Method tag — same on request and response for a matching pair.
    /// On `Error` messages it names the method that failed.
    pub method_tag: MethodTag,
}

impl Header {
    /// Encode this header into `w`. Body writer follows immediately.
    pub fn write(&self, w: &mut Writer) {
        w.u8(self.msg_type as u8);
        w.u32(self.corr_id);
        w.u8(self.method_tag as u8);
    }

    /// Read a header from `r`. Body reader follows immediately.
    pub fn read(r: &mut Reader<'_>) -> Result<Header, CodecError> {
        let msg_type = MsgType::from_u8(r.u8()?)?;
        let corr_id = r.u32()?;
        let method_tag = MethodTag::from_u8(r.u8()?)?;
        Ok(Header { msg_type, corr_id, method_tag })
    }
}

/// Build a full request payload (header + body). The caller writes
/// method-specific args into the returned `Writer` after this returns
/// — the header is already appended.
pub fn request(corr_id: u32, method: MethodTag) -> Writer {
    let mut w = Writer::with_capacity(16);
    Header {
        msg_type: MsgType::Request,
        corr_id,
        method_tag: method,
    }
    .write(&mut w);
    w
}

/// Build a full response payload (header + body). Same rule as
/// `request`: the caller writes method-specific results into the
/// returned `Writer`.
pub fn response(corr_id: u32, method: MethodTag) -> Writer {
    let mut w = Writer::with_capacity(16);
    Header {
        msg_type: MsgType::Response,
        corr_id,
        method_tag: method,
    }
    .write(&mut w);
    w
}

/// Build a full error payload. Body is one `Error` value.
pub fn error(corr_id: u32, method: MethodTag, err: &Error) -> Vec<u8> {
    let mut w = Writer::with_capacity(64);
    Header {
        msg_type: MsgType::Error,
        corr_id,
        method_tag: method,
    }
    .write(&mut w);
    write_error(&mut w, err);
    w.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_roundtrip() {
        for v in [
            Value::VNull,
            Value::VI32(42),
            Value::VI32(i32::MIN),
            Value::VI64(-1),
            Value::VF32(3.14),
            Value::VF64(f64::INFINITY),
            Value::VString("hello".into()),
            Value::VBytes(vec![0, 1, 2, 255]),
        ] {
            let mut w = Writer::new();
            write_value(&mut w, &v);
            let bytes = w.into_bytes();
            let mut r = Reader::new(&bytes);
            let got = read_value(&mut r).expect("decode");
            assert_eq!(v, got);
            assert!(r.is_at_end(), "trailing bytes for {v:?}");
        }
    }

    #[test]
    fn error_roundtrip() {
        let e = Error {
            message: "boom".into(),
            kind: ErrorKind::ResourceExhausted,
        };
        let mut w = Writer::new();
        write_error(&mut w, &e);
        let bytes = w.into_bytes();
        let got = read_error(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(e, got);
    }

    #[test]
    fn capability_roundtrip() {
        for c in [
            Capability { name: "wasi".into(), scope: None },
            Capability { name: "fs".into(), scope: Some("/tmp".into()) },
        ] {
            let mut w = Writer::new();
            write_capability(&mut w, &c);
            let bytes = w.into_bytes();
            let got = read_capability(&mut Reader::new(&bytes)).unwrap();
            assert_eq!(c, got);
        }
    }

    #[test]
    fn resource_limits_roundtrip() {
        let l = ResourceLimits { max_memory_bytes: Some(64 * 1024 * 1024), cycle_budget: None };
        let mut w = Writer::new();
        write_resource_limits(&mut w, &l);
        let got = read_resource_limits(&mut Reader::new(&w.into_bytes())).unwrap();
        assert_eq!(l, got);
    }

    #[test]
    fn runtime_info_roundtrip() {
        let i = RuntimeInfo {
            name: "wasmtime".into(),
            version: "46.0.1".into(),
            features: vec!["component-model".into(), "wasi:preview2".into()],
        };
        let mut w = Writer::new();
        write_runtime_info(&mut w, &i);
        let got = read_runtime_info(&mut Reader::new(&w.into_bytes())).unwrap();
        assert_eq!(i, got);
    }

    #[test]
    fn session_summary_roundtrip() {
        let s = SessionSummary {
            name: "alice".into(),
            runtimes: 2,
            components: 5,
            instances: 3,
        };
        let mut w = Writer::new();
        write_session_summary(&mut w, &s);
        let got = read_session_summary(&mut Reader::new(&w.into_bytes())).unwrap();
        assert_eq!(s, got);
    }

    #[test]
    fn daemon_status_roundtrip() {
        let s = DaemonStatus {
            daemon_version: "0.1.0".into(),
            session_count: 4,
            uptime_seconds: 12345,
        };
        let mut w = Writer::new();
        write_daemon_status(&mut w, &s);
        let got = read_daemon_status(&mut Reader::new(&w.into_bytes())).unwrap();
        assert_eq!(s, got);
    }

    #[test]
    fn admin_method_tags_roundtrip() {
        for tag in [
            MethodTag::ListSessions,
            MethodTag::SessionInspect,
            MethodTag::SessionClose,
            MethodTag::DaemonStatus,
        ] {
            let byte = tag as u8;
            assert_eq!(MethodTag::from_u8(byte).unwrap(), tag);
            assert!((0x80..=0xFF).contains(&byte), "admin tag out of range: {byte:#x}");
        }
    }

    #[test]
    fn header_roundtrip() {
        let h = Header {
            msg_type: MsgType::Request,
            corr_id: 0x12345678,
            method_tag: MethodTag::InvokeAwait,
        };
        let mut w = Writer::new();
        h.write(&mut w);
        let got = Header::read(&mut Reader::new(&w.into_bytes())).unwrap();
        assert_eq!(h, got);
    }

    #[test]
    fn header_rejects_bad_msg_type() {
        let bytes = [0x99u8, 0, 0, 0, 0, 0x01];
        assert_eq!(
            Header::read(&mut Reader::new(&bytes)).unwrap_err(),
            CodecError::InvalidMsgType(0x99)
        );
    }

    #[test]
    fn header_rejects_unknown_method_tag() {
        let bytes = [0x01u8, 0, 0, 0, 0, 0xFE];
        assert_eq!(
            Header::read(&mut Reader::new(&bytes)).unwrap_err(),
            CodecError::UnknownTag(0xFE)
        );
    }

    #[test]
    fn unexpected_eof_on_short_frame() {
        assert_eq!(
            read_value(&mut Reader::new(&[value_tag::V_I32, 0x01])).unwrap_err(),
            CodecError::UnexpectedEof,
        );
    }

    #[test]
    fn job_state_roundtrip() {
        for s in [
            JobState::Running,
            JobState::Finished(vec![Value::VI32(42), Value::VString("ok".into())]),
            JobState::Failed(Error {
                message: "boom".into(),
                kind: ErrorKind::Internal,
            }),
            JobState::Cancelled,
        ] {
            let mut w = Writer::new();
            write_job_state(&mut w, &s);
            let bytes = w.into_bytes();
            let mut r = Reader::new(&bytes);
            let got = read_job_state(&mut r).expect("decode");
            assert_eq!(s, got);
            assert!(r.is_at_end(), "trailing bytes for {s:?}");
        }
    }

    #[test]
    fn job_state_rejects_unknown_tag() {
        let bytes = [0x99u8];
        assert_eq!(
            read_job_state(&mut Reader::new(&bytes)).unwrap_err(),
            CodecError::UnknownTag(0x99),
        );
    }

    #[test]
    fn job_method_tags_decode() {
        for (byte, expect) in [
            (0x41u8, MethodTag::InvokeSubmit),
            (0x42, MethodTag::JobPoll),
            (0x43, MethodTag::JobAwait),
            (0x44, MethodTag::JobCancel),
            (0x45, MethodTag::JobDetach),
        ] {
            assert_eq!(MethodTag::from_u8(byte).unwrap(), expect);
        }
    }

    #[test]
    fn string_rejects_invalid_utf8() {
        let mut w = Writer::new();
        w.u32(2);
        w.u8(0xFF);
        w.u8(0xFE);
        let bytes = w.into_bytes();
        let mut r = Reader::new(&bytes);
        assert_eq!(r.string().unwrap_err(), CodecError::InvalidUtf8);
    }

    /// Drift guard for the WIT invariant documented at the top of
    /// this file. See the "WIT invariant (drift guard)" section for
    /// the full rules; the short version is that this codec
    /// hand-mirrors five types in `tegmentum:runtime@0.1.0`'s
    /// `types` interface, and this test is the only automated check
    /// that they still line up.
    ///
    /// TODO(phase-2-split): after the Phase 2 repo split, the WIT
    /// tree lives in `wasmos-runtime`, not in this repo. The
    /// `include_str!` path below needs to be retargeted at the
    /// vendored / submoduled copy in the new `wasmos` repo — most
    /// likely still `../../wit/deps/tegmentum-runtime/types.wit`
    /// under a submodule root, but the split team should confirm
    /// the exact layout and update this one path. If the file goes
    /// missing entirely, the build fails at `include_str!` — that
    /// is deliberate: no WIT source, no drift guard, no ship.
    #[test]
    fn wit_types_mirror_matches_wit_source() {
        // The path is relative to THIS file (src/lib.rs). Two levels
        // up gets us to the repo root, from which the WIT deps tree
        // hangs. Verified against the current repo layout — see
        // TODO(phase-2-split) above for what changes post-split.
        const WIT_SRC: &str =
            include_str!("../../wit/deps/tegmentum-runtime/types.wit");

        // Reverse-lookup log for reviewer eyes on failure: every
        // top-level type declared in types.wit, harvested with a
        // trivial line-scan. This is deliberately NOT a WIT parser
        // — if the WIT ever uses an indent style that confuses this
        // scan, worst case we log an incomplete list, which does
        // not affect the pass/fail below. The pass/fail is driven
        // purely by the substring check further down.
        let mut declared_in_wit: Vec<String> = Vec::new();
        for line in WIT_SRC.lines() {
            let trimmed = line.trim_start();
            for kw in ["variant ", "record ", "enum "] {
                if let Some(rest) = trimmed.strip_prefix(kw) {
                    if let Some(raw) = rest.split_whitespace().next() {
                        let name = raw.trim_end_matches('{');
                        if !name.is_empty() {
                            declared_in_wit.push(name.to_string());
                        }
                    }
                }
            }
        }

        // Substring names the codec asserts must appear in the WIT
        // source. Left column: the Rust identifier that mirrors it
        // (informational only — printed on failure so the review
        // note tells you exactly which Rust site to look at). Right
        // column: the exact kebab-case token WIT uses.
        //
        // A case-sensitive substring match on the WIT token is
        // enough — false positives (a token showing up only in a
        // WIT comment) are harmless for a drift guard; the risk we
        // are hedging against is a token that ISN'T in the WIT at
        // all because someone deleted it and shipped the codec side
        // unchanged.
        let mirrored: &[(&str, &str)] = &[
            // Top-level type declarations.
            ("Value (variant)",           "variant value"),
            ("Error (record)",            "record error"),
            ("ErrorKind (enum)",          "enum error-kind"),
            ("Capability (record)",       "record capability"),
            ("ResourceLimits (record)",   "record resource-limits"),
            // `variant value` arms.
            ("Value::VNull",              "v-null"),
            ("Value::VI32",               "v-i32"),
            ("Value::VI64",               "v-i64"),
            ("Value::VF32",               "v-f32"),
            ("Value::VF64",               "v-f64"),
            ("Value::VString",            "v-string"),
            ("Value::VBytes",             "v-bytes"),
            // `enum error-kind` arms.
            ("ErrorKind::NotFound",           "not-found"),
            ("ErrorKind::AlreadyExists",      "already-exists"),
            ("ErrorKind::PermissionDenied",   "permission-denied"),
            ("ErrorKind::ResourceExhausted",  "resource-exhausted"),
            ("ErrorKind::InvalidArgument",    "invalid-argument"),
            ("ErrorKind::Internal",           "internal"),
        ];

        let missing: Vec<(&str, &str)> = mirrored
            .iter()
            .copied()
            .filter(|(_, wit_name)| !WIT_SRC.contains(wit_name))
            .collect();

        assert!(
            missing.is_empty(),
            "\n\
             WIT drift detected: wasmos-rpc-codec mirrors these variants,\n\
             but the matching declaration / arm is missing from\n\
             wit/deps/tegmentum-runtime/types.wit.\n\
             \n\
             Missing (rust_site, expected_wit_token):\n{missing:#?}\n\
             \n\
             Top-level types currently declared in types.wit:\n{declared_in_wit:#?}\n\
             \n\
             Fix: reconcile wasmos-rpc-codec/src/lib.rs with types.wit —\n\
             both directions. See the \"WIT invariant\" section at the top\n\
             of src/lib.rs for the rules.\n",
        );
    }
}
