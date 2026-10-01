//! Parser for the `dylink.0` custom section that wasi-sdk emits
//! into position-independent-code (PIC) wasm modules.
//!
//! # Purpose
//!
//! wasi-sdk `-shared` and `-pie` builds emit a `dylink.0` custom
//! section describing the module's memory + table requirements
//! plus its needed-libraries + import/export tables. The
//! [`instantiate_dylink_pair`](crate::runtime::WasmtimeV48Runtime::instantiate_dylink_pair)
//! primitive parses it to plan the shared linear memory + shared
//! function table sizes and to auto-discover the peer→guest
//! import wiring.
//!
//! # Format
//!
//! Per the WebAssembly tool-conventions
//! [dynamic-linking spec](https://github.com/WebAssembly/tool-conventions/blob/master/DynamicLinking.md):
//!
//! ```text
//! dylink.0 := <subsection>*
//! subsection := id:u8 size:varuint32 contents:bytes(size)
//! ```
//!
//! Subsection ids handled here:
//!
//! | id | name                     | payload |
//! |----|--------------------------|---------|
//! |  1 | `WASM_DYLINK_MEM_INFO`   | `memsize:varuint32 memalign:varuint32 tablesize:varuint32 tablealign:varuint32` |
//! |  2 | `WASM_DYLINK_NEEDED`     | `count:varuint32` then `count` × `name:vec<u8>` |
//! |  3 | `WASM_DYLINK_EXPORT_INFO`| `count:varuint32` then `count` × `(name:vec<u8> flags:varuint32)` |
//! |  4 | `WASM_DYLINK_IMPORT_INFO`| `count:varuint32` then `count` × `(module:vec<u8> name:vec<u8> flags:varuint32)` |
//!
//! Unknown subsections are skipped (forward-compat).
//!
//! # Security posture
//!
//! Runs on the raw wasm bytes BEFORE any linker instantiation —
//! purely a parser, no side effects. Malformed bytes surface as
//! [`DylinkParseError`], never as a panic. Every length read is
//! bounds-checked against the enclosing subsection.

use wasmparser::{Parser, Payload};

/// Custom-section name emitted by wasi-sdk for PIC modules.
pub const DYLINK_SECTION_NAME: &str = "dylink.0";

// Subsection ids from the tool-conventions spec. Held as
// constants (not an enum) so a future subsection id doesn't
// force a match-arm churn at every callsite.
const WASM_DYLINK_MEM_INFO: u8 = 1;
const WASM_DYLINK_NEEDED: u8 = 2;
const WASM_DYLINK_EXPORT_INFO: u8 = 3;
const WASM_DYLINK_IMPORT_INFO: u8 = 4;

/// Structured parse of a `dylink.0` custom section.
///
/// Populated by [`parse_module_dylink`]; consumed by the
/// dylink-pair layout planner. Absence of a subsection maps to
/// the type's default (empty vec / all-zero mem info) so
/// callers don't have to nest `Option`s.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DylinkMetadata {
    /// Memory + table sizing derived from `WASM_DYLINK_MEM_INFO`.
    pub mem_info: DylinkMemInfo,
    /// Library names the module needs — from
    /// `WASM_DYLINK_NEEDED`. The consumer is responsible for
    /// pre-loading them; the wasmos pair primitive only handles
    /// the two-module `(peer, guest)` case, so any `needed`
    /// beyond the peer surfaces as a caller error.
    pub needed: Vec<String>,
    /// Every export the module publishes plus its flag word.
    /// From `WASM_DYLINK_EXPORT_INFO`. Consumers can filter for
    /// `TLS` (flag bit `0x2`) etc.
    pub export_info: Vec<DylinkExport>,
    /// Every import the module requests plus its flag word. From
    /// `WASM_DYLINK_IMPORT_INFO`. Used to auto-wire the
    /// peer→guest bindings without asking the caller for an
    /// explicit map.
    pub import_info: Vec<DylinkImport>,
}

/// `WASM_DYLINK_MEM_INFO` payload. All fields are default-zero
/// when the subsection is absent — a module that doesn't declare
/// any data/table segments passes `0`s.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DylinkMemInfo {
    /// Total memory required by the module's data segments.
    pub mem_size: u32,
    /// Alignment (power of 2) the module's data expects.
    pub mem_align: u32,
    /// Total table entries the module's element segments
    /// require.
    pub table_size: u32,
    /// Alignment of the module's table slot base — usually 0
    /// (`1 << 0 == 1`).
    pub table_align: u32,
}

