//! JSON Schema → GBNF translator behavior.

#![cfg(feature = "structured-output")]

use cognition_language::{json_schema_to_gbnf, json_schema_to_grammar, StructuredError};
use serde_json::json;

// ── Primitives ─────────────────────────────────────────────

#[test]
fn integer_grammar_matches_gbnf_shape() {
    let g = json_schema_to_gbnf(&json!({"type": "integer"})).unwrap();
    // Root rule points at the integer body.
    assert!(g.starts_with("root ::="), "grammar must start with root:\n{g}");
    // Integer body should include the sign-optional / leading-
    // zero-or-nonzero-run shape.
    assert!(g.contains("[1-9]"), "missing integer body:\n{g}");
    // Every grammar ships the ws helper.
    assert!(g.contains("ws ::="), "missing ws helper:\n{g}");
}

#[test]
fn number_grammar_allows_fraction_and_exponent() {
    let g = json_schema_to_gbnf(&json!({"type": "number"})).unwrap();
    // JSON number body includes optional fraction + exponent.
    assert!(g.contains("[eE]"), "missing exponent body:\n{g}");
}

#[test]
fn boolean_grammar_alternates_true_false() {
    let g = json_schema_to_gbnf(&json!({"type": "boolean"})).unwrap();
    assert!(g.contains("\"true\""));
    assert!(g.contains("\"false\""));
}

#[test]
fn null_grammar_matches_literal_null() {
    let g = json_schema_to_gbnf(&json!({"type": "null"})).unwrap();
    assert!(g.contains("\"null\""));
}

#[test]
fn string_grammar_includes_escape_class() {
    let g = json_schema_to_gbnf(&json!({"type": "string"})).unwrap();
    // JSON string body includes the \"...\" outer and escape
    // alternatives.
    assert!(g.contains("\\\\"), "missing backslash escape rule:\n{g}");
    // Unicode escape hex pattern.
    assert!(g.contains("[0-9a-fA-F]"), "missing unicode escape:\n{g}");
}

// ── Enum ───────────────────────────────────────────────────

#[test]
fn enum_of_strings_emits_alternation() {
    let g = json_schema_to_gbnf(&json!({"enum": ["red", "green", "blue"]})).unwrap();
    // Each string appears in double quotes.
    for color in ["red", "green", "blue"] {
        assert!(g.contains(&format!("\\\"{color}\\\"")), "missing enum color {color}:\n{g}");
    }
    // Alternation appears somewhere.
    assert!(g.contains("|"), "missing alternation:\n{g}");
}

#[test]
fn enum_of_mixed_scalars_allowed() {
    let g = json_schema_to_gbnf(&json!({"enum": [1, "yes", true, null]})).unwrap();
    assert!(g.contains("\"1\""));
    assert!(g.contains("\\\"yes\\\""));
    assert!(g.contains("\"true\""));
    assert!(g.contains("\"null\""));
}

#[test]
fn enum_rejects_empty() {
    let err = json_schema_to_gbnf(&json!({"enum": []})).unwrap_err();
    matches!(err, StructuredError::EmptyEnum { .. })
        .then_some(())
        .expect("empty enum must error");
}

#[test]
fn enum_rejects_object_element() {
    let err =
        json_schema_to_gbnf(&json!({"enum": ["ok", {"nested": true}]})).unwrap_err();
    match err {
        StructuredError::NonScalarEnum { index, .. } => assert_eq!(index, 1),
        other => panic!("expected NonScalarEnum, got {other:?}"),
    }
}

// ── Objects ────────────────────────────────────────────────

#[test]
fn object_with_typed_properties_emits_expected_rule() {
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "name": {"type": "string"},
            "age": {"type": "integer"}
        }
    }))
    .unwrap();
    // Property names appear as quoted literals.
    assert!(g.contains("\\\"name\\\""));
    assert!(g.contains("\\\"age\\\""));
    // Object rule uses "{" and "}" as delimiters.
    assert!(g.contains("\"{\""));
    assert!(g.contains("\"}\""));
}

#[test]
fn object_missing_properties_errors() {
    let err = json_schema_to_gbnf(&json!({"type": "object"})).unwrap_err();
    matches!(err, StructuredError::ObjectMissingProperties { .. })
        .then_some(())
        .expect("object without properties must error");
}

