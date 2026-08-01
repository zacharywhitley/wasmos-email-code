//! Component binary decoder.
//!
//! Produces `wasmcm-ir` from `component.wasm` bytes. Uses `wasmparser`
//! as a parse-event source; no wasmparser type reaches the public API
//! of `wasmcm-ir`.
//!
//! Status: error scaffold only. Milestone 1 populates the actual
//! decoder — see `docs/milestones/M1-parser-validator-ir.md`.

#![no_std]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use wasmcm_loc::Location;

mod aliases;
mod canon;
mod core_modules;
mod decoder;
mod features;
mod helpers;
mod imports_exports;
mod instances;
pub mod stripped;
mod types;
mod wp_err;

pub use helpers::DeferredStart;

/// Result type for the parser.
pub type ParseResult<T> = core::result::Result<T, ParseError>;

/// Decode a Component Model binary into [`wasmcm_ir::Component`].
///
/// Uses `wasmparser::Parser::parse_all` as the event source and runs
/// `wasmparser::Validator` in lockstep so structural failures surface
/// as [`ParseError`]s at their originating byte offset. Deferred
/// Preview-3 features (async canon, streams, futures, error-context,
/// value section, threads) are structurally accepted and recorded in
/// [`wasmcm_ir::FeatureSet`]; the validator layer rejects them at
/// first touch.
///
/// # Errors
///
/// Returns [`ParseError`] on any structural failure (bad preamble,
/// truncated section, invalid discriminant, wasmparser validator
/// disagreement).
pub fn parse(bytes: &[u8]) -> ParseResult<wasmcm_ir::Component> {
    parse_full(bytes).map(|artifacts| artifacts.component)
}

/// Decode a Component Model binary into a [`ParseArtifacts`] bundle.
///
/// Equivalent to [`parse`] but also surfaces parse-time artifacts that
/// have no home yet on [`wasmcm_ir::Component`] — currently the
/// captured [`DeferredStart`] entries (finding #8). Callers that only
/// need the IR should keep using [`parse`]; this entry point exists
/// so that a downstream can wire the start payload through without
/// waiting on an IR-shape review.
///
/// # Errors
///
/// Same conditions as [`parse`].
pub fn parse_full(bytes: &[u8]) -> ParseResult<ParseArtifacts> {
    decoder::parse_component_bytes(bytes)
}

/// Top-level parse output: the [`wasmcm_ir::Component`] plus any
/// crate-local artifacts (like start-section payloads) that don't yet
/// have a home in the IR crate.
#[derive(Debug)]
pub struct ParseArtifacts {
    /// The parsed component IR.
    pub component: wasmcm_ir::Component,
    /// Any `component:start` payloads captured from the root component,
    /// in wire order. Empty unless the component had a start section.
    /// See finding #8 in `docs/milestones/m1-artifacts/review-parser.md`.
    pub deferred_starts: Vec<DeferredStart>,
}

/// A parse-time error. Always fatal — a corrupt LEB128 means no
/// subsequent offset can be trusted.
#[derive(thiserror::Error, Debug)]
#[error("{kind:?} at {loc:?}")]
pub struct ParseError {
    /// The specific parse failure.
    pub kind: ParseErrorKind,
    /// Where in the binary the failure occurred.
    pub loc: Location,
}

/// Categorized parse failure modes. See
/// `docs/milestones/m1-artifacts/design-error-model.md`.
#[derive(thiserror::Error, Debug)]
pub enum ParseErrorKind {
    /// End of input reached before enough bytes were available.
    #[error("unexpected end of input; needed {needed} more byte(s) for {what}")]
    UnexpectedEof {
        /// Bytes still required to complete the construct.
        needed: u32,
        /// What was being parsed (`&'static str` label).
        what: &'static str,
    },
    /// Malformed LEB128 encoding for a `u32` / `s32` / etc.
    #[error("bad LEB128 for {what}: {reason:?}")]
    BadLeb128 {
        /// What was being parsed.
        what: &'static str,
        /// Categorized LEB128 failure.
        reason: LebError,
    },
    /// The 8-byte preamble did not match magic / version / layer.
    #[error("bad magic / version / layer in preamble (got {found:08x?})")]
    BadPreamble {
        /// The 8 preamble bytes as read.
        found: [u8; 8],
    },
    /// Section id outside the defined 0..=12 range.
    #[error("unknown section id {0}")]
    UnknownSectionId(u8),
    /// Declared section size disagrees with the payload actually consumed.
    #[error("section id {id} declared {declared} bytes, payload actually {actual}")]
    SectionSizeMismatch {
        /// Section id.
        id: u8,
        /// Declared payload byte length.
        declared: u32,
        /// Actual bytes consumed.
        actual: u32,
    },
    /// Unknown discriminant byte in a type / canon / sort / etc.
    #[error("unknown discriminant 0x{0:02x} in {1}")]
    UnknownDiscriminant(u8, &'static str),
    /// Invalid UTF-8 in a name / label.
    #[error("invalid UTF-8 in {what}")]
    BadUtf8 {
        /// What was being parsed.
        what: &'static str,
    },
    /// Bytes remain after a well-formed component's final section.
    #[error("trailing bytes after component ({0} extra)")]
    TrailingGarbage(u32),
    /// Anything else, with a message. Prefer a specific variant when
    /// the category is known.
    #[error("{0}")]
    Other(String),
}

/// Categorized LEB128 decoding failure.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LebError {
    /// Value overflows the target integer width.
    Overflow,
    /// LEB128 sequence longer than the target's canonical maximum.
    Overlong,
    /// LEB128 sequence ended before a stop byte.
    Truncated,
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use wasmcm_ir::{
        ComponentTypeDecl, CoreType, CoreValType, DefValType, PrimValType, TypeDef, ValType,
    };

