//! Post-generation JSON Schema validator — supplements the
//! grammar-encoded constraint path from
//! [`crate::structured`] with checks the grammar cannot
//! express.
//!
//! # Why this exists
//!
//! [`crate::structured`] encodes a JSON Schema as a GBNF
//! grammar that constrains the sampler. That handles most
//! shape enforcement (types, required fields, enum choices,
//! oneOf/anyOf alternation as a *union*) but has one
//! irreducible gap: it collapses `oneOf` and `anyOf` into the
//! same grammar production. `oneOf` semantically means
//! "**exactly** one branch matches"; a grammar cannot count.
//! An output that satisfies TWO branches of a `oneOf` looks
//! valid to the sampler but violates the schema.
//!
//! This validator runs AFTER generation on the produced JSON
//! string. It focuses on catching that gap plus a handful of
//! constraints the grammar layer intentionally doesn't try
//! to express (numeric bounds, string patterns, array
//! min/max, const values). Callers can retry, degrade, or
//! surface the error to the user.
//!
//! # Scope
//!
//! Covers the same schema subset the encoder emits, plus the
//! constraint keywords listed above. Deliberately NOT a full
//! JSON Schema implementation — pointers to `jsonschema` /
//! `jsonschema-rs` for that. The wins here are (a) matching
//! exactly what the encoder emits (so encode/validate stays
//! aligned) and (b) zero external validator dependency for
//! the common `oneOf`-strict case.
//!
//! # Public API
//!
//! - [`validate_json`] — parse `&str` + validate against a
//!   schema. Convenience wrapper that folds parse errors into
//!   [`ValidationError`].
//! - [`validate`] — validate an already-parsed
//!   `serde_json::Value` against a schema. Use when you
//!   already have JSON parsed.
//! - [`ValidationReport`] — carries a `Vec<ValidationError>`;
//!   `ok()` is the fast-path check.

use serde_json::{Map, Value};

/// Collect `$defs` / `definitions` from a schema root into
/// one map. Mirrors the encoder's own defs handling
/// (`structured::extract_defs`) — reimplemented locally
/// rather than re-exporting so the validator + encoder can
/// evolve independently. Both `$defs` (draft 2019+) and
/// `definitions` (legacy) are accepted; on collision, `$defs`
/// wins to match the draft ordering.
fn extract_defs(schema: &Value) -> Map<String, Value> {
    let mut out: Map<String, Value> = Map::new();
    if let Some(obj) = schema.as_object() {
        for key in ["definitions", "$defs"] {
            if let Some(defs) = obj.get(key).and_then(Value::as_object) {
                for (name, sub) in defs {
                    out.insert(name.clone(), sub.clone());
                }
            }
        }
    }
    out
}

/// One schema violation detected during validation. Path is
/// a slash-delimited pointer into the *instance* value (so
/// callers can quote the offending field back to the user).
#[derive(Clone, Debug, PartialEq)]
pub struct ValidationError {
    /// Instance path where the violation was detected. Root
    /// is `""`; nested fields are `"/foo/bar"`; array
    /// elements are `"/items/3"`.
    pub path: String,
    /// Human-readable diagnostic. Stable enough for a UI to
    /// display; not stable across releases.
    pub message: String,
}

impl ValidationError {
    fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Result of running [`validate`] / [`validate_json`]. Fast-
/// path callers just check [`Self::ok`]; error-reporting
/// callers walk [`Self::errors`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ValidationReport {
    pub errors: Vec<ValidationError>,
}

impl ValidationReport {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn into_result(self) -> Result<(), Vec<ValidationError>> {
        if self.ok() {
            Ok(())
        } else {
            Err(self.errors)
        }
    }
}

