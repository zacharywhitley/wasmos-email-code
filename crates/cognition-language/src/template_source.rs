//! §17 chat-template SOURCE — descriptor for where a template
//! came from, kept separate from the render-side `ChatTemplate`
//! trait so the resolver can decide provenance without needing
//! a working Jinja engine.
//!
//! # Precedence (§17)
//!
//! When multiple sources are available for the same chat, the
//! highest-priority one wins:
//!
//! 1. `Explicit` — a caller-supplied template ref (e.g. CLI
//!    `--template chatml`).  Overrides everything.
//! 2. `VerifiedMetadata` — a template carried by a
//!    cognition-blessed model manifest whose signature has been
//!    verified.  Trusted; picked over unverified sources.
//! 3. `ArtifactMetadata` — a template extracted from the model
//!    artifact itself (GGUF `tokenizer.chat_template` or HF
//!    `tokenizer_config.json`'s `chat_template`).  Trusted
//!    only insofar as the artifact digest was verified —
//!    signatures on the metadata specifically are not required.
//! 4. `EngineFallback` — a hardcoded default the engine ships
//!    (ChatML / Plain / …) when no other source produced a
//!    template.
//!
//! [`resolve_template_source`] walks a caller-supplied list of
//! `TemplateSource`s and returns the highest-priority one.  A
//! caller with only `EngineFallback` (no manifest, no
//! artifact metadata) gets the fallback — never an error for
//! "no template found."
//!
//! # GGUF + HF extraction
//!
//! [`extract_gguf_chat_template`] parses a GGUF binary and
//! returns the raw Jinja string stored under
//! `tokenizer.chat_template` if present.  No dependency on the
//! full `gguf` crate — the parser is scoped to metadata
//! walking, no tensor decode.
//!
//! [`extract_hf_chat_template`] parses HuggingFace's
//! `tokenizer_config.json` and returns the raw Jinja under the
//! `chat_template` key.  Handles both string form (single
//! template) and array form (per-name templates — picks the
//! `"default"` entry when present, else the first).

use std::io::Read;

use serde::{Deserialize, Serialize};

/// One §17 template source with its precedence class.  The
/// enum variants carry the raw Jinja / blessed-name that
/// downstream renderers consume; the enum order is significant
/// only for equality — [`resolve_template_source`] uses the
/// [`TemplateSourceKind`] tag on each entry to rank.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TemplateSource {
    /// Caller-supplied override — highest priority.  The
    /// `name` is either a blessed short-name (`"chatml"`,
    /// `"plain"`, ...) or an inline Jinja source in
    /// [`Self::Inline`] form; explicit sources typically use
    /// [`Self::Blessed`] since the CLI flag is a name.
    Blessed {
        name: String,
    },
    /// Verified-metadata source: template came from a
    /// cognition-blessed manifest whose signature was checked.
    /// The `jinja` field carries the raw template.
    VerifiedMetadata {
        jinja: String,
    },
    /// Artifact-metadata source: template came from the model
    /// artifact itself (GGUF metadata or HF
    /// `tokenizer_config.json`).  The digest of the artifact
    /// as a whole was verified, but the metadata field
    /// specifically isn't signed.
    ArtifactMetadata {
        jinja: String,
    },
    /// Engine-fallback: the engine's hardcoded default (usually
    /// ChatML).  Lowest priority; only picked when no other
    /// source exists.
    EngineFallback {
        name: String,
    },
    /// Inline Jinja override — an application caller who knows
    /// exactly which template it wants without going through
    /// the blessed name lookup.  Ranks alongside
    /// [`Self::Blessed`] as explicit user intent.
    Inline {
        jinja: String,
    },
}

impl TemplateSource {
    /// Priority class — lower value = higher priority.
    /// Used only by [`resolve_template_source`]; callers with
    /// bespoke ranking write their own.
    pub fn priority(&self) -> u8 {
        match self {
            Self::Blessed { .. } | Self::Inline { .. } => 0,
            Self::VerifiedMetadata { .. } => 1,
            Self::ArtifactMetadata { .. } => 2,
            Self::EngineFallback { .. } => 3,
        }
    }
}

