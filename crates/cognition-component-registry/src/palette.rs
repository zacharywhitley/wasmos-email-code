//! §46 VelaFlow palette filter.
//!
//! Given a producer [`TypeTag`] (the type flowing out of a
//! selected pipeline node) and an [`AdapterLookup`] registry,
//! [`filter_palette`] returns every ([`ComponentDescriptor`],
//! matched input port, optional adapter path) tuple that could
//! consume the producer.  The VelaFlow palette highlights these
//! entries when the user drags an edge out of a producer port.
//!
//! Directly-matching components appear with `path = None`;
//! adapter-mediated matches carry the cheapest chain the
//! registry surfaced.  Both are legal palette hits — §12 says
//! the user must accept an adapter chain explicitly, so the
//! palette flags direct vs adapter-mediated so the UI can
//! render differently.
//!
//! [`TypeTag`]: cognition_pipeline_types::TypeTag
//! [`AdapterLookup`]: cognition_pipeline_types::AdapterLookup

use crate::descriptor::{ComponentDescriptor, PortDescriptor};
use crate::registry::ComponentRegistry;
use cognition_pipeline_types::{AdapterLookup, AdapterPath, Compatibility, TypeTag};

/// One palette hit.
#[derive(Debug, Clone)]
pub struct PaletteEntry<'a> {
    /// The component the palette suggests.
    pub component: &'a ComponentDescriptor,
    /// The input port on that component that accepts the
    /// producer's tag.
    pub port: &'a PortDescriptor,
    /// `None` when the match is direct; `Some(chain)` when an
    /// adapter chain bridges the gap.  The chain is the first
    /// candidate the [`AdapterLookup`] returned — callers wanting
    /// a fully-ranked alternative set should query
    /// [`cognition_adapter_registry::rank_paths`] separately
    /// with all candidates.
    pub path: Option<AdapterPath>,
}

impl<'a> PaletteEntry<'a> {
    /// Is this a direct-match palette entry (no adapter needed)?
    pub fn is_direct(&self) -> bool {
        self.path.is_none()
    }
}