/// One entry from `WASM_DYLINK_EXPORT_INFO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DylinkExport {
    /// Exported symbol name.
    pub name: String,
    /// Raw flag word. Bit meanings per tool-conventions:
    /// `0x1` = binding-weak, `0x2` = binding-local,
    /// `0x4` = visibility-hidden, `0x10` = undefined,
    /// `0x20` = exported, `0x100` = TLS.
    pub flags: u32,
}

/// One entry from `WASM_DYLINK_IMPORT_INFO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DylinkImport {
    /// Import module name (usually `env` or `GOT.func`
    /// / `GOT.mem` in wasi-sdk output).
    pub module: String,
    /// Import symbol name.
    pub name: String,
    /// Same flag word as [`DylinkExport::flags`].
    pub flags: u32,
}

/// Everything that can go wrong parsing `dylink.0`. Kept small
/// so v48's error mapper can turn them all into
/// `RuntimeError::msg` without a big match ladder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DylinkParseError {
    /// The outer wasm binary is malformed (wasmparser rejected
    /// the module walk).
    ModuleParse(String),
    /// A subsection claims more bytes than remain in its
    /// enclosing section.
    SubsectionTruncated {
        /// Subsection id (or `0` if the length varint itself
        /// truncated).
        id: u8,
        /// Bytes remaining in the section when the length was
        /// read.
        remaining: usize,
        /// Bytes the length varint claimed.
        claimed: usize,
    },
    /// A varuint32 field ran off the end of its subsection.
    VarintTruncated {
        /// Subsection id whose payload was being decoded.
        id: u8,
    },
    /// A `vec<u8>` name field ran off the end of its
    /// subsection.
    NameTruncated {
        /// Subsection id whose payload was being decoded.
        id: u8,
        /// Bytes claimed by the name-length prefix.
        claimed: usize,
        /// Bytes remaining after the prefix.
        remaining: usize,
    },
    /// A name field wasn't valid UTF-8.
    NameNotUtf8 {
        /// Subsection id whose payload was being decoded.
        id: u8,
    },
}

impl std::fmt::Display for DylinkParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ModuleParse(msg) => write!(f, "dylink.0: module parse: {msg}"),
            Self::SubsectionTruncated {
                id,
                remaining,
                claimed,
            } => write!(
                f,
                "dylink.0: subsection id={id} claimed {claimed} bytes but only {remaining} left"
            ),
            Self::VarintTruncated { id } => {
                write!(f, "dylink.0: varuint32 truncated in subsection id={id}")
            }
            Self::NameTruncated {
                id,
                claimed,
                remaining,
            } => write!(
                f,
                "dylink.0: name-length {claimed} exceeds remaining {remaining} in subsection id={id}"
            ),
            Self::NameNotUtf8 { id } => write!(
                f,
                "dylink.0: name in subsection id={id} was not valid UTF-8"
            ),
        }
    }
}

impl std::error::Error for DylinkParseError {}

/// Walk `module_bytes`, find the `dylink.0` custom section,
/// return its structured contents. Returns `Ok(None)` when the
/// section is absent — that's a plain wasm module, not an error.
pub fn parse_module_dylink(
    module_bytes: &[u8],
) -> Result<Option<DylinkMetadata>, DylinkParseError> {
    for payload in Parser::new(0).parse_all(module_bytes) {
        let payload = payload.map_err(|e| DylinkParseError::ModuleParse(e.to_string()))?;
        if let Payload::CustomSection(reader) = payload
            && reader.name() == DYLINK_SECTION_NAME
        {
            return Ok(Some(parse_dylink_body(reader.data())?));
        }
    }
    Ok(None)
}

