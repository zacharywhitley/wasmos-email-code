//! §8 Model manifest — LLM-specific shape addition.
//!
//! The canonical **model** manifest is deterministic CBOR + owned
//! by the semantic-model framework; this module ships the fields
//! §8 says an LLM manifest needs on top of the base shape:
//! chat template, context length, declared tasks, tokenizer
//! reference. A callable
//! [`LlmModelManifest::canonical_bytes`] produces the stable
//! digest a resolver keys against.
//!
//! No CBOR crate dep — the crate stays serde-json-only for now.
//! `canonical_bytes` emits a deterministic JSON encoding
//! (sorted keys, no whitespace, ASCII-only). Downstream a
//! semantic-model-side wrapper re-encodes to CBOR; the digest
//! stability property is preserved because both are byte-stable
//! from a fixed field ordering.

use serde::{Deserialize, Serialize};

/// Which task the model advertises. Callers filter candidates
/// by these when the pipeline stage type is Chat / Complete /
/// Embed / Rerank / Classify.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LlmTask {
    Chat,
    Complete,
    Embed,
    Rerank,
    Classify,
    Generate,
    Custom,
}

impl LlmTask {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Complete => "complete",
            Self::Embed => "embed",
            Self::Rerank => "rerank",
            Self::Classify => "classify",
            Self::Generate => "generate",
            Self::Custom => "custom",
        }
    }
}

/// Chat-template dialect the model was trained against.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum ChatTemplateRef {
    /// A named blessed template resolved by `cognition-language`
    /// (`"chatml"`, `"llama-3"`, `"plain"`, ...).
    Blessed { name: String },
    /// Inline Jinja template captured verbatim from a HF model.
    InlineJinja { source: String },
    /// GGUF-embedded template — pointer into the artifact.
    /// `key` is the metadata field name inside the file.
    GgufEmbedded { key: String },
    /// No template — raw completion only.
    None,
}

impl ChatTemplateRef {
    /// Stable short label for canonicalization.
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Blessed { .. } => "blessed",
            Self::InlineJinja { .. } => "inline-jinja",
            Self::GgufEmbedded { .. } => "gguf-embedded",
            Self::None => "none",
        }
    }
}

/// Tokenizer artifact reference — the resolver hands this to
/// `stringcheese` to construct the tokenizer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TokenizerRef {
    /// TRI or path identifying the tokenizer artifact.
    pub source: String,
    /// Dialect (`"hf-tokenizers"`, `"sentencepiece"`, `"tiktoken"`).
    pub dialect: String,
}

/// §8 LLM-shape addition to the base model manifest.
///
/// Field order matters for canonicalization: adding a field
/// must go at the *end* to preserve digest stability across
/// version bumps.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LlmModelManifest {
    /// Base model identifier — a TRI (`tg:model/team/name@digest`).
    pub id: String,
    /// Semver of the base model artifact.
    pub version: String,
    /// Declared tasks this model advertises.
    pub tasks: Vec<LlmTask>,
    /// Context window in tokens.
    pub context_length: u32,
    /// Max generation output the model was trained for. `None`
    /// means "context_length - prompt_length" is the ceiling.
    pub max_output_tokens: Option<u32>,
    /// Vocabulary size — matches tokenizer's `vocab_size`.
    pub vocab_size: u32,
    /// Embedding dimensionality when `tasks` includes `Embed`;
    /// zero otherwise.
    pub embed_dim: u32,
    /// Optional Matryoshka-compatible dimension list. Empty if
    /// the embedding model isn't Matryoshka-trained.
    pub embed_matryoshka_dims: Vec<u32>,
    /// Chat template reference.
    pub chat_template: ChatTemplateRef,
    /// Tokenizer reference.
    pub tokenizer: TokenizerRef,
    /// Model artifact format (`"gguf"`, `"onnx"`, `"tvm"`,
    /// `"remote"`).
    pub artifact_format: String,
    /// Optional Cognition runtime requirement string (matches
    /// `cognition_id::RuntimeRequirement::as_str()`).
    pub runtime_requirement: Option<String>,
    /// Optional model-declared license identifier
    /// (`"apache-2.0"`, `"mit"`, ...).
    pub license: Option<String>,
    /// Optional short description (~ one paragraph).
    pub description: Option<String>,
}