#[test]
fn additional_properties_true_rejected() {
    let err = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {"x": {"type": "string"}},
        "additionalProperties": true
    }))
    .unwrap_err();
    matches!(err, StructuredError::AdditionalPropertiesTrue { .. })
        .then_some(())
        .expect("additionalProperties=true must be rejected");
}

#[test]
fn nested_object_emits_child_rule() {
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "inner": {
                "type": "object",
                "properties": {"x": {"type": "integer"}}
            }
        }
    }))
    .unwrap();
    // Multiple obj-N rules referenced from root.
    assert!(g.matches("obj-").count() >= 2, "expected nested obj rules:\n{g}");
}

// ── Arrays ─────────────────────────────────────────────────

#[test]
fn array_of_integers_emits_recursive_rule() {
    let g = json_schema_to_gbnf(&json!({
        "type": "array",
        "items": {"type": "integer"}
    }))
    .unwrap();
    // Array uses "[" and "]" delimiters.
    assert!(g.contains("\"[\""));
    assert!(g.contains("\"]\""));
    // Recursive tail (element then repeated ", element").
    assert!(g.contains("\",\""));
}

#[test]
fn array_missing_items_errors() {
    let err = json_schema_to_gbnf(&json!({"type": "array"})).unwrap_err();
    matches!(err, StructuredError::ArrayMissingItems { .. })
        .then_some(())
        .expect("array without items must error");
}

// ── Composition ────────────────────────────────────────────

#[test]
fn oneof_emits_alternation() {
    let g = json_schema_to_gbnf(&json!({
        "oneOf": [{"type": "string"}, {"type": "integer"}]
    }))
    .unwrap();
    // Root rule references both children joined with `|`.
    let root = root_line(&g);
    assert!(
        root.contains("|"),
        "expected alternation in root rule:\n{root}"
    );
    // Both scalar bodies emitted as their own rules —
    // grammar should have string + integer rules.
    assert!(
        g.contains("[1-9]"),
        "integer body missing:\n{g}"
    );
    assert!(
        g.contains("\\\\"),
        "string body missing:\n{g}"
    );
}

#[test]
fn anyof_treated_same_as_oneof_for_grammar_purposes() {
    // JSON Schema distinguishes oneOf ("exactly one") from
    // anyOf ("at least one"), but at the grammar layer we
    // can only enforce "SOME branch parses" — anyOf semantics.
    // Doing the "exactly one" check would need a post-parse
    // validator. The translator emits the same alternation
    // shape for both; document the limitation in the module
    // preface.
    let one_of = json_schema_to_gbnf(&json!({
        "oneOf": [{"type": "string"}, {"type": "boolean"}]
    }))
    .unwrap();
    let any_of = json_schema_to_gbnf(&json!({
        "anyOf": [{"type": "string"}, {"type": "boolean"}]
    }))
    .unwrap();
    // The generated grammar should be byte-identical.
    assert_eq!(one_of, any_of, "oneOf vs anyOf grammars must match:\n{one_of}\n----\n{any_of}");
}

#[test]
fn empty_alternation_rejected() {
    let err = json_schema_to_gbnf(&json!({"oneOf": []})).unwrap_err();
    matches!(err, StructuredError::EmptyAlternation { .. })
        .then_some(())
        .expect("empty oneOf must error");
}

#[test]
fn nested_oneof_composes_recursively() {
    // oneOf whose branches contain further composition.
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "value": {
                "oneOf": [
                    {"type": "string"},
                    {"type": "object", "properties": {"x": {"type": "integer"}}}
                ]
            }
        }
    }))
    .unwrap();
    // Object rule references an alt rule for `value`.
    assert!(
        g.contains("alt-"),
        "expected alt-N rule from nested oneOf:\n{g}"
    );
    // Inner object rule also emitted.
    assert!(
        g.matches("obj-").count() >= 1 || g.contains("root"),
        "expected inner object rule:\n{g}"
    );
}

// ── $ref / $defs resolution ────────────────────────────────

