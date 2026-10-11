//! §17 / §18 — JSON Schema → GBNF grammar translator.
//!
//! Takes a JSON Schema (draft 2020-12, subset) and produces a
//! `cognition_llm::Grammar` with `dialect = "gbnf"` that
//! constrains an LLM's output to conform to the schema. Wire
//! it into a generation call via `GenerationOptions.grammar`.
//!
//! # Supported schema subset
//!
//! Enough for the common "structured extraction" pattern
//! (object with typed properties, optional required list,
//! arrays, enums, primitives):
//!
//! - `type: "object"` with `properties` (typed values) and
//!   optional `required`. Properties emit in `required` order
//!   first, then optional. Additional properties are rejected
//!   (`additionalProperties: false`).
//! - `type: "array"` with `items` (single schema for all
//!   elements). Empty and non-empty arrays both allowed.
//! - `type: "string"` — any JSON string (double-quoted, escapes
//!   respected).
//! - `type: "integer"` — JSON number without a fractional part.
//! - `type: "number"` — JSON number.
//! - `type: "boolean"` — `true` / `false`.
//! - `type: "null"` — literal `null`.
//! - `enum: [...]` — a fixed set of JSON values (any subset of
//!   the above scalar types). Empty enum rejected.
//!
//! # Not yet supported
//!
//! - `$ref`, `$defs`, `$schema` — schema composition machinery.
//! - `oneOf` / `anyOf` / `allOf`.
//! - `pattern` / `format` / `minimum` / `maximum` — constraints
//!   beyond type. Callers wanting these fall back to a hand-
//!   written GBNF grammar for now.
//! - `patternProperties` / `additionalProperties: true` — the
//!   translator errors out rather than producing a grammar that
//!   silently allows more than the schema does.
//! - Nested schemas with type unions (`type: ["string", "null"]`)
//!   — model with `enum` or `oneOf` when they're implemented.
//!
//! # Determinism
//!
//! Grammar output is byte-stable for a given input schema —
//! rule ordering follows a fixed emission order (root first,
//! then referenced rules in first-mention order). Two callers
//! with the same schema get the same grammar, hash for hash.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde_json::Value;
use thiserror::Error;

use cognition_llm::Grammar;

/// Errors from the schema→grammar translation.
#[derive(Debug, Clone, Eq, PartialEq, Error)]
pub enum StructuredError {
    #[error("schema is not a JSON object")]
    NotAnObject,

    #[error("missing 'type' or 'enum' field at {path}")]
    MissingType { path: String },