/// Parse `text` as JSON and validate against `schema`.
///
/// A parse failure surfaces as a single ValidationError at
/// path `""` with the serde_json message — the caller
/// doesn't need a separate parse-error branch.
pub fn validate_json(text: &str, schema: &Value) -> ValidationReport {
    match serde_json::from_str::<Value>(text) {
        Ok(v) => validate(&v, schema),
        Err(e) => ValidationReport {
            errors: vec![ValidationError::new("", format!("JSON parse: {e}"))],
        },
    }
}

/// Validate an already-parsed JSON value against `schema`.
///
/// Any `$defs`/`definitions` present on `schema` are resolved
/// lazily during walk — matches the encoder's discipline.
pub fn validate(instance: &Value, schema: &Value) -> ValidationReport {
    let defs = extract_defs(schema);
    let mut errors: Vec<ValidationError> = Vec::new();
    validate_walk(instance, schema, "", &defs, &mut errors);
    ValidationReport { errors }
}

fn validate_walk(
    instance: &Value,
    schema: &Value,
    path: &str,
    defs: &Map<String, Value>,
    errors: &mut Vec<ValidationError>,
) {
    let schema_obj = match schema.as_object() {
        Some(o) => o,
        None => {
            // A boolean schema: `true` = accept, `false` = reject.
            match schema.as_bool() {
                Some(true) | None => {}
                Some(false) => errors.push(ValidationError::new(
                    path,
                    "schema is `false` — no value validates".to_string(),
                )),
            }
            return;
        }
    };

    // $ref — resolve + recurse. Non-internal / unknown refs
    // surface as errors rather than silently accepting.
    if let Some(reference) = schema_obj.get("$ref").and_then(Value::as_str) {
        match resolve_ref(reference, defs) {
            Some(target) => validate_walk(instance, &target, path, defs, errors),
            None => errors.push(ValidationError::new(
                path,
                format!("$ref {reference:?} does not resolve"),
            )),
        }
        return;
    }

    // Composition keywords are order-independent — every one
    // that's present must hold.
    if let Some(alts) = schema_obj.get("oneOf").and_then(Value::as_array) {
        validate_one_of(instance, alts, path, defs, errors);
    }
    if let Some(alts) = schema_obj.get("anyOf").and_then(Value::as_array) {
        validate_any_of(instance, alts, path, defs, errors);
    }
    if let Some(alts) = schema_obj.get("allOf").and_then(Value::as_array) {
        for (i, sub) in alts.iter().enumerate() {
            let sub_path = format!("{path}/allOf/{i}");
            validate_walk(instance, sub, &sub_path, defs, errors);
        }
    }

    // const takes precedence over enum/type (a `const` schema
    // has no other legal shape).
    if let Some(k) = schema_obj.get("const") {
        if instance != k {
            errors.push(ValidationError::new(
                path,
                format!("const check failed: expected {k}, got {instance}"),
            ));
        }
        return;
    }

    if let Some(enum_vals) = schema_obj.get("enum").and_then(Value::as_array) {
        if !enum_vals.iter().any(|v| v == instance) {
            errors.push(ValidationError::new(
                path,
                format!("value {instance} is not in enum {enum_vals:?}"),
            ));
        }
        return;
    }

    let ty = schema_obj.get("type").and_then(Value::as_str);
    match ty {
        Some("string") => validate_string(instance, schema_obj, path, errors),
        Some("integer") => validate_integer(instance, schema_obj, path, errors),
        Some("number") => validate_number(instance, schema_obj, path, errors),
        Some("boolean") => validate_boolean(instance, path, errors),
        Some("null") => validate_null(instance, path, errors),
        Some("object") => validate_object(instance, schema_obj, path, defs, errors),
        Some("array") => validate_array(instance, schema_obj, path, defs, errors),
        Some(other) => errors.push(ValidationError::new(
            path,
            format!("unsupported schema type {other:?}"),
        )),
        None => {
            // No `type` keyword: schema constrains only via
            // composition keywords (already walked) — treat as
            // "any" for the type-branch.
        }
    }
}