impl LlmModelManifest {
    /// Produce the deterministic canonical byte string used for
    /// digest computation.
    ///
    /// Encoding rules:
    /// - Keys emitted in the fixed order below (NOT alphabetical
    ///   — order is part of the schema).
    /// - Optional `None` fields elided.
    /// - String values ASCII-escaped (`\uXXXX` for non-ASCII).
    /// - No whitespace, no trailing newline.
    /// - Arrays keep declaration order (already deterministic).
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut b = String::new();
        b.push('{');
        push_str(&mut b, "id", &self.id, false);
        push_str(&mut b, "version", &self.version, true);
        push_tasks(&mut b, "tasks", &self.tasks, true);
        push_u32(&mut b, "context_length", self.context_length, true);
        if let Some(m) = self.max_output_tokens {
            push_u32(&mut b, "max_output_tokens", m, true);
        }
        push_u32(&mut b, "vocab_size", self.vocab_size, true);
        push_u32(&mut b, "embed_dim", self.embed_dim, true);
        push_u32_arr(&mut b, "embed_matryoshka_dims", &self.embed_matryoshka_dims, true);
        push_chat_template(&mut b, "chat_template", &self.chat_template, true);
        push_tokenizer(&mut b, "tokenizer", &self.tokenizer, true);
        push_str(&mut b, "artifact_format", &self.artifact_format, true);
        if let Some(rr) = &self.runtime_requirement {
            push_str(&mut b, "runtime_requirement", rr, true);
        }
        if let Some(l) = &self.license {
            push_str(&mut b, "license", l, true);
        }
        if let Some(d) = &self.description {
            push_str(&mut b, "description", d, true);
        }
        b.push('}');
        b.into_bytes()
    }

    /// SHA256 hex of the canonical byte string.
    pub fn canonical_digest_hex(&self) -> String {
        use sha2::{Digest, Sha256};
        let bytes = self.canonical_bytes();
        let out = Sha256::new().chain_update(&bytes).finalize();
        let mut s = String::with_capacity(64);
        for b in out {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }

    /// True if the model advertises this task.
    pub fn supports_task(&self, task: LlmTask) -> bool {
        self.tasks.contains(&task)
    }
}

fn push_key(b: &mut String, key: &str, comma: bool) {
    if comma {
        b.push(',');
    }
    b.push('"');
    b.push_str(key);
    b.push_str("\":");
}