    #[error("unsupported type '{r#type}' at {path}")]
    UnsupportedType { r#type: String, path: String },

    #[error("object schema at {path} has no 'properties' — every object needs a typed property map")]
    ObjectMissingProperties { path: String },

    #[error("array schema at {path} has no 'items'")]
    ArrayMissingItems { path: String },

    #[error("enum at {path} is empty — must have at least one value")]
    EmptyEnum { path: String },

    #[error("enum value at {path}[{index}] is not a JSON scalar (object/array/etc. not supported yet)")]
    NonScalarEnum { path: String, index: usize },

    #[error("additionalProperties=true at {path} not supported — the grammar cannot express \"any extra fields allowed\"")]
    AdditionalPropertiesTrue { path: String },

    #[error("patternProperties at {path} not supported")]
    PatternProperties { path: String },

    #[error("unsupported schema composition ($ref / allOf) at {path}")]
    UnsupportedComposition { path: String },

    #[error("oneOf/anyOf alternation at {path} is empty — must have at least one branch")]
    EmptyAlternation { path: String },

    #[error("$ref '{pointer}' at {path} is not internal — external refs (http:// / file://) are not resolved by the grammar layer")]
    ExternalRef { pointer: String, path: String },

    #[error("$ref '{pointer}' at {path} points at a definition not declared in $defs/definitions")]
    UnknownRef { pointer: String, path: String },

    #[error("allOf at {path} is not supported: {reason}")]
    AllOfNotSupported { path: String, reason: String },
}

/// Convert a JSON Schema into a GBNF grammar string.
///
/// The `root` rule of the returned grammar matches values
/// satisfying `schema`; use `dialect = "gbnf"` when handing it
/// to `cognition_llm::Grammar`.
///
/// `$defs` at the top of `schema` are collected up front and
/// resolved on demand — a nested `{"$ref": "#/$defs/Name"}`
/// inline-emits the referenced sub-schema and caches its rule
/// so the same reference is only compiled once.
///
/// **`$id` handling.** If the root schema carries an `$id`
/// declaring its base URI, `$ref`s that share the same base
/// (`{base}#/$defs/Foo`) resolve as if written `#/$defs/Foo`.
/// This is enough for most real HF schemas that self-declare
/// their `$id`. Cross-document refs still reject as
/// `ExternalRef` — chased-URI resolution needs a fetcher the
/// grammar layer doesn't have.
pub fn json_schema_to_gbnf(schema: &Value) -> Result<String, StructuredError> {
    let defs = extract_defs(schema);
    let base_id = schema.get("$id").and_then(Value::as_str).map(str::to_string);
    let mut b = GrammarBuilder::new()
        .with_defs(defs)
        .with_root(schema.clone())
        .with_base_id(base_id);
    let root_rule = b.emit(schema, "#")?;
    // Root rule must be named "root" for llama.cpp's grammar
    // sampler (entry point convention).
    b.rename_root(&root_rule);
    Ok(b.finish())
}

/// Pull the top-level `$defs` (draft 2020-12) or the older
/// `definitions` (draft-07 compat) into a name→schema map.
/// Returns an empty map if neither is present.
fn extract_defs(schema: &Value) -> BTreeMap<String, Value> {
    let mut out: BTreeMap<String, Value> = BTreeMap::new();
    for key in ["$defs", "definitions"] {
        if let Some(map) = schema.get(key).and_then(Value::as_object) {
            for (name, sub) in map {
                out.insert(name.clone(), sub.clone());
            }
        }
    }
    out
}

/// Same as [`json_schema_to_gbnf`] but wraps the output in a
/// `cognition_llm::Grammar` ready for `GenerationOptions.grammar`.
pub fn json_schema_to_grammar(schema: &Value) -> Result<Grammar, StructuredError> {
    let text = json_schema_to_gbnf(schema)?;
    Ok(Grammar {
        dialect: "gbnf".into(),
        bytes: text.into_bytes(),
    })
}

// ── Builder ─────────────────────────────────────────────────

struct GrammarBuilder {
    /// Emitted rules in emission order. First entry is the root
    /// after `rename_root` runs.
    rules: Vec<(String, String)>,
    /// Names already claimed (for deduping when the same shape
    /// is referenced from multiple positions).
    names: BTreeSet<String>,
    /// Sequence counter for auto-named rules.
    counter: usize,
    /// $defs map (name → schema) collected up-front.
    defs: BTreeMap<String, Value>,
    /// Cache of already-emitted $ref targets so the same ref
    /// used multiple times gets ONE rule referenced N times.
    /// Key = ref pointer (`#/$defs/Foo`), value = rule name.
    ref_cache: BTreeMap<String, String>,
    /// Full root schema — kept so deep pointer refs
    /// (`#/properties/foo/items`) can walk to their target
    /// without going through `$defs`.
    root: Value,
    /// Optional `$id` declared at the root. `$ref`s whose URI
    /// starts with this base get treated as fragment-only refs
    /// (`{base}#/$defs/Foo` → `#/$defs/Foo`).
    base_id: Option<String>,
}

impl GrammarBuilder {
    fn new() -> Self {
        Self {
            rules: Vec::new(),
            names: BTreeSet::new(),
            counter: 0,
            defs: BTreeMap::new(),
            ref_cache: BTreeMap::new(),
            root: Value::Null,
            base_id: None,
        }
    }

    fn with_defs(mut self, defs: BTreeMap<String, Value>) -> Self {
        self.defs = defs;
        self
    }

    fn with_root(mut self, root: Value) -> Self {
        self.root = root;
        self
    }

    fn with_base_id(mut self, base_id: Option<String>) -> Self {
        self.base_id = base_id;
        self
    }

    /// Strip the base URI from a `$ref` pointer if it matches
    /// the root schema's `$id`. Leaves the fragment portion
    /// intact so `parse_ref` sees `#/$defs/Foo`.
    fn normalize_ref<'a>(&'a self, pointer: &'a str) -> &'a str {
        if let Some(base) = &self.base_id {
            if let Some(rest) = pointer.strip_prefix(base.as_str()) {
                return rest;
            }
        }
        pointer
    }

