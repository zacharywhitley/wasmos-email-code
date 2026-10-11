//! Model catalog surface — spec §29.
//!
//! A [`ModelCatalog`] is an external source of model information
//! (Hugging Face Hub, an OCI registry, a local filesystem tree, a
//! private Tegmentum catalog).  Catalogs turn external
//! descriptors into Cognition's normalized [`ModelDescriptor`]
//! form; the resolver + adapter chain above them then works
//! against a uniform surface regardless of source.
//!
//! Two things live under this module:
//!
//! * The [`ModelCatalog`] trait — the abstract catalog surface
//!   with `search`, `describe`, and `acquire` methods.
//! * The [`huggingface`] submodule — a HF-shaped adapter that
//!   normalizes HF `pipeline_tag` + `config.json` + model-card
//!   metadata into a Cognition [`ModelDescriptor`].  HF
//!   terminology stays inside the adapter; nothing HF-specific
//!   leaks through the catalog surface.

pub mod huggingface;

use crate::descriptor::ModelDescriptor;
use crate::Result;

/// A query threaded into [`ModelCatalog::search`].  The concrete
/// carrier is kept intentionally free-form (a JSON-shaped map) so
/// each catalog can accept its own query dialect without churning
/// the trait's surface.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelQuery {
    /// Free-text query — a fragment of the model name / task /
    /// author.  Interpretation is catalog-specific.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Optional task filter — a Cognition-side wire name (matches
    /// [`crate::operation::Operation::as_str`]).  Catalogs
    /// translate to their native taxonomy internally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// Optional modality filter — matches
    /// [`crate::operation::Modality::as_str`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modality: Option<String>,
    /// Free-form extra filters (author, license, etc.).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// A catalog result — the descriptor a search returned, plus
/// enough provenance for the caller to fetch artifacts later
/// through [`ModelCatalog::acquire`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CatalogModel {
    /// Normalized descriptor.  Same shape a locally-registered
    /// model would carry — the surface above the catalog is
    /// source-agnostic.
    pub descriptor: ModelDescriptor,
    /// Catalog-local identifier used by
    /// [`ModelCatalog::describe`] and [`ModelCatalog::acquire`]
    /// to look up the same model later.  For HF, this is
    /// `"<namespace>/<name>"`; other catalogs may use different
    /// shapes.
    pub external_id: String,
}

/// Reference to a single artifact within a catalog result —
/// paired with the artifact's index inside the descriptor's
/// `artifacts` slice so acquisition semantics stay explicit.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ArtifactReference {
    /// Catalog-local model identifier (matches
    /// [`CatalogModel::external_id`]).
    pub external_id: String,
    /// Which artifact within the descriptor's `artifacts` slice
    /// to fetch.  Callers walk the descriptor to pick a candidate
    /// (by format / precision / requirements) before calling
    /// `acquire`.
    pub artifact_index: u32,
}

/// The catalog surface — spec §29.  Kept object-safe so a
/// resolver can hold `Vec<Box<dyn ModelCatalog>>` and route to
/// whichever source can satisfy a query.
///
/// Individual catalogs are free to implement `search` / `describe`
/// / `acquire` as network fetches, filesystem scans, or in-memory
/// lookups.  The trait itself makes no assumption.
///
/// # Method contracts
///
/// * `search` — return catalog entries matching the query.  May
///   return an empty vec if nothing matches.  Order is
///   catalog-defined (typically by external-catalog ranking).
/// * `describe` — resolve the current descriptor for a specific
///   `external_id`.  Returns `Err(CapabilityError::NoMatch)` when
///   the id isn't in the catalog.
/// * `acquire` — materialize the artifact's bytes.  This may
///   involve a network fetch; catalogs are free to cache
///   internally.  The returned
///   [`crate::descriptor::ModelArtifact`] has a
///   [`crate::descriptor::ArtifactLocation`] that points at
///   local storage after acquisition.
pub trait ModelCatalog: Send + Sync {
    /// Wire name identifying this catalog family — `"huggingface"`,
    /// `"oci"`, `"local"`, `"tegmentum"`.  Threaded onto the
    /// descriptor's `provenance.catalog` field when materialized
    /// through this catalog.
    fn kind(&self) -> &str;

    /// Search the catalog.
    fn search(&self, query: &ModelQuery) -> Result<Vec<CatalogModel>>;

    /// Fetch the current descriptor for a specific external id.
    fn describe(&self, external_id: &str) -> Result<CatalogModel>;

    /// Materialize an artifact.  Returns the descriptor's
    /// artifact struct with `location` pointing at where the
    /// bytes ended up.  A successful acquisition MUST verify the
    /// artifact checksum before returning.
    fn acquire(
        &self,
        reference: &ArtifactReference,
    ) -> Result<crate::descriptor::ModelArtifact>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_query_default_serializes_as_empty_object() {
        let q = ModelQuery::default();
        assert_eq!(serde_json::to_string(&q).unwrap(), "{}");
    }

    #[test]
    fn model_query_carries_operation_and_modality_filters() {
        let q = ModelQuery {
            text: Some("detr".into()),
            operation: Some("detect".into()),
            modality: Some("image".into()),
            ..Default::default()
        };
        let json = serde_json::to_string(&q).unwrap();
        let back: ModelQuery = serde_json::from_str(&json).unwrap();
        assert_eq!(back, q);
    }
}
