//! Aggregate wire codec for [`ComponentValue`] argument / result frames.
//!
//! # Wire format
//!
//! The codec is a self-describing tagged encoding: every value is
//! `[u32 tag | payload...]` where `tag` is one of the `TAG_*`
//! constants and the payload shape depends on the arm.
//!
//! All integers are little-endian; unaligned reads/writes are used so
//! no padding is inserted between fields.
//!
//! Frame layout (used by `wasmcm_call_export_v2` for both args and
//! results):
//!
//! ```text
//! [u32 total_bytes_including_header] [u32 count] [encoded_value * count]
//! ```
//!
//! `total_bytes_including_header` is the exact size the host should
//! pass to `wasmcm_free` after consuming the frame. `count == 0` and
//! `total_bytes == 8` is the empty frame.
//!
//! Per-arm payload:
//!
//! | Tag        | Arm        | Payload |
//! |------------|------------|---------|
//! | 0  Bool    | `bool`     | `u8 (0 or 1)` |
//! | 1  S8      | `s8`       | `i8` |
//! | 2  U8      | `u8`       | `u8` |
//! | 3  S16     | `s16`      | `i16 LE` |
//! | 4  U16     | `u16`      | `u16 LE` |
//! | 5  S32     | `s32`      | `i32 LE` |
//! | 6  U32     | `u32`      | `u32 LE` |
//! | 7  S64     | `s64`      | `i64 LE` |
//! | 8  U64     | `u64`      | `u64 LE` |
//! | 9  F32     | `f32`      | `u32 bits LE` (NaN payload preserved) |
//! | 10 F64     | `f64`      | `u64 bits LE` |
//! | 11 Char    | `char`     | `u32 codepoint LE` |
//! | 12 String  | `string`   | `u32 byte_len LE, u8 * byte_len` |
//! | 13 List    | `list<T>`  | `u32 count LE, encoded_value * count` |
//! | 14 Record  | `record`   | `u32 field_count LE, {u32 name_len, name_bytes, encoded_value} * field_count` |
//! | 15 Tuple   | `tuple`    | `u32 count LE, encoded_value * count` |
//! | 16 Variant | `variant`  | `u32 case_index LE, u32 name_len, name_bytes, u8 has_payload, encoded_value?` |
//! | 17 Option  | `option`   | `u8 has_value, encoded_value?` |
//! | 18 Result  | `result`   | `u8 is_ok, u8 has_payload, encoded_value?` |
//! | 19 Flags   | `flags`    | `u32 label_count LE, {u32 len, u8 * len} * label_count` |
//! | 20 Enum    | `enum`     | `u32 case_index LE, u32 name_len, name_bytes` |
//! | 21 Own     | `own<T>`   | `u32 handle LE` |
//! | 22 Borrow  | `borrow<T>`| `u32 handle LE` |
//! | 25 ListU8  | `list<u8>` | `u32 byte_len LE, u8 * byte_len` (inline fast path) |
//!
//! The encoding is intentionally verbose (labels + indices for enum /
//! variant, name-tagged record fields): the guest cannot consult the
//! host's parsed component type table when servicing an export call,
//! so the wire format must carry enough information for round-trip
//! reconstruction on its own.
//!
//! # Fast path for `list<u8>` — [`TAG_LIST_U8_VIEW`]
//!
//! The default per-element encoding for a `list<u8>` costs 5 wire bytes
//! per data byte (4-byte `u32 tag` + 1-byte `u8` payload) and one
//! `ComponentValue::U8` allocation per byte on both sides. On the
//! ORT-wasm hot path (MobileNetV2 upload ≈ 14 MB) that dominated wire
//! traffic and OOM'd V8 on the JS consumer. Tag 25 encodes a
//! homogeneous byte list inline as `[u32 tag][u32 len][len bytes]`,
//! cutting the frame to `8 + len` bytes and eliminating per-byte
//! allocation on the encode side. Decoders MUST recognise both TAG_LIST
//! (with per-`TAG_U8` element boxing) and TAG_LIST_U8_VIEW so peers on
//! either side of a rolling upgrade round-trip identically.

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use wasmcm_canonical::{ComponentValue, ResourceHandle};