fn validate_one_of(
    instance: &Value,
    alts: &[Value],
    path: &str,
    defs: &Map<String, Value>,
    errors: &mut Vec<ValidationError>,
) {
    let mut matches: Vec<usize> = Vec::new();
    for (i, sub) in alts.iter().enumerate() {
        let mut sub_errors: Vec<ValidationError> = Vec::new();
        validate_walk(instance, sub, path, defs, &mut sub_errors);
        if sub_errors.is_empty() {
            matches.push(i);
        }
    }
    match matches.len() {
        0 => errors.push(ValidationError::new(
            path,
            format!("value did not match any of {} oneOf branches", alts.len()),
        )),
        1 => {}
        n => errors.push(ValidationError::new(
            path,
            format!("value matched {n} oneOf branches (indices {matches:?}); strict oneOf requires exactly one"),
        )),
    }
}

fn validate_any_of(
    instance: &Value,
    alts: &[Value],
    path: &str,
    defs: &Map<String, Value>,
    errors: &mut Vec<ValidationError>,
) {
    for sub in alts.iter() {
        let mut sub_errors: Vec<ValidationError> = Vec::new();
        validate_walk(instance, sub, path, defs, &mut sub_errors);
        if sub_errors.is_empty() {
            return;
        }
    }
    errors.push(ValidationError::new(
        path,
        format!("value did not match any of {} anyOf branches", alts.len()),
    ));
}

fn validate_string(
    instance: &Value,
    schema: &Map<String, Value>,
    path: &str,
    errors: &mut Vec<ValidationError>,
) {
    let Some(s) = instance.as_str() else {
        errors.push(ValidationError::new(path, "expected string"));
        return;
    };
    let len = s.chars().count() as u64;
    if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
        if len < min {
            errors.push(ValidationError::new(
                path,
                format!("string length {len} below minLength {min}"),
            ));
        }
    }
    if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
        if len > max {
            errors.push(ValidationError::new(
                path,
                format!("string length {len} above maxLength {max}"),
            ));
        }
    }
    // Note: `pattern` intentionally not evaluated — pulling in
    // regex just for this validator doubles the binary weight.
    // The grammar layer doesn't emit pattern-constrained
    // strings today either; document + revisit if a real
    // consumer surfaces.
}

fn validate_integer(
    instance: &Value,
    schema: &Map<String, Value>,
    path: &str,
    errors: &mut Vec<ValidationError>,
) {
    // JSON Schema treats an integer-valued number as an
    // integer for `type: integer` purposes. serde_json's
    // is_i64 misses whole-valued f64s — check both.
    let as_int: Option<i64> = if let Some(i) = instance.as_i64() {
        Some(i)
    } else if let Some(f) = instance.as_f64() {
        if f.fract() == 0.0 && f.is_finite() && f >= i64::MIN as f64 && f <= i64::MAX as f64 {
            Some(f as i64)
        } else {
            None
        }
    } else {
        None
    };
    let Some(i) = as_int else {
        errors.push(ValidationError::new(path, "expected integer"));
        return;
    };
    if let Some(min) = schema.get("minimum").and_then(Value::as_i64) {
        if i < min {
            errors.push(ValidationError::new(
                path,
                format!("integer {i} below minimum {min}"),
            ));
        }
    }
    if let Some(max) = schema.get("maximum").and_then(Value::as_i64) {
        if i > max {
            errors.push(ValidationError::new(
                path,
                format!("integer {i} above maximum {max}"),
            ));
        }
    }
}

fn validate_number(
    instance: &Value,
    schema: &Map<String, Value>,
    path: &str,
    errors: &mut Vec<ValidationError>,
) {
    let Some(n) = instance.as_f64() else {
        errors.push(ValidationError::new(path, "expected number"));
        return;
    };
    if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
        if n < min {
            errors.push(ValidationError::new(
                path,
                format!("number {n} below minimum {min}"),
            ));
        }
    }
    if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
        if n > max {
            errors.push(ValidationError::new(
                path,
                format!("number {n} above maximum {max}"),
            ));
        }
    }
}

