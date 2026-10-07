//! Front-ends that lower source inputs into Component Semantic IR
//! (CSIR). Phase 1 ships the binary front-end; Phase 6 adds a WIT-lite
//! ingestion path. Full `wit-parser` integration lands when the
//! workspace adds it as a pinned dep.
//!
//! Entry points: [`decode_component`] (binary) and [`decode_wit_source`]
//! (WIT text).

pub mod binary;
pub mod wit;

pub use binary::{decode_component, DecodeError};
pub use wit::{
    decode_wit_dir, decode_wit_source, decode_wit_text, reconcile, ReconciliationError,
    WitIngestError, WitLiteError, WitLiteProgram, WitParserError,
};