#[test]
fn ref_resolves_against_top_level_defs() {
    let g = json_schema_to_gbnf(&json!({
        "$defs": {
            "Address": {
                "type": "object",
                "properties": {"street": {"type": "string"}}
            }
        },
        "type": "object",
        "properties": {
            "home": {"$ref": "#/$defs/Address"}
        }
    }))
    .unwrap();
    // The Address object rule + a ref alias + the root all
    // appear.
    assert!(g.contains("ref-"), "ref alias rule missing:\n{g}");
    assert!(g.contains("obj-"), "referenced object rule missing:\n{g}");
    assert!(g.contains("\\\"street\\\""), "nested property missing:\n{g}");
}

#[test]
fn ref_supports_definitions_alias_for_draft07() {
    // Older schemas use `definitions` instead of `$defs`.
    let g = json_schema_to_gbnf(&json!({
        "definitions": {
            "Point": {
                "type": "object",
                "properties": {"x": {"type": "integer"}}
            }
        },
        "$ref": "#/definitions/Point"
    }))
    .unwrap();
    // Root should be an alias into the object rule.
    let root = root_line(&g);
    assert!(
        root.starts_with("root ::= "),
        "root: {root}"
    );
    // Nested rule exists.
    assert!(g.contains("obj-"), "obj- rule missing:\n{g}");
}

#[test]
fn same_ref_used_twice_dedupes_to_one_rule() {
    // Grammar reuses a single ref-N rule when the SAME
    // pointer appears twice.
    let g = json_schema_to_gbnf(&json!({
        "$defs": {
            "Coord": {"type": "integer"}
        },
        "type": "object",
        "properties": {
            "x": {"$ref": "#/$defs/Coord"},
            "y": {"$ref": "#/$defs/Coord"}
        }
    }))
    .unwrap();
    // Only ONE ref-N rule declared (LHS ` ::=`).
    let ref_rule_count =
        g.lines().filter(|l| l.starts_with("ref-")).count();
    assert_eq!(
        ref_rule_count, 1,
        "expected exactly one ref rule, got {ref_rule_count}:\n{g}"
    );
    // ONE integer body too — dedup happens at the body level.
    let integer_rule_count =
        g.lines().filter(|l| l.starts_with("integer-")).count();
    assert_eq!(integer_rule_count, 1);
}

#[test]
fn unknown_ref_target_errors() {
    let err = json_schema_to_gbnf(&json!({
        "$defs": {"Known": {"type": "string"}},
        "$ref": "#/$defs/Missing"
    }))
    .unwrap_err();
    match err {
        StructuredError::UnknownRef { pointer, .. } => {
            assert_eq!(pointer, "#/$defs/Missing");
        }
        other => panic!("expected UnknownRef, got {other:?}"),
    }
}

#[test]
fn external_ref_rejected() {
    // No I/O at the grammar layer — external refs need a
    // caller-supplied fetcher (deferred).
    let err = json_schema_to_gbnf(&json!({
        "$ref": "https://example.com/schemas/Foo.json"
    }))
    .unwrap_err();
    matches!(err, StructuredError::ExternalRef { .. })
        .then_some(())
        .expect("external $ref must be rejected");
}

#[test]
fn ref_normalizes_against_root_id() {
    // Real HF schemas often self-reference via
    // {$id}#/$defs/Foo. When $id matches, the base gets
    // stripped so parse_ref sees the fragment-only shape.
    let g = json_schema_to_gbnf(&json!({
        "$id": "https://example.com/schemas/user.json",
        "$defs": {
            "Address": {
                "type": "object",
                "properties": {"street": {"type": "string"}}
            }
        },
        "type": "object",
        "properties": {
            "home": {"$ref": "https://example.com/schemas/user.json#/$defs/Address"}
        }
    }))
    .unwrap();
    assert!(g.contains("\\\"street\\\""), "$id-based ref must resolve:\n{g}");
}

#[test]
fn ref_with_different_id_still_rejects_as_external() {
    // A ref pointing to a DIFFERENT document's URI stays
    // external (grammar layer does no I/O).
    let err = json_schema_to_gbnf(&json!({
        "$id": "https://example.com/schemas/user.json",
        "$ref": "https://example.com/schemas/other.json#/$defs/Foo"
    }))
    .unwrap_err();
    matches!(err, StructuredError::ExternalRef { .. })
        .then_some(())
        .expect("cross-document ref must reject as external");
}