/// §17 precedence resolver — walks the candidates, returns the
/// highest-priority one (lowest [`TemplateSource::priority`]).
/// Empty input returns [`ResolveError::NoSources`].
pub fn resolve_template_source(
    candidates: &[TemplateSource],
) -> Result<&TemplateSource, ResolveError> {
    candidates
        .iter()
        .min_by_key(|c| c.priority())
        .ok_or(ResolveError::NoSources)
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("no template sources supplied — need at least an engine fallback")]
    NoSources,
}

// ── High-level template selection + rendering ───────────────

/// Result of [`select_and_render_chat_template`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedTemplate {
    /// Short label naming which selection path won —
    /// `"auto→artifact-jinja"`, `"auto→chatml"`, `"chatml"`,
    /// `"plain"`, or `"raw"`.  Purely for diagnostic display;
    /// downstream consumers key on the rendered prompt.
    pub label: String,
    /// The rendered flat prompt string ready to feed to an
    /// engine session as a single-user-message.
    pub rendered: String,
}

/// Application-layer chat-template selection + rendering — the
/// logic the `cognition-ggml-adapter` chat example wraps around
/// [`resolve_template_source`] + the blessed [`crate::ChatMlTemplate`]
/// and [`crate::PlainTemplate`] renderers.  Extracted so
/// integration tests can exercise every path without needing a
/// real GGUF-backed model.
///
/// Selection modes:
///
/// - `"auto"` — run the §17 precedence chain over
///   `artifact_jinja` (present when the artifact ships a Jinja
///   template) + a `ChatML` engine fallback.  An
///   `ArtifactMetadata` winner delegates rendering to
///   `apply_jinja` (the caller's Jinja engine — typically the
///   engine-model's `apply_chat_template` method); an
///   `EngineFallback` winner uses [`crate::ChatMlTemplate`] or
///   [`crate::PlainTemplate`] locally.
/// - `"chatml"` — force [`crate::ChatMlTemplate`].
/// - `"plain"` — force [`crate::PlainTemplate`].
/// - `"raw"` — pass through `raw_prompt` unmodified (base
///   non-instruct models).
///
/// Any other `template_arg` value returns an
/// `unknown template` error.
///
/// The `apply_jinja` closure is only invoked when the resolved
/// winner is `TemplateSource::ArtifactMetadata`; in every other
/// mode it stays dormant.  A test that never expects to hit
/// the Jinja path can pass `|_, _, _| unreachable!()`.
pub fn select_and_render_chat_template<F>(
    template_arg: &str,
    messages: &[cognition_llm::Message],
    raw_prompt: &str,
    artifact_jinja: Option<&str>,
    apply_jinja: F,
) -> Result<SelectedTemplate, String>
where
    F: FnOnce(&str, &[cognition_llm::Message], bool) -> Result<String, String>,
{
    use crate::{ChatMlTemplate, ChatTemplate, PlainTemplate};

    match template_arg {
        "auto" => {
            // §17 precedence chain: artifact-metadata (from
            // GGUF) → engine-fallback (chatml).  A caller
            // extending the chain can prepend Blessed /
            // VerifiedMetadata / Inline entries.
            let mut candidates: Vec<TemplateSource> = Vec::new();
            if let Some(jinja) = artifact_jinja {
                candidates.push(TemplateSource::ArtifactMetadata {
                    jinja: jinja.to_string(),
                });
            }
            candidates.push(TemplateSource::EngineFallback {
                name: "chatml".to_string(),
            });
            let winner = resolve_template_source(&candidates)
                .map_err(|e| format!("resolve template: {e}"))?;
            match winner {
                TemplateSource::ArtifactMetadata { jinja } => {
                    let rendered = apply_jinja(jinja, messages, true)
                        .map_err(|e| format!("apply_chat_template (jinja): {e}"))?;
                    Ok(SelectedTemplate {
                        label: "auto→artifact-jinja".to_string(),
                        rendered,
                    })
                }
                TemplateSource::EngineFallback { name } => {
                    let rendered = if name == "plain" {
                        PlainTemplate::new()
                            .render(messages, true)
                            .map_err(|e| format!("plain render: {e}"))?
                    } else {
                        ChatMlTemplate::new()
                            .render(messages, true)
                            .map_err(|e| format!("chatml render: {e}"))?
                    };
                    Ok(SelectedTemplate {
                        label: format!("auto→{name}"),
                        rendered,
                    })
                }
                other => {
                    // Blessed / VerifiedMetadata / Inline —
                    // this function doesn't prepend them, so
                    // hitting this arm means a future extension
                    // added candidate types without teaching us
                    // to handle them.
                    Err(format!("auto path produced unexpected winner: {other:?}"))
                }
            }
        }
        "chatml" => Ok(SelectedTemplate {
            label: "chatml".to_string(),
            rendered: ChatMlTemplate::new()
                .render(messages, true)
                .map_err(|e| format!("chatml render: {e}"))?,
        }),
        "plain" => Ok(SelectedTemplate {
            label: "plain".to_string(),
            rendered: PlainTemplate::new()
                .render(messages, true)
                .map_err(|e| format!("plain render: {e}"))?,
        }),
        "raw" => Ok(SelectedTemplate {
            label: "raw".to_string(),
            rendered: raw_prompt.to_string(),
        }),
        other => Err(format!("unknown --template value: {other}")),
    }
}

