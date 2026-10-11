//! Ninth in-tree implementer of [`Cognition::extract`] —
//! schema-guided extraction via a caller-supplied
//! `generate`-capable Cognition adapter.
//!
//! # Approach
//!
//! * Serialize the request's JSON-Schema and the input value
//!   into a prompt string with a clear "return JSON only"
//!   instruction.
//! * Dispatch through the wrapped generate adapter.
//! * Parse the response as JSON; on failure, try a fenced
//!   ```json ... ``` block extraction before giving up.
//!
//! Robust JSON-only output is a property of the underlying
//! generator (constrained decoding, GBNF grammar, tool-call
//! shape).  This adapter is permissive by design — it does
//! best-effort JSON extraction from free-form LLM output so a
//! plain-text generate adapter still works.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_core::{invariant, runtime};
use cognition_capability_api::{
    cognition::Extraction,
    invoke::{InvocationOptions, NamedValue},
    request::{ExtractRequest, GenerateRequest},
    value::{Text, Value},
    CapabilityError, Cognition, Result,
};
use std::sync::Arc;

/// Adapter that implements [`Cognition::extract`] via a
/// wrapped generator.
pub struct ExtractViaGenerateAdapter {
    generator: Arc<dyn Cognition + Send + Sync>,
    /// Optional pinned generator model.
    generator_model: Option<String>,
    /// Optional caller-supplied prompt formatter.  Overrides
    /// [`default_extraction_prompt`] when set.
    formatter: Option<Box<dyn ExtractPromptFormatter + Send + Sync>>,
    /// When set, the extracted JSON is checked against the
    /// request's `schema` using the built-in shallow validator.
    /// Default: false (permissive; matches Extract semantics
    /// where the returned value is stored raw and consumers
    /// validate downstream).
    strict_validation: bool,
}

/// Formats an extract request into a single prompt string the
/// generate adapter consumes.
pub trait ExtractPromptFormatter {
    /// Build the prompt.
    fn format(&self, input_text: &str, schema: &serde_json::Value) -> String;
}

impl ExtractViaGenerateAdapter {
    /// Construct from a generator Cognition adapter.
    pub fn new(generator: Arc<dyn Cognition + Send + Sync>) -> Self {
        Self {
            generator,
            generator_model: None,
            formatter: None,
            strict_validation: false,
        }
    }

    /// Pin the generator-side model identifier.
    #[must_use]
    pub fn with_generator_model(mut self, model: impl Into<String>) -> Self {
        self.generator_model = Some(model.into());
        self
    }

    /// Plug a caller-supplied prompt formatter — useful for
    /// Llama-3 / Mistral-Instruct / OpenAI-chat templates.
    #[must_use]
    pub fn with_formatter(
        mut self,
        formatter: Box<dyn ExtractPromptFormatter + Send + Sync>,
    ) -> Self {
        self.formatter = Some(formatter);
        self
    }

    /// Turn on strict schema validation.  When set, the
    /// extracted JSON is validated against the request's schema
    /// via the built-in shallow validator (checks the
    /// `type` / `required` / `properties.<name>.type`
    /// declarations); mismatches surface
    /// `CapabilityError::Runtime` naming the violation.
    ///
    /// The default (off) matches the Extract semantics where
    /// the raw JSON value is returned as-is and downstream
    /// consumers validate; strict mode is useful for adapters
    /// wanting fail-fast on model hallucinations.
    #[must_use]
    pub fn with_strict_validation(mut self, on: bool) -> Self {
        self.strict_validation = on;
        self
    }
}

impl std::fmt::Debug for ExtractViaGenerateAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtractViaGenerateAdapter")
            .field("generator_model", &self.generator_model)
            .finish_non_exhaustive()
    }
}