/// Parse the raw bytes of a `dylink.0` custom section.
///
/// Public so unit tests can exercise the subsection walk without
/// having to build a wrapping module.
pub fn parse_dylink_body(body: &[u8]) -> Result<DylinkMetadata, DylinkParseError> {
    let mut cursor = Cursor::new(body);
    let mut meta = DylinkMetadata::default();

    while cursor.remaining() > 0 {
        let id = cursor
            .read_u8()
            .map_err(|_| DylinkParseError::VarintTruncated { id: 0 })?;
        let size = cursor
            .read_varu32()
            .map_err(|_| DylinkParseError::VarintTruncated { id })? as usize;
        if size > cursor.remaining() {
            return Err(DylinkParseError::SubsectionTruncated {
                id,
                remaining: cursor.remaining(),
                claimed: size,
            });
        }
        let sub_bytes = cursor.take(size);
        let mut sub = Cursor::new(sub_bytes);

        match id {
            WASM_DYLINK_MEM_INFO => {
                meta.mem_info = DylinkMemInfo {
                    mem_size: sub
                        .read_varu32()
                        .map_err(|_| DylinkParseError::VarintTruncated { id })?,
                    mem_align: sub
                        .read_varu32()
                        .map_err(|_| DylinkParseError::VarintTruncated { id })?,
                    table_size: sub
                        .read_varu32()
                        .map_err(|_| DylinkParseError::VarintTruncated { id })?,
                    table_align: sub
                        .read_varu32()
                        .map_err(|_| DylinkParseError::VarintTruncated { id })?,
                };
            }
            WASM_DYLINK_NEEDED => {
                let count = sub
                    .read_varu32()
                    .map_err(|_| DylinkParseError::VarintTruncated { id })?;
                meta.needed.reserve(count as usize);
                for _ in 0..count {
                    meta.needed.push(sub.read_name(id)?);
                }
            }
            WASM_DYLINK_EXPORT_INFO => {
                let count = sub
                    .read_varu32()
                    .map_err(|_| DylinkParseError::VarintTruncated { id })?;
                meta.export_info.reserve(count as usize);
                for _ in 0..count {
                    let name = sub.read_name(id)?;
                    let flags = sub
                        .read_varu32()
                        .map_err(|_| DylinkParseError::VarintTruncated { id })?;
                    meta.export_info.push(DylinkExport { name, flags });
                }
            }
            WASM_DYLINK_IMPORT_INFO => {
                let count = sub
                    .read_varu32()
                    .map_err(|_| DylinkParseError::VarintTruncated { id })?;
                meta.import_info.reserve(count as usize);
                for _ in 0..count {
                    let module = sub.read_name(id)?;
                    let name = sub.read_name(id)?;
                    let flags = sub
                        .read_varu32()
                        .map_err(|_| DylinkParseError::VarintTruncated { id })?;
                    meta.import_info.push(DylinkImport {
                        module,
                        name,
                        flags,
                    });
                }
            }
            _ => {
                // Unknown subsection — silently skip per the
                // spec's forward-compat rule.
            }
        }
    }

    Ok(meta)
}

