//! `cognition-remote-vllm` — Phase 5 vLLM adapter.
//!
//! Sibling to `cognition-remote-adapter`.  Wraps
//! [`cognition_remote_adapter::openai::OpenAiTransport`] and
//! extends the wire with vLLM's OpenAI-compat request-body
//! extensions:
//!
//! - Sampler knobs the OpenAI transport currently doesn't wire:
//!   `top_k`, `min_p`, `repetition_penalty`.
//! - Structured-decoding fields — mapped from
//!   [`GenerationOptions::grammar`] and
//!   [`GenerationOptions::response_format`] to vLLM's
//!   `guided_json` / `guided_regex` / `guided_grammar` /
//!   `guided_choice`.
//! - Optional decoding backend selector
//!   (`guided_decoding_backend`).
//!
//! Everything else — HTTP mechanics, response parsing, SSE
//! streaming, embed, cancel, headers, media resolution — comes
//! from the wrapped `OpenAiTransport` verbatim.  `VllmTransport`
//! is thin by design.
//!
//! # Endpoint compatibility
//!
//! vLLM's OpenAI-compat server accepts every extension field
//! this crate emits.  Base OpenAI silently ignores unknown
//! fields, so pointing a `VllmTransport` at `api.openai.com`
//! degrades gracefully (extension fields become no-ops).  Other
//! openai-compat servers vary; when a field is unsupported the
//! server usually errors with "unknown parameter"; consumers
//! who want to constrain field emission can turn off individual
//! fields via [`VllmTransport::with_include_top_k`] etc.
//!
//! # Example
//!
//! ```no_run
//! use cognition_remote_vllm::VllmTransport;
//!
//! let vllm = VllmTransport::new("http://localhost:8000")
//!     .with_api_key("EMPTY")
//!     .with_timeout(std::time::Duration::from_secs(120));
//! // Register with a RemoteEngine (see cognition-remote-adapter docs).
//! ```

use cognition_llm::{
    EmbedOptions, Embedding, EngineError, GenerationError, GenerationEvent, GenerationOptions,
    Grammar, Message, ResponseFormat,
};
use cognition_remote_adapter::{
    openai::OpenAiTransport,
    transport::{EmbedInput, EventStream, Transport},
};
use serde_json::{json, Value};

/// vLLM-facing transport.  Composes an [`OpenAiTransport`] and
/// enriches each request with vLLM extension fields derived from
/// the caller's [`GenerationOptions`].
///
/// Construction mirrors `OpenAiTransport`'s builder: point at a
/// base URL, optionally set API key / timeout / headers / static
/// `extra_body`.  Per-request extensions are computed from
/// `GenerationOptions` at each `generate()` call and merged
/// after the static `extra_body`.
///
/// Field-emission is enabled by default for every supported
/// extension; disable individual fields (e.g., when a downstream
/// vLLM build was compiled without a specific guided-decoding
/// backend) via the `with_include_*` toggles.
#[derive(Clone, Debug)]
pub struct VllmTransport {
    inner: OpenAiTransport,
    include_top_k: bool,
    include_min_p: bool,
    include_repetition_penalty: bool,
    include_guided_json: bool,
    include_guided_regex: bool,
    include_guided_grammar: bool,
    include_guided_choice: bool,
    guided_decoding_backend: Option<String>,
}