    /// Emit rules for `schema` and return the name of the top-
    /// level rule that matches it. Nested rules are pushed onto
    /// `self.rules` in first-mention order.
    fn emit(&mut self, schema: &Value, path: &str) -> Result<String, StructuredError> {
        let obj = schema.as_object().ok_or(StructuredError::NotAnObject)?;

        // $ref: resolve if internal (#/$defs/Foo or
        // #/definitions/Foo); reject external.
        if let Some(pointer) = obj.get("$ref").and_then(Value::as_str) {
            return self.emit_ref(pointer, path);
        }

        // allOf: schema intersection. Pragmatic phase 1 subset —
        // handle single-branch allOf (unwrap) and object-only
        // multi-branch allOf (merge properties + union required).
        // Anything else surfaces as AllOfNotSupported naming
        // what would need to land.
        if let Some(all_arr) = obj.get("allOf").and_then(Value::as_array) {
            return self.emit_all_of(obj, all_arr, path);
        }

        // oneOf / anyOf both emit as alternation at the grammar
        // level. JSON Schema semantically distinguishes them —
        // oneOf = "exactly one branch matches", anyOf = "at least
        // one matches" — but a grammar-constrained decoder only
        // cares whether the OUTPUT parses under SOME branch. Full
        // oneOf semantics would need a post-parse validator to
        // reject outputs matching multiple branches; that's a
        // separate layer above the sampler. Document the
        // limitation; unblock the common case.
        //
        // Recursion is natural: each alternative goes through
        // emit() itself, so oneOf-of-objects-of-oneOfs works.
        if let Some(alts) = obj
            .get("oneOf")
            .or_else(|| obj.get("anyOf"))
            .and_then(Value::as_array)
        {
            return self.emit_alternation(alts, path);
        }

        if let Some(enum_vals) = obj.get("enum") {
            return self.emit_enum(enum_vals, path);
        }

        let ty = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| StructuredError::MissingType { path: path.into() })?;

        match ty {
            "object" => self.emit_object(obj, path),
            "array" => self.emit_array(obj, path),
            "string" => Ok(self.push("string", STRING_BODY.into())),
            "integer" => Ok(self.push("integer", INTEGER_BODY.into())),
            "number" => Ok(self.push("number", NUMBER_BODY.into())),
            "boolean" => Ok(self.push("boolean", BOOLEAN_BODY.into())),
            "null" => Ok(self.push("null", NULL_BODY.into())),
            other => Err(StructuredError::UnsupportedType {
                r#type: other.into(),
                path: path.into(),
            }),
        }
    }

