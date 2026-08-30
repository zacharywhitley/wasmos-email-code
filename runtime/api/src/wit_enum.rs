//! Consumer-visible bridge between a Rust unit-variant enum and
//! [`Value::Enum`] (ADR-0029 Phase 6.7.d.1).
//!
//! WIT `enum` types come across the [`crate::Value`] boundary as
//! `Value::Enum(String)` — the string is the WIT variant name. On
//! the host side, consumers who define a Rust `enum` with only unit
//! variants (matching the WIT enum shape) want to lift + lower to
//! their concrete type instead of matching on the string every time.
//!
//! [`WitEnum`] is that bridge. Consumers derive it via
//! `#[derive(WitEnum)]` from `wasmos-runtime-api-macros` (re-exported
//! at `wasmos_runtime_api::WitEnum` as an attribute macro). The
//! derive generates the two associated fns that convert between
//! [`Value::Enum`] and the concrete enum.
//!
//! ## The auto-integration story
//!
//! Once a type implements [`WitEnum`], it is a valid arg or return
//! type for `#[host_iface]`-annotated methods (Phase 6.7.d.1 macro
//! integration). The macro's classifier falls back to the WitEnum
//! bridge for any type name it doesn't recognize as a primitive or
//! container — the failure mode for a non-WitEnum type is a clean
//! rustc "trait `WitEnum` is not implemented for `Foo`" at the
//! generated call site, same shape as serde's per-field trait
//! bound.
//!
//! ## Variant naming
//!
//! Rust `PascalCase` variants map to `kebab-case` WIT variant names
//! by default (`Loglevel::DebugInfo` → `"debug-info"`). Override
//! per-variant with `#[wit_variant("...")]` when the WIT name doesn't
//! follow the convention.

use crate::error::{RuntimeError, RuntimeResult};
use crate::value::Value;

/// The bridge trait between a Rust unit-variant enum and
/// [`Value::Enum`]. Implemented via `#[derive(WitEnum)]`.
///
/// Sync methods — WIT enum conversions are pure string→variant
/// mapping, no I/O.
pub trait WitEnum: Sized {
    /// Lift a `Value` (expected to be a `Value::Enum`) into `Self`.
    /// Returns a [`RuntimeError`] if the value is not a
    /// `Value::Enum`, or if the enum-string names a variant the
    /// type doesn't have.
    fn from_value(value: Value) -> RuntimeResult<Self>;

    /// Lower `Self` into a [`Value::Enum`]. The emitted string is
    /// the variant's WIT name (either kebab-cased Rust variant name
    /// or the explicit `#[wit_variant("...")]` override).
    fn to_value(&self) -> Value;
}

/// Helper for derive-generated code to produce a clean
/// "value was not a Value::Enum" error naming the actual value's
/// variant. Not part of the public consumer surface; the derive
/// emits calls to this so its error taxonomy stays consistent.
#[doc(hidden)]
pub fn wit_enum_not_enum(type_name: &str, got: &Value) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitEnum::from_value for {type_name}: expected Value::Enum, got {got:?}"
    ))
}

/// Helper for derive-generated code to produce a clean
/// "enum variant does not exist on the Rust type" error. Not part
/// of the public consumer surface.
#[doc(hidden)]
pub fn wit_enum_unknown_variant(type_name: &str, got: &str, expected: &[&str]) -> RuntimeError {
    RuntimeError::msg(format!(
        "WitEnum::from_value for {type_name}: unknown variant {got:?} — expected \
         one of {expected:?}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Hand-written impl to prove the trait shape works. Real
    // consumers derive it.
    #[derive(Debug, PartialEq)]
    enum Loglevel {
        Debug,
        Info,
        Warn,
        Error,
    }

    impl WitEnum for Loglevel {
        fn from_value(value: Value) -> RuntimeResult<Self> {
            let Value::Enum(name) = value else {
                return Err(wit_enum_not_enum("Loglevel", &value));
            };
            match name.as_str() {
                "debug" => Ok(Loglevel::Debug),
                "info" => Ok(Loglevel::Info),
                "warn" => Ok(Loglevel::Warn),
                "error" => Ok(Loglevel::Error),
                other => Err(wit_enum_unknown_variant(
                    "Loglevel",
                    other,
                    &["debug", "info", "warn", "error"],
                )),
            }
        }
        fn to_value(&self) -> Value {
            Value::Enum(
                match self {
                    Loglevel::Debug => "debug",
                    Loglevel::Info => "info",
                    Loglevel::Warn => "warn",
                    Loglevel::Error => "error",
                }
                .to_string(),
            )
        }
    }

    #[test]
    fn to_value_produces_kebab_case_enum() {
        assert_eq!(Loglevel::Info.to_value(), Value::Enum("info".to_string()));
    }

    #[test]
    fn from_value_lifts_known_variant() {
        assert_eq!(
            Loglevel::from_value(Value::Enum("warn".into())).unwrap(),
            Loglevel::Warn
        );
    }

    #[test]
    fn from_value_rejects_wrong_value_variant() {
        let err = Loglevel::from_value(Value::U32(1)).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Loglevel"), "err: {msg}");
        assert!(msg.contains("Value::Enum"), "err: {msg}");
    }

    #[test]
    fn from_value_rejects_unknown_variant_naming_the_expected_set() {
        let err = Loglevel::from_value(Value::Enum("panic".into())).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("panic"), "err: {msg}");
        assert!(
            msg.contains("debug") && msg.contains("error"),
            "err missing expected set: {msg}"
        );
    }
}
