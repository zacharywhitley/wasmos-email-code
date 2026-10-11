//! §9-Phase-9 LoRA adapters — attach a low-rank delta to a
//! loaded model.
//!
//! # SPI shape
//!
//! `LoraAdapter` is a small opaque record carrying the adapter
//! bytes + a scale factor. Engines that support LoRA hook it
//! in via [`EngineModel::apply_lora`](crate::EngineModel) /
//! `remove_lora`. The default trait impls return
//! `UnsupportedTask` so engines without LoRA support inherit
//! rejection.
//!
//! # What this module owns
//!
//! - [`LoraAdapter`] — the wire type: bytes + scale + optional
//!   TRI for provenance.
//! - [`LoraHandle`] — opaque handle the engine returns so a
//!   caller can remove the adapter later without ambiguity
//!   over which adapter is which.
//! - [`LoraStackPolicy`] — describes how multiple attached
//!   adapters compose (additive, or last-wins). Engines that
//!   only support single-adapter attachment declare
//!   [`LoraStackPolicy::SingleOnly`].
//!
//! # What this module does NOT do
//!
//! - Actual application (that's per-engine — llama.cpp uses
//!   `llama_adapter_lora_init` + `_apply` on a context).
//! - LoRA-file parsing (safetensors, PEFT format). Callers
//!   hand pre-loaded bytes; a follow-on `cognition-lora`
//!   crate can add format parsing.

use serde::{Deserialize, Serialize};

/// A LoRA adapter — parameter delta + scale + optional TRI.
///
/// `bytes` are the raw on-disk adapter (safetensors / GGUF-
/// LoRA); the engine interprets them per its own loader.
#[derive(Clone, Debug, PartialEq)]
pub struct LoraAdapter {
    /// Adapter bytes in whatever format the engine consumes.
    pub bytes: Vec<u8>,
    /// Scale factor applied when composing with base weights.
    /// 1.0 = full-strength; <1.0 = attenuated; >1.0 =
    /// amplified. Engines may reject non-positive scales.
    pub scale: f32,
    /// Optional TRI naming this adapter for provenance /
    /// telemetry. Empty when the adapter was constructed from
    /// raw bytes without a resolver round-trip.
    pub tri: String,
}

impl LoraAdapter {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            scale: 1.0,
            tri: String::new(),
        }
    }

    pub fn with_scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    pub fn with_tri(mut self, tri: impl Into<String>) -> Self {
        self.tri = tri.into();
        self
    }
}

/// Opaque handle to an attached adapter. The engine returns
/// this from `apply_lora`; the caller passes it back to
/// `remove_lora` to detach.
///
/// Represented as `u64` so it round-trips through any wire
/// format without ambiguity. Engines that need richer state
/// carry it in a side-table keyed by this id.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct LoraHandle(pub u64);

/// How multiple attached adapters compose.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LoraStackPolicy {
    /// Engine only supports one adapter at a time. Attaching
    /// a second surfaces [`crate::EngineError::UnsupportedTask`].
    SingleOnly,
    /// Multiple adapters compose additively — each attached
    /// adapter's delta is summed into the base weights.
    Additive,
    /// Multiple adapters compose in attach order; the last
    /// attached wins on overlap.
    LastWins,
}

impl Default for LoraStackPolicy {
    /// SingleOnly — the safe default; engines with richer
    /// support override.
    fn default() -> Self {
        Self::SingleOnly
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_sets_scale_and_tri() {
        let a = LoraAdapter::new(vec![1, 2, 3])
            .with_scale(0.75)
            .with_tri("tg:lora/x/y@sha256:0");
        assert_eq!(a.scale, 0.75);
        assert_eq!(a.tri, "tg:lora/x/y@sha256:0");
        assert_eq!(a.bytes, vec![1, 2, 3]);
    }

    #[test]
    fn default_scale_is_full_strength() {
        let a = LoraAdapter::new(Vec::new());
        assert_eq!(a.scale, 1.0);
    }

    #[test]
    fn stack_policy_default_is_single_only() {
        assert_eq!(LoraStackPolicy::default(), LoraStackPolicy::SingleOnly);
    }

    #[test]
    fn lora_handle_roundtrips_through_json() {
        let h = LoraHandle(42);
        let s = serde_json::to_string(&h).unwrap();
        let back: LoraHandle = serde_json::from_str(&s).unwrap();
        assert_eq!(h, back);
    }
}