    fn emit_object(
        &mut self,
        obj: &serde_json::Map<String, Value>,
        path: &str,
    ) -> Result<String, StructuredError> {
        // Reject the two shapes we can't faithfully express.
        if let Some(ap) = obj.get("additionalProperties") {
            if ap.as_bool() == Some(true) {
                return Err(StructuredError::AdditionalPropertiesTrue {
                    path: path.into(),
                });
            }
        }
        if obj.contains_key("patternProperties") {
            return Err(StructuredError::PatternProperties { path: path.into() });
        }

        let properties = obj
            .get("properties")
            .and_then(Value::as_object)
            .ok_or_else(|| StructuredError::ObjectMissingProperties {
                path: path.into(),
            })?;

        // Collect required set. If not specified, EVERY property
        // is required (matches most extraction use cases; callers
        // wanting all-optional put every field in required=[] and
        // wrap in a follow-on batch's oneOf).
        let required: BTreeSet<&str> = obj
            .get("required")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter().filter_map(Value::as_str).collect()
            })
            .unwrap_or_else(|| {
                properties.keys().map(String::as_str).collect()
            });

        // Emit each property's inner rule first (so referenced
        // rules appear before their reference in the output —
        // GBNF allows forward refs but the ordering is nicer
        // for debugging).
        //
        // Split into required + optional in DECLARATION ORDER
        // (properties is a serde_json::Map preserving insertion
        // order). Required emit as a mandatory comma-separated
        // list; optional emit as ("," ws prop)? tails so any
        // prefix of optionals may appear (or none).
        let mut required_rules: Vec<(String, String)> = Vec::new();
        let mut optional_rules: Vec<(String, String)> = Vec::new();
        for (name, sub) in properties {
            let child_path = format!("{path}/properties/{name}");
            let child_rule = self.emit(sub, &child_path)?;
            if required.contains(name.as_str()) {
                required_rules.push((name.clone(), child_rule));
            } else {
                optional_rules.push((name.clone(), child_rule));
            }
        }

        // Assemble the object rule body. GBNF snippet shape:
        //   obj-N ::= "{" ws "\"req1\"" ws ":" ws <v> ws
        //             "," ws "\"req2\"" ws ":" ws <v> ws
        //             ("," ws "\"opt1\"" ws ":" ws <v> ws)?
        //             ("," ws "\"opt2\"" ws ":" ws <v> ws)?
        //             "}"
        //
        // Empty-object case: when NO required properties, the
        // first optional emits as (name ws)? (no leading comma)
        // and later optionals still need one. That's an alt of
        // two shapes; simpler to model as:
        //   "{" ws (first-opt ("," ws next-opt)*)? "}"
        // where each optional is fully optional-tail-shaped.
        //
        // Fixed order limitation: optional properties MUST
        // appear in declared order. This isn't the JSON
        // standard (which allows any object-property order),
        // but it matches what token-mask constrained decoders
        // can express cheaply. Real-world extraction schemas
        // fit this shape.
        let mut body = String::new();
        body.push_str("\"{\" ws");

        // Required properties.
        for (i, (name, rule)) in required_rules.iter().enumerate() {
            let sep = if i == 0 { " " } else { " \",\" ws " };
            write!(
                &mut body,
                "{sep}\"\\\"{}\\\"\" ws \":\" ws {} ws",
                escape_gbnf(name),
                rule
            )
            .expect("string write cannot fail");
        }

        // Optional properties.
        //
        // Case A — there ARE required properties: every optional
        // wraps in a leading-comma optional group.
        //
        // Case B — no required: the FIRST optional wraps without
        // a leading comma (since there's nothing before it), and
        // subsequent optionals still wrap with a leading comma.
        //
        // Case C — no properties at all (both lists empty): the
        // object is a bare `{}`. Nothing to emit inside.
        let has_required = !required_rules.is_empty();
        for (i, (name, rule)) in optional_rules.iter().enumerate() {
            let leader = if !has_required && i == 0 {
                // First optional in a no-required schema: no
                // comma before, but still optional-wrapped so
                // {} remains valid.
                " ("
            } else {
                // Every other optional: comma + prop, wrapped.
                " (\",\" ws"
            };
            write!(
                &mut body,
                "{leader} \"\\\"{}\\\"\" ws \":\" ws {} ws)?",
                escape_gbnf(name),
                rule
            )
            .expect("string write cannot fail");
        }

        body.push_str(" \"}\"");

        Ok(self.push("obj", body))
    }

    fn emit_array(
        &mut self,
        obj: &serde_json::Map<String, Value>,
        path: &str,
    ) -> Result<String, StructuredError> {
        let items = obj
            .get("items")
            .ok_or_else(|| StructuredError::ArrayMissingItems { path: path.into() })?;
        let item_rule = self.emit(items, &format!("{path}/items"))?;
        // GBNF: arr-N ::= "[" ws "]" | "[" ws item (ws "," ws item)* ws "]"
        let body = format!(
            "\"[\" ws \"]\" | \"[\" ws {r} (ws \",\" ws {r})* ws \"]\"",
            r = item_rule
        );
        Ok(self.push("arr", body))
    }

    /// Resolve `#/$defs/Name` (or `#/definitions/Name`) against
    /// the builder's `$defs` map. Caches the emitted rule so
    /// the same `$ref` used multiple times gets ONE rule
    /// referenced N times.
    ///
    /// External refs (anything not starting with `#/`) reject
    /// as `ExternalRef` — the grammar layer deliberately does no
    /// I/O.
    fn emit_ref(&mut self, pointer: &str, path: &str) -> Result<String, StructuredError> {
        // Normalize {base}#/... against a root-declared $id so
        // self-referential refs work regardless of whether the
        // caller wrote them fragment-only or fully qualified.
        let normalized = self.normalize_ref(pointer).to_string();
        if let Some(rule) = self.ref_cache.get(&normalized) {
            return Ok(rule.clone());
        }
        let target = parse_ref(&normalized).ok_or_else(|| StructuredError::ExternalRef {
            pointer: pointer.into(),
            path: path.into(),
        })?;
        let sub: Value = match target {
            RefTarget::Def(name) => self.defs.get(name).cloned().ok_or_else(|| {
                StructuredError::UnknownRef {
                    pointer: pointer.into(),
                    path: path.into(),
                }
            })?,
            RefTarget::Pointer(segments) => {
                walk_pointer(&self.root, &segments).ok_or_else(|| {
                    StructuredError::UnknownRef {
                        pointer: pointer.into(),
                        path: path.into(),
                    }
                })?
            }
        };
        // Insert a placeholder to short-circuit cyclic $refs
        // (Foo → Bar → Foo). We reserve the rule name up-front,
        // then update rule_body after emit() returns. This lets
        // recursion terminate on the second encounter of the
        // same pointer.
        //
        // Sub-schema emission may itself add rules; the placeholder
        // is renamed to `ref-N` alongside them.
        self.counter += 1;
        let rule_name = format!("ref-{}", self.counter);
        self.ref_cache.insert(normalized.clone(), rule_name.clone());
        // Emit the sub-schema and grab whatever rule it produced.
        let child_rule = self.emit(&sub, &format!("{path}(→{pointer})"))?;
        // Alias: our ref-N rule delegates to the child rule.
        // Kept as a separate line rather than inlined so the
        // grammar reads with intent (`ref-1 ::= obj-3`).
        self.rules.push((rule_name.clone(), child_rule));
        Ok(rule_name)
    }

    /// Emit a `oneOf` / `anyOf` alternation. Each alternative
    /// materializes as its own rule (so nested composition
    /// stays inspectable); the top-level alt rule joins them
    /// with `|`.
    ///
    /// Empty alt array errors — a schema `{"oneOf": []}` matches
    /// nothing, so the grammar would too, and any generation
    /// would immediately reject.
    fn emit_alternation(
        &mut self,
        alts: &[Value],
        path: &str,
    ) -> Result<String, StructuredError> {
        if alts.is_empty() {
            return Err(StructuredError::EmptyAlternation {
                path: path.into(),
            });
        }
        let mut rules: Vec<String> = Vec::with_capacity(alts.len());
        for (i, alt) in alts.iter().enumerate() {
            let child_path = format!("{path}/oneOf/{i}");
            rules.push(self.emit(alt, &child_path)?);
        }
        Ok(self.push("alt", rules.join(" | ")))
    }

    /// Handle a `type: "object"` + `allOf: [...]` (or bare
    /// `allOf: [...]`) schema by intersecting the branches
    /// into a single merged object schema, then emitting the
    /// result via [`Self::emit`]'s object path.
    ///
    /// Supported branch shapes:
    /// - Object with `properties` + optional `required`. Merged
    ///   pairwise: properties from all branches unioned (later
    ///   branch wins on conflict — matches the "extend this
    ///   base schema with extra properties" idiom); required
    ///   arrays unioned.
    /// - `$ref` to a top-level `$defs` entry (any resolvable
    ///   `$ref` — deep pointers work via the same walker).
    ///
    /// Unsupported branch shapes surface as
    /// `AllOfNotSupported` naming what tripped it — non-object
    /// types + `oneOf`/`anyOf` nested inside allOf + branches
    /// specifying `additionalProperties: true`.
    fn emit_all_of(
        &mut self,
        parent: &serde_json::Map<String, Value>,
        alts: &[Value],
        path: &str,
    ) -> Result<String, StructuredError> {
        if alts.is_empty() {
            return Err(StructuredError::EmptyAlternation {
                path: path.into(),
            });
        }
        // Fold every branch into a canonical `Object` shape.
        // Any branch we can't canonicalize triggers the
        // AllOfNotSupported error.
        let mut merged_properties: serde_json::Map<String, Value> = serde_json::Map::new();
        let mut merged_required: BTreeSet<String> = BTreeSet::new();
        // Optional: parent-supplied properties (`{"type":"object","properties":...,"allOf":[...]}`)
        // merge into the same map so callers can extend a base
        // shape inline.
        if let Some(props) = parent.get("properties").and_then(Value::as_object) {
            for (k, v) in props {
                merged_properties.insert(k.clone(), v.clone());
            }
        }
        if let Some(req) = parent.get("required").and_then(Value::as_array) {
            for name in req.iter().filter_map(Value::as_str) {
                merged_required.insert(name.to_string());
            }
        }

        for (i, branch) in alts.iter().enumerate() {
            let branch_path = format!("{path}/allOf/{i}");
            // Resolve refs before merging so allOf-of-refs
            // works (very common: [{"$ref":"#/$defs/Base"},
            // {"properties":{"extra":{...}}}]).
            let resolved = match branch.as_object().and_then(|o| o.get("$ref")).and_then(Value::as_str) {
                Some(pointer) => {
                    let target = parse_ref(pointer).ok_or_else(|| {
                        StructuredError::ExternalRef {
                            pointer: pointer.into(),
                            path: branch_path.clone(),
                        }
                    })?;
                    match target {
                        RefTarget::Def(name) => self
                            .defs
                            .get(name)
                            .cloned()
                            .ok_or_else(|| StructuredError::UnknownRef {
                                pointer: pointer.into(),
                                path: branch_path.clone(),
                            })?,
                        RefTarget::Pointer(segments) => walk_pointer(&self.root, &segments)
                            .ok_or_else(|| StructuredError::UnknownRef {
                                pointer: pointer.into(),
                                path: branch_path.clone(),
                            })?,
                    }
                }
                None => branch.clone(),
            };

            let bobj = resolved.as_object().ok_or_else(|| StructuredError::AllOfNotSupported {
                path: branch_path.clone(),
                reason: "branch is not a JSON object".into(),
            })?;
            // The branch's `type` must be object (or absent —
            // `{"properties": {...}}` alone is valid JSON Schema
            // where properties implies object).
            if let Some(t) = bobj.get("type").and_then(Value::as_str) {
                if t != "object" {
                    return Err(StructuredError::AllOfNotSupported {
                        path: branch_path.clone(),
                        reason: format!("branch type '{t}' — only object-typed allOf is supported"),
                    });
                }
            }
            if bobj.contains_key("oneOf")
                || bobj.contains_key("anyOf")
                || bobj.contains_key("allOf")
            {
                return Err(StructuredError::AllOfNotSupported {
                    path: branch_path.clone(),
                    reason: "nested composition (oneOf/anyOf/allOf) inside allOf".into(),
                });
            }
            if bobj.get("additionalProperties").and_then(Value::as_bool) == Some(true) {
                return Err(StructuredError::AllOfNotSupported {
                    path: branch_path.clone(),
                    reason: "additionalProperties: true — grammar can't express \"anything else allowed\"".into(),
                });
            }
            if let Some(props) = bobj.get("properties").and_then(Value::as_object) {
                for (k, v) in props {
                    // Property-level intersection: if the same
                    // key appears in multiple branches with
                    // DIFFERENT schemas, wrap them in an inline
                    // oneOf alternation so a value satisfying
                    // either is accepted. Identical schemas
                    // dedupe (no wrapping).
                    match merged_properties.get(k) {
                        Some(existing) if existing == v => {
                            // Identical — leave in place.
                        }
                        Some(existing) => {
                            // Different — wrap as oneOf {existing, v}.
                            // If `existing` is already a oneOf,
                            // append v into its branches for a
                            // flat structure.
                            let combined =
                                combine_conflicting_properties(existing, v);
                            merged_properties.insert(k.clone(), combined);
                        }
                        None => {
                            merged_properties.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            if let Some(req) = bobj.get("required").and_then(Value::as_array) {
                for name in req.iter().filter_map(Value::as_str) {
                    merged_required.insert(name.to_string());
                }
            }
        }

        if merged_properties.is_empty() {
            return Err(StructuredError::AllOfNotSupported {
                path: path.into(),
                reason: "no properties collected across allOf branches".into(),
            });
        }

        // Build a synthetic merged object schema + emit via
        // the standard emit() → emit_object path.
        let mut merged = serde_json::Map::new();
        merged.insert("type".into(), Value::String("object".into()));
        merged.insert("properties".into(), Value::Object(merged_properties));
        merged.insert(
            "required".into(),
            Value::Array(
                merged_required
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
        );
        self.emit(&Value::Object(merged), &format!("{path}/allOf-merged"))
    }

    fn emit_enum(&mut self, values: &Value, path: &str) -> Result<String, StructuredError> {
        let arr = values.as_array().ok_or_else(|| StructuredError::EmptyEnum {
            path: path.into(),
        })?;
        if arr.is_empty() {
            return Err(StructuredError::EmptyEnum { path: path.into() });
        }
        let mut alts: Vec<String> = Vec::with_capacity(arr.len());
        for (i, v) in arr.iter().enumerate() {
            let literal = json_scalar_literal(v).ok_or_else(|| {
                StructuredError::NonScalarEnum {
                    path: path.into(),
                    index: i,
                }
            })?;
            alts.push(literal);
        }
        Ok(self.push("enum", alts.join(" | ")))
    }

    /// Emit a rule + return its name. Auto-numbers when the
    /// preferred name is taken so the schema can reference the
    /// same shape multiple times without collision.
    fn push(&mut self, base: &str, body: String) -> String {
        // Reuse existing rule if body already emitted.
        for (existing_name, existing_body) in &self.rules {
            if existing_body == &body {
                return existing_name.clone();
            }
        }
        self.counter += 1;
        let name = format!("{base}-{ctr}", ctr = self.counter);
        self.names.insert(name.clone());
        self.rules.push((name.clone(), body));
        name
    }

    /// Rename the rule named `old` to `root` (the entry point
    /// llama.cpp's grammar sampler looks for).
    fn rename_root(&mut self, old: &str) {
        for (name, body) in &mut self.rules {
            if name == old {
                *name = "root".into();
            } else {
                // Also rewrite any references to `old` in other
                // rule bodies. Word-bounded so we don't rename a
                // substring.
                *body = replace_rule_ref(body, old, "root");
            }
        }
        // Move root to the front so the emitted grammar reads
        // top-down.
        if let Some(root_ix) = self
            .rules
            .iter()
            .position(|(n, _)| n == "root")
        {
            let root = self.rules.remove(root_ix);
            self.rules.insert(0, root);
        }
    }

    fn finish(self) -> String {
        let mut out = String::new();
        for (name, body) in &self.rules {
            writeln!(&mut out, "{name} ::= {body}").unwrap();
        }
        // GBNF whitespace helper — used by object / array bodies
        // for readable placement between tokens.
        out.push_str("ws ::= ([ \\t\\n] ws)?\n");
        out
    }
}

// ── GBNF snippets ────────────────────────────────────────────

const STRING_BODY: &str = r#""\"" ( [^"\\] | "\\" (["\\/bfnrt] | "u" [0-9a-fA-F] [0-9a-fA-F] [0-9a-fA-F] [0-9a-fA-F]) )* "\"""#;
const INTEGER_BODY: &str = r#""-"? ("0" | [1-9] [0-9]*)"#;
const NUMBER_BODY: &str = r#""-"? ("0" | [1-9] [0-9]*) ("." [0-9]+)? ([eE] [-+]? [0-9]+)?"#;
const BOOLEAN_BODY: &str = r#""true" | "false""#;
const NULL_BODY: &str = r#""null""#;

// ── Helpers ─────────────────────────────────────────────────

/// Emit a JSON scalar as its literal GBNF form. Returns None
/// for non-scalars (objects, arrays).
fn json_scalar_literal(v: &Value) -> Option<String> {
    match v {
        Value::Null => Some("\"null\"".into()),
        Value::Bool(b) => Some(format!("\"{}\"", if *b { "true" } else { "false" })),
        Value::Number(n) => Some(format!("\"{n}\"")),
        Value::String(s) => Some(format!("\"\\\"{}\\\"\"", escape_gbnf(s))),
        Value::Array(_) | Value::Object(_) => None,
    }
}

/// Escape a string so it embeds safely inside a GBNF
/// double-quoted literal. `"` and `\` need `\`-escaping;
/// everything else can pass through for readability.
fn escape_gbnf(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            _ => out.push(c),
        }
    }
    out
}

/// Replace all occurrences of rule name `old` in a body with
/// `new`, respecting rule-name boundaries so we don't corrupt
/// substrings inside string literals or other rule names.
///
/// GBNF rule refs are bareword identifiers (letters, digits,
/// hyphens); safe to replace when surrounded by non-identifier
/// characters.
fn replace_rule_ref(body: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    let bytes = body.as_bytes();
    while i < bytes.len() {
        if body[i..].starts_with(old)
            && !is_ident_char_at(bytes, i.wrapping_sub(1))
            && !is_ident_char_at(bytes, i + old.len())
        {
            out.push_str(new);
            i += old.len();
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

/// A resolved `$ref` target — either a top-level `$defs`/
/// `definitions` name, or a JSON-pointer path walked from the
/// root schema.
enum RefTarget<'a> {
    /// Direct hit against the pre-collected `$defs` map.
    Def(&'a str),
    /// Full JSON-pointer path (already stripped of leading
    /// `#/`) — for cases like `#/properties/foo/items` that
    /// don't route through `$defs`.
    Pointer(Vec<String>),
}

/// Parse a JSON Pointer ref (RFC 6901 subset) into a
/// [`RefTarget`]. External refs (no leading `#/`) → None.
///
/// Handles top-level `#/$defs/Name` + `#/definitions/Name` +
/// arbitrary deeper pointer paths like
/// `#/$defs/Outer/properties/inner`. RFC 6901 escape sequences
/// (`~0` → `~`, `~1` → `/`) are decoded so unusual property
/// names with slashes work.
fn parse_ref(pointer: &str) -> Option<RefTarget<'_>> {
    let path = pointer.strip_prefix("#/")?;
    if path.is_empty() {
        return None;
    }
    // Simple case: `$defs/Name` or `definitions/Name` with no
    // deeper path → direct def lookup (preserves the
    // `ref-N ::= <def-rule>` alias pattern).
    for prefix in ["$defs/", "definitions/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            if !rest.contains('/') {
                return Some(RefTarget::Def(rest));
            }
        }
    }
    // Deeper path → decode into segments.
    let segments: Vec<String> = path
        .split('/')
        .map(|seg| {
            // RFC 6901 unescape order: `~1` → `/` first, then
            // `~0` → `~`.
            seg.replace("~1", "/").replace("~0", "~")
        })
        .collect();
    Some(RefTarget::Pointer(segments))
}

/// Combine two conflicting property schemas from different
/// allOf branches into a single `oneOf` schema. If either
/// side is already a `oneOf`, flatten its branches into the
/// result so a chain of conflicts produces one flat
/// alternation rather than nested oneOfs.
fn combine_conflicting_properties(existing: &Value, new: &Value) -> Value {
    let mut branches: Vec<Value> = Vec::new();
    for schema in [existing, new] {
        if let Some(obj) = schema.as_object() {
            if let Some(inner) = obj.get("oneOf").and_then(Value::as_array) {
                for b in inner {
                    if !branches.contains(b) {
                        branches.push(b.clone());
                    }
                }
                continue;
            }
        }
        if !branches.contains(schema) {
            branches.push(schema.clone());
        }
    }
    let mut out = serde_json::Map::new();
    out.insert("oneOf".into(), Value::Array(branches));
    Value::Object(out)
}

/// Walk `segments` from `root`, resolving each hop as either
/// an object property lookup or an array-index parse.
/// Returns None if any hop misses.
///
/// Kept as a plain fn (not a builder method) because it doesn't
/// need `self` — the recursion is a pure JSON-pointer walk.
fn walk_pointer(root: &Value, segments: &[String]) -> Option<Value> {
    let mut current = root;
    for seg in segments {
        current = match current {
            Value::Object(map) => map.get(seg.as_str())?,
            Value::Array(arr) => {
                let idx: usize = seg.parse().ok()?;
                arr.get(idx)?
            }
            _ => return None,
        };
    }
    Some(current.clone())
}

fn is_ident_char_at(bytes: &[u8], i: usize) -> bool {
    if i >= bytes.len() {
        return false;
    }
    let b = bytes[i];
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}