// ── GGUF metadata extraction ────────────────────────────────

/// Extract the `tokenizer.chat_template` string from a GGUF
/// binary's metadata block.  Walks the header + metadata
/// key/value pairs without decoding any tensors, so it stays
/// cheap for large models.
///
/// Returns `Ok(Some(jinja))` when the key is present as a
/// string, `Ok(None)` when the file is a valid GGUF but the
/// key is absent, and `Err(_)` when the file isn't a GGUF or
/// the header is malformed.
///
/// GGUF format reference:
/// - magic:  4 bytes = "GGUF"
/// - version: u32
/// - tensor_count: u64
/// - metadata_kv_count: u64
/// - metadata_kv entries: repeated {key_len:u64, key:bytes,
///   value_type:u32, value:...}
///
/// Value types this parser recognizes:
///   4 = UINT32, 5 = INT32, 8 = STRING, 9 = ARRAY, ...
/// We only need STRING for `chat_template`; other types are
/// SKIPPED for that key.  Non-string chat_template values
/// return `Ok(None)` — the caller falls back.
pub fn extract_gguf_chat_template(bytes: &[u8]) -> Result<Option<String>, GgufError> {
    let mut cursor = std::io::Cursor::new(bytes);
    let mut magic = [0u8; 4];
    cursor.read_exact(&mut magic).map_err(|_| GgufError::TooShort)?;
    if &magic != b"GGUF" {
        return Err(GgufError::BadMagic);
    }
    let _version = read_u32(&mut cursor)?;
    let _tensor_count = read_u64(&mut cursor)?;
    let kv_count = read_u64(&mut cursor)?;

    for _ in 0..kv_count {
        let key = read_gguf_string(&mut cursor)?;
        let value_type = read_u32(&mut cursor)?;
        if key == "tokenizer.chat_template" && value_type == GGUF_TYPE_STRING {
            return Ok(Some(read_gguf_string(&mut cursor)?));
        }
        skip_gguf_value(&mut cursor, value_type)?;
    }
    Ok(None)
}

/// GGUF metadata value type constants — spec-canonical.  Only
/// the ones this parser needs to skip cleanly are declared;
/// unknown discriminants fail via `GgufError::UnknownValueType`.
const GGUF_TYPE_UINT8: u32 = 0;
const GGUF_TYPE_INT8: u32 = 1;
const GGUF_TYPE_UINT16: u32 = 2;
const GGUF_TYPE_INT16: u32 = 3;
const GGUF_TYPE_UINT32: u32 = 4;
const GGUF_TYPE_INT32: u32 = 5;
const GGUF_TYPE_FLOAT32: u32 = 6;
const GGUF_TYPE_BOOL: u32 = 7;
const GGUF_TYPE_STRING: u32 = 8;
const GGUF_TYPE_ARRAY: u32 = 9;
const GGUF_TYPE_UINT64: u32 = 10;
const GGUF_TYPE_INT64: u32 = 11;
const GGUF_TYPE_FLOAT64: u32 = 12;

