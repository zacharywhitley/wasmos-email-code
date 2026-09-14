//! Normalized canonical options.
//!
//! Design §7. Raw `Vec<CanonicalOption>` isn't suitable for
//! comparison: the option list can arrive in any order, an absent
//! encoding option means UTF-8 by canonical ABI default, and
//! `Callback` / `Memory` may or may not be present depending on the
//! function's type + async designation. Normalize once, compare the
//! normalized form.

use crate::ir::{CanonicalOption, CoreFuncId};

/// Canonical string encoding for a lift/lower. `Utf8` is the default
/// per the canonical ABI when no encoding option is specified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringEncoding {
    Utf8,
    Utf16,
    CompactUtf16,
}

/// Feature flags the analyzer recognizes but has explicitly not
/// modeled for elision purposes. Any of these on a candidate flip
/// the verdict to `Unsupported`, per design §11.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanonicalFeature {
    Gc,
    /// A `CanonicalOption::CoreType` reference in the option list.
    /// The option is typed (`CoreTypeId`), but the elision analysis
    /// doesn't yet reason about core-type identity across
    /// lift/lower boundaries — safest to flip the candidate to
    /// `Unsupported` until it does. Legacy name for compatibility.
    UntypedCoreType,
}

/// Options in a form the elision analysis can compare cheaply.
/// Constructed by `normalize_options` — that function is the ONLY
/// place raw `CanonicalOption` interpretation should live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedCanonicalOptions {
    pub string_encoding: StringEncoding,
    pub memory: Option<crate::ir::AliasId>,
    pub realloc: Option<CoreFuncId>,
    pub post_return: Option<CoreFuncId>,
    pub async_: bool,
    pub callback: Option<CoreFuncId>,
    pub unsupported: Vec<CanonicalFeature>,
}

impl Default for NormalizedCanonicalOptions {
    fn default() -> Self {
        Self {
            string_encoding: StringEncoding::Utf8,
            memory: None,
            realloc: None,
            post_return: None,
            async_: false,
            callback: None,
            unsupported: Vec::new(),
        }
    }
}

/// Fold a raw `Vec<CanonicalOption>` into `NormalizedCanonicalOptions`.
/// Duplicate encoding options are not diagnosed here — the reader
/// already accepts what wasmparser validated; a later encoding
/// clobbers an earlier one, which mirrors the last-write semantics of
/// the raw wasm form.
pub fn normalize_options(opts: &[CanonicalOption]) -> NormalizedCanonicalOptions {
    let mut out = NormalizedCanonicalOptions::default();
    for opt in opts {
        match opt {
            CanonicalOption::Utf8 => out.string_encoding = StringEncoding::Utf8,
            CanonicalOption::Utf16 => out.string_encoding = StringEncoding::Utf16,
            CanonicalOption::CompactUtf16 => {
                out.string_encoding = StringEncoding::CompactUtf16
            }
            CanonicalOption::Memory(idx) => out.memory = Some(*idx),
            CanonicalOption::Realloc(id) => out.realloc = Some(*id),
            CanonicalOption::PostReturn(id) => out.post_return = Some(*id),
            CanonicalOption::Async => out.async_ = true,
            CanonicalOption::Callback(id) => out.callback = Some(*id),
            CanonicalOption::CoreType(_) => {
                if !out.unsupported.contains(&CanonicalFeature::UntypedCoreType) {
                    out.unsupported.push(CanonicalFeature::UntypedCoreType);
                }
            }
            CanonicalOption::Gc => {
                if !out.unsupported.contains(&CanonicalFeature::Gc) {
                    out.unsupported.push(CanonicalFeature::Gc);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::CoreFuncId;

    #[test]
    fn empty_defaults_to_utf8_sync() {
        let n = normalize_options(&[]);
        assert_eq!(n.string_encoding, StringEncoding::Utf8);
        assert!(!n.async_);
        assert!(n.memory.is_none());
        assert!(n.realloc.is_none());
        assert!(n.post_return.is_none());
        assert!(n.callback.is_none());
        assert!(n.unsupported.is_empty());
    }

    #[test]
    fn encoding_last_write_wins() {
        let n = normalize_options(&[CanonicalOption::Utf8, CanonicalOption::Utf16]);
        assert_eq!(n.string_encoding, StringEncoding::Utf16);
    }

    #[test]
    fn async_flag_and_callback_captured() {
        let cb = CoreFuncId(7);
        let n = normalize_options(&[CanonicalOption::Async, CanonicalOption::Callback(cb)]);
        assert!(n.async_);
        assert_eq!(n.callback, Some(cb));
    }

    #[test]
    fn gc_and_untyped_core_type_land_in_unsupported() {
        let n = normalize_options(&[
            CanonicalOption::Gc,
            CanonicalOption::CoreType(crate::ir::CoreTypeId(3)),
        ]);
        assert!(n.unsupported.contains(&CanonicalFeature::Gc));
        assert!(n.unsupported.contains(&CanonicalFeature::UntypedCoreType));
    }
}