impl VllmTransport {
    /// Build a transport pointed at a vLLM `/v1/chat/completions`
    /// server (typically `http://localhost:8000` for local
    /// deployments).
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            inner: OpenAiTransport::new(base_url),
            include_top_k: true,
            include_min_p: true,
            include_repetition_penalty: true,
            include_guided_json: true,
            include_guided_regex: true,
            include_guided_grammar: true,
            include_guided_choice: true,
            guided_decoding_backend: None,
        }
    }

    /// Wrap a pre-configured `OpenAiTransport`.  Useful when the
    /// caller already built one with media-resolver / headers /
    /// api-key / extra_body and wants to layer vLLM extensions on
    /// top.
    pub fn from_openai_transport(inner: OpenAiTransport) -> Self {
        Self {
            inner,
            include_top_k: true,
            include_min_p: true,
            include_repetition_penalty: true,
            include_guided_json: true,
            include_guided_regex: true,
            include_guided_grammar: true,
            include_guided_choice: true,
            guided_decoding_backend: None,
        }
    }

    /// Set the API key on the underlying `OpenAiTransport`.
    /// vLLM's OpenAI-compat server ignores auth by default;
    /// still populated because reqwest expects a well-formed
    /// `Authorization: Bearer` when one is passed.
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.inner = self.inner.with_api_key(api_key);
        self
    }

    /// Override the HTTP timeout.  Long-context vLLM inferences
    /// on modest hardware routinely exceed the 60s default.
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.inner = self.inner.with_timeout(timeout);
        self
    }

    /// Enable server-side event streaming (SSE) on the wire.
    pub fn with_streaming(mut self, streaming: bool) -> Self {
        self.inner = self.inner.with_streaming(streaming);
        self
    }

    /// Attach an extra HTTP header (routed through
    /// `OpenAiTransport::with_extra_header`).
    pub fn with_extra_header(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.inner = self.inner.with_extra_header(name, value);
        self
    }

    /// Add STATIC extra-body fields merged into every request
    /// (routed through `OpenAiTransport::with_extra_body`).
    /// Per-request vLLM extensions from `GenerationOptions`
    /// merge AFTER this — a caller who fixes e.g.
    /// `use_beam_search: true` here won't have it clobbered.
    pub fn with_extra_body(mut self, extra: Value) -> Self {
        self.inner = self.inner.with_extra_body(extra);
        self
    }

    /// Set vLLM's `guided_decoding_backend` for every request.
    /// Common values: `"outlines"`, `"lm-format-enforcer"`.
    /// When unset, vLLM picks its default.
    pub fn with_guided_decoding_backend(mut self, backend: impl Into<String>) -> Self {
        self.guided_decoding_backend = Some(backend.into());
        self
    }

    /// Toggle emission of the `top_k` field.  On by default;
    /// turn off when the target vLLM build rejects the field.
    pub fn with_include_top_k(mut self, on: bool) -> Self {
        self.include_top_k = on;
        self
    }

    /// Toggle emission of the `min_p` field.
    pub fn with_include_min_p(mut self, on: bool) -> Self {
        self.include_min_p = on;
        self
    }

    /// Toggle emission of the `repetition_penalty` field.
    pub fn with_include_repetition_penalty(mut self, on: bool) -> Self {
        self.include_repetition_penalty = on;
        self
    }

    /// Toggle emission of `guided_json`.
    pub fn with_include_guided_json(mut self, on: bool) -> Self {
        self.include_guided_json = on;
        self
    }

    /// Toggle emission of `guided_regex`.
    pub fn with_include_guided_regex(mut self, on: bool) -> Self {
        self.include_guided_regex = on;
        self
    }

    /// Toggle emission of `guided_grammar` (EBNF).
    pub fn with_include_guided_grammar(mut self, on: bool) -> Self {
        self.include_guided_grammar = on;
        self
    }

    /// Toggle emission of `guided_choice` (enum-restricted
    /// output — one of a fixed set of strings).
    pub fn with_include_guided_choice(mut self, on: bool) -> Self {
        self.include_guided_choice = on;
        self
    }

    /// Access the wrapped `OpenAiTransport` — tests + adapters
    /// that need to inspect the underlying config.
    pub fn inner(&self) -> &OpenAiTransport {
        &self.inner
    }

    /// Compute the vLLM extra-body payload for a given
    /// `GenerationOptions`.  Pure — no network.  Exposed for
    /// tests and callers that want to see what gets shipped
    /// before making a real request.
    pub fn build_vllm_extras(&self, options: &GenerationOptions) -> Value {
        let mut extras = serde_json::Map::new();

        if self.include_top_k {
            if let Some(k) = options.top_k {
                extras.insert("top_k".to_string(), json!(k));
            }
        }
        if self.include_min_p {
            if let Some(p) = options.min_p {
                extras.insert("min_p".to_string(), json!(p));
            }
        }
        if self.include_repetition_penalty {
            if let Some(r) = options.repetition_penalty {
                extras.insert("repetition_penalty".to_string(), json!(r));
            }
        }

        // Structured decoding mapping.  Precedence:
        //   response_format::JsonSchema  → guided_json
        //   response_format::GrammarBnf  → guided_grammar
        //   grammar (dialect-dispatched) → guided_regex |
        //                                  guided_grammar |
        //                                  guided_choice |
        //                                  guided_json
        //
        // `response_format::Json` and `response_format::Text`
        // pass through OpenAi's stock `response_format` field —
        // vLLM understands it directly (`{ "type": "json_object" }`)
        // so we don't need a vLLM-side override.
        if let Some(ResponseFormat::JsonSchema(g)) = &options.response_format {
            if self.include_guided_json {
                if let Some(schema_str) = grammar_as_string(g) {
                    extras.insert("guided_json".to_string(), json!(schema_str));
                }
            }
        }
        if let Some(ResponseFormat::GrammarBnf(g)) = &options.response_format {
            if self.include_guided_grammar {
                if let Some(s) = grammar_as_string(g) {
                    extras.insert("guided_grammar".to_string(), json!(s));
                }
            }
        }
        if let Some(g) = &options.grammar {
            match g.dialect.as_str() {
                "regex" | "vllm-regex" => {
                    if self.include_guided_regex {
                        if let Some(s) = grammar_as_string(g) {
                            extras.insert("guided_regex".to_string(), json!(s));
                        }
                    }
                }
                "choice" | "vllm-choice" => {
                    if self.include_guided_choice {
                        // Choice payload = newline-separated
                        // choices in the grammar bytes (simplest
                        // shape a caller can encode without
                        // extending the Grammar type).  Split
                        // + normalize whitespace, drop empties.
                        if let Some(raw) = grammar_as_string(g) {
                            let choices: Vec<Value> = raw
                                .lines()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| json!(s))
                                .collect();
                            if !choices.is_empty() {
                                extras.insert("guided_choice".to_string(), json!(choices));
                            }
                        }
                    }
                }
                "gbnf" | "ebnf" | "grammar" | "vllm-grammar" => {
                    if self.include_guided_grammar {
                        if let Some(s) = grammar_as_string(g) {
                            extras.insert("guided_grammar".to_string(), json!(s));
                        }
                    }
                }
                "json-schema" | "vllm-json" | "json" => {
                    if self.include_guided_json {
                        if let Some(s) = grammar_as_string(g) {
                            extras.insert("guided_json".to_string(), json!(s));
                        }
                    }
                }
                // Unknown dialects fall through — the caller's
                // Grammar isn't something this transport knows how
                // to translate.  A follow-on either extends the
                // dispatch here or ships the raw bytes via
                // `with_extra_body`.
                _ => {}
            }
        }

        if let Some(backend) = &self.guided_decoding_backend {
            // Only include the backend selector when we actually
            // emitted at least one guided_* field — otherwise
            // vLLM warns.
            let has_guided = extras
                .keys()
                .any(|k| k.starts_with("guided_"));
            if has_guided {
                extras.insert(
                    "guided_decoding_backend".to_string(),
                    json!(backend),
                );
            }
        }

        Value::Object(extras)
    }
}

