//! `Value` — the cell type carried through the WasmOS SQL surface.
//!
//! Mirrors the WIT `value` variant exactly so the eventual bindgen
//! bridge (slice-12+) is a `#[derive(...)]`-free From/Into layer.
//! Kept in a dedicated module so consumers that only need the cell
//! type (e.g. a serializer, a formatter) can import it without
//! pulling the procedures trait surface.

/// Cell value in a projected row or a procedure argument list.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    S32(i32),
    S64(i64),
    F64(f64),
    String(String),
    Bytes(Vec<u8>),
    /// Nanoseconds since Unix epoch — matches
    /// `wasip2:host/primitives.clock-wall-now-ns`.
    TimestampNs(u64),
    /// Opaque JSON string. Used for columns whose shape is
    /// dynamic; SQL layer stores as TEXT and applies engine-
    /// native JSON functions where available.
    Json(String),
}
