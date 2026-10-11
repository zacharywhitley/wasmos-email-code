//! [`resolve_plan`] — the entry point that walks an
//! ExecutionPlan and asks the SourceStore for each node's
//! component bytes.
//!
//! Returns the `HashMap<node_id, ComponentSource>` shape that
//! `cognition_pipeline_runtime::prepare` consumes.

use crate::store::SourceStore;
use cognition_pipeline_plan::ExecutionPlan;
use std::collections::HashMap;
use wasmos_runtime_api::ComponentSource;

/// Failure modes for plan resolution.
#[derive(Debug)]
#[non_exhaustive]
pub enum ResolverError {
    /// The store failed to fetch a specific component id.
    Fetch {
        /// Which node.
        node_id: String,
        /// Which component id.
        component_id: String,
        /// The underlying store error string.
        message: String,
    },
}

impl core::fmt::Display for ResolverError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ResolverError::Fetch { node_id, component_id, message } => write!(
                f,
                "node `{node_id}` component `{component_id}` fetch failed: {message}",
            ),
        }
    }
}

impl std::error::Error for ResolverError {}

/// Walk `plan.nodes` and fetch each node's component from
/// `store`.  Returns the `HashMap<node_id, ComponentSource>`
/// shape `cognition_pipeline_runtime::prepare` consumes.
///
/// Fetch failures stop the walk at the first missing / bad
/// component — CI wants to see one clear error, not a cascade.
pub fn resolve_plan<S: SourceStore>(
    plan: &ExecutionPlan,
    store: &S,
) -> Result<HashMap<String, ComponentSource>, ResolverError> {
    let mut out = HashMap::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        let source = store
            .fetch(&node.component)
            .map_err(|message| ResolverError::Fetch {
                node_id: node.id.clone(),
                component_id: node.component.clone(),
                message,
            })?;
        out.insert(node.id.clone(), source);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_cache::LocalCacheStore;
    use cognition_pipeline_plan::to_execution_plan_from_typed_plan;
    use cognition_typed_plan::TypedPlan;
    use tempfile::tempdir;
    use wasmos_compose::plan::{
        ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy,
        ResourceLimits,
    };

    fn make_plan() -> ExecutionPlan {
        let plan = PlanV1 {
            version: "1".into(),
            root: "src".into(),
            components: vec![
                ComponentSpec {
                    id: "src".into(),
                    digest: Vec::new(),
                    source: Some("cognition:decode".into()),
                },
                ComponentSpec {
                    id: "snk".into(),
                    digest: Vec::new(),
                    source: Some("cognition:sink".into()),
                },
            ],
            bindings: vec![ImportBinding {
                consumer_id: Some("snk".into()),
                import_name: "in".into(),
                provider_id: "src".into(),
                export_name: "out".into(),
                rename: None,
            }],
            secrets: Vec::new(),
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: Vec::new(),
                tenant: None,
                limits: ResourceLimits {
                    cpu_ms: None,
                    memory_bytes: None,
                    io_ops: None,
                },
            },
            linkage: LinkageMode::Static,
            explicit_exports: Vec::new(),
        };
        let tp = TypedPlan::from_plan(plan);
        to_execution_plan_from_typed_plan(&tp).unwrap()
    }

    #[test]
    fn resolve_plan_fetches_bytes_for_every_node() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("decode.wasm"), b"decode bytes").unwrap();
        std::fs::write(dir.path().join("sink.wasm"), b"sink bytes").unwrap();
        let store = LocalCacheStore::new(dir.path());
        let plan = make_plan();
        let sources = resolve_plan(&plan, &store).unwrap();
        assert_eq!(sources.len(), 2);
        assert!(sources.contains_key("src"));
        assert!(sources.contains_key("snk"));
    }

    #[test]
    fn missing_component_surfaces_resolver_error() {
        let dir = tempdir().unwrap();
        // Only ship one of the two required components.
        std::fs::write(dir.path().join("decode.wasm"), b"decode bytes").unwrap();
        let store = LocalCacheStore::new(dir.path());
        let plan = make_plan();
        let err = resolve_plan(&plan, &store).unwrap_err();
        match err {
            ResolverError::Fetch { node_id, component_id, .. } => {
                assert_eq!(node_id, "snk");
                assert_eq!(component_id, "cognition:sink");
            }
        }
    }

    #[test]
    fn resolved_map_output_is_prepare_shaped() {
        // The map returned MUST be keyed by node id (not
        // component id) since compose::prepare needs to know
        // which INSTANCE the source belongs to.
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("decode.wasm"), b"decode bytes").unwrap();
        std::fs::write(dir.path().join("sink.wasm"), b"sink bytes").unwrap();
        let store = LocalCacheStore::new(dir.path());
        let plan = make_plan();
        let sources = resolve_plan(&plan, &store).unwrap();
        // The `src` node uses component "cognition:decode" but
        // the map key is the NODE id.
        assert!(sources.contains_key("src"));
        assert!(!sources.contains_key("cognition:decode"));
    }
}