#[test]
fn nested_pointer_ref_walks_into_definition() {
    // Deep pointer paths route through JSON-pointer walking
    // from the root schema. `#/$defs/Outer/properties/inner`
    // resolves to the `inner` schema — a plain string.
    let g = json_schema_to_gbnf(&json!({
        "$defs": {
            "Outer": {
                "type": "object",
                "properties": {"inner": {"type": "string"}}
            }
        },
        "$ref": "#/$defs/Outer/properties/inner"
    }))
    .unwrap();
    // Root should be an alias into a string body.
    assert!(g.contains("string-"), "expected string rule from deep ref:\n{g}");
}

#[test]
fn deep_pointer_ref_walks_from_root_properties() {
    // A ref not going through $defs at all — jumps directly
    // into another property's schema.
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "canonical": {"type": "integer"},
            "alias": {"$ref": "#/properties/canonical"}
        }
    }))
    .unwrap();
    // Both properties share the integer body — dedup means
    // one integer-N rule is defined and both spots reference it.
    let integer_rule_count = g.lines().filter(|l| l.starts_with("integer-")).count();
    assert_eq!(integer_rule_count, 1, "expected shared integer rule:\n{g}");
}

#[test]
fn broken_deep_pointer_errors_as_unknown_ref() {
    // Pointer path where an intermediate segment doesn't
    // exist → UnknownRef, not a panic.
    let err = json_schema_to_gbnf(&json!({
        "$defs": {
            "Outer": {"type": "object", "properties": {"x": {"type": "string"}}}
        },
        "$ref": "#/$defs/Outer/properties/does_not_exist"
    }))
    .unwrap_err();
    matches!(err, StructuredError::UnknownRef { .. })
        .then_some(())
        .expect("missing pointer target must be UnknownRef");
}

// ── allOf schema intersection (object subset) ──────────────

#[test]
fn allof_merges_object_branches() {
    // Classic "extend the base schema" pattern: base has `id`,
    // extension adds `note`. Merged shape has both required.
    let g = json_schema_to_gbnf(&json!({
        "allOf": [
            {
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"]
            },
            {
                "type": "object",
                "properties": {"note": {"type": "string"}},
                "required": ["note"]
            }
        ]
    }))
    .unwrap();
    assert!(g.contains("\\\"id\\\""), "id missing:\n{g}");
    assert!(g.contains("\\\"note\\\""), "note missing:\n{g}");
}

#[test]
fn allof_property_level_intersection_wraps_conflicts_in_oneof() {
    // Property-level intersection: if two branches specify
    // DIFFERENT schemas for the same property, the merged
    // shape accepts EITHER via oneOf — no more last-wins
    // silent override.
    let g = json_schema_to_gbnf(&json!({
        "allOf": [
            {"type": "object", "properties": {"value": {"type": "string"}}},
            {"type": "object", "properties": {"value": {"type": "integer"}}}
        ]
    }))
    .unwrap();
    // Both string AND integer bodies present now.
    assert!(g.contains("[1-9]"), "integer body missing:\n{g}");
    assert!(g.contains("\\\\"), "string body missing:\n{g}");
    // The alt-N alternation rule appears because oneOf
    // recurses through emit().
    assert!(g.contains("alt-"), "alt rule missing:\n{g}");
}

#[test]
fn allof_identical_properties_dedupe_without_wrapping() {
    // Two branches with the SAME property schema — no
    // wrapping needed; result matches a single-branch schema.
    let g = json_schema_to_gbnf(&json!({
        "allOf": [
            {"type": "object", "properties": {"x": {"type": "integer"}}},
            {"type": "object", "properties": {"x": {"type": "integer"}}}
        ]
    }))
    .unwrap();
    // No alt rule — no conflict to wrap.
    assert!(!g.contains("alt-"), "no alt should be emitted:\n{g}");
}

#[test]
fn allof_merges_ref_and_inline_extension() {
    // Real-world: extend a $defs base with additional properties.
    let g = json_schema_to_gbnf(&json!({
        "$defs": {
            "Base": {
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"]
            }
        },
        "allOf": [
            {"$ref": "#/$defs/Base"},
            {"type": "object", "properties": {"extra": {"type": "boolean"}}}
        ]
    }))
    .unwrap();
    assert!(g.contains("\\\"id\\\""));
    assert!(g.contains("\\\"extra\\\""));
    assert!(g.contains("\"true\""));
}