/// Turn a `Grammar { bytes, .. }` into a UTF-8 string.  vLLM's
/// guided-decoding fields all accept strings; if the bytes
/// aren't valid UTF-8 we can't translate this Grammar, so
/// return `None` and let the caller's dispatch skip the field.
fn grammar_as_string(g: &Grammar) -> Option<String> {
    std::str::from_utf8(&g.bytes).map(str::to_string).ok()
}

impl Transport for VllmTransport {
    fn id(&self) -> &str {
        "vllm"
    }

    fn version(&self) -> &str {
        // Track both the wire protocol (openai-compat) and the
        // adapter-shape revision so log lines can distinguish a
        // vLLM extension we added later from the base OpenAI
        // path.
        "vllm-openai-compat/v1-blocking"
    }

    fn advertised_models(&self) -> Vec<String> {
        // Delegates to the wrapped `/v1/models` probe.
        self.inner.advertised_models()
    }

    fn generate(
        &self,
        model: &str,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Vec<GenerationEvent>, GenerationError> {
        let extras = self.build_vllm_extras(options);
        self.inner.generate_with_extras(model, messages, options, &extras)
    }

    fn generate_stream(
        &self,
        model: &str,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<EventStream, GenerationError> {
        // The wrapped OpenAiTransport already knows how to emit
        // SSE when its `stream` flag is set; when unset it falls
        // back to batch generate() + wrap-as-iterator (default
        // Transport::generate_stream shape).  We can't route
        // per-request extras through the SSE path without a
        // dedicated `generate_stream_with_extras` on the base
        // — for now, if stream is enabled AND the caller set
        // vLLM extensions, fall back to non-streaming so the
        // extensions land correctly.  When the base grows the
        // dedicated method, this path collapses to a delegate.
        let extras = self.build_vllm_extras(options);
        let empty = extras.as_object().map(|m| m.is_empty()).unwrap_or(true);
        if empty {
            return self.inner.generate_stream(model, messages, options);
        }
        let events = self
            .inner
            .generate_with_extras(model, messages, options, &extras)?;
        Ok(Box::new(events.into_iter().map(Ok)))
    }

    fn ping(&self) -> Result<(), EngineError> {
        self.inner.ping()
    }

    fn cancel(&self, request_id: &str) -> Result<(), EngineError> {
        self.inner.cancel(request_id)
    }

    fn supports_embeddings(&self) -> bool {
        self.inner.supports_embeddings()
    }

    fn embed(
        &self,
        model: &str,
        input: &str,
        options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        self.inner.embed(model, input, options)
    }

    fn embed_multimodal(
        &self,
        model: &str,
        input: &EmbedInput,
        options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        self.inner.embed_multimodal(model, input, options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_llm::{Grammar, ResponseFormat};

    fn base_options() -> GenerationOptions {
        GenerationOptions::default()
    }

    #[test]
    fn id_and_version_advertise_vllm() {
        let t = VllmTransport::new("http://localhost:8000");
        assert_eq!(t.id(), "vllm");
        assert!(t.version().contains("vllm"));
    }

    #[test]
    fn extras_forward_top_k_min_p_repetition_penalty() {
        let t = VllmTransport::new("http://localhost:8000");
        let mut opts = base_options();
        opts.top_k = Some(40);
        opts.min_p = Some(0.05);
        opts.repetition_penalty = Some(1.1);
        let extras = t.build_vllm_extras(&opts);
        // GenerationOptions stores min_p / repetition_penalty as f32
        // (types.rs:533+539). json!(f32) lifts the value to f64 for
        // serde-json's Number, so the extras hold the exact f32→f64
        // promotion — assert against literals cast the same way to
        // avoid tripping on f64-precise vs f32-precise bit patterns
        // like 0.05 == 0.05000000074505806f64.
        assert_eq!(extras["top_k"], json!(40));
        assert_eq!(extras["min_p"], json!(0.05_f32));
        assert_eq!(extras["repetition_penalty"], json!(1.1_f32));
    }

    #[test]
    fn extras_skip_unset_fields() {
        let t = VllmTransport::new("http://localhost:8000");
        let opts = base_options();
        let extras = t.build_vllm_extras(&opts);
        let obj = extras.as_object().unwrap();
        assert!(obj.is_empty(), "no vLLM fields emitted for empty options, got: {obj:?}");
    }

    #[test]
    fn extras_disable_top_k_via_toggle() {
        let t = VllmTransport::new("http://localhost:8000").with_include_top_k(false);
        let mut opts = base_options();
        opts.top_k = Some(40);
        let extras = t.build_vllm_extras(&opts);
        assert!(!extras.as_object().unwrap().contains_key("top_k"));
    }

    #[test]
    fn response_format_json_schema_maps_to_guided_json() {
        let t = VllmTransport::new("http://localhost:8000");
        let schema = r#"{"type":"object","properties":{"x":{"type":"integer"}}}"#;
        let mut opts = base_options();
        opts.response_format = Some(ResponseFormat::JsonSchema(Grammar {
            dialect: "json-schema".into(),
            bytes: schema.as_bytes().to_vec(),
        }));
        let extras = t.build_vllm_extras(&opts);
        assert_eq!(extras["guided_json"], json!(schema));
    }

    #[test]
    fn response_format_grammar_bnf_maps_to_guided_grammar() {
        let t = VllmTransport::new("http://localhost:8000");
        let gbnf = "root ::= [0-9]+";
        let mut opts = base_options();
        opts.response_format = Some(ResponseFormat::GrammarBnf(Grammar {
            dialect: "gbnf".into(),
            bytes: gbnf.as_bytes().to_vec(),
        }));
        let extras = t.build_vllm_extras(&opts);
        assert_eq!(extras["guided_grammar"], json!(gbnf));
    }

    #[test]
    fn grammar_regex_dialect_maps_to_guided_regex() {
        let t = VllmTransport::new("http://localhost:8000");
        let re = r"[a-z]{3,10}";
        let mut opts = base_options();
        opts.grammar = Some(Grammar {
            dialect: "regex".into(),
            bytes: re.as_bytes().to_vec(),
        });
        let extras = t.build_vllm_extras(&opts);
        assert_eq!(extras["guided_regex"], json!(re));
    }

    #[test]
    fn grammar_choice_dialect_maps_to_guided_choice() {
        let t = VllmTransport::new("http://localhost:8000");
        // Newline-separated choices — the simplest encoding a
        // caller can produce without extending Grammar.
        let payload = "yes\nno\nmaybe\n";
        let mut opts = base_options();
        opts.grammar = Some(Grammar {
            dialect: "choice".into(),
            bytes: payload.as_bytes().to_vec(),
        });
        let extras = t.build_vllm_extras(&opts);
        assert_eq!(
            extras["guided_choice"],
            json!(["yes", "no", "maybe"])
        );
    }

    #[test]
    fn grammar_gbnf_dialect_maps_to_guided_grammar() {
        let t = VllmTransport::new("http://localhost:8000");
        let ebnf = "root ::= \"hello\" | \"world\"";
        let mut opts = base_options();
        opts.grammar = Some(Grammar {
            dialect: "gbnf".into(),
            bytes: ebnf.as_bytes().to_vec(),
        });
        let extras = t.build_vllm_extras(&opts);
        assert_eq!(extras["guided_grammar"], json!(ebnf));
    }

    #[test]
    fn grammar_unknown_dialect_is_ignored() {
        let t = VllmTransport::new("http://localhost:8000");
        let mut opts = base_options();
        opts.grammar = Some(Grammar {
            dialect: "some-future-dialect".into(),
            bytes: b"...".to_vec(),
        });
        let extras = t.build_vllm_extras(&opts);
        let obj = extras.as_object().unwrap();
        assert!(
            obj.is_empty(),
            "unknown Grammar dialect must not emit vLLM fields, got: {obj:?}"
        );
    }

    #[test]
    fn guided_decoding_backend_emitted_only_with_guided_fields() {
        let t = VllmTransport::new("http://localhost:8000")
            .with_guided_decoding_backend("outlines");
        // With no guided_* fields, backend selector stays out.
        let empty_opts = base_options();
        let extras = t.build_vllm_extras(&empty_opts);
        assert!(!extras
            .as_object()
            .unwrap()
            .contains_key("guided_decoding_backend"));

        // With guided_regex present, backend selector rides along.
        let mut opts = base_options();
        opts.grammar = Some(Grammar {
            dialect: "regex".into(),
            bytes: b"[a-z]+".to_vec(),
        });
        let extras = t.build_vllm_extras(&opts);
        assert_eq!(extras["guided_decoding_backend"], json!("outlines"));
    }

    #[test]
    fn from_openai_transport_preserves_wrapped_config() {
        let base = OpenAiTransport::new("http://custom-vllm:9000")
            .with_api_key("test-key")
            .with_extra_header("X-Tenant", "acme");
        let t = VllmTransport::from_openai_transport(base);
        assert_eq!(t.inner().extra_headers().len(), 1);
        assert_eq!(t.inner().extra_headers()[0].0, "X-Tenant");
    }
}