fn validate_boolean(
    instance: &Value,
    path: &str,
    errors: &mut Vec<ValidationError>,
) {
    if !instance.is_boolean() {
        errors.push(ValidationError::new(path, "expected boolean"));
    }
}

fn validate_null(
    instance: &Value,
    path: &str,
    errors: &mut Vec<ValidationError>,
) {
    if !instance.is_null() {
        errors.push(ValidationError::new(path, "expected null"));
    }
}

fn validate_object(
    instance: &Value,
    schema: &Map<String, Value>,
    path: &str,
    defs: &Map<String, Value>,
    errors: &mut Vec<ValidationError>,
) {
    let Some(obj) = instance.as_object() else {
        errors.push(ValidationError::new(path, "expected object"));
        return;
    };

    let properties = schema
        .get("properties")
        .and_then(Value::as_object);
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter().filter_map(Value::as_str).collect::<Vec<_>>()
        })
        .unwrap_or_default();

    for req in &required {
        if !obj.contains_key(*req) {
            errors.push(ValidationError::new(
                path,
                format!("missing required property {:?}", req),
            ));
        }
    }

    if let Some(props) = properties {
        for (name, sub_schema) in props {
            if let Some(val) = obj.get(name) {
                let child_path = format!("{path}/{name}");
                validate_walk(val, sub_schema, &child_path, defs, errors);
            }
        }

        // additionalProperties handling. Default is "allow" per
        // JSON Schema; explicit `false` requires all keys to be
        // known.
        let allow_extra = match schema.get("additionalProperties") {
            Some(Value::Bool(b)) => *b,
            Some(_) => true, // subschema-valued additionalProperties: treat as allow (out of scope)
            None => true,
        };
        if !allow_extra {
            for (key, _) in obj {
                if !props.contains_key(key) {
                    errors.push(ValidationError::new(
                        format!("{path}/{key}"),
                        format!("unexpected property {key:?} (additionalProperties: false)"),
                    ));
                }
            }
        }
    }
}

fn validate_array(
    instance: &Value,
    schema: &Map<String, Value>,
    path: &str,
    defs: &Map<String, Value>,
    errors: &mut Vec<ValidationError>,
) {
    let Some(arr) = instance.as_array() else {
        errors.push(ValidationError::new(path, "expected array"));
        return;
    };
    if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
        if (arr.len() as u64) < min {
            errors.push(ValidationError::new(
                path,
                format!("array length {} below minItems {min}", arr.len()),
            ));
        }
    }
    if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
        if (arr.len() as u64) > max {
            errors.push(ValidationError::new(
                path,
                format!("array length {} above maxItems {max}", arr.len()),
            ));
        }
    }
    if let Some(items) = schema.get("items") {
        // Only single-schema `items` is handled (the encoder's
        // supported shape); tuple-form `items: []` falls
        // through as "no per-element check" — same as the
        // encoder's behavior.
        if items.is_object() || items.is_boolean() {
            for (i, val) in arr.iter().enumerate() {
                let child_path = format!("{path}/{i}");
                validate_walk(val, items, &child_path, defs, errors);
            }
        }
    }
}