/// Enumerate every palette hit for a producer type.
///
/// Iterates every component, every input port on every
/// operation, and:
///
/// - Emits a `Direct` entry when the port's tag directly
///   accepts `producer_tag`.
/// - Emits an `Adaptable` entry with the FIRST bridging chain
///   `adapters.paths()` returned when the port can't accept
///   directly but an adapter chain exists.
///
/// Duplicate hits (a component whose two input ports both match
/// the same producer) are emitted once per matching port so the
/// UI can pick which port to wire into.
pub fn filter_palette<'a, L: AdapterLookup>(
    registry: &'a ComponentRegistry,
    producer_tag: &TypeTag,
    adapters: &L,
) -> Vec<PaletteEntry<'a>> {
    let mut out = Vec::new();
    for component in registry.entries() {
        for op in &component.operations {
            for port in &op.inputs {
                match producer_tag.accepts_with_adapters(&port.tag, adapters) {
                    Compatibility::Direct => out.push(PaletteEntry {
                        component,
                        port,
                        path: None,
                    }),
                    Compatibility::Adaptable { candidates } => {
                        // First bridging chain wins for the palette;
                        // the full ranked set is available via
                        // adapters.paths() + rank_paths.
                        if let Some(first) = candidates.into_iter().next() {
                            out.push(PaletteEntry {
                                component,
                                port,
                                path: Some(first),
                            });
                        }
                    }
                    Compatibility::Incompatible { .. } => {}
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::{
        ComponentDescriptor, ComponentMetadata, ImplementationMetadata,
        OperationDescriptor, PortDescriptor, WorldDescriptor,
    };
    use cognition_pipeline_types::AdapterPath as StubPath;

    /// A stub AdapterLookup that returns a caller-supplied path.
    struct StubLookup {
        paths: Vec<StubPath>,
    }
    impl AdapterLookup for StubLookup {
        fn paths(&self, _from: &TypeTag, _to: &TypeTag) -> Vec<StubPath> {
            self.paths.clone()
        }
    }

    fn tag(name: &str) -> TypeTag {
        TypeTag::new("t", "types", name)
    }

    fn desc(id: &str, input_tags: Vec<TypeTag>) -> ComponentDescriptor {
        let inputs: Vec<PortDescriptor> = input_tags
            .into_iter()
            .enumerate()
            .map(|(i, tag)| PortDescriptor {
                name: format!("in{i}"),
                tag,
            })
            .collect();
        ComponentDescriptor {
            id: id.into(),
            version: "1".into(),
            digest: String::new(),
            world: WorldDescriptor {
                imports: vec![],
                exports: vec![],
            },
            operations: vec![OperationDescriptor {
                name: "op".into(),
                inputs,
                outputs: vec![],
            }],
            metadata: ComponentMetadata::default(),
            capabilities: vec![],
            implementation: ImplementationMetadata::default(),
        trust: Default::default(),
        }
    }

    #[test]
    fn direct_match_produces_direct_entry() {
        let mut reg = ComponentRegistry::new();
        reg.insert(desc("consumer", vec![tag("image")]));
        let no_paths = StubLookup { paths: vec![] };
        let hits = filter_palette(&reg, &tag("image"), &no_paths);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].component.id, "consumer");
        assert!(hits[0].is_direct());
    }

    #[test]
    fn incompatible_and_no_adapter_produces_no_entry() {
        let mut reg = ComponentRegistry::new();
        reg.insert(desc("consumer", vec![tag("tensor")]));
        let no_paths = StubLookup { paths: vec![] };
        let hits = filter_palette(&reg, &tag("image"), &no_paths);
        assert!(hits.is_empty());
    }

    #[test]
    fn incompatible_with_adapter_chain_produces_adaptable_entry() {
        let mut reg = ComponentRegistry::new();
        reg.insert(desc("consumer", vec![tag("tensor")]));
        let stub_chain = StubPath::from_steps(vec![
            cognition_pipeline_types::AdapterStep {
                component: "cognition:image-to-tensor".into(),
                from: tag("image"),
                to: tag("tensor"),
            },
        ]);
        let with_path = StubLookup { paths: vec![stub_chain] };
        let hits = filter_palette(&reg, &tag("image"), &with_path);
        assert_eq!(hits.len(), 1);
        assert!(!hits[0].is_direct());
        assert_eq!(hits[0].path.as_ref().unwrap().hops(), 1);
    }

    #[test]
    fn every_matching_input_port_produces_an_entry() {
        let mut reg = ComponentRegistry::new();
        // Two input ports, both accepting image.
        reg.insert(desc(
            "cropper",
            vec![tag("image"), tag("image")],
        ));
        let no_paths = StubLookup { paths: vec![] };
        let hits = filter_palette(&reg, &tag("image"), &no_paths);
        assert_eq!(hits.len(), 2, "one entry per matching port");
        assert_eq!(hits[0].port.name, "in0");
        assert_eq!(hits[1].port.name, "in1");
    }

    #[test]
    fn multiple_components_all_appear() {
        let mut reg = ComponentRegistry::new();
        reg.insert(desc("a", vec![tag("image")]));
        reg.insert(desc("b", vec![tag("image")]));
        reg.insert(desc("c", vec![tag("tensor")])); // no match, no adapter
        let no_paths = StubLookup { paths: vec![] };
        let hits = filter_palette(&reg, &tag("image"), &no_paths);
        let ids: Vec<&str> = hits.iter().map(|h| h.component.id.as_str()).collect();
        assert!(ids.contains(&"a"));
        assert!(ids.contains(&"b"));
        assert!(!ids.contains(&"c"));
    }

    #[test]
    fn empty_registry_produces_empty_palette() {
        let reg = ComponentRegistry::new();
        let no_paths = StubLookup { paths: vec![] };
        let hits = filter_palette(&reg, &tag("image"), &no_paths);
        assert!(hits.is_empty());
    }
}
