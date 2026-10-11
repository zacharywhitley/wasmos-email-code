//! Compose `cognition-t5-component-ort` +
//! `stringcheese-tokenizer-component-t5` into a single
//! `text-generation.t5.composed.wasm` via
//! [`wasmos_compose::compose`].
//!
//! # Result
//!
//! The composed wasm has ONE remaining `tegmentum:tokenizer`
//! import satisfied internally by the plugged-in stringcheese
//! pack. Its outer world only imports `wasi:*` +
//! `host:onnx-runtime@0.1.0` — a wasmtime consumer wires those
//! two satisfiers + instantiates + calls the same
//! `tegmentum:ai/text-generation.generate` export.
//!
//! # Why programmatic
//!
//! `wac plug` would work too, but cognition's architectural
//! choice (per user direction) is wasmos-compose for the
//! composition path. Same semantics, in-process invocation,
//! stable Rust API. Matches the shipped `cognitionc
//! submit-plan` subcommand's story.

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use sha2::{Digest, Sha256};
use wasmos_compose::{
    compose, BlobProvider, ComponentId, ComponentSpec, DeterminismMode,
    ImportBinding, LinkageMode, PlanV1, Policy, ResourceLimits,
};

/// Compose the two-component T5 stack. Returns the composed
/// wasm bytes ready to write to `dist/text-generation.t5.composed.wasm`.
///
/// * `t5_ort_wasm` — bytes of `cognition-t5-component-ort.wasm`
///   (imports tegmentum:tokenizer).
/// * `tokenizer_wasm` — bytes of `stringcheese-tokenizer-
///   component-t5.wasm` (exports tegmentum:tokenizer).
pub fn compose_t5_stack(
    t5_ort_wasm: &[u8],
    tokenizer_wasm: &[u8],
) -> Result<Vec<u8>> {
    let t5_digest = sha256(t5_ort_wasm);
    let tok_digest = sha256(tokenizer_wasm);

    // Component ids used to reference the two blobs inside
    // the plan. Ids are opaque to the plan schema — pick
    // human-readable slugs so a wac-graph dump reads cleanly.
    let t5_id: ComponentId = "t5-ort".to_string();
    let tok_id: ComponentId = "tokenizer".to_string();

    let plan = PlanV1 {
        version: PlanV1::VERSION.to_string(),
        root: t5_id.clone(),
        components: vec![
            ComponentSpec {
                id: t5_id.clone(),
                digest: t5_digest.clone(),
                source: None,
            },
            ComponentSpec {
                id: tok_id.clone(),
                digest: tok_digest.clone(),
                source: None,
            },
        ],
        bindings: vec![ImportBinding {
            // consumer = t5-ort (the plan root)
            consumer_id: None,
            // The interface name t5-ort imports.
            import_name: "tegmentum:tokenizer/tokenizer@0.1.0".to_string(),
            // Provider = the stringcheese pack.
            provider_id: tok_id.clone(),
            // Interface name the provider exports (same shape).
            export_name: "tegmentum:tokenizer/tokenizer@0.1.0".to_string(),
            rename: None,
        }],
        secrets: Vec::new(),
        policy: Policy {
            determinism: DeterminismMode::Strict,
            capabilities: Vec::new(),
            tenant: None,
            limits: ResourceLimits::default(),
        },
        linkage: LinkageMode::Static,
        explicit_exports: Vec::new(),
    };

    let blobs = TwoBlobProvider {
        first_digest: t5_digest,
        first_bytes: t5_ort_wasm.to_vec(),
        second_digest: tok_digest,
        second_bytes: tokenizer_wasm.to_vec(),
    };

    let result = compose(&plan, &blobs)
        .map_err(|e| anyhow!("wasmos_compose::compose: {e:?}"))?;
    Ok(result.bytes)
}

/// Read two wasm files from disk + compose. Convenience.
pub fn compose_from_files(
    t5_ort_path: &Path,
    tokenizer_path: &Path,
) -> Result<Vec<u8>> {
    let t5 = std::fs::read(t5_ort_path)
        .with_context(|| format!("read {}", t5_ort_path.display()))?;
    let tok = std::fs::read(tokenizer_path)
        .with_context(|| format!("read {}", tokenizer_path.display()))?;
    compose_t5_stack(&t5, &tok)
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().to_vec()
}

/// Trivial BlobProvider serving the two composition inputs
/// by their pre-computed digests. Kept private — external
/// callers use `compose_t5_stack` directly.
struct TwoBlobProvider {
    first_digest: Vec<u8>,
    first_bytes: Vec<u8>,
    second_digest: Vec<u8>,
    second_bytes: Vec<u8>,
}

impl BlobProvider for TwoBlobProvider {
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
        if digest == self.first_digest {
            Some(self.first_bytes.clone())
        } else if digest == self.second_digest {
            Some(self.second_bytes.clone())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_blob_provider_serves_both_digests() {
        let a = b"first-bytes".to_vec();
        let b = b"second-bytes".to_vec();
        let ad = sha256(&a);
        let bd = sha256(&b);
        let p = TwoBlobProvider {
            first_digest: ad.clone(),
            first_bytes: a.clone(),
            second_digest: bd.clone(),
            second_bytes: b.clone(),
        };
        assert_eq!(p.get(&ad), Some(a));
        assert_eq!(p.get(&bd), Some(b));
        assert_eq!(p.get(b"nope"), None);
    }

    #[test]
    fn sha256_stable() {
        let a = sha256(b"hello");
        let b = sha256(b"hello");
        assert_eq!(a, b);
        assert_ne!(a, sha256(b"world"));
        assert_eq!(a.len(), 32);
    }
}
