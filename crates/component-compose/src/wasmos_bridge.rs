//! Item 4 — delegate composition to `wasmos-compose`.
//!
//! `wasmos-compose::compose(plan: &PlanV1, blobs: &dyn BlobProvider)`
//! is the authoritative composition path (F1/F2/F3 arcs — see
//! `project_wasmos_compose_f1_arc` memory + `docs/design/wasmos-compose-*`).
//! This module wraps it: take a `PlanV1` + a map from component-id to
//! bytes, call `wasmos_compose::compose`, decode the result through
//! `component-frontend` so the final `Program` lives in CSIR.
//!
//! Hard rule: no direct `wac-parser` dep in this crate.

use std::collections::HashMap;

use component_ir::Program;
use wasmos_compose::compose::{compose as compose_core, BlobProvider, CompositionResult};
use wasmos_compose::plan::{Digest, PlanV1};

#[derive(Debug, thiserror::Error)]
pub enum WasmosBridgeError {
    #[error("wasmos-compose: {0}")]
    Compose(String),
    #[error("decoding composed bytes: {0}")]
    Decode(component_frontend::DecodeError),
    #[error("blob {digest} not provided")]
    MissingBlob { digest: String },
}

/// Simple in-memory `BlobProvider` keyed by SHA-256 digest.
pub struct InMemoryBlobs {
    pub blobs: HashMap<Digest, Vec<u8>>,
}

impl InMemoryBlobs {
    pub fn new() -> Self {
        Self {
            blobs: HashMap::new(),
        }
    }
}

impl Default for InMemoryBlobs {
    fn default() -> Self {
        Self::new()
    }
}

impl BlobProvider for InMemoryBlobs {
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
        self.blobs.get(digest).cloned()
    }
}

/// Compose through wasmos-compose and return the resulting composed
/// program as CSIR.
pub fn compose_via_wasmos_compose(
    plan: &PlanV1,
    blobs: &dyn BlobProvider,
) -> Result<Program, WasmosBridgeError> {
    let CompositionResult { bytes, .. } = compose_core(plan, blobs)
        .map_err(|e| WasmosBridgeError::Compose(format!("{:?}", e)))?;
    component_frontend::decode_component(&bytes, "<composed>")
        .map_err(WasmosBridgeError::Decode)
}

/// Grep-gate helper — enforce no direct `wac-parser` imports in this
/// crate. Enforced via the `no_direct_wac_parser` test in `tests/`.
pub const COMPOSE_PATH_RULE: &str =
    "component-compose MUST go through wasmos-compose; no direct wac-parser imports";
