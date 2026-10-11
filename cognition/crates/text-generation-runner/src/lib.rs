//! Compose + host the text-generation LLM stack.
//!
//! * **Compose** — [`compose_llm_stack`] wires the adapter +
//!   any llm-engine satisfier into a single sealed component
//!   via [`wasmos_compose::compose`].
//! * **Host** — the [`host`] module wraps that composed guest
//!   in a wasmos-runtime + wasmtime host state so callers can
//!   invoke `tegmentum:ai/text-generation.generate` natively.
//!
//! The framework's architectural choice for composition is
//! `wasmos-compose`, sibling to what
//! `cognition-t5-runner::compose::compose_t5_stack` does for
//! the T5 stack — and the host layer runs everything through
//! `wasmos_runtime` (wasmtime is a wasmos backend detail).

pub mod host;

use anyhow::{anyhow, Result};
use sha2::{Digest, Sha256};
use wasmos_compose::{
    compose, BlobProvider, ComponentSpec, DeterminismMode, ImportBinding, LinkageMode,
    PlanV1, Policy, ResourceLimits,
};

/// Compose the text-generation-llm-adapter (consumer) with the
/// caller-supplied llm-engine satisfier bytes.
///
/// * `adapter_wasm` — bytes of `text-generation-llm-adapter.wasm`
///   (exports `tegmentum:ai/text-generation`, imports
///   `tegmentum:cognition-llm-engine/llm-engine@0.1.0` +
///   `.../types@0.1.0`).
/// * `satisfier_wasm` — bytes of any llm-engine satisfier —
///   `mock-llm-runtime-component.wasm` today, or later a real
///   backend (`llama-cpp-llm-runtime-component.wasm`, etc.).
///
/// Returns the composed component bytes whose remaining
/// imports are only wasi:*.
pub fn compose_llm_stack(adapter_wasm: &[u8], satisfier_wasm: &[u8]) -> Result<Vec<u8>> {
    let adapter_digest = sha256(adapter_wasm);
    let satisfier_digest = sha256(satisfier_wasm);

    // Component ids — opaque to the plan schema; picked to
    // read cleanly in a wac-graph dump.
    let adapter_id = "text-generation-llm-adapter".to_string();
    let satisfier_id = "llm-engine-satisfier".to_string();

    let plan = PlanV1 {
        version: PlanV1::VERSION.to_string(),
        // The adapter is the root (its `tegmentum:ai/text-
        // generation` export is the composed component's
        // surface).
        root: adapter_id.clone(),
        components: vec![
            ComponentSpec {
                id: adapter_id.clone(),
                digest: adapter_digest.clone(),
                source: None,
            },
            ComponentSpec {
                id: satisfier_id.clone(),
                digest: satisfier_digest.clone(),
                source: None,
            },
        ],
        bindings: vec![
            ImportBinding {
                consumer_id: None, // root = adapter
                import_name: "tegmentum:cognition-llm-engine/llm-engine@0.1.0".to_string(),
                provider_id: satisfier_id.clone(),
                export_name: "tegmentum:cognition-llm-engine/llm-engine@0.1.0".to_string(),
                rename: None,
            },
            ImportBinding {
                consumer_id: None,
                import_name: "tegmentum:cognition-llm-engine/types@0.1.0".to_string(),
                provider_id: satisfier_id.clone(),
                export_name: "tegmentum:cognition-llm-engine/types@0.1.0".to_string(),
                rename: None,
            },
        ],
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
        first_digest: adapter_digest,
        first_bytes: adapter_wasm.to_vec(),
        second_digest: satisfier_digest,
        second_bytes: satisfier_wasm.to_vec(),
    };

    let result = compose(&plan, &blobs)
        .map_err(|e| anyhow!("wasmos_compose::compose: {e:?}"))?;
    Ok(result.bytes)
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().to_vec()
}

/// Serves the two composition inputs by their pre-computed
/// digests.  Same trivial-provider pattern the T5 runner
/// uses; kept private.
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
