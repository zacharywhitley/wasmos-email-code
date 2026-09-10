//! Canonical value-frame codec for `wasmos:runtime/types.value` v-canonical.
//!
//! Mirrors wasm-cm's `wasmcm-runtime-guest::codec` wire format — the same
//! byte-layout every guest that talks the wasm-cm host protocol uses,
//! and the one already ported to JavaScript in
//! `~/git/cognition/web/src/adopt/codec.js` (and its opencv-wasm mirror).
//! Both the wasmos side and the browser side speak the same encoding, so
//! `Value::VCanonical(bytes)` roundtrips 1:1 whether the caller is a
//! Rust loader guest, a JS host, or a wasm-cm workload.
//!
//! # Wire format
//!
//! ```text
//! frame  = [u32 total_bytes] [u32 count] [encoded_value * count]
//! value  = [u32 tag] [payload]
//! ```
//!
//! Little-endian everywhere; unaligned reads/writes; no padding. Per-tag
//! payloads match wasm-cm's `wasmcm-runtime-guest/src/codec.rs`. The
//! v-canonical case introduced in wasmos:runtime 0.3.0 carries EITHER
//! a single encoded value (no frame header) OR a full frame; adapters
//! pick based on context. For the invoke path this file uses:
//!
//!   * ARG direction — a v-canonical Value carries ONE encoded value
//!     (no frame header). Each Value in the loader-supplied args list
//!     corresponds to one function root.
//!   * RESULT direction — a v-canonical Value carries a FRAME with
//!     `count == 1` (only single-result functions are supported today
//!     via the assume-one-root heuristic in `lib.rs`).
//!
//! # Structural translation
//!
//! Decoding produces `host:js/component-val` values in the flat-arena
//! shape host:js expects: containers (record / variant / list / option /
//! result / tuple) reference their children by u32 index into the same
//! list. `decode_to_arena` returns a `Vec<ComponentVal>` where entry 0
//! is the root and entries 1.. are recursively decoded sub-nodes;
//! `offset` argument shifts the root-relative indices into the caller's
//! final position in the aggregate args list.
//!
//! # Scope
//!
//! Covers every tag OpenCV's WIT touches — Bool, S8..U64, F32, F64,
//! Char, String, List (incl. list<u8> fast path on encode), Record,
//! Variant, Option, Result, Flags, Enum. `Own` / `Borrow` (resource
//! handles) return `unsupported` — resources move through a different
//! primitive when they land.

// Types come from bindings, which live in the sibling `bindings`
// submodule of the enclosing `mod component`.
use super::hb::component::{ComponentVal, RecordField, VariantNode};

// ── Wire tags — one per ComponentValue arm in wasm-cm ────────────────

pub const TAG_BOOL: u32 = 0;
pub const TAG_S8: u32 = 1;
pub const TAG_U8: u32 = 2;
pub const TAG_S16: u32 = 3;
pub const TAG_U16: u32 = 4;
pub const TAG_S32: u32 = 5;
pub const TAG_U32: u32 = 6;
pub const TAG_S64: u32 = 7;
pub const TAG_U64: u32 = 8;
pub const TAG_F32: u32 = 9;
pub const TAG_F64: u32 = 10;
pub const TAG_CHAR: u32 = 11;
pub const TAG_STRING: u32 = 12;
pub const TAG_LIST: u32 = 13;
pub const TAG_RECORD: u32 = 14;
pub const TAG_TUPLE: u32 = 15;
pub const TAG_VARIANT: u32 = 16;
pub const TAG_OPTION: u32 = 17;
pub const TAG_RESULT: u32 = 18;
pub const TAG_FLAGS: u32 = 19;
pub const TAG_ENUM: u32 = 20;
pub const TAG_OWN: u32 = 21;
pub const TAG_BORROW: u32 = 22;

// ── Error type ───────────────────────────────────────────────────────

#[derive(Debug)]
pub struct CanonError(pub String);