impl Cognition for ExtractViaGenerateAdapter {
    fn extract(&self, req: ExtractRequest) -> Result<Extraction> {
        // Serialize the input into a string.  Text inputs pass
        // through directly; structured inputs get
        // JSON-serialized; any other shape returns
        // InputMismatch.
        let input_text = match req.input {
            Value::Text(t) => t.content,
            Value::Structured(s) => match s.data.as_bytes() {
                Some(b) => String::from_utf8_lossy(b).into_owned(),
                None => {
                    return Err(invariant(
                        "extract: Value::Structured with External buffer not resolvable",
                    ))
                }
            },
            other => {
                return Err(invariant(format!(
                    "extract: this adapter accepts Value::Text or Value::Structured input; \
                     got {:?}",
                    other.modality()
                )))
            }
        };

        let prompt = match &self.formatter {
            Some(f) => f.format(&input_text, &req.schema),
            None => default_extraction_prompt(&input_text, &req.schema),
        };

        let generate_req = GenerateRequest {
            context: vec![NamedValue {
                name: "prompt".into(),
                value: Value::Text(Text {
                    content: prompt,
                    language: None,
                }),
            }],
            output: "text".into(),
            model: self.generator_model.clone().or(req.model),
            options: req.options,
        };

        let response = self.generator.generate(generate_req)?;
        let text = match response {
            Value::Text(t) => t.content,
            other => {
                return Err(runtime(format!(
                    "extract: generator returned non-Text response ({:?})",
                    other.modality()
                )))
            }
        };

        let value = parse_json_permissively(&text).map_err(|e| {
            runtime(format!("extract: could not parse JSON from generator output: {e}"))
        })?;

        if self.strict_validation {
            validate_shallow(&value, &req.schema)
                .map_err(|e| runtime(format!("extract: strict validation failed: {e}")))?;
        }

        Ok(Extraction { value })
    }
}

// ── Shallow JSON Schema validator ──────────────────────────

/// Validate `value` against `schema` at one level.  Supports:
/// * `type`: `"object"`, `"array"`, `"string"`, `"number"`,
///   `"integer"`, `"boolean"`, `"null"`.  A schema without
///   `type` is treated as accepting any shape.
/// * `required`: `[...]` — every named field must be present
///   on an object value.
/// * `properties`: `{name: {type: ...}}` — recursively type-
///   check each declared field.  Unknown fields are allowed
///   (matches JSON Schema's default).
///
/// Deliberately narrow — doesn't handle `enum`, `pattern`,
/// `minLength`, `oneOf`, refs, or the full 2020-12 spec.  For
/// callers who need those, the returned raw JSON is available
/// via `Extraction.value` and can flow through a real
/// `jsonschema` validator downstream.
pub fn validate_shallow(
    value: &serde_json::Value,
    schema: &serde_json::Value,
) -> core::result::Result<(), String> {
    let Some(schema_obj) = schema.as_object() else {
        // Non-object schema (e.g. `true` for any-value) is
        // trivially accepting.
        return Ok(());
    };

    if let Some(expected_type) = schema_obj.get("type").and_then(|v| v.as_str()) {
        let matches = match expected_type {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.is_i64() || value.is_u64(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            other => {
                return Err(format!("unknown schema type {other:?}"));
            }
        };
        if !matches {
            return Err(format!(
                "value is not the declared type {expected_type:?} (got JSON kind {:?})",
                json_kind(value)
            ));
        }
    }

    if let Some(required) = schema_obj.get("required").and_then(|v| v.as_array()) {
        let value_obj = value.as_object().ok_or_else(|| {
            format!(
                "`required` is only meaningful on objects; got {:?}",
                json_kind(value)
            )
        })?;
        for r in required {
            let Some(field) = r.as_str() else {
                return Err(format!(
                    "`required` entries must be strings; got {r:?}"
                ));
            };
            if !value_obj.contains_key(field) {
                return Err(format!(
                    "value is missing required field {field:?}"
                ));
            }
        }
    }

    if let Some(properties) = schema_obj.get("properties").and_then(|v| v.as_object()) {
        if let Some(value_obj) = value.as_object() {
            for (field, sub_schema) in properties {
                if let Some(sub_value) = value_obj.get(field) {
                    validate_shallow(sub_value, sub_schema)
                        .map_err(|e| format!("field {field:?}: {e}"))?;
                }
            }
        }
    }

    Ok(())
}

fn json_kind(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                "integer"
            } else {
                "number"
            }
        }
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

/// Default extraction prompt — role-tagged, ends with
/// `[assistant]` fence so the model continues.
pub fn default_extraction_prompt(input_text: &str, schema: &serde_json::Value) -> String {
    let schema_pretty = serde_json::to_string_pretty(schema).unwrap_or_else(|_| "{}".to_string());
    let mut prompt = String::new();
    prompt.push_str(
        "Extract the structured information from the input, matching the schema below. \
         Return only valid JSON (no prose, no code fences) that validates against the schema.\n\n",
    );
    prompt.push_str("[schema]\n");
    prompt.push_str(&schema_pretty);
    prompt.push_str("\n\n[input]\n");
    prompt.push_str(input_text);
    prompt.push_str("\n\n[output]\n");
    prompt
}

