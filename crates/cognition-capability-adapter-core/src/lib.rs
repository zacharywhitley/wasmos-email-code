//! Shared adapter-shell helpers for the
//! `cognition-capability-adapter-*` family.
//!
//! Each per-`(operation, engine)` adapter has a small type-
//! marshalling shell.  This crate factors the identical parts —
//! parameter parsing from `InvocationOptions.parameters` +
//! standard error-message helpers.
//!
//! # What lives here
//!
//! * [`parse_optional_f32`] — finite-guarded number → `f32`.
//! * [`parse_optional_u32`] — non-negative integer → `u32`
//!   (rejects u32-overflow).
//! * [`parse_optional_u64`] — non-negative integer → `u64`.
//! * [`parse_optional_bool`] — JSON bool → `bool`.
//! * [`parse_optional_string`] — string → owned `String`.
//! * [`parse_optional_string_list`] — array-of-strings → `Vec<String>`.
//! * [`parse_task_str`] — case-insensitive enum-string map with
//!   a caller-declared allowlist.
//! * [`input_mismatch`] — error constructor for
//!   [`CapabilityError::InputMismatch`] taking a formatted
//!   message.
//! * [`invariant`] — error constructor for
//!   [`CapabilityError::Invariant`].
//! * [`runtime`] — error constructor for
//!   [`CapabilityError::Runtime`].
//!
//! Every parse function returns
//! `Result<Option<T>, CapabilityError>` so an unset parameter
//! yields `Ok(None)` and a caller can `.unwrap_or(default)` on
//! the outer option.
//!
//! # What doesn't live here
//!
//! Per-operation input unpacking (Value → Text / Image / Audio /
//! Tensor / …) stays in each adapter crate — the shape checks are
//! genuinely operation-specific.  The core stays small on
//! purpose.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::CapabilityError;