fn escape_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let n = c as u32;
                if n > 0xffff {
                    let n = n - 0x10000;
                    let hi = 0xd800 + (n >> 10);
                    let lo = 0xdc00 + (n & 0x3ff);
                    out.push_str(&format!("\\u{:04x}\\u{:04x}", hi, lo));
                } else {
                    out.push_str(&format!("\\u{:04x}", n));
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn push_str(b: &mut String, key: &str, val: &str, comma: bool) {
    push_key(b, key, comma);
    b.push('"');
    b.push_str(&escape_ascii(val));
    b.push('"');
}

fn push_u32(b: &mut String, key: &str, val: u32, comma: bool) {
    push_key(b, key, comma);
    b.push_str(&val.to_string());
}

fn push_u32_arr(b: &mut String, key: &str, arr: &[u32], comma: bool) {
    push_key(b, key, comma);
    b.push('[');
    for (i, v) in arr.iter().enumerate() {
        if i > 0 {
            b.push(',');
        }
        b.push_str(&v.to_string());
    }
    b.push(']');
}

fn push_tasks(b: &mut String, key: &str, arr: &[LlmTask], comma: bool) {
    push_key(b, key, comma);
    b.push('[');
    for (i, t) in arr.iter().enumerate() {
        if i > 0 {
            b.push(',');
        }
        b.push('"');
        b.push_str(t.as_str());
        b.push('"');
    }
    b.push(']');
}

fn push_chat_template(b: &mut String, key: &str, tpl: &ChatTemplateRef, comma: bool) {
    push_key(b, key, comma);
    b.push_str("{\"kind\":\"");
    b.push_str(tpl.kind_label());
    b.push('"');
    match tpl {
        ChatTemplateRef::Blessed { name } => {
            b.push_str(",\"name\":\"");
            b.push_str(&escape_ascii(name));
            b.push('"');
        }
        ChatTemplateRef::InlineJinja { source } => {
            b.push_str(",\"source\":\"");
            b.push_str(&escape_ascii(source));
            b.push('"');
        }
        ChatTemplateRef::GgufEmbedded { key: k } => {
            b.push_str(",\"key\":\"");
            b.push_str(&escape_ascii(k));
            b.push('"');
        }
        ChatTemplateRef::None => {}
    }
    b.push('}');
}

fn push_tokenizer(b: &mut String, key: &str, t: &TokenizerRef, comma: bool) {
    push_key(b, key, comma);
    b.push_str("{\"source\":\"");
    b.push_str(&escape_ascii(&t.source));
    b.push_str("\",\"dialect\":\"");
    b.push_str(&escape_ascii(&t.dialect));
    b.push_str("\"}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> LlmModelManifest {
        LlmModelManifest {
            id: "tg:model/tegmentum/llama3-8b@sha256:abc".into(),
            version: "1.0.0".into(),
            tasks: vec![LlmTask::Chat, LlmTask::Complete],
            context_length: 8192,
            max_output_tokens: Some(4096),
            vocab_size: 128000,
            embed_dim: 0,
            embed_matryoshka_dims: vec![],
            chat_template: ChatTemplateRef::Blessed {
                name: "llama-3".into(),
            },
            tokenizer: TokenizerRef {
                source: "tg:tokenizer/llama-3@sha256:def".into(),
                dialect: "hf-tokenizers".into(),
            },
            artifact_format: "gguf".into(),
            runtime_requirement: Some("cognition:ggml".into()),
            license: Some("llama-3-community".into()),
            description: None,
        }
    }

    #[test]
    fn canonical_bytes_are_deterministic() {
        let a = sample().canonical_bytes();
        let b = sample().canonical_bytes();
        assert_eq!(a, b);
        assert!(a.starts_with(b"{"));
        assert!(a.ends_with(b"}"));
    }

    #[test]
    fn canonical_omits_none_fields() {
        let mut m = sample();
        m.description = None;
        let bytes = m.canonical_bytes();
        let s = std::str::from_utf8(&bytes).unwrap();
        assert!(!s.contains("description"));
    }

    #[test]
    fn canonical_digest_stable_len() {
        let m = sample();
        let d = m.canonical_digest_hex();
        assert_eq!(d.len(), 64);
        assert!(d.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn task_change_flips_digest() {
        let mut a = sample();
        let mut b = sample();
        a.tasks = vec![LlmTask::Chat];
        b.tasks = vec![LlmTask::Chat, LlmTask::Embed];
        assert_ne!(a.canonical_digest_hex(), b.canonical_digest_hex());
    }

    #[test]
    fn supports_task_reports_declared() {
        let m = sample();
        assert!(m.supports_task(LlmTask::Chat));
        assert!(m.supports_task(LlmTask::Complete));
        assert!(!m.supports_task(LlmTask::Embed));
    }

    #[test]
    fn ascii_escape_preserves_json_safe_chars() {
        let mut m = sample();
        m.description = Some("hello\n\"world\"".into());
        let bytes = m.canonical_bytes();
        let s = std::str::from_utf8(&bytes).unwrap();
        assert!(s.contains("hello\\n\\\"world\\\""));
    }

    #[test]
    fn ascii_escape_hex_non_ascii() {
        let mut m = sample();
        m.description = Some("caf\u{00e9}".into());
        let bytes = m.canonical_bytes();
        let s = std::str::from_utf8(&bytes).unwrap();
        // 'é' = U+00E9 rendered as literal é in canonical bytes.
        assert!(s.contains("\\u00e9"), "expected \\u00e9 in {s}");
    }

    #[test]
    fn chat_template_variants_carry_kind_label() {
        let mut m = sample();
        m.chat_template = ChatTemplateRef::None;
        assert!(std::str::from_utf8(&m.canonical_bytes())
            .unwrap()
            .contains("\"kind\":\"none\""));
        m.chat_template = ChatTemplateRef::InlineJinja {
            source: "{{}}".into(),
        };
        assert!(std::str::from_utf8(&m.canonical_bytes())
            .unwrap()
            .contains("\"kind\":\"inline-jinja\""));
    }

    #[test]
    fn json_serde_roundtrip() {
        let m = sample();
        let s = serde_json::to_string(&m).unwrap();
        let back: LlmModelManifest = serde_json::from_str(&s).unwrap();
        assert_eq!(back, m);
    }
}