/// Best-effort JSON extraction:
/// 1. Try `serde_json::from_str` on the raw text.
/// 2. If that fails, look for a fenced ```json ... ``` block
///    and try parsing its contents.
/// 3. If that fails, look for the first `{`…matching-`}` /
///    `[`…matching-`]` substring.
fn parse_json_permissively(raw: &str) -> core::result::Result<serde_json::Value, String> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return Ok(v);
    }
    if let Some(fenced) = extract_code_fence(trimmed) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&fenced) {
            return Ok(v);
        }
    }
    if let Some(spanned) = extract_first_balanced_json(trimmed) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&spanned) {
            return Ok(v);
        }
    }
    Err(format!(
        "no valid JSON found in generator output ({} chars)",
        trimmed.len()
    ))
}

fn extract_code_fence(text: &str) -> Option<String> {
    // Handle both ```json\n...\n``` and ```\n...\n``` fences.
    let after_open = text.split_once("```")?.1;
    // Skip an optional language tag on the same line.
    let after_lang = after_open
        .split_once('\n')
        .map(|(_, rest)| rest)
        .unwrap_or(after_open);
    let (body, _rest) = after_lang.split_once("```")?;
    Some(body.trim().to_string())
}

fn extract_first_balanced_json(text: &str) -> Option<String> {
    let mut chars = text.char_indices();
    let (start, open) = loop {
        match chars.next() {
            Some((i, c)) if c == '{' || c == '[' => break (i, c),
            None => return None,
            _ => continue,
        }
    };
    let close = if open == '{' { '}' } else { ']' };
    let mut depth = 1i32;
    let mut in_string = false;
    let mut escape = false;
    for (i, c) in text[start + 1..].char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if in_string {
            match c {
                '\\' => escape = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    let end = start + 1 + i + c.len_utf8();
                    return Some(text[start..end].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        request::{ClassifyRequest, GenerateRequest},
        value::{Buffer, StructuredValue},
    };
    use std::sync::Mutex;

    fn text(s: &str) -> Value {
        Value::Text(Text {
            content: s.into(),
            language: None,
        })
    }

    struct CannedGenerate {
        response: String,
        last_prompt: Mutex<Option<String>>,
        last_options: Mutex<Option<InvocationOptions>>,
        last_model: Mutex<Option<Option<String>>>,
    }

    impl CannedGenerate {
        fn new(response: impl Into<String>) -> Arc<Self> {
            Arc::new(Self {
                response: response.into(),
                last_prompt: Mutex::new(None),
                last_options: Mutex::new(None),
                last_model: Mutex::new(None),
            })
        }
    }

    impl Cognition for CannedGenerate {
        fn generate(&self, req: GenerateRequest) -> Result<Value> {
            let prompt = req
                .context
                .iter()
                .find(|nv| nv.name == "prompt")
                .and_then(|nv| match &nv.value {
                    Value::Text(t) => Some(t.content.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            *self.last_prompt.lock().unwrap() = Some(prompt);
            *self.last_options.lock().unwrap() = Some(req.options);
            *self.last_model.lock().unwrap() = Some(req.model);
            Ok(Value::Text(Text {
                content: self.response.clone(),
                language: None,
            }))
        }
    }

    #[test]
    fn extracts_pure_json_response() {
        let gen = CannedGenerate::new(r#"{"name":"Zaphod","planet":"Betelgeuse"}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let out = adapter
            .extract(ExtractRequest {
                input: text("some doc"),
                schema: serde_json::json!({"type":"object"}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.value["name"], serde_json::Value::from("Zaphod"));
        assert_eq!(out.value["planet"], serde_json::Value::from("Betelgeuse"));
    }

    #[test]
    fn extracts_json_from_code_fence() {
        let raw = "sure! here you go:\n```json\n{\"answer\": 42}\n```\nlet me know if you need more";
        let gen = CannedGenerate::new(raw);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let out = adapter
            .extract(ExtractRequest {
                input: text("doc"),
                schema: serde_json::json!({"answer":{"type":"number"}}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.value["answer"], serde_json::Value::from(42));
    }

    #[test]
    fn extracts_json_from_prose_context() {
        // No code fence, but the JSON is embedded in prose.
        let raw = "based on the input, the extracted record is {\"id\":\"abc\",\"score\":0.87} and hope that helps.";
        let gen = CannedGenerate::new(raw);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let out = adapter
            .extract(ExtractRequest {
                input: text("doc"),
                schema: serde_json::json!({}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.value["id"], serde_json::Value::from("abc"));
        assert!((out.value["score"].as_f64().unwrap() - 0.87).abs() < 1e-6);
    }

    #[test]
    fn extracts_array_json_from_prose() {
        let raw = "answers: [\"a\", \"b\", \"c\"]";
        let gen = CannedGenerate::new(raw);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let out = adapter
            .extract(ExtractRequest {
                input: text("doc"),
                schema: serde_json::json!({"type":"array"}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.value.as_array().unwrap().len(), 3);
    }

    #[test]
    fn no_json_at_all_yields_runtime() {
        let gen = CannedGenerate::new("this is just prose with no structure");
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let err = adapter
            .extract(ExtractRequest {
                input: text("doc"),
                schema: serde_json::json!({}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Runtime(_)), "got {err:?}");
    }

    #[test]
    fn rejects_non_text_non_structured_input() {
        let gen = CannedGenerate::new("{}");
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let err = adapter
            .extract(ExtractRequest {
                input: Value::Audio(cognition_capability_api::value::Audio {
                    data: Buffer::from_vec(vec![]),
                    sample_rate: 0,
                    channels: 1,
                    sample_format: "f32".into(),
                }),
                schema: serde_json::json!({}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn accepts_structured_input() {
        let gen = CannedGenerate::new(r#"{"ok": true}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let out = adapter
            .extract(ExtractRequest {
                input: Value::Structured(StructuredValue {
                    data: Buffer::from_vec(br#"{"raw":"input"}"#.to_vec()),
                    format: "json".into(),
                    schema: None,
                }),
                schema: serde_json::json!({}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.value["ok"], serde_json::Value::Bool(true));
        // The generator saw the JSON-serialized input in the
        // prompt.
        let prompt = gen.last_prompt.lock().unwrap().clone().unwrap();
        assert!(prompt.contains("{\"raw\":\"input\"}"));
    }

    #[test]
    fn prompt_carries_schema_and_input() {
        let gen = CannedGenerate::new(r#"{}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        adapter
            .extract(ExtractRequest {
                input: text("the input body"),
                schema: serde_json::json!({"type":"object","properties":{"name":{"type":"string"}}}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        let prompt = gen.last_prompt.lock().unwrap().clone().unwrap();
        assert!(prompt.contains("[schema]"));
        assert!(prompt.contains("\"name\""));
        assert!(prompt.contains("[input]"));
        assert!(prompt.contains("the input body"));
        assert!(prompt.contains("[output]"));
    }

    #[test]
    fn generator_model_pin_forwarded() {
        let gen = CannedGenerate::new(r#"{}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>)
                .with_generator_model("llama-3-instruct");
        adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({}),
                model: None, // ExtractRequest.model — overridden by pin
                options: InvocationOptions::default(),
            })
            .unwrap();
        let model = gen.last_model.lock().unwrap().clone().unwrap();
        assert_eq!(model.as_deref(), Some("llama-3-instruct"));
    }

    #[test]
    fn extract_request_model_used_when_no_pin() {
        let gen = CannedGenerate::new(r#"{}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({}),
                model: Some("via-request".into()),
                options: InvocationOptions::default(),
            })
            .unwrap();
        let model = gen.last_model.lock().unwrap().clone().unwrap();
        assert_eq!(model.as_deref(), Some("via-request"));
    }

    #[test]
    fn options_flow_through_to_generator() {
        let gen = CannedGenerate::new(r#"{}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut req = ExtractRequest {
            input: text("x"),
            schema: serde_json::json!({}),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("temperature", serde_json::Value::from(0.2));
        adapter.extract(req).unwrap();
        let opts = gen.last_options.lock().unwrap().clone().unwrap();
        assert!(opts
            .parameters
            .get("temperature")
            .and_then(|v| v.as_f64())
            .map(|f| (f - 0.2).abs() < 1e-6)
            .unwrap_or(false));
    }

    #[test]
    fn custom_formatter_overrides_default() {
        struct BareFormatter;
        impl ExtractPromptFormatter for BareFormatter {
            fn format(&self, input_text: &str, _schema: &serde_json::Value) -> String {
                format!("BARE:{input_text}")
            }
        }
        let gen = CannedGenerate::new(r#"{}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>)
                .with_formatter(Box::new(BareFormatter));
        adapter
            .extract(ExtractRequest {
                input: text("payload"),
                schema: serde_json::json!({}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        let prompt = gen.last_prompt.lock().unwrap().clone().unwrap();
        assert_eq!(prompt, "BARE:payload");
    }

    #[test]
    fn generator_error_propagates() {
        struct Fail;
        impl Cognition for Fail {
            fn generate(&self, _req: GenerateRequest) -> Result<Value> {
                Err(CapabilityError::Runtime("crash".into()))
            }
        }
        let adapter = ExtractViaGenerateAdapter::new(Arc::new(Fail));
        let err = adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Runtime(_)));
    }

    #[test]
    fn other_ops_still_return_no_match() {
        let gen = CannedGenerate::new("");
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let err = adapter
            .classify(ClassifyRequest {
                input: text("x"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }

    // ── Strict-validation tests ─────────────────────

    #[test]
    fn strict_validation_disabled_by_default() {
        // Even with a schema requiring "name", a response
        // missing it passes when strict is off.
        let gen = CannedGenerate::new(r#"{"other":"field"}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>);
        let out = adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({
                    "type": "object",
                    "required": ["name"]
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        // Not validated — the caller gets the raw JSON.
        assert!(out.value["other"].is_string());
    }

    #[test]
    fn strict_validation_accepts_matching_object() {
        let gen = CannedGenerate::new(r#"{"name":"Zaphod","age":42}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>)
                .with_strict_validation(true);
        let out = adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({
                    "type": "object",
                    "required": ["name","age"],
                    "properties": {
                        "name": {"type":"string"},
                        "age": {"type":"integer"}
                    }
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.value["name"], serde_json::Value::from("Zaphod"));
    }

    #[test]
    fn strict_validation_rejects_missing_required_field() {
        let gen = CannedGenerate::new(r#"{"name":"z"}"#); // missing age
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>)
                .with_strict_validation(true);
        let err = adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({
                    "type": "object",
                    "required": ["name","age"]
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("missing required field"), "got {msg}");
                assert!(msg.contains("age"), "got {msg}");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn strict_validation_rejects_wrong_top_level_type() {
        let gen = CannedGenerate::new(r#"[1,2,3]"#); // array, not object
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>)
                .with_strict_validation(true);
        let err = adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({"type":"object"}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("declared type") || msg.contains("object"), "got {msg}")
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn strict_validation_rejects_wrong_property_type() {
        let gen = CannedGenerate::new(r#"{"age":"not-a-number"}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>)
                .with_strict_validation(true);
        let err = adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({
                    "type": "object",
                    "properties": {"age": {"type":"integer"}}
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("age"), "got {msg}");
                assert!(msg.contains("integer") || msg.contains("declared type"), "got {msg}");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn strict_validation_allows_extra_fields_beyond_properties() {
        // JSON-Schema default is `additionalProperties: true`.
        let gen = CannedGenerate::new(r#"{"name":"z","extra":"stuff"}"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>)
                .with_strict_validation(true);
        let out = adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({
                    "type":"object",
                    "properties": {"name": {"type":"string"}}
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.value["extra"], serde_json::Value::from("stuff"));
    }

    #[test]
    fn strict_validation_recurses_into_nested_properties() {
        let gen = CannedGenerate::new(
            r#"{"outer":{"inner": 42}}"#,
        );
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>)
                .with_strict_validation(true);
        // Schema declares outer.inner must be a string; the
        // response has an integer.
        let err = adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({
                    "type":"object",
                    "properties": {
                        "outer": {
                            "type":"object",
                            "properties": { "inner": {"type":"string"} }
                        }
                    }
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("inner"), "got {msg}");
                assert!(msg.contains("outer"), "got {msg}");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn strict_validation_accepts_arrays_with_type_check() {
        let gen = CannedGenerate::new(r#"["a","b","c"]"#);
        let adapter =
            ExtractViaGenerateAdapter::new(gen.clone() as Arc<dyn Cognition + Send + Sync>)
                .with_strict_validation(true);
        let out = adapter
            .extract(ExtractRequest {
                input: text("x"),
                schema: serde_json::json!({"type":"array"}),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.value.as_array().unwrap().len(), 3);
    }
}