    /// The 8-byte Component Model preamble: magic + version=13 + kind=1.
    const COMPONENT_PREAMBLE: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00];

    #[test]
    fn parses_empty_component() {
        let component = parse(&COMPONENT_PREAMBLE).expect("empty component parses");
        assert_eq!(component.schema_version, wasmcm_ir::SCHEMA_VERSION);
        assert!(component.types.is_empty());
        assert!(component.imports.is_empty());
        assert!(component.exports.is_empty());
        assert!(component.core_modules.is_empty());
        assert!(component.core_instances.is_empty());
        assert!(component.components.is_empty());
        assert!(component.component_instances.is_empty());
        assert!(component.aliases.is_empty());
        assert!(component.canon.is_empty());
        assert!(component.funcs.is_empty());
        assert!(component.values.is_empty());
        assert!(component.types_by_idx.is_empty());
        assert!(component.components_by_idx.is_empty());
        assert!(component.instances_by_idx.is_empty());
        assert!(component.core_funcs.is_empty());
        assert!(component.core_mems.is_empty());
        assert!(component.core_tables.is_empty());
        assert!(component.core_globals.is_empty());
        assert!(component.core_tags.is_empty());
        assert!(component.core_types_by_idx.is_empty());
        assert!(component.core_modules_by_idx.is_empty());
        assert!(component.core_instances_by_idx.is_empty());
    }

    #[test]
    fn rejects_truncated_preamble_as_bad_preamble() {
        // Just the 4-byte magic — no version / kind bytes.
        let bytes: [u8; 4] = [0x00, 0x61, 0x73, 0x6d];
        let err = parse(&bytes).expect_err("short preamble must be rejected");
        match err.kind {
            ParseErrorKind::BadPreamble { found } => {
                // First 4 bytes are the magic; the remaining 4 are the
                // zero pad the decoder inserts.
                assert_eq!(&found[..4], &[0x00, 0x61, 0x73, 0x6d]);
                assert_eq!(&found[4..], &[0, 0, 0, 0]);
            }
            other => panic!("expected BadPreamble, got {other:?}"),
        }
    }

    #[test]
    fn decodes_single_record_type() {
        // Wire bytes for a component containing:
        //   (component
        //     (type (record (field "x" u32) (field "y" u32))))
        //
        // Type section (id 7) with a single defvaltype:
        //   0x72 (record tag)
        //   0x02 (2 fields, LEB u32)
        //   0x01 0x78 (name "x", len=1)
        //   0x79 (u32 primitive)
        //   0x01 0x79 (name "y", len=1)
        //   0x79 (u32 primitive)
        //
        // The section payload is 1 (count) + 8 (single entry) = 9 bytes.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&COMPONENT_PREAMBLE);
        bytes.extend_from_slice(&[
            0x07, // section id: component type
            0x09, // payload size (LEB u32 = 9)
            0x01, // count = 1
            // Single record type entry:
            0x72, // record
            0x02, // 2 fields
            0x01, 0x78, 0x79, // "x": u32
            0x01, 0x79, 0x79, // "y": u32
        ]);

        let component = parse(&bytes).expect("record type parses");
        assert_eq!(component.types.len(), 1);
        assert_eq!(component.types_by_idx.len(), 1);

        let TypeDef::Defined(DefValType::Record(fields)) = &component.types[0] else {
            panic!("expected defined-record TypeDef, got {:?}", component.types[0]);
        };
        assert_eq!(fields.len(), 2);
        assert!(matches!(fields[0].ty, ValType::Prim(PrimValType::U32)));
        assert!(matches!(fields[1].ty, ValType::Prim(PrimValType::U32)));
        // Field names live in the interned string table.
        let names: Vec<&str> = fields
            .iter()
            .filter_map(|f| component.strings.get(f.name))
            .collect();
        assert_eq!(names, vec!["x", "y"]);
    }

    /// Parser review finding #1 regression: a componenttype body with
    /// an inline `(type (record ...))` used to decode to the sentinel
    /// `ComponentTypeDecl::Type(TypeIdx(0))`, discarding the record
    /// entirely. Now the inline `TypeDef` is preserved verbatim inside
    /// a `Box<TypeDef>`.
    #[test]
    fn componenttype_body_preserves_inline_record() {
        // Component:
        //   (type $ct (component
        //     (type $r (record (field "n" u32)))
        //   ))
        //
        // Section 7 (component type), payload = 9 bytes:
        //   count=1 (0x01)
        //   entry: ComponentType::Component (0x41)
        //     decl count=1 (0x01)
        //     decl: type declaration
        //       instancedecl tag=0x01
        //       inline ComponentType = record { n: u32 }
        //         record tag=0x72, 1 field, name len=1 "n", type=u32(0x79)
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&COMPONENT_PREAMBLE);
        bytes.extend_from_slice(&[
            0x07, // section id: component type
            0x09, // payload size (LEB u32)
            0x01, // count = 1
            0x41, // ComponentType::Component
            0x01, // 1 declaration
            0x01, // instancedecl tag: Type
            0x72, // record tag
            0x01, // 1 field
            0x01, 0x6e, // name "n"
            0x79, // u32
        ]);

        let component = parse(&bytes).expect("componenttype with inline record parses");
        assert_eq!(component.types.len(), 1);

        let TypeDef::Component(body) = &component.types[0] else {
            panic!(
                "expected ComponentType at index 0, got {:?}",
                component.types[0]
            );
        };
        assert_eq!(body.decls.len(), 1);
        let ComponentTypeDecl::Type(inner) = &body.decls[0] else {
            panic!(
                "expected inline Type decl to carry a TypeDef body, got {:?}",
                body.decls[0]
            );
        };
        let TypeDef::Defined(DefValType::Record(fields)) = inner.as_ref() else {
            panic!("expected record body, got {inner:?}");
        };
        assert_eq!(fields.len(), 1);
        assert_eq!(component.strings.get(fields[0].name), Some("n"));
        assert!(matches!(fields[0].ty, ValType::Prim(PrimValType::U32)));
    }

    /// Parser review finding #3 regression: a truncated LEB128 inside
    /// a type-section entry used to fold to `ParseErrorKind::Other`,
    /// making the stable `WCM<section><n>` code scheme useless for
    /// LEB failures. Now `wp_to_parse_error` categorises the
    /// wasmparser message into `BadLeb128 { reason: Truncated }`.
    #[test]
    fn truncated_leb_in_type_section_maps_to_bad_leb128_truncated() {
        // Component with:
        //   section id 7 (component type), payload size = 1,
        //   payload = [0x80]  — LEB128 continuation bit set but no
        //                       follow-up byte inside the section.
        //
        // wasmparser reads the type-count LEB and runs off the end
        // of the section, surfacing an "unexpected end of section"
        // (or LEB-shaped) error which the categoriser recognises.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&COMPONENT_PREAMBLE);
        bytes.extend_from_slice(&[0x07, 0x01, 0x80]);
        let err = parse(&bytes).expect_err("truncated LEB must reject");
        match err.kind {
            ParseErrorKind::BadLeb128 {
                reason: LebError::Truncated,
                ..
            }
            | ParseErrorKind::UnexpectedEof { .. } => {}
            other => panic!(
                "expected BadLeb128 {{ Truncated }} or UnexpectedEof, got {other:?}"
            ),
        }
    }

    /// Parser review finding #3 regression: invalid UTF-8 inside an
    /// import name used to surface as `ParseErrorKind::Other`. Now the
    /// wp_err categoriser routes it to `ParseErrorKind::BadUtf8`.
    #[test]
    fn invalid_utf8_in_import_name_maps_to_bad_utf8() {
        // Component with:
        //   type section: functype (no params, no result)
        //   import section: name discriminant=0x00, name-len=1, byte=0xFF,
        //     type ref: ComponentExternalKind::Func (0x01) idx=0.
        // Byte 0xFF is not a valid UTF-8 leading byte in isolation.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&COMPONENT_PREAMBLE);
        // Type section: (func) at type index 0
        bytes.extend_from_slice(&[
            0x07, 0x05, 0x01, 0x40, 0x00, 0x01, 0x00,
        ]);
        // Import section with a bad UTF-8 name.
        bytes.extend_from_slice(&[
            0x0A, 0x06, // section id 10, payload size = 6
            0x01, // count = 1
            0x00, // name disc = 0x00
            0x01, // name length = 1
            0xFF, // byte 0xFF is invalid UTF-8
            0x01, // TypeRef kind = Func
            0x00, // type index 0
        ]);
        let err = parse(&bytes).expect_err("bad utf-8 name must reject");
        match err.kind {
            ParseErrorKind::BadUtf8 { .. } => {}
            other => panic!("expected BadUtf8, got {other:?}"),
        }
    }

    /// Parser review finding #8 regression: `Payload::ComponentStartSection`
    /// used to drop its `ComponentStartFunction` payload after a
    /// `Feature::Values` mark. Now the full payload is captured into
    /// [`ParseArtifacts::deferred_starts`] so a future Preview-3
    /// activation is a match-arm swap, not a re-parse.
    #[test]
    fn component_start_section_payload_is_captured() {
        // Component:
        //   (type $t (func))
        //   (import "f" (func (type $t)))
        //   (start $f)     ;; func_index=0, args=[], results=0
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&COMPONENT_PREAMBLE);
        // Type section: (func) -> type 0
        bytes.extend_from_slice(&[
            0x07, 0x05, 0x01, 0x40, 0x00, 0x01, 0x00,
        ]);
        // Import section: (import "f" (func (type 0)))
        bytes.extend_from_slice(&[
            0x0A, 0x06, 0x01, 0x00, 0x01, 0x66, 0x01, 0x00,
        ]);
        // Start section: (start 0) with no args, no results
        bytes.extend_from_slice(&[
            0x09, 0x03, // section id 9, payload = 3 bytes
            0x00, // func_index = 0
            0x00, // args count = 0
            0x00, // results = 0
        ]);
        let artifacts = parse_full(&bytes)
            .expect("start section with valid func_index parses");
        assert_eq!(
            artifacts.deferred_starts.len(),
            1,
            "root component's start payload must be captured on ParseArtifacts"
        );
        let start = &artifacts.deferred_starts[0];
        assert_eq!(start.func_index, 0);
        assert!(start.arguments.is_empty());
        assert_eq!(start.results, 0);
        // The Values feature must be marked as before.
        assert!(
            artifacts.component.features_used.values,
            "Feature::Values must be marked when a start section is present"
        );
    }

    /// Parser review finding #6 regression: top-level
    /// `Payload::CoreTypeSection` bodies used to be thrown away — only
    /// `core_types_by_idx` was bumped. Now the translated body lives on
    /// `Component::core_types`, so an `ExternType::CoreModule(CoreTypeIdx(N))`
    /// can be resolved through to a real body.
    #[test]
    fn core_type_section_body_is_captured() {
        // Component:
        //   (core type (func (param i32) (result i32)))
        //
        // Section 3 (core type), payload = 6 bytes:
        //   count=1 (0x01)
        //   entry: implicit rec-group with a single func subtype:
        //     0x60 (func opcode)
        //     0x01 (1 param), 0x7f (i32)
        //     0x01 (1 result), 0x7f (i32)
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&COMPONENT_PREAMBLE);
        bytes.extend_from_slice(&[
            0x03, // section id: core type
            0x06, // payload size (LEB u32)
            0x01, // count = 1
            0x60, // functype opcode inside implicit rec group
            0x01, 0x7f, // 1 param, i32
            0x01, 0x7f, // 1 result, i32
        ]);

        let component = parse(&bytes).expect("core type section body captured");
        assert_eq!(
            component.core_types.len(),
            1,
            "top-level core type body must live on Component::core_types"
        );
        let CoreType::Func { params, results } = &component.core_types[0] else {
            panic!(
                "expected CoreType::Func, got {:?}",
                component.core_types[0]
            );
        };
        assert_eq!(&params[..], &[CoreValType::I32]);
        assert_eq!(&results[..], &[CoreValType::I32]);
        // The resolution table still tracks the same index space so
        // downstream `CoreTypeIdx(0)` lookups resolve.
        assert_eq!(component.core_types_by_idx.len(), 1);
    }
}