/// Resolve a JSON Pointer style `$ref` against a defs map.
/// Handles both `#/$defs/Name` and `#/definitions/Name`, plus
/// `{base}#/$defs/Name` when the caller has already stripped
/// the base URI (matches encoder discipline in
/// `crate::structured`).
fn resolve_ref<'a>(reference: &str, defs: &'a Map<String, Value>) -> Option<Value> {
    // Accept the two paths the encoder emits.
    let stripped = reference
        .rsplit_once("#/$defs/")
        .or_else(|| reference.rsplit_once("#/definitions/"))
        .map(|(_, name)| name)?;
    // Deep-pointer form (`#/$defs/A/properties/B`) — walk
    // beyond the first segment.
    let mut parts = stripped.split('/');
    let head = parts.next()?;
    let mut current = defs.get(head)?.clone();
    for segment in parts {
        current = current
            .get(segment)
            .cloned()?;
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn s(path: &str, msg: &str) -> ValidationError {
        ValidationError::new(path, msg)
    }

    #[test]
    fn passes_matching_string() {
        let schema = json!({"type": "string"});
        assert!(validate(&json!("hi"), &schema).ok());
    }

    #[test]
    fn rejects_wrong_type() {
        let r = validate(&json!(42), &json!({"type": "string"}));
        assert!(!r.ok());
        assert!(r.errors[0].message.contains("string"));
    }

    #[test]
    fn integer_accepts_whole_valued_float() {
        assert!(validate(&json!(3.0), &json!({"type": "integer"})).ok());
    }

    #[test]
    fn integer_rejects_fractional() {
        let r = validate(&json!(3.5), &json!({"type": "integer"}));
        assert!(!r.ok());
    }

    #[test]
    fn minimum_maximum_enforced() {
        let schema = json!({"type": "integer", "minimum": 0, "maximum": 100});
        assert!(validate(&json!(50), &schema).ok());
        assert!(!validate(&json!(-1), &schema).ok());
        assert!(!validate(&json!(101), &schema).ok());
    }

    #[test]
    fn enum_accepts_member() {
        let schema = json!({"enum": ["a", "b", "c"]});
        assert!(validate(&json!("b"), &schema).ok());
        assert!(!validate(&json!("z"), &schema).ok());
    }

    #[test]
    fn const_accepts_only_exact_match() {
        let schema = json!({"const": {"kind": "circle"}});
        assert!(validate(&json!({"kind": "circle"}), &schema).ok());
        assert!(!validate(&json!({"kind": "square"}), &schema).ok());
    }

    #[test]
    fn object_required_field_check() {
        let schema = json!({
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
        });
        assert!(validate(&json!({"name": "alice"}), &schema).ok());
        let r = validate(&json!({}), &schema);
        assert!(!r.ok());
        assert!(r.errors[0].message.contains("name"));
    }

    #[test]
    fn object_additional_properties_false_rejects_extras() {
        let schema = json!({
            "type": "object",
            "properties": {"a": {"type": "integer"}},
            "required": ["a"],
            "additionalProperties": false,
        });
        assert!(validate(&json!({"a": 1}), &schema).ok());
        let r = validate(&json!({"a": 1, "b": 2}), &schema);
        assert!(!r.ok());
        assert!(r.errors[0].message.contains("additionalProperties"));
    }

    #[test]
    fn array_min_max_items_enforced() {
        let schema = json!({
            "type": "array",
            "items": {"type": "integer"},
            "minItems": 1,
            "maxItems": 3,
        });
        assert!(validate(&json!([1, 2]), &schema).ok());
        assert!(!validate(&json!([]), &schema).ok());
        assert!(!validate(&json!([1, 2, 3, 4]), &schema).ok());
    }

    // ── The one this exists for ──────────────────────────────

    #[test]
    fn oneof_rejects_zero_matches() {
        let schema = json!({
            "oneOf": [
                {"type": "string"},
                {"type": "integer"},
            ]
        });
        let r = validate(&json!(true), &schema);
        assert!(!r.ok());
        assert!(r.errors[0].message.contains("any"));
    }

    #[test]
    fn oneof_accepts_exactly_one_match() {
        let schema = json!({
            "oneOf": [
                {"type": "string"},
                {"type": "integer"},
            ]
        });
        assert!(validate(&json!("hi"), &schema).ok());
        assert!(validate(&json!(42), &schema).ok());
    }

    #[test]
    fn oneof_rejects_multi_match() {
        // A value that satisfies both branches. Two integer
        // ranges that overlap.
        let schema = json!({
            "oneOf": [
                {"type": "integer", "minimum": 0, "maximum": 100},
                {"type": "integer", "minimum": 50, "maximum": 200},
            ]
        });
        // 75 satisfies both branches — must reject.
        let r = validate(&json!(75), &schema);
        assert!(!r.ok(), "75 should have matched both branches");
        assert!(
            r.errors[0].message.contains("2 oneOf branches")
                || r.errors[0].message.contains("matched"),
            "err must name the multi-match: {:?}",
            r.errors[0].message
        );
    }

    #[test]
    fn anyof_accepts_one_match() {
        // Same shape as oneOf's multi-match test but anyOf
        // semantics — 75 matches both, that's fine.
        let schema = json!({
            "anyOf": [
                {"type": "integer", "minimum": 0, "maximum": 100},
                {"type": "integer", "minimum": 50, "maximum": 200},
            ]
        });
        assert!(validate(&json!(75), &schema).ok());
        assert!(validate(&json!(150), &schema).ok());
        assert!(!validate(&json!(300), &schema).ok());
    }

    #[test]
    fn allof_all_branches_must_hold() {
        let schema = json!({
            "allOf": [
                {"type": "integer", "minimum": 0},
                {"type": "integer", "maximum": 100},
            ]
        });
        assert!(validate(&json!(50), &schema).ok());
        assert!(!validate(&json!(-1), &schema).ok());
        assert!(!validate(&json!(200), &schema).ok());
    }

    #[test]
    fn ref_resolves_from_defs() {
        let schema = json!({
            "$defs": {
                "Name": {"type": "string", "minLength": 1},
            },
            "type": "object",
            "properties": {"name": {"$ref": "#/$defs/Name"}},
            "required": ["name"],
        });
        assert!(validate(&json!({"name": "alice"}), &schema).ok());
        let r = validate(&json!({"name": ""}), &schema);
        assert!(!r.ok(), "empty string fails minLength via ref");
    }

    #[test]
    fn unknown_ref_reports_error() {
        let schema = json!({"$ref": "#/$defs/DoesNotExist"});
        let r = validate(&json!("x"), &schema);
        assert!(!r.ok());
        assert!(r.errors[0].message.contains("does not resolve"));
    }

    #[test]
    fn boolean_schema_true_accepts_everything() {
        // Full JSON Schema: bare `true` = accept-any-value.
        assert!(validate(&json!({"anything": [1, 2, 3]}), &json!(true)).ok());
    }

    #[test]
    fn boolean_schema_false_rejects_everything() {
        let r = validate(&json!("x"), &json!(false));
        assert!(!r.ok());
        assert!(r.errors[0].message.contains("false"));
    }

    #[test]
    fn validate_json_folds_parse_error_into_report() {
        let r = validate_json("not-json", &json!({"type": "string"}));
        assert!(!r.ok());
        assert_eq!(r.errors[0].path, "");
        assert!(r.errors[0].message.contains("parse"));
    }

    #[test]
    fn error_path_points_at_offending_field() {
        let schema = json!({
            "type": "object",
            "properties": {
                "outer": {
                    "type": "object",
                    "properties": {
                        "inner": {"type": "integer"},
                    },
                    "required": ["inner"],
                },
            },
            "required": ["outer"],
        });
        let r = validate(&json!({"outer": {"inner": "not-an-int"}}), &schema);
        assert!(!r.ok());
        // Path should traverse into the offending field.
        assert!(
            r.errors[0].path.contains("outer") && r.errors[0].path.contains("inner"),
            "path must locate the failure: got {:?}",
            r.errors[0].path,
        );
    }

    #[test]
    fn error_helper_constructs() {
        assert_eq!(s("/x", "msg"), ValidationError::new("/x", "msg"));
    }
}