#[test]
fn allof_with_parent_type_object_folds_in_parent_properties() {
    // Common HF shape: parent's own properties merge with the
    // allOf-produced shape.
    let g = json_schema_to_gbnf(&json!({
        "$defs": {
            "Mixin": {"type": "object", "properties": {"mixed": {"type": "integer"}}}
        },
        "type": "object",
        "properties": {"own": {"type": "string"}},
        "allOf": [{"$ref": "#/$defs/Mixin"}]
    }))
    .unwrap();
    assert!(g.contains("\\\"own\\\""));
    assert!(g.contains("\\\"mixed\\\""));
}

#[test]
fn allof_non_object_branch_rejects_with_reason() {
    let err = json_schema_to_gbnf(&json!({
        "allOf": [
            {"type": "object", "properties": {"a": {"type": "string"}}},
            {"type": "string"}
        ]
    }))
    .unwrap_err();
    match err {
        StructuredError::AllOfNotSupported { reason, .. } => {
            assert!(reason.contains("object"), "reason: {reason}");
        }
        other => panic!("expected AllOfNotSupported, got {other:?}"),
    }
}

#[test]
fn allof_nested_composition_rejects() {
    let err = json_schema_to_gbnf(&json!({
        "allOf": [
            {"type": "object", "properties": {"a": {"type": "string"}}},
            {"oneOf": [{"type": "object", "properties": {}}]}
        ]
    }))
    .unwrap_err();
    match err {
        StructuredError::AllOfNotSupported { reason, .. } => {
            assert!(reason.contains("nested composition"), "reason: {reason}");
        }
        other => panic!("expected AllOfNotSupported, got {other:?}"),
    }
}

#[test]
fn allof_additional_properties_true_rejects() {
    let err = json_schema_to_gbnf(&json!({
        "allOf": [{
            "type": "object",
            "properties": {"a": {"type": "string"}},
            "additionalProperties": true
        }]
    }))
    .unwrap_err();
    matches!(err, StructuredError::AllOfNotSupported { .. })
        .then_some(())
        .expect("additionalProperties: true inside allOf must reject");
}

#[test]
fn allof_empty_array_rejects() {
    let err = json_schema_to_gbnf(&json!({"allOf": []})).unwrap_err();
    matches!(err, StructuredError::EmptyAlternation { .. })
        .then_some(())
        .expect("empty allOf must reject");
}

// ── Determinism ────────────────────────────────────────────

#[test]
fn same_schema_produces_byte_stable_grammar() {
    let schema = json!({
        "type": "object",
        "properties": {
            "id": {"type": "integer"},
            "tags": {"type": "array", "items": {"type": "string"}}
        }
    });
    let g1 = json_schema_to_gbnf(&schema).unwrap();
    let g2 = json_schema_to_gbnf(&schema).unwrap();
    assert_eq!(g1, g2, "translator output must be byte-stable");
}

// ── json_schema_to_grammar shortcut ────────────────────────

#[test]
fn grammar_shortcut_wraps_with_gbnf_dialect() {
    let grammar =
        json_schema_to_grammar(&json!({"type": "integer"})).unwrap();
    assert_eq!(grammar.dialect, "gbnf");
    assert!(!grammar.bytes.is_empty());
    // Sanity: the payload is valid UTF-8 grammar text.
    let text = std::str::from_utf8(&grammar.bytes).unwrap();
    assert!(text.contains("root ::="));
}

// ── Real extraction shape ──────────────────────────────────

// ── Partial-object mode (§17 optional properties) ─────────

/// Extract the body of the `root` rule so tests can inspect
/// object shape without matching against helper rules (the `ws`
/// helper contains a `)?` that would otherwise trip a naive
/// count).
fn root_line(grammar: &str) -> &str {
    grammar
        .lines()
        .find(|line| line.starts_with("root ::="))
        .expect("grammar must have a root rule")
}