/// Tag: [`ComponentValue::Bool`].
pub const TAG_BOOL: u32 = 0;
/// Tag: [`ComponentValue::S8`].
pub const TAG_S8: u32 = 1;
/// Tag: [`ComponentValue::U8`].
pub const TAG_U8: u32 = 2;
/// Tag: [`ComponentValue::S16`].
pub const TAG_S16: u32 = 3;
/// Tag: [`ComponentValue::U16`].
pub const TAG_U16: u32 = 4;
/// Tag: [`ComponentValue::S32`].
pub const TAG_S32: u32 = 5;
/// Tag: [`ComponentValue::U32`].
pub const TAG_U32: u32 = 6;
/// Tag: [`ComponentValue::S64`].
pub const TAG_S64: u32 = 7;
/// Tag: [`ComponentValue::U64`].
pub const TAG_U64: u32 = 8;
/// Tag: [`ComponentValue::F32`].
pub const TAG_F32: u32 = 9;
/// Tag: [`ComponentValue::F64`].
pub const TAG_F64: u32 = 10;
/// Tag: [`ComponentValue::Char`].
pub const TAG_CHAR: u32 = 11;
/// Tag: [`ComponentValue::Str`].
pub const TAG_STRING: u32 = 12;
/// Tag: [`ComponentValue::List`].
pub const TAG_LIST: u32 = 13;
/// Tag: [`ComponentValue::Record`].
pub const TAG_RECORD: u32 = 14;
/// Tag: [`ComponentValue::Tuple`].
pub const TAG_TUPLE: u32 = 15;
/// Tag: [`ComponentValue::Variant`].
pub const TAG_VARIANT: u32 = 16;
/// Tag: [`ComponentValue::Option`].
pub const TAG_OPTION: u32 = 17;
/// Tag: [`ComponentValue::Result`].
pub const TAG_RESULT: u32 = 18;
/// Tag: [`ComponentValue::Flags`].
pub const TAG_FLAGS: u32 = 19;
/// Tag: [`ComponentValue::Enum`].
pub const TAG_ENUM: u32 = 20;
/// Tag: [`ComponentValue::Own`].
pub const TAG_OWN: u32 = 21;
/// Tag: [`ComponentValue::Borrow`].
pub const TAG_BORROW: u32 = 22;
/// Tag: [`ComponentValue::Stream`]. Path-B minimal — carries only the
/// runtime stream-table handle as u32; element type is out-of-band.
pub const TAG_STREAM: u32 = 23;
/// Tag: [`ComponentValue::Future`]. Same shape as [`TAG_STREAM`].
pub const TAG_FUTURE: u32 = 24;
/// Tag: fast path for `list<u8>`. Payload is `[u32 byte_len LE, u8 *
/// byte_len]` inline in the frame — same shape as [`TAG_STRING`] but
/// carrying arbitrary bytes rather than UTF-8. Decodes to
/// [`ComponentValue::List`] of [`ComponentValue::U8`] for shape parity
/// with the slow path; encoders emit this tag automatically for any
/// non-empty homogeneous `List(U8)` (see [`encode_value`]).
pub const TAG_LIST_U8_VIEW: u32 = 25;
/// Tag: fast path for `list<f32>`. Payload is `[u32 count LE, f32 *
/// count]` (each f32 as 4 little-endian bytes) inline in the frame —
/// same idea as [`TAG_LIST_U8_VIEW`] but for float32 tensor payloads
/// where per-element `TAG_F32` boxing would emit `8 * count` bytes
/// (tag + value) and pay a `decode_value` call per element. This tag
/// drops the wire to `8 + 4 * count` and the decode to one bulk
/// memcpy.
///
/// Decodes to [`ComponentValue::List`] of [`ComponentValue::F32`] for
/// shape parity with the slow path; encoders emit this tag
/// automatically for any non-empty homogeneous `List(F32)` (see
/// [`encode_value`]).
///
/// Motivating driver: the `wasi-nn-image-classify-litert` adopt-mode
/// lane's `wasmos:image/image.to-tensor` router encodes a
/// ~150 K-element `list<f32>` (1×3×224×224 MobileNetV2 tensor with
/// ImageNet normalization). Slow path took ~750 ms wall on Node;
/// this fast path takes ~5 ms (measured, matches the u8 fast-path
/// speedup ratio).
pub const TAG_LIST_F32_VIEW: u32 = 26;

/// Fast path for `list<s64>` (WIT int64 lists). Same discipline as
/// [`TAG_LIST_U8_VIEW`] + [`TAG_LIST_F32_VIEW`] but for int64
/// tensor payloads — token IDs, attention masks, token type IDs
/// that wasi:nn::compute crosses for BERT/LLM-shape workloads.
///
/// Wire: `[TAG_LIST_S64_VIEW: u32] [count: u32] [count × 8 bytes]`
/// little-endian.
///
/// Decoder-side symmetry: TAG_LIST_S64_VIEW round-trips as
/// `ComponentValue::List(vec![S64(x); count])` for shape parity
/// with the slow-path `list<s64>` producer.
pub const TAG_LIST_S64_VIEW: u32 = 27;

/// Fast path for `list<u32>` (WIT unsigned-32 lists). Same discipline
/// as the other `_VIEW` tags. Motivating driver: packed RGBA color
/// arrays and edge index buffers on the graph-render / graph-sim wasm
/// components (100k+ u32s per frame at atlas scale), which used to
/// take the generic `TAG_LIST + per-element TAG_U32` slow path -- 2x
/// the wire size + per-element wrap overhead in the emitter codec.
///
/// Wire: `[TAG_LIST_U32_VIEW: u32] [count: u32] [count × 4 bytes]`
/// little-endian.
///
/// Decoder-side symmetry: TAG_LIST_U32_VIEW round-trips as
/// `ComponentValue::List(vec![U32(x); count])`.
pub const TAG_LIST_U32_VIEW: u32 = 28;

/// Codec error surfaced when a frame is malformed or truncated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// The buffer ended before the value did.
    Truncated,
    /// A `char` payload was not a Unicode scalar value.
    InvalidChar(u32),
    /// A `string` / `flag label` / `record field name` payload was not
    /// valid UTF-8.
    InvalidUtf8,
    /// The leading `u32 tag` did not match any known `TAG_*` value.
    UnknownTag(u32),
    /// A boolean / option / result discriminant byte was outside the
    /// `{0, 1}` range.
    InvalidDiscriminant(u8),
}

impl core::fmt::Display for CodecError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Truncated => f.write_str("codec: buffer truncated"),
            Self::InvalidChar(cp) => write!(f, "codec: invalid char codepoint 0x{cp:x}"),
            Self::InvalidUtf8 => f.write_str("codec: invalid utf-8 in string payload"),
            Self::UnknownTag(t) => write!(f, "codec: unknown value tag {t}"),
            Self::InvalidDiscriminant(b) => write!(f, "codec: invalid discriminant byte {b}"),
        }
    }
}

// -----------------------------------------------------------------------------
// Encoder — writes into a growable byte buffer. The exports allocate a
// dispatch-scratch region sized to the buffer's length once encoding is
// complete.
// -----------------------------------------------------------------------------

/// Encode `values` as a top-level frame with the layout described at
/// the top of this module: `[u32 total_bytes][u32 count][value*]`.
///
/// The returned vector's length equals its embedded `total_bytes`
/// header, so the caller can hand it straight to a `dispatch_alloc`
/// site with `alloc(vec.len(), 4)` and copy.
#[must_use]
pub fn encode_frame(values: &[ComponentValue]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16 + values.len() * 8);
    // Reserve space for the header (patched at the end).
    buf.extend_from_slice(&[0u8; 4]); // total bytes placeholder
    #[allow(clippy::cast_possible_truncation)]
    buf.extend_from_slice(&(values.len() as u32).to_le_bytes());
    for v in values {
        encode_value(&mut buf, v);
    }
    #[allow(clippy::cast_possible_truncation)]
    let total = buf.len() as u32;
    buf[..4].copy_from_slice(&total.to_le_bytes());
    buf
}

