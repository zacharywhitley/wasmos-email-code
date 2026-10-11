//! End-to-end example — composing the default
//! `ModelResolver` impls.
//!
//! Shows the recommended pattern: a `MapResolver` holding
//! curated / well-known models first, then a `LocalPathResolver`
//! rooted at the local model cache, then a final
//! `AlwaysMissingResolver` sentinel.
//!
//! Run:
//!
//!     cargo run --example resolvers_compose -p cognition

use cognition::{
    AlwaysMissingResolver, CompositeResolver, LocalPathResolver, MapResolver, ModelResolver,
    ResolvedModel,
};
use std::sync::Arc;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Curated / well-known models.  A real application would
    // populate this from a config file, catalog service, etc.
    let curated: MapResolver = [
        ResolvedModel {
            name: "vit-base".into(),
            component_id: Some("registry.local/vit-base@1".into()),
            weights_uri: None,
            digest: "sha256:0000".into(),
        },
        ResolvedModel {
            name: "e5-small".into(),
            component_id: None,
            weights_uri: Some("file:///models/e5-small.onnx".into()),
            digest: "sha256:1111".into(),
        },
    ]
    .into_iter()
    .collect();

    let cache_root = std::env::temp_dir().join("cognition-example-cache");
    std::fs::create_dir_all(&cache_root)?;

    let resolver = CompositeResolver::new(vec![
        Arc::new(curated),
        Arc::new(LocalPathResolver::new(&cache_root)),
        Arc::new(AlwaysMissingResolver),
    ]);

    // Hit 1 — curated hit.
    let m = resolver.resolve("vit-base").await?;
    println!("vit-base → component_id = {:?}", m.component_id);

    // Hit 2 — curated hit for a model with weights_uri.
    let m = resolver.resolve("e5-small").await?;
    println!("e5-small → weights_uri = {:?}", m.weights_uri);

    // Miss all three tiers.
    match resolver.resolve("no-such-model").await {
        Err(e) => println!("no-such-model → {e}"),
        Ok(m) => println!("no-such-model → unexpectedly resolved: {m:?}"),
    }

    Ok(())
}