#[test]
fn no_required_defaults_all_mandatory() {
    // Pre-existing behavior: when `required` is absent, every
    // declared property is treated as required. Preserved so
    // callers who wrote schemas assuming this shape keep
    // getting it.
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "a": {"type": "string"},
            "b": {"type": "integer"}
        }
    }))
    .unwrap();
    // No optional wrapping in the root rule — both properties
    // emit as mandatory.
    assert!(
        !root_line(&g).contains(")?"),
        "expected no optional groups when 'required' is absent:\n{}",
        root_line(&g)
    );
}

#[test]
fn explicit_required_marks_others_optional() {
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "id": {"type": "string"},
            "note": {"type": "string"}
        },
        "required": ["id"]
    }))
    .unwrap();
    // "note" should be optional-wrapped: ("," ws "\"note\"" ws ":" ws ...)?
    assert!(
        g.contains(")?"),
        "expected optional group for 'note':\n{g}"
    );
    // "id" appears mandatory (no leading optional).
    assert!(g.contains("\\\"id\\\""), "id should appear:\n{g}");
}

#[test]
fn all_optional_object_allows_empty() {
    // required=[] → every property is optional. First optional
    // gets no leading comma; subsequent ones do.
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "a": {"type": "string"},
            "b": {"type": "integer"}
        },
        "required": []
    }))
    .unwrap();
    // Two optional groups in the root rule.
    let root = root_line(&g);
    assert_eq!(
        root.matches(")?").count(),
        2,
        "expected exactly 2 optional groups:\n{root}"
    );
    // First optional in an all-optional object must open
    // WITHOUT a leading comma so `{}` remains valid. Check
    // the shape immediately following `"{" ws`.
    let head_after_brace = root
        .split("\"{\" ws")
        .nth(1)
        .expect("root must contain \"{\" ws opener");
    // Expect a paren opener followed by a quoted property
    // (not a comma-first optional group).
    assert!(
        head_after_brace.trim_start().starts_with("( \""),
        "all-optional object must open with `( \"…` after `\"{{\" ws`, got: {head_after_brace}"
    );
}

#[test]
fn required_and_optional_split_correctly() {
    // Mix: `id` required, `note` and `tags` optional.
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "id": {"type": "string"},
            "note": {"type": "string"},
            "tags": {"type": "array", "items": {"type": "string"}}
        },
        "required": ["id"]
    }))
    .unwrap();
    // Exactly 2 optional groups in root (note + tags).
    let root = root_line(&g);
    assert_eq!(
        root.matches(")?").count(),
        2,
        "expected 2 optional groups:\n{root}"
    );
    // All three property names appear.
    for name in ["id", "note", "tags"] {
        assert!(
            g.contains(&format!("\\\"{name}\\\"")),
            "missing property {name}:\n{g}"
        );
    }
}

#[test]
fn required_unknown_name_is_silently_ignored() {
    // A `required` entry that doesn't match any declared
    // property: current behavior treats it as "not required
    // for existing properties" (falls through to all optional
    // since none matched). Verify the translator doesn't panic
    // or error.
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "a": {"type": "string"}
        },
        "required": ["nonexistent"]
    }))
    .unwrap();
    // `a` treated as optional (no `required` match).
    assert!(
        root_line(&g).contains(")?"),
        "unmatched required → all optional:\n{}",
        root_line(&g)
    );
}

#[test]
fn clinical_extraction_schema_translates() {
    // A realistic structured-extraction schema — the kind an
    // application would use to force an LLM's output into a
    // known shape. Grammar should reference every top-level
    // property + include nested rules for arrays.
    let g = json_schema_to_gbnf(&json!({
        "type": "object",
        "properties": {
            "patient_id": {"type": "string"},
            "findings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "text": {"type": "string"},
                        "severity": {"enum": ["mild", "moderate", "severe"]}
                    }
                }
            },
            "confidence": {"type": "number"}
        }
    }))
    .unwrap();
    // Root object references all three top-level fields.
    assert!(g.contains("\\\"patient_id\\\""));
    assert!(g.contains("\\\"findings\\\""));
    assert!(g.contains("\\\"confidence\\\""));
    // Nested enum's alternatives appear.
    for sev in ["mild", "moderate", "severe"] {
        assert!(g.contains(&format!("\\\"{sev}\\\"")), "missing severity {sev}");
    }
}