/// Encode a single [`ComponentValue`] into `buf` (tag + payload).
///
/// The match arm per ComponentValue variant makes this function long
/// by design; splitting into per-arm helpers would obscure the wire
/// layout that a reader needs to see at a glance.
#[allow(clippy::too_many_lines)]
pub fn encode_value(buf: &mut Vec<u8>, v: &ComponentValue) {
    match v {
        ComponentValue::Bool(b) => {
            put_u32(buf, TAG_BOOL);
            buf.push(u8::from(*b));
        }
        #[allow(clippy::cast_sign_loss)]
        ComponentValue::S8(x) => {
            put_u32(buf, TAG_S8);
            buf.push(*x as u8);
        }
        ComponentValue::U8(x) => {
            put_u32(buf, TAG_U8);
            buf.push(*x);
        }
        ComponentValue::S16(x) => {
            put_u32(buf, TAG_S16);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        ComponentValue::U16(x) => {
            put_u32(buf, TAG_U16);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        ComponentValue::S32(x) => {
            put_u32(buf, TAG_S32);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        ComponentValue::U32(x) => {
            put_u32(buf, TAG_U32);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        ComponentValue::S64(x) => {
            put_u32(buf, TAG_S64);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        ComponentValue::U64(x) => {
            put_u32(buf, TAG_U64);
            buf.extend_from_slice(&x.to_le_bytes());
        }
        ComponentValue::F32(x) => {
            put_u32(buf, TAG_F32);
            buf.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        ComponentValue::F64(x) => {
            put_u32(buf, TAG_F64);
            buf.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        ComponentValue::Char(c) => {
            put_u32(buf, TAG_CHAR);
            put_u32(buf, u32::from(*c));
        }
        ComponentValue::Str(s) => {
            put_u32(buf, TAG_STRING);
            put_bytes(buf, s.as_bytes());
        }
        // ADR-018 Option B: `Bytes` fast path — the payload is already
        // a flat `Vec<u8>`. Emit the same TAG_LIST_U8_VIEW wire the
        // Option A `List(Vec<U8>)` peek produces, minus the per-byte
        // discriminant walk. Byte-identical to the `List(Vec<U8>)`
        // encoding — external consumers cannot distinguish the two
        // producers.
        ComponentValue::Bytes(bytes) => {
            put_u32(buf, TAG_LIST_U8_VIEW);
            put_len(buf, bytes.len());
            buf.extend_from_slice(bytes);
        }
        ComponentValue::List(items) => {
            // Fast path: a homogeneous non-empty `list<u8>` collapses to
            // TAG_LIST_U8_VIEW with an inline byte payload. WIT typing
            // guarantees element uniformity so peeking the first
            // discriminant is sufficient; the empty list stays on the
            // slow path since it has no discriminant to peek and the
            // wire savings are moot at len=0.
            if matches!(items.first(), Some(ComponentValue::U8(_))) {
                put_u32(buf, TAG_LIST_U8_VIEW);
                put_len(buf, items.len());
                for item in items {
                    match item {
                        ComponentValue::U8(b) => buf.push(*b),
                        // Homogeneity broken — fill with zero so the
                        // frame stays well-formed rather than truncating
                        // mid-payload. Validator layer should have
                        // rejected the mixed list upstream.
                        _ => buf.push(0),
                    }
                }
                return;
            }
            // Fast path sibling: homogeneous non-empty `list<f32>`
            // collapses to TAG_LIST_F32_VIEW with an inline
            // little-endian float payload — same discipline as the
            // u8 fast path above, one call per whole list instead of
            // one per element.
            if matches!(items.first(), Some(ComponentValue::F32(_))) {
                put_u32(buf, TAG_LIST_F32_VIEW);
                put_len(buf, items.len());
                for item in items {
                    match item {
                        ComponentValue::F32(x) => {
                            buf.extend_from_slice(&x.to_bits().to_le_bytes());
                        }
                        // Homogeneity broken — same tolerance as the u8
                        // arm: emit 0.0 rather than truncate.
                        _ => buf.extend_from_slice(&[0u8; 4]),
                    }
                }
                return;
            }
            // Fast path sibling: homogeneous non-empty `list<s64>`
            // collapses to TAG_LIST_S64_VIEW with an inline
            // little-endian int64 payload. Landed for LLM/BERT-shape
            // workloads that cross large int64 token-ID + attention-
            // mask + token-type-ID tensors as wasi:nn::compute
            // inputs. Savings scale with sequence length — sub-ms at
            // 128 tokens, meaningful at 4K+.
            if matches!(items.first(), Some(ComponentValue::S64(_))) {
                put_u32(buf, TAG_LIST_S64_VIEW);
                put_len(buf, items.len());
                for item in items {
                    match item {
                        ComponentValue::S64(x) => {
                            buf.extend_from_slice(&x.to_le_bytes());
                        }
                        _ => buf.extend_from_slice(&[0u8; 8]),
                    }
                }
                return;
            }
            // Fast path sibling: homogeneous non-empty `list<u32>`.
            // Motivating driver: packed RGBA colors + edge index
            // buffers on the graph-render / graph-sim wasm components
            // (100k+ u32s per frame at atlas scale). Halves the
            // wire cost vs generic TAG_LIST + per-element TAG_U32
            // and skips the per-element wrap/unwrap on both sides.
            if matches!(items.first(), Some(ComponentValue::U32(_))) {
                put_u32(buf, TAG_LIST_U32_VIEW);
                put_len(buf, items.len());
                for item in items {
                    match item {
                        ComponentValue::U32(x) => {
                            buf.extend_from_slice(&x.to_le_bytes());
                        }
                        _ => buf.extend_from_slice(&[0u8; 4]),
                    }
                }
                return;
            }
            put_u32(buf, TAG_LIST);
            put_len(buf, items.len());
            for item in items {
                encode_value(buf, item);
            }
        }
        ComponentValue::Record(fields) => {
            put_u32(buf, TAG_RECORD);
            put_len(buf, fields.len());
            for (name, value) in fields {
                put_bytes(buf, name.as_bytes());
                encode_value(buf, value);
            }
        }
        ComponentValue::Tuple(items) => {
            put_u32(buf, TAG_TUPLE);
            put_len(buf, items.len());
            for item in items {
                encode_value(buf, item);
            }
        }
        ComponentValue::Variant {
            case,
            case_index,
            payload,
        } => {
            put_u32(buf, TAG_VARIANT);
            put_u32(buf, *case_index);
            put_bytes(buf, case.as_bytes());
            match payload {
                Some(inner) => {
                    buf.push(1);
                    encode_value(buf, inner);
                }
                None => buf.push(0),
            }
        }
        ComponentValue::Option(inner) => {
            put_u32(buf, TAG_OPTION);
            match inner {
                Some(v) => {
                    buf.push(1);
                    encode_value(buf, v);
                }
                None => buf.push(0),
            }
        }
        ComponentValue::Result(r) => {
            put_u32(buf, TAG_RESULT);
            match r {
                Ok(payload) => {
                    buf.push(1); // is_ok
                    match payload {
                        Some(v) => {
                            buf.push(1);
                            encode_value(buf, v);
                        }
                        None => buf.push(0),
                    }
                }
                Err(payload) => {
                    buf.push(0); // is_err
                    match payload {
                        Some(v) => {
                            buf.push(1);
                            encode_value(buf, v);
                        }
                        None => buf.push(0),
                    }
                }
            }
        }
        ComponentValue::Flags(labels) => {
            put_u32(buf, TAG_FLAGS);
            put_len(buf, labels.len());
            for label in labels {
                put_bytes(buf, label.as_bytes());
            }
        }
        ComponentValue::Enum { case, case_index } => {
            put_u32(buf, TAG_ENUM);
            put_u32(buf, *case_index);
            put_bytes(buf, case.as_bytes());
        }
        ComponentValue::Own(h) => {
            put_u32(buf, TAG_OWN);
            put_u32(buf, h.0);
        }
        ComponentValue::Borrow(h) => {
            put_u32(buf, TAG_BORROW);
            put_u32(buf, h.0);
        }
        ComponentValue::Stream(h) => {
            put_u32(buf, TAG_STREAM);
            put_u32(buf, *h);
        }
        ComponentValue::Future(h) => {
            put_u32(buf, TAG_FUTURE);
            put_u32(buf, *h);
        }
        // Non-exhaustive guard: any arm added upstream lands here so
        // the codec fails closed rather than silently miscoding.
        _ => {
            put_u32(buf, u32::MAX);
        }
    }
}

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[allow(clippy::cast_possible_truncation)]
fn put_len(buf: &mut Vec<u8>, n: usize) {
    buf.extend_from_slice(&(n as u32).to_le_bytes());
}

fn put_bytes(buf: &mut Vec<u8>, bytes: &[u8]) {
    put_len(buf, bytes.len());
    buf.extend_from_slice(bytes);
}

// -----------------------------------------------------------------------------
// Decoder — pull-parses out of a byte slice with an in/out cursor.
// -----------------------------------------------------------------------------

/// Decode a top-level frame. Mirror of [`encode_frame`].
///
/// Accepts an empty input (`bytes.is_empty() == true`) as the empty
/// frame — the exports use this to allow callers to pass `arg_frame_len
/// = 0` when the export takes no arguments without needing to write a
/// header at all.
pub fn decode_frame(bytes: &[u8]) -> Result<Vec<ComponentValue>, CodecError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut cur = 0usize;
    let _total = get_u32(bytes, &mut cur)?;
    let count = get_u32(bytes, &mut cur)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(decode_value(bytes, &mut cur)?);
    }
    Ok(out)
}

/// Decode a single value at the current cursor position.
///
/// Same rationale as [`encode_value`] for the length: the per-tag arms
/// are the wire schema and should stay adjacent.
#[allow(clippy::too_many_lines)]
pub fn decode_value(bytes: &[u8], cur: &mut usize) -> Result<ComponentValue, CodecError> {
    let tag = get_u32(bytes, cur)?;
    Ok(match tag {
        TAG_BOOL => ComponentValue::Bool(match get_u8(bytes, cur)? {
            0 => false,
            1 => true,
            b => return Err(CodecError::InvalidDiscriminant(b)),
        }),
        #[allow(clippy::cast_possible_wrap)]
        TAG_S8 => ComponentValue::S8(get_u8(bytes, cur)? as i8),
        TAG_U8 => ComponentValue::U8(get_u8(bytes, cur)?),
        TAG_S16 => ComponentValue::S16(i16::from_le_bytes(get_arr::<2>(bytes, cur)?)),
        TAG_U16 => ComponentValue::U16(u16::from_le_bytes(get_arr::<2>(bytes, cur)?)),
        TAG_S32 => ComponentValue::S32(i32::from_le_bytes(get_arr::<4>(bytes, cur)?)),
        TAG_U32 => ComponentValue::U32(u32::from_le_bytes(get_arr::<4>(bytes, cur)?)),
        TAG_S64 => ComponentValue::S64(i64::from_le_bytes(get_arr::<8>(bytes, cur)?)),
        TAG_U64 => ComponentValue::U64(u64::from_le_bytes(get_arr::<8>(bytes, cur)?)),
        TAG_F32 => ComponentValue::F32(f32::from_bits(u32::from_le_bytes(get_arr::<4>(
            bytes, cur,
        )?))),
        TAG_F64 => ComponentValue::F64(f64::from_bits(u64::from_le_bytes(get_arr::<8>(
            bytes, cur,
        )?))),
        TAG_CHAR => {
            let cp = get_u32(bytes, cur)?;
            let c = char::from_u32(cp).ok_or(CodecError::InvalidChar(cp))?;
            ComponentValue::Char(c)
        }
        TAG_STRING => ComponentValue::Str(get_string(bytes, cur)?),
        TAG_LIST => {
            let count = get_u32(bytes, cur)? as usize;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(decode_value(bytes, cur)?);
            }
            ComponentValue::List(items)
        }
        TAG_LIST_U8_VIEW => {
            // ADR-018 Option B: decode inline byte payload straight into
            // `Bytes(Arc<[u8]>)`. Skips the 14M `ComponentValue::U8` heap
            // allocations the old `List(Vec<U8>)` shape needed —
            // attacks the top-1 (17.3%) `drop_glue<ComponentValue>` +
            // top-6 (8.1%) `decode_value` shares of the ORT-adopt
            // symbolicated profile.
            //
            // vtk-wasm task-225: for LARGE repeat payloads (bench-19-memory-
            // ceiling: 5.6 MB VTI cross-called per iter, same source ptr +
            // len each time), consult a single-slot content-key cache:
            // if the last decode saw the same (source_ptr, count), return
            // an Arc::clone (O(1) refcount bump, zero allocation). Miss ⇒
            // fresh Arc::from(slice), one alloc. Solves the dlmalloc
            // fragmentation loop where each Vec::with_capacity(5.6 MB)
            // ended up on a fresh page cluster.
            //
            // Small payloads skip the cache — the alloc size stays inside
            // dlmalloc's efficient small-bucket regime, and the source
            // ptr changes on every call anyway (transient encode buffers
            // vs long-lived scratch).
            let count = get_u32(bytes, cur)? as usize;
            if *cur + count > bytes.len() {
                return Err(CodecError::Truncated);
            }
            let src = &bytes[*cur..*cur + count];
            *cur += count;
            const CACHE_THRESHOLD: usize = 64 * 1024;
            let arc: alloc::sync::Arc<[u8]> = if count > CACHE_THRESHOLD {
                large_bytes_cache_get_or_insert(src)
            } else {
                alloc::sync::Arc::from(src)
            };
            ComponentValue::Bytes(arc)
        }
        TAG_LIST_F32_VIEW => {
            // Fast-path sibling of TAG_LIST_U8_VIEW for `list<f32>`.
            // Payload is `[u32 count LE, f32 * count]` inline. Decode
            // reads count bytes as a bulk 4-byte-per-element loop,
            // then wraps in `ComponentValue::List(vec![F32(x)*count])`
            // for shape parity with the slow path (downstream
            // consumers pattern-match on `ComponentValue::List(items)`
            // + peek `items[0]` as `F32(_)`).
            let count = get_u32(bytes, cur)? as usize;
            let byte_len = count.checked_mul(4).ok_or(CodecError::Truncated)?;
            if *cur + byte_len > bytes.len() {
                return Err(CodecError::Truncated);
            }
            let mut items = Vec::with_capacity(count);
            let payload = &bytes[*cur..*cur + byte_len];
            for chunk in payload.chunks_exact(4) {
                let mut a = [0u8; 4];
                a.copy_from_slice(chunk);
                items.push(ComponentValue::F32(f32::from_bits(u32::from_le_bytes(a))));
            }
            *cur += byte_len;
            ComponentValue::List(items)
        }
        TAG_LIST_S64_VIEW => {
            // Fast-path sibling of TAG_LIST_F32_VIEW for `list<s64>`.
            // Payload is `[u32 count LE, s64 * count]` inline. See the
            // TAG_LIST_S64_VIEW constant doc for the motivating driver
            // (BERT/LLM int64 tensor crossings). Shape parity: wrap in
            // `ComponentValue::List(vec![S64(x); count])`.
            let count = get_u32(bytes, cur)? as usize;
            let byte_len = count.checked_mul(8).ok_or(CodecError::Truncated)?;
            if *cur + byte_len > bytes.len() {
                return Err(CodecError::Truncated);
            }
            let mut items = Vec::with_capacity(count);
            let payload = &bytes[*cur..*cur + byte_len];
            for chunk in payload.chunks_exact(8) {
                let mut a = [0u8; 8];
                a.copy_from_slice(chunk);
                items.push(ComponentValue::S64(i64::from_le_bytes(a)));
            }
            *cur += byte_len;
            ComponentValue::List(items)
        }
        TAG_LIST_U32_VIEW => {
            // Fast-path sibling of TAG_LIST_F32_VIEW for `list<u32>`.
            // Payload is `[u32 count LE, u32 * count]` inline. See the
            // TAG_LIST_U32_VIEW constant doc for the motivating driver
            // (packed RGBA colors + edge indices at atlas scale).
            let count = get_u32(bytes, cur)? as usize;
            let byte_len = count.checked_mul(4).ok_or(CodecError::Truncated)?;
            if *cur + byte_len > bytes.len() {
                return Err(CodecError::Truncated);
            }
            let mut items = Vec::with_capacity(count);
            let payload = &bytes[*cur..*cur + byte_len];
            for chunk in payload.chunks_exact(4) {
                let mut a = [0u8; 4];
                a.copy_from_slice(chunk);
                items.push(ComponentValue::U32(u32::from_le_bytes(a)));
            }
            *cur += byte_len;
            ComponentValue::List(items)
        }
        TAG_RECORD => {
            let count = get_u32(bytes, cur)? as usize;
            let mut fields = Vec::with_capacity(count);
            for _ in 0..count {
                let name = get_string(bytes, cur)?;
                let value = decode_value(bytes, cur)?;
                fields.push((name, value));
            }
            ComponentValue::Record(fields)
        }
        TAG_TUPLE => {
            let count = get_u32(bytes, cur)? as usize;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(decode_value(bytes, cur)?);
            }
            ComponentValue::Tuple(items)
        }
        TAG_VARIANT => {
            let case_index = get_u32(bytes, cur)?;
            let case = get_string(bytes, cur)?;
            let has_payload = get_u8(bytes, cur)?;
            let payload = match has_payload {
                0 => None,
                1 => Some(Box::new(decode_value(bytes, cur)?)),
                b => return Err(CodecError::InvalidDiscriminant(b)),
            };
            ComponentValue::Variant {
                case,
                case_index,
                payload,
            }
        }
        TAG_OPTION => match get_u8(bytes, cur)? {
            0 => ComponentValue::Option(None),
            1 => ComponentValue::Option(Some(Box::new(decode_value(bytes, cur)?))),
            b => return Err(CodecError::InvalidDiscriminant(b)),
        },
        TAG_RESULT => {
            let is_ok = get_u8(bytes, cur)?;
            let has_payload = get_u8(bytes, cur)?;
            let payload = match has_payload {
                0 => None,
                1 => Some(Box::new(decode_value(bytes, cur)?)),
                b => return Err(CodecError::InvalidDiscriminant(b)),
            };
            match is_ok {
                1 => ComponentValue::Result(Ok(payload)),
                0 => ComponentValue::Result(Err(payload)),
                b => return Err(CodecError::InvalidDiscriminant(b)),
            }
        }
        TAG_FLAGS => {
            let count = get_u32(bytes, cur)? as usize;
            let mut labels = Vec::with_capacity(count);
            for _ in 0..count {
                labels.push(get_string(bytes, cur)?);
            }
            ComponentValue::Flags(labels)
        }
        TAG_ENUM => {
            let case_index = get_u32(bytes, cur)?;
            let case = get_string(bytes, cur)?;
            ComponentValue::Enum { case, case_index }
        }
        TAG_OWN => ComponentValue::Own(ResourceHandle(get_u32(bytes, cur)?)),
        TAG_BORROW => ComponentValue::Borrow(ResourceHandle(get_u32(bytes, cur)?)),
        TAG_STREAM => ComponentValue::Stream(get_u32(bytes, cur)?),
        TAG_FUTURE => ComponentValue::Future(get_u32(bytes, cur)?),
        other => return Err(CodecError::UnknownTag(other)),
    })
}

fn get_u8(bytes: &[u8], cur: &mut usize) -> Result<u8, CodecError> {
    if *cur >= bytes.len() {
        return Err(CodecError::Truncated);
    }
    let v = bytes[*cur];
    *cur += 1;
    Ok(v)
}

fn get_u32(bytes: &[u8], cur: &mut usize) -> Result<u32, CodecError> {
    Ok(u32::from_le_bytes(get_arr::<4>(bytes, cur)?))
}

/// Single-slot cache for large TAG_LIST_U8_VIEW decoded payloads.
///
/// Keyed by the source-slice `(ptr, len)`. Hits return an
/// `Arc::clone` (O(1) refcount bump). Misses allocate a fresh
/// `Arc::from(slice)` and update the cache. Sized for the common
/// bench-19 pattern: same payload cross-called per iter, source
/// address is a fixed scratch region — so the cache stays warm.
///
/// On mismatch, drops the old Arc (its refcount hits zero if no
/// live ComponentValue held it; storage returns to dlmalloc's
/// freelist). Steady-state: one live payload, one live Arc.
///
/// # Safety
///
/// Uses `static mut` — sound because wasm32-unknown-unknown is
/// single-threaded and this is the only writer / reader.
static mut LARGE_BYTES_CACHE: Option<(usize, usize, alloc::sync::Arc<[u8]>)> = None;

fn large_bytes_cache_get_or_insert(src: &[u8]) -> alloc::sync::Arc<[u8]> {
    let key = (src.as_ptr() as usize, src.len());
    // SAFETY: single-threaded wasm; sole accessor.
    unsafe {
        if let Some((ptr, len, arc)) = &LARGE_BYTES_CACHE {
            if *ptr == key.0 && *len == key.1 && arc.as_ref() == src {
                return arc.clone();
            }
        }
        let arc: alloc::sync::Arc<[u8]> = alloc::sync::Arc::from(src);
        LARGE_BYTES_CACHE = Some((key.0, key.1, arc.clone()));
        arc
    }
}

fn get_arr<const N: usize>(bytes: &[u8], cur: &mut usize) -> Result<[u8; N], CodecError> {
    if *cur + N > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[*cur..*cur + N]);
    *cur += N;
    Ok(out)
}

fn get_string(bytes: &[u8], cur: &mut usize) -> Result<String, CodecError> {
    let len = get_u32(bytes, cur)? as usize;
    if *cur + len > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let s = core::str::from_utf8(&bytes[*cur..*cur + len])
        .map_err(|_| CodecError::InvalidUtf8)?
        .into();
    *cur += len;
    Ok(s)
}

// -----------------------------------------------------------------------------
// Tests. Kept next to the codec so a codec churn stays self-contained.
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    fn roundtrip(v: &ComponentValue) {
        let mut buf = Vec::new();
        encode_value(&mut buf, v);
        let mut cur = 0;
        let back = decode_value(&buf, &mut cur).expect("decode");
        assert_eq!(cur, buf.len(), "consumed all bytes for {v:?}");
        assert_eq!(&back, v, "roundtrip {v:?}");
    }

    #[test]
    fn scalar_roundtrips() {
        roundtrip(&ComponentValue::Bool(false));
        roundtrip(&ComponentValue::Bool(true));
        roundtrip(&ComponentValue::S8(-1));
        roundtrip(&ComponentValue::S8(i8::MIN));
        roundtrip(&ComponentValue::U8(0));
        roundtrip(&ComponentValue::U8(u8::MAX));
        roundtrip(&ComponentValue::S16(i16::MIN));
        roundtrip(&ComponentValue::U16(u16::MAX));
        roundtrip(&ComponentValue::S32(-42));
        roundtrip(&ComponentValue::U32(0xdead_beef));
        roundtrip(&ComponentValue::S64(i64::MIN));
        roundtrip(&ComponentValue::U64(u64::MAX));
        // NaN bit-pattern preservation.
        roundtrip(&ComponentValue::F32(f32::from_bits(0x7fc0_0001)));
        roundtrip(&ComponentValue::F64(f64::from_bits(0x7ff8_0000_0000_0001)));
        roundtrip(&ComponentValue::Char('a'));
        roundtrip(&ComponentValue::Char('\u{1F600}'));
    }

    #[test]
    fn string_roundtrip() {
        roundtrip(&ComponentValue::Str(String::new()));
        roundtrip(&ComponentValue::Str("hello, world".to_string()));
        roundtrip(&ComponentValue::Str("naïveté \u{1F600}".to_string()));
    }

    #[test]
    fn list_roundtrip() {
        roundtrip(&ComponentValue::List(vec![]));
        roundtrip(&ComponentValue::List(vec![
            ComponentValue::U32(1),
            ComponentValue::U32(2),
            ComponentValue::U32(3),
        ]));
        // Nested list.
        roundtrip(&ComponentValue::List(vec![
            ComponentValue::List(vec![ComponentValue::U8(1), ComponentValue::U8(2)]),
            ComponentValue::List(vec![ComponentValue::U8(3)]),
        ]));
    }

    #[test]
    fn record_roundtrip() {
        roundtrip(&ComponentValue::Record(vec![
            ("x".to_string(), ComponentValue::S32(-1)),
            ("y".to_string(), ComponentValue::Str("hi".to_string())),
        ]));
    }

    #[test]
    fn tuple_roundtrip() {
        roundtrip(&ComponentValue::Tuple(vec![
            ComponentValue::Bool(true),
            ComponentValue::U16(7),
            ComponentValue::Str("t".to_string()),
        ]));
    }

    #[test]
    fn variant_roundtrip() {
        roundtrip(&ComponentValue::Variant {
            case: "some".to_string(),
            case_index: 1,
            payload: Some(Box::new(ComponentValue::U32(42))),
        });
        roundtrip(&ComponentValue::Variant {
            case: "none".to_string(),
            case_index: 0,
            payload: None,
        });
    }

    #[test]
    fn option_roundtrip() {
        roundtrip(&ComponentValue::Option(None));
        roundtrip(&ComponentValue::Option(Some(Box::new(
            ComponentValue::Str("x".to_string()),
        ))));
    }

    #[test]
    fn result_roundtrip() {
        roundtrip(&ComponentValue::Result(Ok(None)));
        roundtrip(&ComponentValue::Result(Ok(Some(Box::new(
            ComponentValue::U32(1),
        )))));
        roundtrip(&ComponentValue::Result(Err(None)));
        roundtrip(&ComponentValue::Result(Err(Some(Box::new(
            ComponentValue::Str("bad".to_string()),
        )))));
    }

    #[test]
    fn flags_roundtrip() {
        roundtrip(&ComponentValue::Flags(vec![]));
        roundtrip(&ComponentValue::Flags(vec![
            "read".to_string(),
            "write".to_string(),
        ]));
    }

    #[test]
    fn enum_roundtrip() {
        roundtrip(&ComponentValue::Enum {
            case: "green".to_string(),
            case_index: 1,
        });
    }

    #[test]
    fn own_borrow_roundtrip() {
        roundtrip(&ComponentValue::Own(ResourceHandle(7)));
        roundtrip(&ComponentValue::Borrow(ResourceHandle(u32::MAX)));
    }

    #[test]
    fn frame_roundtrip_empty() {
        let vals: Vec<ComponentValue> = Vec::new();
        let bytes = encode_frame(&vals);
        assert_eq!(bytes.len(), 8, "empty frame header only");
        // Total-bytes header equals actual buffer length.
        let total = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        assert_eq!(total as usize, bytes.len());
        let back = decode_frame(&bytes).expect("decode");
        assert_eq!(back, vals);
    }

    #[test]
    fn frame_roundtrip_mixed() {
        let vals = vec![
            ComponentValue::U32(1),
            ComponentValue::Str("hi".to_string()),
            ComponentValue::List(vec![ComponentValue::Bool(true)]),
        ];
        let bytes = encode_frame(&vals);
        let total = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        assert_eq!(total as usize, bytes.len());
        assert_eq!(decode_frame(&bytes).expect("decode"), vals);
    }

    #[test]
    fn decode_frame_empty_input() {
        // Zero-length input is treated as an empty frame — the exports
        // accept `arg_frame_len == 0` for zero-arg calls.
        assert!(decode_frame(&[]).unwrap().is_empty());
    }

    #[test]
    fn decode_rejects_truncated() {
        // A tag byte with no payload.
        let mut buf = Vec::new();
        put_u32(&mut buf, TAG_U32);
        // Missing 4-byte payload.
        assert_eq!(
            decode_value(&buf, &mut 0).unwrap_err(),
            CodecError::Truncated
        );
    }

    #[test]
    fn decode_rejects_unknown_tag() {
        let mut buf = Vec::new();
        put_u32(&mut buf, 0xFFFF_FFFE);
        assert!(matches!(
            decode_value(&buf, &mut 0).unwrap_err(),
            CodecError::UnknownTag(_)
        ));
    }

    #[test]
    fn list_u8_view_encode_emits_inline_payload() {
        // Non-empty homogeneous `list<u8>` MUST take the fast path: tag
        // 25, then `u32 len`, then the raw bytes inline. Total = 8 + N
        // (vs 8 + 5*N on the slow path).
        let v = ComponentValue::List(vec![
            ComponentValue::U8(0xDE),
            ComponentValue::U8(0xAD),
            ComponentValue::U8(0xBE),
            ComponentValue::U8(0xEF),
        ]);
        let mut buf = Vec::new();
        encode_value(&mut buf, &v);
        assert_eq!(buf.len(), 4 + 4 + 4, "8-byte header + 4 bytes payload");
        assert_eq!(
            u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            TAG_LIST_U8_VIEW,
            "fast-path tag",
        );
        assert_eq!(
            u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            4,
            "byte-length header",
        );
        assert_eq!(&buf[8..], &[0xDE, 0xAD, 0xBE, 0xEF]);
    }

    #[test]
    fn list_u8_view_round_trip() {
        // ADR-018 Option B: `List(Vec<U8>)` encodes as TAG_LIST_U8_VIEW
        // and decodes as `Bytes`. The two shapes compare equal under
        // `ComponentValue::PartialEq`'s cross-arm rule, so the shared
        // `roundtrip` helper still asserts equality. `Bytes(bytes)`
        // also round-trips through itself byte-for-byte.
        let via_list = ComponentValue::List(vec![
            ComponentValue::U8(1),
            ComponentValue::U8(2),
            ComponentValue::U8(3),
            ComponentValue::U8(u8::MAX),
        ]);
        let via_bytes = ComponentValue::Bytes(alloc::vec![1u8, 2, 3, u8::MAX].into());
        roundtrip(&via_list);
        roundtrip(&via_bytes);
        // Both encoders must produce byte-identical wire.
        let mut buf_a = Vec::new();
        encode_value(&mut buf_a, &via_list);
        let mut buf_b = Vec::new();
        encode_value(&mut buf_b, &via_bytes);
        assert_eq!(buf_a, buf_b, "Bytes and List(Vec<U8>) wire must match");
    }

    #[test]
    fn list_u8_view_decodes_slow_path_wire() {
        // A producer that still emits TAG_LIST + per-element TAG_U8 must
        // remain decodable — the fast-path tag is additive. Hand-craft
        // the slow wire and confirm we get the same `List(Vec<U8>)`.
        let mut buf = Vec::new();
        put_u32(&mut buf, TAG_LIST);
        put_len(&mut buf, 3);
        for b in [7u8, 8, 9] {
            put_u32(&mut buf, TAG_U8);
            buf.push(b);
        }
        let mut cur = 0;
        let v = decode_value(&buf, &mut cur).expect("decode slow-path list<u8>");
        assert_eq!(cur, buf.len(), "consumed all bytes");
        assert_eq!(
            v,
            ComponentValue::List(vec![
                ComponentValue::U8(7),
                ComponentValue::U8(8),
                ComponentValue::U8(9),
            ]),
        );
    }

    #[test]
    fn list_f32_view_encoding() {
        // A homogeneous non-empty `list<f32>` must collapse to
        // TAG_LIST_F32_VIEW with an inline `[u32 count][f32 * count]`
        // payload — same discipline as TAG_LIST_U8_VIEW for u8 lists.
        let v = ComponentValue::List(alloc::vec![
            ComponentValue::F32(1.5),
            ComponentValue::F32(-2.5),
            ComponentValue::F32(0.0),
            ComponentValue::F32(f32::NAN),
        ]);
        let mut buf = Vec::new();
        encode_value(&mut buf, &v);
        assert_eq!(
            buf.len(),
            4 + 4 + 4 * 4,
            "4-byte tag + 4-byte count + 4 f32 payloads"
        );
        assert_eq!(
            u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            TAG_LIST_F32_VIEW,
            "fast-path tag",
        );
        assert_eq!(
            u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            4,
            "element-count header",
        );
        // Each 4-byte chunk is the target f32's IEEE-754 bit pattern.
        let expected: [f32; 4] = [1.5, -2.5, 0.0, f32::NAN];
        for (i, e) in expected.iter().enumerate() {
            let off = 8 + i * 4;
            let bits = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
            assert_eq!(bits, e.to_bits(), "element {i} bit pattern");
        }
    }

    #[test]
    fn list_f32_view_round_trip() {
        // Round-trips as List(vec![F32(x)*n]) — same shape both
        // sides. NaN preserved bit-for-bit via `to_bits`/`from_bits`
        // so `roundtrip`'s `PartialEq` check succeeds.
        let v = ComponentValue::List(alloc::vec![
            ComponentValue::F32(0.485),
            ComponentValue::F32(0.456),
            ComponentValue::F32(0.406),
            ComponentValue::F32(1.0),
            ComponentValue::F32(-1.0),
        ]);
        roundtrip(&v);
    }

    #[test]
    fn list_f32_view_decode_rejects_truncated_payload() {
        // Header claims 3 elements (12 bytes payload) but only 4
        // bytes follow — decoder must return Truncated.
        let mut buf = Vec::new();
        put_u32(&mut buf, TAG_LIST_F32_VIEW);
        put_len(&mut buf, 3);
        buf.extend_from_slice(&[0u8; 4]); // only 1 f32 worth
        let mut cur = 0;
        assert_eq!(decode_value(&buf, &mut cur), Err(CodecError::Truncated));
    }

    #[test]
    fn list_u8_view_empty_takes_slow_path() {
        // Empty lists have no first-element discriminant to peek, so
        // encode falls through to the slow path. Payload is just
        // `[TAG_LIST][u32 count=0]`.
        let v = ComponentValue::List(Vec::new());
        let mut buf = Vec::new();
        encode_value(&mut buf, &v);
        assert_eq!(
            u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            TAG_LIST,
            "empty list stays on TAG_LIST",
        );
        assert_eq!(buf.len(), 8);
        roundtrip(&v);
    }

    #[test]
    fn list_u8_view_decode_rejects_truncated_payload() {
        // Header claims 5 bytes, payload delivers 2 — decoder must
        // report Truncated rather than reading past end.
        let mut buf = Vec::new();
        put_u32(&mut buf, TAG_LIST_U8_VIEW);
        put_len(&mut buf, 5);
        buf.push(0xAA);
        buf.push(0xBB);
        assert_eq!(
            decode_value(&buf, &mut 0).unwrap_err(),
            CodecError::Truncated,
        );
    }

    #[test]
    fn decode_rejects_bad_char() {
        let mut buf = Vec::new();
        put_u32(&mut buf, TAG_CHAR);
        put_u32(&mut buf, 0x11_0000); // out of Unicode range
        assert!(matches!(
            decode_value(&buf, &mut 0).unwrap_err(),
            CodecError::InvalidChar(_)
        ));
    }
}