// ─── Small varint + slice cursor ────────────────────────────────
//
// dylink.0 is small enough that pulling in `leb128` for two
// varuint32 reads would be overkill. This cursor is the hot
// path anyway — bounds-checks over a `&[u8]` slice.

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn read_u8(&mut self) -> Result<u8, ()> {
        if self.pos >= self.bytes.len() {
            return Err(());
        }
        let b = self.bytes[self.pos];
        self.pos += 1;
        Ok(b)
    }

    /// Read a LEB128-encoded unsigned 32-bit integer. Rejects
    /// encodings longer than 5 bytes (canonical uvarint32 max).
    fn read_varu32(&mut self) -> Result<u32, ()> {
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        for i in 0..5 {
            let b = self.read_u8()?;
            let low = (b & 0x7f) as u32;
            result |= low.checked_shl(shift).ok_or(())?;
            if (b & 0x80) == 0 {
                // Last byte's high bits must fit in 32 - shift:
                // reject over-long encodings that would overflow.
                if i == 4 && b >> (32 - shift) != 0 {
                    return Err(());
                }
                return Ok(result);
            }
            shift += 7;
        }
        Err(())
    }

    fn take(&mut self, n: usize) -> &'a [u8] {
        let out = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        out
    }

    /// vec<u8> → owned String. Rejects non-UTF-8.
    fn read_name(&mut self, sub_id: u8) -> Result<String, DylinkParseError> {
        let len = self
            .read_varu32()
            .map_err(|_| DylinkParseError::VarintTruncated { id: sub_id })?
            as usize;
        if len > self.remaining() {
            return Err(DylinkParseError::NameTruncated {
                id: sub_id,
                claimed: len,
                remaining: self.remaining(),
            });
        }
        let bytes = self.take(len);
        String::from_utf8(bytes.to_vec()).map_err(|_| DylinkParseError::NameNotUtf8 { id: sub_id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encode a varuint32 the same way wasi-sdk does. Kept small
    /// so tests can hand-construct dylink bodies inline.
    fn write_varu32(out: &mut Vec<u8>, mut v: u32) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
                out.push(b);
            } else {
                out.push(b);
                return;
            }
        }
    }

    fn write_name(out: &mut Vec<u8>, name: &str) {
        write_varu32(out, name.len() as u32);
        out.extend_from_slice(name.as_bytes());
    }

    #[test]
    fn empty_body_parses_to_default() {
        let meta = parse_dylink_body(&[]).unwrap();
        assert_eq!(meta, DylinkMetadata::default());
    }

    #[test]
    fn mem_info_subsection_round_trips() {
        // Build a single WASM_DYLINK_MEM_INFO subsection.
        let mut payload = Vec::new();
        write_varu32(&mut payload, 4096); // mem_size
        write_varu32(&mut payload, 4); // mem_align
        write_varu32(&mut payload, 32); // table_size
        write_varu32(&mut payload, 0); // table_align
        let mut body = Vec::new();
        body.push(WASM_DYLINK_MEM_INFO);
        write_varu32(&mut body, payload.len() as u32);
        body.extend_from_slice(&payload);

        let meta = parse_dylink_body(&body).unwrap();
        assert_eq!(meta.mem_info.mem_size, 4096);
        assert_eq!(meta.mem_info.mem_align, 4);
        assert_eq!(meta.mem_info.table_size, 32);
        assert_eq!(meta.mem_info.table_align, 0);
    }

    #[test]
    fn needed_subsection_round_trips() {
        let mut payload = Vec::new();
        write_varu32(&mut payload, 2);
        write_name(&mut payload, "libc.so");
        write_name(&mut payload, "libm.so");
        let mut body = Vec::new();
        body.push(WASM_DYLINK_NEEDED);
        write_varu32(&mut body, payload.len() as u32);
        body.extend_from_slice(&payload);

        let meta = parse_dylink_body(&body).unwrap();
        assert_eq!(
            meta.needed,
            vec!["libc.so".to_string(), "libm.so".to_string()]
        );
    }

    #[test]
    fn export_info_round_trips_flags() {
        let mut payload = Vec::new();
        write_varu32(&mut payload, 2);
        write_name(&mut payload, "malloc");
        write_varu32(&mut payload, 0x20); // exported
        write_name(&mut payload, "printf");
        write_varu32(&mut payload, 0x120); // exported + TLS
        let mut body = Vec::new();
        body.push(WASM_DYLINK_EXPORT_INFO);
        write_varu32(&mut body, payload.len() as u32);
        body.extend_from_slice(&payload);

        let meta = parse_dylink_body(&body).unwrap();
        assert_eq!(
            meta.export_info,
            vec![
                DylinkExport {
                    name: "malloc".into(),
                    flags: 0x20,
                },
                DylinkExport {
                    name: "printf".into(),
                    flags: 0x120,
                },
            ]
        );
    }

    #[test]
    fn import_info_round_trips_module_and_name() {
        let mut payload = Vec::new();
        write_varu32(&mut payload, 1);
        write_name(&mut payload, "env");
        write_name(&mut payload, "__memory_base");
        write_varu32(&mut payload, 0);
        let mut body = Vec::new();
        body.push(WASM_DYLINK_IMPORT_INFO);
        write_varu32(&mut body, payload.len() as u32);
        body.extend_from_slice(&payload);

        let meta = parse_dylink_body(&body).unwrap();
        assert_eq!(
            meta.import_info,
            vec![DylinkImport {
                module: "env".into(),
                name: "__memory_base".into(),
                flags: 0,
            }]
        );
    }

    #[test]
    fn unknown_subsection_id_is_skipped() {
        let mut body = Vec::new();
        body.push(99); // unknown id
        write_varu32(&mut body, 3);
        body.extend_from_slice(&[0xAB, 0xCD, 0xEF]);
        // Then a real mem-info subsection after it, to prove
        // the walk continues.
        let mut payload = Vec::new();
        write_varu32(&mut payload, 8);
        write_varu32(&mut payload, 0);
        write_varu32(&mut payload, 0);
        write_varu32(&mut payload, 0);
        body.push(WASM_DYLINK_MEM_INFO);
        write_varu32(&mut body, payload.len() as u32);
        body.extend_from_slice(&payload);

        let meta = parse_dylink_body(&body).unwrap();
        assert_eq!(meta.mem_info.mem_size, 8);
    }

    #[test]
    fn truncated_subsection_length_errors() {
        let body = vec![WASM_DYLINK_MEM_INFO, 0x80, 0x80, 0x80, 0x80, 0x80]; // overlong varint
        let err = parse_dylink_body(&body).unwrap_err();
        assert!(matches!(err, DylinkParseError::VarintTruncated { id: _ }));
    }

    #[test]
    fn subsection_size_exceeding_body_errors() {
        let mut body = Vec::new();
        body.push(WASM_DYLINK_MEM_INFO);
        write_varu32(&mut body, 99); // claims 99 bytes
        body.extend_from_slice(&[0; 3]); // only supplies 3
        let err = parse_dylink_body(&body).unwrap_err();
        assert!(matches!(
            err,
            DylinkParseError::SubsectionTruncated {
                id: WASM_DYLINK_MEM_INFO,
                ..
            }
        ));
    }

    #[test]
    fn name_with_non_utf8_errors() {
        let mut payload = Vec::new();
        write_varu32(&mut payload, 1);
        write_varu32(&mut payload, 3); // name len
        payload.extend_from_slice(&[0xFF, 0xFE, 0xFD]); // invalid UTF-8
        let mut body = Vec::new();
        body.push(WASM_DYLINK_NEEDED);
        write_varu32(&mut body, payload.len() as u32);
        body.extend_from_slice(&payload);

        let err = parse_dylink_body(&body).unwrap_err();
        assert!(matches!(
            err,
            DylinkParseError::NameNotUtf8 {
                id: WASM_DYLINK_NEEDED
            }
        ));
    }

    #[test]
    fn multiple_subsections_all_parse() {
        let mut body = Vec::new();

        let mut mem = Vec::new();
        write_varu32(&mut mem, 128);
        write_varu32(&mut mem, 4);
        write_varu32(&mut mem, 8);
        write_varu32(&mut mem, 0);
        body.push(WASM_DYLINK_MEM_INFO);
        write_varu32(&mut body, mem.len() as u32);
        body.extend_from_slice(&mem);

        let mut needed = Vec::new();
        write_varu32(&mut needed, 1);
        write_name(&mut needed, "libc.so");
        body.push(WASM_DYLINK_NEEDED);
        write_varu32(&mut body, needed.len() as u32);
        body.extend_from_slice(&needed);

        let meta = parse_dylink_body(&body).unwrap();
        assert_eq!(meta.mem_info.mem_size, 128);
        assert_eq!(meta.needed, vec!["libc.so".to_string()]);
    }

    #[test]
    fn parse_module_dylink_returns_none_for_plain_module() {
        // A plain non-PIC module — no dylink.0 custom section.
        let wat = "(module (func (export \"noop\")))";
        let bytes = wat::parse_str(wat).unwrap();
        let meta = parse_module_dylink(&bytes).unwrap();
        assert!(meta.is_none());
    }

    #[test]
    fn parse_module_dylink_finds_wrapped_section() {
        // Encode a dylink.0 custom section inside a minimal
        // module. We rely on `wat` to build the wrapping.
        let mut body = Vec::new();
        let mut mem = Vec::new();
        write_varu32(&mut mem, 256);
        write_varu32(&mut mem, 4);
        write_varu32(&mut mem, 2);
        write_varu32(&mut mem, 0);
        body.push(WASM_DYLINK_MEM_INFO);
        write_varu32(&mut body, mem.len() as u32);
        body.extend_from_slice(&mem);

        // (module) with a custom section named "dylink.0"
        // holding `body`. `wat` supports `(@custom "name"
        // "escaped")` — encode the payload as a hex-escaped
        // string literal.
        let mut escaped = String::from("\"");
        for b in &body {
            escaped.push_str(&format!("\\{b:02x}"));
        }
        escaped.push('"');
        let wat_src = format!("(module (@custom \"dylink.0\" {escaped}))");
        let bytes = wat::parse_str(&wat_src).unwrap();

        let meta = parse_module_dylink(&bytes)
            .unwrap()
            .expect("should find section");
        assert_eq!(meta.mem_info.mem_size, 256);
        assert_eq!(meta.mem_info.mem_align, 4);
        assert_eq!(meta.mem_info.table_size, 2);
    }
}