fn read_u32(c: &mut std::io::Cursor<&[u8]>) -> Result<u32, GgufError> {
    let mut b = [0u8; 4];
    c.read_exact(&mut b).map_err(|_| GgufError::Truncated)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(c: &mut std::io::Cursor<&[u8]>) -> Result<u64, GgufError> {
    let mut b = [0u8; 8];
    c.read_exact(&mut b).map_err(|_| GgufError::Truncated)?;
    Ok(u64::from_le_bytes(b))
}

fn read_gguf_string(c: &mut std::io::Cursor<&[u8]>) -> Result<String, GgufError> {
    let len = read_u64(c)? as usize;
    let mut buf = vec![0u8; len];
    c.read_exact(&mut buf).map_err(|_| GgufError::Truncated)?;
    String::from_utf8(buf).map_err(|_| GgufError::InvalidUtf8)
}

fn skip_gguf_value(
    c: &mut std::io::Cursor<&[u8]>,
    value_type: u32,
) -> Result<(), GgufError> {
    match value_type {
        GGUF_TYPE_UINT8 | GGUF_TYPE_INT8 | GGUF_TYPE_BOOL => advance(c, 1)?,
        GGUF_TYPE_UINT16 | GGUF_TYPE_INT16 => advance(c, 2)?,
        GGUF_TYPE_UINT32 | GGUF_TYPE_INT32 | GGUF_TYPE_FLOAT32 => advance(c, 4)?,
        GGUF_TYPE_UINT64 | GGUF_TYPE_INT64 | GGUF_TYPE_FLOAT64 => advance(c, 8)?,
        GGUF_TYPE_STRING => {
            let _ = read_gguf_string(c)?;
        }
        GGUF_TYPE_ARRAY => {
            let elem_type = read_u32(c)?;
            let count = read_u64(c)?;
            for _ in 0..count {
                skip_gguf_value(c, elem_type)?;
            }
        }
        other => return Err(GgufError::UnknownValueType(other)),
    }
    Ok(())
}

fn advance(c: &mut std::io::Cursor<&[u8]>, n: usize) -> Result<(), GgufError> {
    let mut buf = vec![0u8; n];
    c.read_exact(&mut buf).map_err(|_| GgufError::Truncated)?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GgufError {
    #[error("input too short to be a GGUF file")]
    TooShort,
    #[error("magic bytes are not 'GGUF' — not a GGUF file")]
    BadMagic,
    #[error("GGUF metadata truncated mid-record")]
    Truncated,
    #[error("GGUF string field is not valid UTF-8")]
    InvalidUtf8,
    #[error("unknown GGUF metadata value type {0} — parser out of date")]
    UnknownValueType(u32),
}

// ── HuggingFace tokenizer_config.json extraction ────────────

/// Extract `chat_template` from a HuggingFace
/// `tokenizer_config.json`.  Handles both shapes:
///
/// - String form: `"chat_template": "{% for message in messages %}..."` —
///   returned verbatim.
/// - Array form: `"chat_template": [{"name": "default", "template": "..."},
///   {"name": "tool_use", "template": "..."}]` — returns the `default`
///   entry when present, else the first entry.
///
/// Missing / non-string / malformed entries return `Ok(None)`;
/// invalid JSON returns `Err(HfError::InvalidJson)`.
pub fn extract_hf_chat_template(config_json: &str) -> Result<Option<String>, HfError> {
    let value: serde_json::Value = serde_json::from_str(config_json)
        .map_err(|e| HfError::InvalidJson(e.to_string()))?;
    let tpl = match value.get("chat_template") {
        Some(v) => v,
        None => return Ok(None),
    };
    match tpl {
        serde_json::Value::String(s) => Ok(Some(s.clone())),
        serde_json::Value::Array(arr) => {
            // Prefer the "default" entry; fall back to the first.
            for entry in arr {
                if entry.get("name").and_then(|v| v.as_str()) == Some("default") {
                    if let Some(t) = entry.get("template").and_then(|v| v.as_str()) {
                        return Ok(Some(t.to_string()));
                    }
                }
            }
            if let Some(first) = arr.first() {
                if let Some(t) = first.get("template").and_then(|v| v.as_str()) {
                    return Ok(Some(t.to_string()));
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HfError {
    #[error("tokenizer_config.json is not valid JSON: {0}")]
    InvalidJson(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Precedence resolver ────────────────────────────────

    #[test]
    fn resolve_prefers_blessed_over_verified() {
        let candidates = vec![
            TemplateSource::EngineFallback { name: "chatml".into() },
            TemplateSource::ArtifactMetadata { jinja: "{{ msg }}".into() },
            TemplateSource::VerifiedMetadata { jinja: "verified".into() },
            TemplateSource::Blessed { name: "llama-3".into() },
        ];
        let pick = resolve_template_source(&candidates).unwrap();
        assert!(matches!(pick, TemplateSource::Blessed { name } if name == "llama-3"));
    }

    #[test]
    fn resolve_falls_through_to_fallback_when_only_source() {
        let candidates = vec![TemplateSource::EngineFallback { name: "chatml".into() }];
        let pick = resolve_template_source(&candidates).unwrap();
        assert!(matches!(pick, TemplateSource::EngineFallback { .. }));
    }

    #[test]
    fn resolve_orders_full_chain() {
        let cases = [
            (
                vec![TemplateSource::ArtifactMetadata { jinja: "a".into() }],
                "a",
                "artifact",
            ),
            (
                vec![
                    TemplateSource::EngineFallback { name: "chatml".into() },
                    TemplateSource::ArtifactMetadata { jinja: "a".into() },
                ],
                "a",
                "artifact-over-fallback",
            ),
            (
                vec![
                    TemplateSource::ArtifactMetadata { jinja: "a".into() },
                    TemplateSource::VerifiedMetadata { jinja: "v".into() },
                ],
                "v",
                "verified-over-artifact",
            ),
            (
                vec![
                    TemplateSource::VerifiedMetadata { jinja: "v".into() },
                    TemplateSource::Inline { jinja: "i".into() },
                ],
                "i",
                "inline-over-verified",
            ),
        ];
        for (candidates, expected_payload, label) in cases {
            let pick = resolve_template_source(&candidates).unwrap();
            let payload = match pick {
                TemplateSource::ArtifactMetadata { jinja } => jinja,
                TemplateSource::VerifiedMetadata { jinja } => jinja,
                TemplateSource::Inline { jinja } => jinja,
                TemplateSource::EngineFallback { name } => name,
                TemplateSource::Blessed { name } => name,
            };
            assert_eq!(payload, expected_payload, "case: {label}");
        }
    }

    #[test]
    fn resolve_empty_errors() {
        assert_eq!(
            resolve_template_source(&[]).unwrap_err(),
            ResolveError::NoSources
        );
    }

    // ── GGUF metadata extraction ────────────────────────────

    /// Build a synthetic GGUF blob with a single string
    /// metadata key.  Enough to exercise the parser without a
    /// real model artifact.
    fn synth_gguf(key: &str, value: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes()); // version
        out.extend_from_slice(&0u64.to_le_bytes()); // tensor_count
        out.extend_from_slice(&1u64.to_le_bytes()); // kv_count
        out.extend_from_slice(&(key.len() as u64).to_le_bytes());
        out.extend_from_slice(key.as_bytes());
        out.extend_from_slice(&GGUF_TYPE_STRING.to_le_bytes());
        out.extend_from_slice(&(value.len() as u64).to_le_bytes());
        out.extend_from_slice(value.as_bytes());
        out
    }

    #[test]
    fn gguf_extract_returns_template_when_present() {
        let blob = synth_gguf(
            "tokenizer.chat_template",
            "{% for m in messages %}{{ m.role }}: {{ m.content }}{% endfor %}",
        );
        let tpl = extract_gguf_chat_template(&blob).unwrap();
        assert!(tpl.is_some());
        let jinja = tpl.unwrap();
        assert!(jinja.contains("for m in messages"));
    }

    #[test]
    fn gguf_extract_returns_none_when_absent() {
        let blob = synth_gguf("some.other.key", "value");
        assert_eq!(extract_gguf_chat_template(&blob).unwrap(), None);
    }

    #[test]
    fn gguf_extract_rejects_non_gguf() {
        let blob = b"NOT A GGUF\0\0\0\0\0";
        assert_eq!(
            extract_gguf_chat_template(blob),
            Err(GgufError::BadMagic)
        );
    }

    #[test]
    fn gguf_extract_rejects_truncated() {
        let blob = b"GGUF\x03";
        assert_eq!(
            extract_gguf_chat_template(blob),
            Err(GgufError::Truncated)
        );
    }

    #[test]
    fn gguf_extract_skips_intervening_kv() {
        // Build a blob with an int32 KV BEFORE the chat_template
        // string so the parser exercises skip_gguf_value.
        let key1 = "some.count";
        let key2 = "tokenizer.chat_template";
        let tpl = "{{ messages[0].content }}";
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes()); // tensors
        out.extend_from_slice(&2u64.to_le_bytes()); // kv_count = 2
        // KV #1: int32
        out.extend_from_slice(&(key1.len() as u64).to_le_bytes());
        out.extend_from_slice(key1.as_bytes());
        out.extend_from_slice(&GGUF_TYPE_INT32.to_le_bytes());
        out.extend_from_slice(&(42i32).to_le_bytes());
        // KV #2: chat_template string
        out.extend_from_slice(&(key2.len() as u64).to_le_bytes());
        out.extend_from_slice(key2.as_bytes());
        out.extend_from_slice(&GGUF_TYPE_STRING.to_le_bytes());
        out.extend_from_slice(&(tpl.len() as u64).to_le_bytes());
        out.extend_from_slice(tpl.as_bytes());
        let got = extract_gguf_chat_template(&out).unwrap();
        assert_eq!(got.as_deref(), Some(tpl));
    }

    // ── HF tokenizer_config.json extraction ────────────────

    #[test]
    fn hf_extract_string_form() {
        let cfg = r#"{
            "chat_template": "{% for m in messages %}...{% endfor %}",
            "model_max_length": 4096
        }"#;
        let tpl = extract_hf_chat_template(cfg).unwrap();
        assert!(tpl.unwrap().contains("for m in messages"));
    }

    #[test]
    fn hf_extract_array_form_picks_default() {
        let cfg = r#"{
            "chat_template": [
                {"name": "tool_use", "template": "TOOL"},
                {"name": "default", "template": "DEFAULT"},
                {"name": "rag", "template": "RAG"}
            ]
        }"#;
        let tpl = extract_hf_chat_template(cfg).unwrap();
        assert_eq!(tpl.as_deref(), Some("DEFAULT"));
    }

    #[test]
    fn hf_extract_array_form_falls_back_to_first() {
        let cfg = r#"{
            "chat_template": [
                {"name": "tool_use", "template": "TOOL"},
                {"name": "rag", "template": "RAG"}
            ]
        }"#;
        let tpl = extract_hf_chat_template(cfg).unwrap();
        // No "default" — pick the first.
        assert_eq!(tpl.as_deref(), Some("TOOL"));
    }

    #[test]
    fn hf_extract_missing_returns_none() {
        let cfg = r#"{"model_max_length": 4096}"#;
        assert_eq!(extract_hf_chat_template(cfg).unwrap(), None);
    }

    #[test]
    fn hf_extract_invalid_json_errors() {
        let cfg = "not json";
        assert!(matches!(
            extract_hf_chat_template(cfg),
            Err(HfError::InvalidJson(_))
        ));
    }

    #[test]
    fn hf_extract_non_string_non_array_returns_none() {
        let cfg = r#"{"chat_template": 42}"#;
        assert_eq!(extract_hf_chat_template(cfg).unwrap(), None);
    }
}