/// Parse an optional `f32` from a JSON parameter.  Rejects
/// non-numeric values and non-finite numbers (NaN / ±∞).
pub fn parse_optional_f32(
    params: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<f32>, CapabilityError> {
    let Some(raw) = params.get(key) else {
        return Ok(None);
    };
    let f = raw.as_f64().ok_or_else(|| {
        input_mismatch(format!(
            "options.parameters[{key:?}] must be a number, got {raw:?}"
        ))
    })?;
    if !f.is_finite() {
        return Err(input_mismatch(format!(
            "options.parameters[{key:?}] must be finite, got {f}"
        )));
    }
    Ok(Some(f as f32))
}

/// Parse an optional `u32` from a JSON parameter.  Rejects
/// non-integer / negative / overflowing values.
pub fn parse_optional_u32(
    params: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<u32>, CapabilityError> {
    let Some(raw) = params.get(key) else {
        return Ok(None);
    };
    let n = raw.as_u64().ok_or_else(|| {
        input_mismatch(format!(
            "options.parameters[{key:?}] must be a non-negative integer, got {raw:?}"
        ))
    })?;
    let n = u32::try_from(n).map_err(|_| {
        input_mismatch(format!(
            "options.parameters[{key:?}] = {n} overflows u32"
        ))
    })?;
    Ok(Some(n))
}

/// Parse an optional `u64` from a JSON parameter.  Rejects
/// non-integer / negative values.
pub fn parse_optional_u64(
    params: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<u64>, CapabilityError> {
    let Some(raw) = params.get(key) else {
        return Ok(None);
    };
    let n = raw.as_u64().ok_or_else(|| {
        input_mismatch(format!(
            "options.parameters[{key:?}] must be a non-negative integer, got {raw:?}"
        ))
    })?;
    Ok(Some(n))
}

/// Parse an optional `bool` from a JSON parameter.
pub fn parse_optional_bool(
    params: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<bool>, CapabilityError> {
    let Some(raw) = params.get(key) else {
        return Ok(None);
    };
    raw.as_bool()
        .map(Some)
        .ok_or_else(|| input_mismatch(format!(
            "options.parameters[{key:?}] must be a boolean, got {raw:?}"
        )))
}

/// Parse an optional string from a JSON parameter.
pub fn parse_optional_string(
    params: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>, CapabilityError> {
    let Some(raw) = params.get(key) else {
        return Ok(None);
    };
    raw.as_str()
        .map(|s| Some(s.to_string()))
        .ok_or_else(|| input_mismatch(format!(
            "options.parameters[{key:?}] must be a string, got {raw:?}"
        )))
}

/// Parse an optional array-of-strings from a JSON parameter.
/// Returns an empty vec when the parameter is unset.
pub fn parse_optional_string_list(
    params: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Vec<String>, CapabilityError> {
    let Some(raw) = params.get(key) else {
        return Ok(Vec::new());
    };
    let arr = raw.as_array().ok_or_else(|| {
        input_mismatch(format!(
            "options.parameters[{key:?}] must be an array of strings, got {raw:?}"
        ))
    })?;
    arr.iter()
        .map(|v| {
            v.as_str().map(|s| s.to_string()).ok_or_else(|| {
                input_mismatch(format!(
                    "options.parameters[{key:?}] entries must all be strings, got {v:?}"
                ))
            })
        })
        .collect()
}

/// Parse a case-insensitive string parameter against a
/// caller-supplied allowlist.  The `map` argument pairs each
/// accepted spelling with its typed value; the returned
/// `Option<T>` is `None` when the parameter is unset, `Some(T)`
/// on a match, and an error otherwise.
///
/// `key` names the parameter for error messages; `label` names
/// the field's semantic purpose (e.g. `"embed task"`).
pub fn parse_task_str<T: Copy>(
    params: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    label: &str,
    map: &[(&str, T)],
) -> Result<Option<T>, CapabilityError> {
    let Some(raw) = params.get(key) else {
        return Ok(None);
    };
    let s = raw.as_str().ok_or_else(|| {
        input_mismatch(format!(
            "options.parameters[{key:?}] must be a string, got {raw:?}"
        ))
    })?;
    let lower = s.to_ascii_lowercase();
    for (name, value) in map {
        if *name == lower.as_str() {
            return Ok(Some(*value));
        }
    }
    let accepted = map
        .iter()
        .map(|(n, _)| *n)
        .collect::<Vec<_>>()
        .join(", ");
    Err(input_mismatch(format!(
        "unknown {label} {s:?}; expected one of: {accepted}"
    )))
}

/// Convenience constructor for
/// [`CapabilityError::InputMismatch`] from a formatted message.
pub fn input_mismatch(msg: impl Into<String>) -> CapabilityError {
    CapabilityError::InputMismatch(msg.into())
}

/// Convenience constructor for
/// [`CapabilityError::Invariant`] from a formatted message.
pub fn invariant(msg: impl Into<String>) -> CapabilityError {
    CapabilityError::Invariant(msg.into())
}

/// Convenience constructor for
/// [`CapabilityError::Runtime`] from a formatted message.
pub fn runtime(msg: impl Into<String>) -> CapabilityError {
    CapabilityError::Runtime(msg.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pairs: &[(&str, serde_json::Value)]) -> serde_json::Map<String, serde_json::Value> {
        let mut out = serde_json::Map::new();
        for (k, v) in pairs {
            out.insert((*k).to_string(), v.clone());
        }
        out
    }

    #[test]
    fn parse_f32_returns_none_when_unset() {
        assert_eq!(parse_optional_f32(&m(&[]), "t").unwrap(), None);
    }

    #[test]
    fn parse_f32_reads_number() {
        let map = m(&[("t", serde_json::Value::from(0.7))]);
        assert_eq!(parse_optional_f32(&map, "t").unwrap(), Some(0.7_f32));
    }

    #[test]
    fn parse_f32_rejects_string() {
        let map = m(&[("t", serde_json::Value::String("hot".into()))]);
        let err = parse_optional_f32(&map, "t").unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn parse_f32_rejects_nan() {
        let map = m(&[(
            "t",
            serde_json::Number::from_f64(f64::NAN)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
        )]);
        // NaN doesn't survive JSON — the Number::from_f64 returns
        // None; assert we handle both branches gracefully.
        if map.get("t") == Some(&serde_json::Value::Null) {
            assert_eq!(parse_optional_f32(&map, "t").unwrap_err().to_string().len() > 0, true);
        } else {
            let err = parse_optional_f32(&map, "t").unwrap_err();
            assert!(matches!(err, CapabilityError::InputMismatch(_)));
        }
    }

    #[test]
    fn parse_u32_reads_number() {
        let map = m(&[("n", serde_json::Value::from(42))]);
        assert_eq!(parse_optional_u32(&map, "n").unwrap(), Some(42));
    }

    #[test]
    fn parse_u32_rejects_negative() {
        let map = m(&[("n", serde_json::Value::from(-5))]);
        let err = parse_optional_u32(&map, "n").unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn parse_u32_rejects_overflow() {
        let map = m(&[("n", serde_json::Value::from(u64::MAX))]);
        let err = parse_optional_u32(&map, "n").unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn parse_u64_reads_number() {
        let map = m(&[("n", serde_json::Value::from(u64::MAX))]);
        assert_eq!(parse_optional_u64(&map, "n").unwrap(), Some(u64::MAX));
    }

    #[test]
    fn parse_bool_reads_value() {
        let map = m(&[("b", serde_json::Value::Bool(true))]);
        assert_eq!(parse_optional_bool(&map, "b").unwrap(), Some(true));
    }

    #[test]
    fn parse_string_reads_value() {
        let map = m(&[("s", serde_json::Value::String("hi".into()))]);
        assert_eq!(parse_optional_string(&map, "s").unwrap(), Some("hi".to_string()));
    }

    #[test]
    fn parse_string_list_reads_array() {
        let map = m(&[(
            "s",
            serde_json::Value::Array(vec![
                serde_json::Value::String("a".into()),
                serde_json::Value::String("b".into()),
            ]),
        )]);
        assert_eq!(
            parse_optional_string_list(&map, "s").unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn parse_string_list_rejects_non_array() {
        let map = m(&[("s", serde_json::Value::from(1))]);
        let err = parse_optional_string_list(&map, "s").unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn parse_string_list_rejects_non_string_entry() {
        let map = m(&[(
            "s",
            serde_json::Value::Array(vec![
                serde_json::Value::String("a".into()),
                serde_json::Value::from(1),
            ]),
        )]);
        let err = parse_optional_string_list(&map, "s").unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)));
    }

    #[test]
    fn parse_task_str_case_insensitive_matches() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Task {
            Document,
            Query,
        }
        let map = m(&[("task", serde_json::Value::String("QUERY".into()))]);
        let out = parse_task_str(
            &map,
            "task",
            "embed task",
            &[("document", Task::Document), ("query", Task::Query)],
        )
        .unwrap();
        assert_eq!(out, Some(Task::Query));
    }

    #[test]
    fn parse_task_str_returns_none_when_unset() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        struct X;
        let map = m(&[]);
        let out = parse_task_str(&map, "task", "label", &[("a", X)]).unwrap();
        assert_eq!(out, None);
    }

    #[test]
    fn parse_task_str_lists_accepted_values_in_error() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Task {
            A,
            B,
        }
        let map = m(&[("task", serde_json::Value::String("c".into()))]);
        let err = parse_task_str(
            &map,
            "task",
            "label",
            &[("a", Task::A), ("b", Task::B)],
        )
        .unwrap_err();
        match err {
            CapabilityError::InputMismatch(msg) => {
                assert!(msg.contains("a") && msg.contains("b"), "got {msg}")
            }
            other => panic!("expected InputMismatch, got {other:?}"),
        }
    }

    #[test]
    fn error_constructors_return_expected_variants() {
        assert!(matches!(input_mismatch("x"), CapabilityError::InputMismatch(_)));
        assert!(matches!(invariant("x"), CapabilityError::Invariant(_)));
        assert!(matches!(runtime("x"), CapabilityError::Runtime(_)));
    }
}