impl core::fmt::Display for CanonError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "canonical: {}", self.0)
    }
}

// ── Reader ───────────────────────────────────────────────────────────

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn need(&self, n: usize) -> Result<(), CanonError> {
        if self.pos.saturating_add(n) > self.buf.len() {
            Err(CanonError(format!(
                "truncated: need {n} bytes at offset {} (len {})",
                self.pos,
                self.buf.len()
            )))
        } else {
            Ok(())
        }
    }

    fn u8(&mut self) -> Result<u8, CanonError> {
        self.need(1)?;
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    fn u16(&mut self) -> Result<u16, CanonError> {
        self.need(2)?;
        let v = u16::from_le_bytes([self.buf[self.pos], self.buf[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    fn u32(&mut self) -> Result<u32, CanonError> {
        self.need(4)?;
        let mut b = [0u8; 4];
        b.copy_from_slice(&self.buf[self.pos..self.pos + 4]);
        self.pos += 4;
        Ok(u32::from_le_bytes(b))
    }

    fn u64(&mut self) -> Result<u64, CanonError> {
        self.need(8)?;
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.buf[self.pos..self.pos + 8]);
        self.pos += 8;
        Ok(u64::from_le_bytes(b))
    }

    fn bytes(&mut self, n: usize) -> Result<Vec<u8>, CanonError> {
        self.need(n)?;
        let out = self.buf[self.pos..self.pos + n].to_vec();
        self.pos += n;
        Ok(out)
    }

    fn string(&mut self) -> Result<String, CanonError> {
        let n = self.u32()? as usize;
        let bs = self.bytes(n)?;
        String::from_utf8(bs).map_err(|_| CanonError("invalid utf-8 in string".into()))
    }
}

// ── Decoder — bytes → flat arena ─────────────────────────────────────

/// Decode a canonical single-value byte-frame (no `[total|count]`
/// header — the caller has already extracted a single value's bytes)
/// and expand into a flat arena rooted at index 0 of the returned Vec.
/// Sub-node indices in the returned ComponentVals are pre-shifted by
/// `offset`, so appending the result Vec at position `offset` in a
/// larger arena keeps all references correct.
pub fn decode_to_arena(bytes: &[u8], offset: u32) -> Result<Vec<ComponentVal>, CanonError> {
    let mut r = Reader::new(bytes);
    let mut out = Vec::new();
    // Reserve slot 0 for the root — we can't fill it until we've decoded
    // its sub-nodes (they need to know their own indices, which requires
    // knowing the current `out.len()`).
    out.push(ComponentVal::CvBool(false));
    let root = decode_value(&mut r, &mut out, offset)?;
    out[0] = root;
    Ok(out)
}

fn decode_value(
    r: &mut Reader<'_>,
    out: &mut Vec<ComponentVal>,
    offset: u32,
) -> Result<ComponentVal, CanonError> {
    let tag = r.u32()?;
    Ok(match tag {
        TAG_BOOL => ComponentVal::CvBool(r.u8()? != 0),
        TAG_S8 => ComponentVal::CvS8(r.u8()? as i8),
        TAG_U8 => ComponentVal::CvU8(r.u8()?),
        TAG_S16 => ComponentVal::CvS16(r.u16()? as i16),
        TAG_U16 => ComponentVal::CvU16(r.u16()?),
        TAG_S32 => ComponentVal::CvS32(r.u32()? as i32),
        TAG_U32 => ComponentVal::CvU32(r.u32()?),
        TAG_S64 => ComponentVal::CvS64(r.u64()? as i64),
        TAG_U64 => ComponentVal::CvU64(r.u64()?),
        TAG_F32 => ComponentVal::CvF32(f32::from_bits(r.u32()?)),
        TAG_F64 => ComponentVal::CvF64(f64::from_bits(r.u64()?)),

        TAG_CHAR => {
            let cp = r.u32()?;
            let c = char::from_u32(cp)
                .ok_or_else(|| CanonError(format!("invalid char codepoint 0x{cp:x}")))?;
            ComponentVal::CvChar(c)
        }

        TAG_STRING => ComponentVal::CvString(r.string()?),

        TAG_LIST => {
            let count = r.u32()? as usize;
            // Peek at the first item's tag to detect the `list<u8>`
            // fast path — it lets us return CvListU8 (owned Vec<u8>)
            // instead of pushing N sibling arena entries.
            //
            // Guard: only take the fast path if every item is really
            // a TAG_U8. We peek without advancing, then either decode
            // every item as u8 flat or fall back to the arena path.
            let start = r.pos;
            let mut all_u8 = count > 0;
            for _ in 0..count {
                if r.buf.len() < r.pos + 5 {
                    all_u8 = false;
                    break;
                }
                let item_tag = u32::from_le_bytes([
                    r.buf[r.pos],
                    r.buf[r.pos + 1],
                    r.buf[r.pos + 2],
                    r.buf[r.pos + 3],
                ]);
                if item_tag != TAG_U8 {
                    all_u8 = false;
                    break;
                }
                r.pos += 5; // skip [u32 tag][u8 byte]
            }
            r.pos = start;

            if all_u8 {
                let mut buf = Vec::with_capacity(count);
                for _ in 0..count {
                    let _tag = r.u32()?;
                    buf.push(r.u8()?);
                }
                return Ok(ComponentVal::CvListU8(buf));
            }

            let mut child_idx = Vec::with_capacity(count);
            for _ in 0..count {
                let cv = decode_value(r, out, offset)?;
                let idx = offset + out.len() as u32;
                out.push(cv);
                child_idx.push(idx);
            }
            ComponentVal::CvList(child_idx)
        }

        TAG_RECORD => {
            let count = r.u32()? as usize;
            let mut fields = Vec::with_capacity(count);
            for _ in 0..count {
                let name = r.string()?;
                let cv = decode_value(r, out, offset)?;
                let idx = offset + out.len() as u32;
                out.push(cv);
                fields.push(RecordField { name, value: idx });
            }
            ComponentVal::CvRecord(fields)
        }

        TAG_TUPLE => {
            let count = r.u32()? as usize;
            let mut child_idx = Vec::with_capacity(count);
            for _ in 0..count {
                let cv = decode_value(r, out, offset)?;
                let idx = offset + out.len() as u32;
                out.push(cv);
                child_idx.push(idx);
            }
            ComponentVal::CvTuple(child_idx)
        }

        TAG_VARIANT => {
            let _case_idx = r.u32()?; // wasm-cm wire has both idx + name; name is authoritative
            let case = r.string()?;
            let has = r.u8()?;
            let payload = if has != 0 {
                let cv = decode_value(r, out, offset)?;
                let idx = offset + out.len() as u32;
                out.push(cv);
                Some(idx)
            } else {
                None
            };
            ComponentVal::CvVariant(VariantNode { case, payload })
        }

        TAG_OPTION => {
            let has = r.u8()?;
            let payload = if has != 0 {
                let cv = decode_value(r, out, offset)?;
                let idx = offset + out.len() as u32;
                out.push(cv);
                Some(idx)
            } else {
                None
            };
            ComponentVal::CvOption(payload)
        }

        TAG_RESULT => {
            let is_ok = r.u8()? != 0;
            let has = r.u8()?;
            let payload = if has != 0 {
                let cv = decode_value(r, out, offset)?;
                let idx = offset + out.len() as u32;
                out.push(cv);
                Some(idx)
            } else {
                None
            };
            if is_ok {
                ComponentVal::CvResultOk(payload)
            } else {
                ComponentVal::CvResultErr(payload)
            }
        }

        TAG_FLAGS => {
            let count = r.u32()? as usize;
            let mut labels = Vec::with_capacity(count);
            for _ in 0..count {
                labels.push(r.string()?);
            }
            ComponentVal::CvFlags(labels)
        }

        TAG_ENUM => {
            let _case_idx = r.u32()?;
            ComponentVal::CvEnum(r.string()?)
        }

        TAG_OWN | TAG_BORROW => {
            return Err(CanonError(format!(
                "own/borrow (resource handles) not yet supported (tag {tag})"
            )));
        }

        _ => {
            return Err(CanonError(format!(
                "unknown canonical tag {tag} at offset {}",
                r.pos - 4
            )));
        }
    })
}

// ── Encoder — flat arena → bytes ─────────────────────────────────────

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, bs: &[u8]) {
        self.u32(bs.len() as u32);
        self.buf.extend_from_slice(bs);
    }
}

/// Encode a single ComponentVal (with its recursively-referenced
/// sub-nodes from the arena) into a canonical byte-frame carrying ONE
/// value — no `[total|count]` frame header. Suitable for wrapping in
/// Value::VCanonical for a single-result invoke return.
pub fn encode_from_arena(root: &ComponentVal, arena: &[ComponentVal]) -> Vec<u8> {
    let mut w = Writer::new();
    encode_value(&mut w, root, arena);
    w.buf
}

fn encode_value(w: &mut Writer, v: &ComponentVal, arena: &[ComponentVal]) {
    match v {
        ComponentVal::CvBool(x) => {
            w.u32(TAG_BOOL);
            w.u8(if *x { 1 } else { 0 });
        }
        ComponentVal::CvS8(x) => {
            w.u32(TAG_S8);
            w.u8(*x as u8);
        }
        ComponentVal::CvU8(x) => {
            w.u32(TAG_U8);
            w.u8(*x);
        }
        ComponentVal::CvS16(x) => {
            w.u32(TAG_S16);
            w.u16(*x as u16);
        }
        ComponentVal::CvU16(x) => {
            w.u32(TAG_U16);
            w.u16(*x);
        }
        ComponentVal::CvS32(x) => {
            w.u32(TAG_S32);
            w.u32(*x as u32);
        }
        ComponentVal::CvU32(x) => {
            w.u32(TAG_U32);
            w.u32(*x);
        }
        ComponentVal::CvS64(x) => {
            w.u32(TAG_S64);
            w.u64(*x as u64);
        }
        ComponentVal::CvU64(x) => {
            w.u32(TAG_U64);
            w.u64(*x);
        }
        ComponentVal::CvF32(x) => {
            w.u32(TAG_F32);
            w.u32(x.to_bits());
        }
        ComponentVal::CvF64(x) => {
            w.u32(TAG_F64);
            w.u64(x.to_bits());
        }
        ComponentVal::CvChar(x) => {
            w.u32(TAG_CHAR);
            w.u32(*x as u32);
        }
        ComponentVal::CvString(s) => {
            w.u32(TAG_STRING);
            w.bytes(s.as_bytes());
        }

        // list<u8> ships as CvListU8 on host:js — encode as a list of
        // TAG_U8 items to stay wire-compatible with the codec's generic
        // list decoder on the other side.
        ComponentVal::CvListU8(bs) => {
            w.u32(TAG_LIST);
            w.u32(bs.len() as u32);
            for &b in bs {
                w.u32(TAG_U8);
                w.u8(b);
            }
        }

        // Typed list fast paths — encode each element with its native
        // TAG_* so the decoder rebuilds the right ComponentVal shape.
        ComponentVal::CvListS32(vs) => {
            w.u32(TAG_LIST);
            w.u32(vs.len() as u32);
            for &x in vs {
                w.u32(TAG_S32);
                w.u32(x as u32);
            }
        }
        ComponentVal::CvListU32(vs) => {
            w.u32(TAG_LIST);
            w.u32(vs.len() as u32);
            for &x in vs {
                w.u32(TAG_U32);
                w.u32(x);
            }
        }
        ComponentVal::CvListS64(vs) => {
            w.u32(TAG_LIST);
            w.u32(vs.len() as u32);
            for &x in vs {
                w.u32(TAG_S64);
                w.u64(x as u64);
            }
        }
        ComponentVal::CvListU64(vs) => {
            w.u32(TAG_LIST);
            w.u32(vs.len() as u32);
            for &x in vs {
                w.u32(TAG_U64);
                w.u64(x);
            }
        }
        ComponentVal::CvListString(ss) => {
            w.u32(TAG_LIST);
            w.u32(ss.len() as u32);
            for s in ss {
                w.u32(TAG_STRING);
                w.bytes(s.as_bytes());
            }
        }
        ComponentVal::CvKvStrings(ss) => {
            w.u32(TAG_LIST);
            w.u32(ss.len() as u32);
            for s in ss {
                w.u32(TAG_STRING);
                w.bytes(s.as_bytes());
            }
        }

        // Generic list-of-arena-indices — recurse for each child.
        ComponentVal::CvList(indices) => {
            w.u32(TAG_LIST);
            w.u32(indices.len() as u32);
            for &idx in indices {
                encode_value(w, &arena[idx as usize], arena);
            }
        }
        ComponentVal::CvTuple(indices) => {
            w.u32(TAG_TUPLE);
            w.u32(indices.len() as u32);
            for &idx in indices {
                encode_value(w, &arena[idx as usize], arena);
            }
        }
        ComponentVal::CvRecord(fields) => {
            w.u32(TAG_RECORD);
            w.u32(fields.len() as u32);
            for field in fields {
                w.bytes(field.name.as_bytes());
                encode_value(w, &arena[field.value as usize], arena);
            }
        }
        ComponentVal::CvVariant(vn) => {
            w.u32(TAG_VARIANT);
            // Case index is not known at encode time (host:js gives us
            // only the name). Consumers should key on the name.
            w.u32(0);
            w.bytes(vn.case.as_bytes());
            match vn.payload {
                Some(idx) => {
                    w.u8(1);
                    encode_value(w, &arena[idx as usize], arena);
                }
                None => {
                    w.u8(0);
                }
            }
        }
        ComponentVal::CvOption(maybe) => {
            w.u32(TAG_OPTION);
            match maybe {
                Some(idx) => {
                    w.u8(1);
                    encode_value(w, &arena[*idx as usize], arena);
                }
                None => {
                    w.u8(0);
                }
            }
        }
        ComponentVal::CvResultOk(maybe) => {
            w.u32(TAG_RESULT);
            w.u8(1);
            match maybe {
                Some(idx) => {
                    w.u8(1);
                    encode_value(w, &arena[*idx as usize], arena);
                }
                None => {
                    w.u8(0);
                }
            }
        }
        ComponentVal::CvResultErr(maybe) => {
            w.u32(TAG_RESULT);
            w.u8(0);
            match maybe {
                Some(idx) => {
                    w.u8(1);
                    encode_value(w, &arena[*idx as usize], arena);
                }
                None => {
                    w.u8(0);
                }
            }
        }
        ComponentVal::CvEnum(name) => {
            w.u32(TAG_ENUM);
            w.u32(0);
            w.bytes(name.as_bytes());
        }
        ComponentVal::CvFlags(labels) => {
            w.u32(TAG_FLAGS);
            w.u32(labels.len() as u32);
            for label in labels {
                w.bytes(label.as_bytes());
            }
        }
    }
}

/// Heuristic — returns true when the ComponentVal is a container that
/// references arena entries (rather than a self-contained primitive).
/// Used by `lib.rs::invoke` to decide whether a result needs to be
/// encoded as v-canonical.
pub fn is_container(v: &ComponentVal) -> bool {
    matches!(
        v,
        ComponentVal::CvList(_)
            | ComponentVal::CvRecord(_)
            | ComponentVal::CvTuple(_)
            | ComponentVal::CvVariant(_)
            | ComponentVal::CvOption(_)
            | ComponentVal::CvResultOk(_)
            | ComponentVal::CvResultErr(_)
            | ComponentVal::CvEnum(_)
            | ComponentVal::CvFlags(_)
    )
}
