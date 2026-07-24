//! FortuneCookie execution-graph construction and scheduling (FC-0005).
//!
//! This crate turns a parsed [`fc_manifest::Manifest`] into an executable
//! [`Graph`] that the runtime consumes to schedule component invocations.
//!
//! Normative references:
//!
//! * FC-0005 § Graph construction — explicit-vs-implicit rules.
//! * FC-0005 § Attribute-bag semantics — produce → consume dataflow.
//! * FC-0005 § Decision aggregation and grant integration — `verify` and
//!   `authorize` both contribute to the aggregated decision, so both roles
//!   appear in [`Graph::verify_order`].
//! * FC-0005 § Ordering of `produce`, `verify`, `authorize`, and `explain`
//!   — `produce` components must run before their consumers; `verify` and
//!   `authorize` may run concurrently with one another.
//!
//! ## Explicit vs. implicit
//!
//! * **Explicit**: [`Manifest::graph`] is `Some`. The edges in
//!   [`ExecutionGraph::edges`] are used verbatim. `provides` /
//!   `consumes` are **ignored** for edge derivation; the issuer took
//!   responsibility for wiring.
//! * **Implicit**: [`Manifest::graph`] is `None`. Edges are inferred from
//!   `provides`/`consumes`: for every attribute in a consumer's
//!   `consumes`, an edge is added from the (unique) producer that
//!   declares that attribute in `provides`. Two producers declaring the
//!   same attribute is a [`GraphError::ProducerConflict`].
//!
//! ## Topological algorithm
//!
//! Kahn's algorithm produces both the topological order and the concurrent
//! batches in a single pass:
//!
//! 1. Compute the in-degree of every node.
//! 2. The initial batch is every node with in-degree 0, ordered by
//!    manifest declaration order.
//! 3. When a batch is emitted, decrement the in-degree of every node it
//!    points to; nodes that drop to 0 become the next batch, again
//!    ordered by manifest declaration order.
//! 4. Repeat until no nodes remain. If any nodes remain after the last
//!    non-empty batch, the graph has a cycle.
//!
//! The Kahn frontier gives us the concurrent-batch decomposition
//! ([`Graph::concurrent_batches`]) for free: everything eligible at the
//! same time can run in parallel, later batches wait on earlier ones.
//! [`Graph::topological_order`] is the flattened batch list.
//!
//! Kahn's algorithm can *detect* a cycle but does not report its members.
//! For a useful diagnostic, [`Graph::build`] runs a separate DFS on the
//! constructed edge set immediately before Kahn's: on the first back-edge
//! it walks the DFS stack to reconstruct the cycle path in **component-
//! name** form so the error message names components, not [`NodeId`]s.
//!
//! ## `verify_order`
//!
//! Per FC-0005 § Decision aggregation, both `verify` and `authorize`
//! outputs flow into the same aggregation function (with `authorize`
//! `deny` outputs projected onto synthetic `verify` denials). This crate
//! therefore treats both roles equally when computing
//! [`Graph::verify_order`]: it returns the topological order filtered to
//! nodes whose role is `verify` or `authorize`, preserving manifest
//! declaration order for ties. The explicit `graph.verify` list is
//! validated (every named component exists and has role `verify`) but
//! does **not** override this ordering — the runtime is expected to poll
//! aggregation targets in graph order once its consumed attributes are
//! ready.

#![deny(missing_docs)]

use std::collections::{BTreeMap, BTreeSet, HashSet};

use fc_manifest::{ComponentDecl, ComponentRole, Manifest};
use thiserror::Error;

/// Opaque identifier for a node in a [`Graph`]. Assigned by
/// [`Graph::build`] in manifest declaration order (i.e. `NodeId(0)` is the
/// first `ComponentDecl` in `manifest.components`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

impl NodeId {
    /// Return the underlying `u32` index.
    #[inline]
    pub fn index(self) -> u32 {
        self.0
    }

    fn usize(self) -> usize {
        self.0 as usize
    }
}

/// A node in an executable [`Graph`]. Borrows from the manifest that
/// [`Graph::build`] was called with.
#[derive(Clone, Copy, Debug)]
pub struct Node<'m> {
    /// Node identifier.
    pub id: NodeId,
    /// Backing component declaration.
    pub component: &'m ComponentDecl,
    /// Component role, copied out for ergonomic filtering.
    pub role: ComponentRole,
}

/// A validated execution graph derived from a [`Manifest`].
///
/// Borrows the manifest for the graph's lifetime so [`Graph::node`] can
/// return references into the original [`ComponentDecl`]s.
#[derive(Debug)]
pub struct Graph<'m> {
    manifest: &'m Manifest,
    /// Adjacency list: `edges_out[i]` is the (sorted, deduplicated) list of
    /// nodes that consume from node `i`.
    edges_out: Vec<Vec<NodeId>>,
    /// In-degree of each node (parallel to `manifest.components`).
    in_degree: Vec<u32>,
    /// Kahn's concurrent-batch decomposition. Populated once at build time
    /// so the accessors do not need to redo the scan.
    batches: Vec<Vec<NodeId>>,
    /// Flattened topological order (concatenation of `batches`).
    topo: Vec<NodeId>,
}

/// Errors surfaced while constructing a [`Graph`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum GraphError {
    /// The manifest (or the explicit graph) implies a directed cycle.
    ///
    /// `via` names the components in cycle order, starting at the first
    /// component whose back-edge closed the cycle. The path is a closed
    /// loop — the caller can render it as `a -> b -> ... -> a` — but the
    /// starting node is **not** repeated in the vector.
    #[error("execution graph has a cycle: {}", via.join(" -> "))]
    Cycle {
        /// Component names in cycle order (not repeated at the end).
        via: Vec<String>,
    },

    /// Two components declare the same attribute in their `provides` list
    /// (implicit mode only). FC-0005 § Graph construction: attribute-name
    /// shadowing is a `manifest-error`; the issuer must rename or supply an
    /// explicit graph.
    #[error(
        "attribute `{attribute}` is provided by more than one component: {}",
        producers.join(", ")
    )]
    ProducerConflict {
        /// The offending attribute name.
        attribute: String,
        /// Names of the components that all claim it (>= 2, in manifest
        /// declaration order).
        producers: Vec<String>,
    },

    /// `graph.verify` (or a `graph.edges` endpoint) names a component that
    /// is not in `manifest.components`.
    #[error("graph references unknown component `{0}`")]
    UnknownVerifyName(String),

    /// `graph.verify` names a component whose role is not `verify`.
    #[error("graph.verify names `{0}` but that component's role is not `verify`")]
    GraphVerifyRoleMismatch(String),

    /// Two components in `manifest.components` share the same name.
    ///
    /// This is normally surfaced by `fc-manifest` at parse time; it is
    /// reasserted here so callers that hand-construct a `Manifest` in
    /// tests still get a well-defined error rather than a silent misroute.
    #[error("duplicate component name `{0}`")]
    DuplicateComponentName(String),
}

impl<'m> Graph<'m> {
    /// Build a [`Graph`] from a [`Manifest`].
    ///
    /// See the module-level docs for the algorithm. This is the only
    /// constructor; every accessor on `Graph` is a pure lookup on
    /// pre-computed state.
    ///
    /// # Errors
    ///
    /// Returns [`GraphError`] on any FC-0005 § Graph construction rule
    /// violation: duplicate names, unknown edge endpoints, producer
    /// conflicts (implicit mode), cycles, and `graph.verify` role
    /// mismatches.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::collections::BTreeMap;
    /// use fc_graph::Graph;
    /// use fc_manifest::{
    ///     ComponentDecl, ComponentRole, ComponentSource, Manifest,
    ///     Principal, MANIFEST_VERSION,
    /// };
    ///
    /// let manifest = Manifest {
    ///     version: MANIFEST_VERSION,
    ///     issuer: Principal::did_web("auth.example.com"),
    ///     issued: 0,
    ///     not_before: None,
    ///     expires: None,
    ///     nonce: None,
    ///     components: vec![ComponentDecl {
    ///         id: [1; 32],
    ///         name: "v".into(),
    ///         role: ComponentRole::Verify,
    ///         source: ComponentSource::Embedded,
    ///         imports: vec![],
    ///         provides: vec![],
    ///         consumes: vec![],
    ///         config: BTreeMap::new(),
    ///     }],
    ///     graph: None,
    ///     delegation: None,
    ///     metadata: BTreeMap::new(),
    ///     delegation_constraints: BTreeMap::new(),
    /// };
    /// let g = Graph::build(&manifest).unwrap();
    /// assert_eq!(g.verify_order().len(), 1);
    /// ```
    pub fn build(manifest: &'m Manifest) -> Result<Graph<'m>, GraphError> {
        let n = manifest.components.len();

        // Build the name -> NodeId map, catching duplicates. fc-manifest
        // enforces this at parse time; we reassert so hand-constructed
        // Manifests (unit-test fixtures, hypothetical future callers)
        // still produce a clean diagnostic.
        let mut name_to_id: BTreeMap<&str, NodeId> = BTreeMap::new();
        for (i, comp) in manifest.components.iter().enumerate() {
            let id = NodeId(i as u32);
            if name_to_id.insert(comp.name.as_str(), id).is_some() {
                return Err(GraphError::DuplicateComponentName(comp.name.clone()));
            }
        }

        // Collect edges as a set to dedupe repeated edges (a consumer that
        // consumes two attributes from the same producer yields the same
        // edge twice under implicit derivation; a hand-written explicit
        // graph could also list the same edge twice).
        let mut edge_set: BTreeSet<(NodeId, NodeId)> = BTreeSet::new();

        if let Some(graph) = &manifest.graph {
            // Explicit mode: edges come verbatim from graph.edges.
            for edge in &graph.edges {
                let from = *name_to_id
                    .get(edge.from.as_str())
                    .ok_or_else(|| GraphError::UnknownVerifyName(edge.from.clone()))?;
                let to = *name_to_id
                    .get(edge.to.as_str())
                    .ok_or_else(|| GraphError::UnknownVerifyName(edge.to.clone()))?;
                edge_set.insert((from, to));
            }
            // Validate graph.verify: every name exists, every named
            // component has role verify.
            for name in &graph.verify {
                let id = *name_to_id
                    .get(name.as_str())
                    .ok_or_else(|| GraphError::UnknownVerifyName(name.clone()))?;
                if manifest.components[id.usize()].role != ComponentRole::Verify {
                    return Err(GraphError::GraphVerifyRoleMismatch(name.clone()));
                }
            }
        } else {
            // Implicit mode: derive edges from provides/consumes.
            // First, build attribute -> producer(s). Collect *all*
            // producers for each attribute so we can report every
            // conflicting name in the error.
            let mut producers: BTreeMap<&str, Vec<NodeId>> = BTreeMap::new();
            for (i, comp) in manifest.components.iter().enumerate() {
                let id = NodeId(i as u32);
                for attr in &comp.provides {
                    producers.entry(attr.as_str()).or_default().push(id);
                }
            }
            for (attr, ids) in &producers {
                if ids.len() > 1 {
                    let names: Vec<String> = ids
                        .iter()
                        .map(|id| manifest.components[id.usize()].name.clone())
                        .collect();
                    return Err(GraphError::ProducerConflict {
                        attribute: (*attr).to_string(),
                        producers: names,
                    });
                }
            }
            // Second, walk every consumer and add producer -> consumer
            // edges. Missing producers are silently allowed per FC-0005
            // § Implicit graph: "the runtime SHALL still schedule the
            // consumer; the missing attribute is the consumer's problem".
            for (i, comp) in manifest.components.iter().enumerate() {
                let to = NodeId(i as u32);
                for attr in &comp.consumes {
                    if let Some(ids) = producers.get(attr.as_str()) {
                        // Uniqueness was enforced above.
                        let from = ids[0];
                        if from != to {
                            edge_set.insert((from, to));
                        }
                    }
                }
            }
        }

        // Materialise the adjacency list and in-degree vector.
        let mut edges_out: Vec<Vec<NodeId>> = vec![Vec::new(); n];
        let mut in_degree: Vec<u32> = vec![0; n];
        for (from, to) in &edge_set {
            edges_out[from.usize()].push(*to);
            in_degree[to.usize()] += 1;
        }
        // Adjacency lists sorted by NodeId means downstream traversals
        // are deterministic and match manifest declaration order.
        for adj in &mut edges_out {
            adj.sort();
        }

        // Cycle detection via iterative DFS. We do this before Kahn's
        // because Kahn's algorithm merely reports "some nodes remain";
        // the DFS lets us name the cycle members.
        detect_cycle(&edges_out, manifest)?;

        // Kahn's algorithm: compute concurrent batches and topological
        // order in one pass.
        let (batches, topo) = kahn(&edges_out, &in_degree);

        Ok(Graph {
            manifest,
            edges_out,
            in_degree,
            batches,
            topo,
        })
    }

    /// Return the flattened topological order.
    ///
    /// Nodes at the same Kahn level appear in manifest declaration order.
    pub fn topological_order(&self) -> Vec<NodeId> {
        self.topo.clone()
    }

    /// Return the concurrent-batch decomposition: `result[k]` is the set
    /// of nodes at Kahn level `k`, each of which can execute in parallel
    /// with the others once level `k - 1` has completed.
    ///
    /// Nodes within a level appear in manifest declaration order.
    pub fn concurrent_batches(&self) -> Vec<Vec<NodeId>> {
        self.batches.clone()
    }

    /// Return the nodes participating in decision aggregation in
    /// topological order.
    ///
    /// Per FC-0005 § Decision aggregation, both `verify` and `authorize`
    /// components contribute to the final decision (an `authorize`
    /// component's `deny` output is projected onto a synthetic `verify`
    /// denial). This method filters [`Graph::topological_order`] to those
    /// two roles, preserving Kahn-level ordering with manifest
    /// declaration order as the tie-break.
    ///
    /// This is the input the runtime feeds to its aggregator: it names
    /// which components' outputs count, and in which order to consider
    /// them for `first-deny-wins` / `first-challenge-wins` semantics.
    pub fn verify_order(&self) -> Vec<NodeId> {
        self.topo
            .iter()
            .copied()
            .filter(|id| {
                matches!(
                    self.manifest.components[id.usize()].role,
                    ComponentRole::Verify | ComponentRole::Authorize
                )
            })
            .collect()
    }

    /// Return the nodes whose role is [`ComponentRole::Produce`] in
    /// topological order.
    ///
    /// The runtime uses this to schedule attribute-producing components
    /// after the Verify pass (FC-0005 Phase 6): each guest that opts
    /// into the `fortunecookie:core/produce` export is invoked in the
    /// returned order, its emitted attributes appended to the
    /// `RuntimeResult::produced_attributes` surface.
    pub fn produce_order(&self) -> Vec<NodeId> {
        self.topo
            .iter()
            .copied()
            .filter(|id| self.manifest.components[id.usize()].role == ComponentRole::Produce)
            .collect()
    }

    /// Return the nodes whose role is [`ComponentRole::Explain`] in
    /// topological order.
    ///
    /// The runtime uses this to schedule explanation-emitting
    /// components after the Verify pass (FC-0005 Phase 6): each guest
    /// that opts into the `fortunecookie:core/explain` export is
    /// invoked in the returned order, its emitted rationale appended
    /// to the `RuntimeResult::explanations` surface.
    pub fn explain_order(&self) -> Vec<NodeId> {
        self.topo
            .iter()
            .copied()
            .filter(|id| self.manifest.components[id.usize()].role == ComponentRole::Explain)
            .collect()
    }

    /// Return the nodes whose role is [`ComponentRole::Delegate`] in
    /// topological order.
    ///
    /// The runtime uses this to schedule delegation-descriptor
    /// components after the Verify pass (FC-0005 Phase 6): each guest
    /// that opts into the `fortunecookie:core/delegate` export is
    /// invoked in the returned order, its emitted descriptor appended
    /// to the `RuntimeResult::delegations` surface.
    pub fn delegate_order(&self) -> Vec<NodeId> {
        self.topo
            .iter()
            .copied()
            .filter(|id| self.manifest.components[id.usize()].role == ComponentRole::Delegate)
            .collect()
    }

    /// Return the nodes whose role is [`ComponentRole::Authorize`] in
    /// topological order.
    ///
    /// The runtime uses this to schedule authorize-role components
    /// after the Verify pass (FC-0009 § Authorize dispatch): each
    /// guest that opts into the
    /// `fortunecookie:authorization/authorizer` export is invoked in
    /// the returned order, its emitted `requested-grant`s appended to
    /// the `RuntimeResult::grants` surface.
    ///
    /// Distinct from [`Self::verify_order`], which also lists
    /// `Authorize` nodes because FC-0005 § Decision aggregation treats
    /// an authorizer's `deny` output as a synthetic verify denial. The
    /// two helpers cover different pipeline passes and are called by
    /// the executor independently.
    pub fn authorize_order(&self) -> Vec<NodeId> {
        self.topo
            .iter()
            .copied()
            .filter(|id| self.manifest.components[id.usize()].role == ComponentRole::Authorize)
            .collect()
    }

    /// Look up a node by id.
    ///
    /// # Panics
    ///
    /// Panics if `id` is not a valid identifier for this graph (i.e. was
    /// not produced by this `Graph`'s [`Graph::build`] call).
    pub fn node(&self, id: NodeId) -> Node<'m> {
        let component = &self.manifest.components[id.usize()];
        Node {
            id,
            component,
            role: component.role,
        }
    }

    /// Return the number of nodes in the graph.
    pub fn len(&self) -> usize {
        self.manifest.components.len()
    }

    /// Return `true` if the graph has no nodes.
    pub fn is_empty(&self) -> bool {
        self.manifest.components.is_empty()
    }

    /// Return the underlying manifest.
    pub fn manifest(&self) -> &'m Manifest {
        self.manifest
    }

    /// Return the immediate consumers (out-edges) of `id` in manifest
    /// declaration order.
    ///
    /// # Panics
    ///
    /// Panics if `id` is out of range.
    pub fn successors(&self, id: NodeId) -> &[NodeId] {
        &self.edges_out[id.usize()]
    }

    /// Return the in-degree of `id`.
    ///
    /// # Panics
    ///
    /// Panics if `id` is out of range.
    pub fn in_degree(&self, id: NodeId) -> u32 {
        self.in_degree[id.usize()]
    }
}

/// Kahn's algorithm: return `(batches, flattened)`. Assumes the graph is
/// acyclic — cycle detection has already run.
fn kahn(edges_out: &[Vec<NodeId>], in_degree: &[u32]) -> (Vec<Vec<NodeId>>, Vec<NodeId>) {
    let n = edges_out.len();
    let mut remaining = in_degree.to_vec();
    let mut batches: Vec<Vec<NodeId>> = Vec::new();
    let mut flattened: Vec<NodeId> = Vec::with_capacity(n);

    // Seed with all zero-in-degree nodes, in manifest declaration order.
    let mut frontier: Vec<NodeId> = (0..n as u32)
        .map(NodeId)
        .filter(|id| remaining[id.usize()] == 0)
        .collect();

    while !frontier.is_empty() {
        // Kahn levels correspond exactly to the "everything eligible at
        // once" concurrent batches. Within a level, deterministic
        // manifest-order iteration matters both for reproducible test
        // output and for the tie-break rule of §Decision aggregation.
        frontier.sort();
        flattened.extend(frontier.iter().copied());
        let mut next: Vec<NodeId> = Vec::new();
        for id in &frontier {
            for succ in &edges_out[id.usize()] {
                let deg = &mut remaining[succ.usize()];
                debug_assert!(*deg > 0, "in-degree underflow: graph invariant violated");
                *deg -= 1;
                if *deg == 0 {
                    next.push(*succ);
                }
            }
        }
        batches.push(frontier);
        frontier = next;
    }

    // If cycle detection has run, all nodes must have been scheduled.
    debug_assert_eq!(
        flattened.len(),
        n,
        "kahn scheduled {} of {} nodes — cycle should have been rejected earlier",
        flattened.len(),
        n
    );

    (batches, flattened)
}

/// Iterative DFS cycle detection. On the first back-edge found, walks the
/// current DFS stack to recover the cycle path and returns
/// [`GraphError::Cycle`]. Nodes are visited in manifest declaration order
/// so the reported cycle is deterministic across runs.
fn detect_cycle(edges_out: &[Vec<NodeId>], manifest: &Manifest) -> Result<(), GraphError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Color {
        White, // unvisited
        Gray,  // on the DFS stack
        Black, // fully processed
    }

    let n = edges_out.len();
    let mut color = vec![Color::White; n];
    // DFS stack of (node, next-successor-index-to-visit). This gives us
    // O(V + E) with no recursion so a very deep graph will not blow the
    // native stack.
    let mut stack: Vec<(NodeId, usize)> = Vec::new();

    for start in (0..n as u32).map(NodeId) {
        if color[start.usize()] != Color::White {
            continue;
        }
        color[start.usize()] = Color::Gray;
        stack.push((start, 0));

        while let Some((node, next_idx)) = stack.last_mut().copied() {
            let successors = &edges_out[node.usize()];
            if next_idx >= successors.len() {
                // Done with this node.
                color[node.usize()] = Color::Black;
                stack.pop();
                continue;
            }
            // Advance the index for the next iteration.
            stack.last_mut().unwrap().1 = next_idx + 1;
            let succ = successors[next_idx];
            match color[succ.usize()] {
                Color::White => {
                    color[succ.usize()] = Color::Gray;
                    stack.push((succ, 0));
                }
                Color::Gray => {
                    // Back-edge: cycle detected. Reconstruct the path by
                    // walking the DFS stack from `succ` to the top.
                    let start_idx = stack
                        .iter()
                        .position(|(nid, _)| *nid == succ)
                        .expect("Gray node must be on the DFS stack");
                    let via: Vec<String> = stack[start_idx..]
                        .iter()
                        .map(|(nid, _)| manifest.components[nid.usize()].name.clone())
                        .collect();
                    return Err(GraphError::Cycle { via });
                }
                Color::Black => {
                    // Cross-edge or forward-edge to a fully-processed
                    // subtree; no cycle.
                }
            }
        }
    }

    // Sanity: an acyclic graph reached from a Kahn-style walk must
    // enumerate every node. The `HashSet` here is a build-time sanity net
    // for future refactors — not on the hot path.
    debug_assert!({
        let mut seen: HashSet<NodeId> = HashSet::new();
        for c in color.iter().enumerate() {
            if matches!(c.1, Color::Black) {
                seen.insert(NodeId(c.0 as u32));
            }
        }
        seen.len() == n
    });

    Ok(())
}

// ─── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use fc_manifest::{
        ComponentDecl, ComponentRole, ComponentSource, ExecutionGraph, GraphEdge, Manifest,
        Principal, MANIFEST_VERSION,
    };

    fn dummy_id(seed: u8) -> [u8; 32] {
        [seed; 32]
    }

    fn base_manifest(components: Vec<ComponentDecl>) -> Manifest {
        Manifest {
            version: MANIFEST_VERSION,
            issuer: Principal::did_web("auth.example.com"),
            issued: 1_789_430_400,
            not_before: None,
            expires: None,
            nonce: None,
            components,
            graph: None,
            delegation: None,
            metadata: BTreeMap::new(),
            delegation_constraints: BTreeMap::new(),
            static_grants: None,
        }
    }

    fn comp(
        seed: u8,
        name: &str,
        role: ComponentRole,
        provides: Vec<&str>,
        consumes: Vec<&str>,
    ) -> ComponentDecl {
        ComponentDecl {
            id: dummy_id(seed),
            name: name.into(),
            role,
            source: ComponentSource::Embedded,
            imports: vec![],
            provides: provides.into_iter().map(String::from).collect(),
            consumes: consumes.into_iter().map(String::from).collect(),
            config: BTreeMap::new(),
        }
    }

    fn names<'m>(g: &Graph<'m>, ids: &[NodeId]) -> Vec<String> {
        ids.iter()
            .map(|id| g.node(*id).component.name.clone())
            .collect()
    }

    #[test]
    fn empty_manifest_is_valid() {
        let manifest = base_manifest(vec![]);
        let g = Graph::build(&manifest).unwrap();
        assert!(g.is_empty());
        assert_eq!(g.len(), 0);
        assert!(g.topological_order().is_empty());
        assert!(g.concurrent_batches().is_empty());
        assert!(g.verify_order().is_empty());
    }

    #[test]
    fn linear_producer_consumer_verify() {
        // producer("x") -> consumer(x, y) -> verifier(y)
        let manifest = base_manifest(vec![
            comp(1, "producer", ComponentRole::Produce, vec!["x"], vec![]),
            comp(
                2,
                "consumer",
                ComponentRole::Produce,
                vec!["y"],
                vec!["x"],
            ),
            comp(3, "verifier", ComponentRole::Verify, vec![], vec!["y"]),
        ]);

        let g = Graph::build(&manifest).unwrap();

        assert_eq!(
            names(&g, &g.topological_order()),
            vec!["producer", "consumer", "verifier"],
        );
        assert_eq!(g.concurrent_batches().len(), 3);
        // verify_order picks up only the single Verify component.
        assert_eq!(names(&g, &g.verify_order()), vec!["verifier"]);
    }

    #[test]
    fn diamond_shape_batches_correctly() {
        // A produces x, B produces y, both independent; C consumes both;
        // D verifies (consumes nothing but must run after C via explicit
        // edge). We use the *implicit* mode: D consumes an attribute C
        // provides.
        let manifest = base_manifest(vec![
            comp(1, "A", ComponentRole::Produce, vec!["x"], vec![]),
            comp(2, "B", ComponentRole::Produce, vec!["y"], vec![]),
            comp(
                3,
                "C",
                ComponentRole::Produce,
                vec!["combined"],
                vec!["x", "y"],
            ),
            comp(4, "D", ComponentRole::Verify, vec![], vec!["combined"]),
        ]);

        let g = Graph::build(&manifest).unwrap();

        let batches: Vec<Vec<String>> = g
            .concurrent_batches()
            .into_iter()
            .map(|b| names(&g, &b))
            .collect();
        assert_eq!(
            batches,
            vec![
                vec!["A".to_string(), "B".to_string()],
                vec!["C".to_string()],
                vec!["D".to_string()],
            ],
        );
        assert_eq!(names(&g, &g.verify_order()), vec!["D"]);
    }

    #[test]
    fn authorize_and_verify_both_in_verify_order() {
        // Producer feeds an authorize and a verify component. Both should
        // appear in verify_order in topological order.
        let manifest = base_manifest(vec![
            comp(1, "src", ComponentRole::Produce, vec!["ctx"], vec![]),
            comp(
                2,
                "grant",
                ComponentRole::Authorize,
                vec![],
                vec!["ctx"],
            ),
            comp(3, "check", ComponentRole::Verify, vec![], vec!["ctx"]),
        ]);

        let g = Graph::build(&manifest).unwrap();
        // Kahn level 0: [src]; level 1: [grant, check] (both consume
        // "ctx", so both have in-degree 1 and are eligible after src).
        // Manifest declaration order tie-breaks -> grant, check.
        assert_eq!(names(&g, &g.verify_order()), vec!["grant", "check"]);
    }

    #[test]
    fn cycle_detected_with_component_path() {
        // A consumes x, B produces x consumes y, A produces y.
        // Edges: A --y--> B; B --x--> A -> cycle A -> B -> A.
        let manifest = base_manifest(vec![
            comp(1, "A", ComponentRole::Produce, vec!["y"], vec!["x"]),
            comp(2, "B", ComponentRole::Produce, vec!["x"], vec!["y"]),
        ]);
        let err = Graph::build(&manifest).unwrap_err();
        match err {
            GraphError::Cycle { via } => {
                // DFS starts at A (manifest order), Gray-visits B via the
                // A -> B edge, then sees B -> A close the loop.
                assert_eq!(via, vec!["A".to_string(), "B".to_string()]);
            }
            other => panic!("expected Cycle, got {other:?}"),
        }
    }

    #[test]
    fn producer_conflict_reports_both_producers() {
        let manifest = base_manifest(vec![
            comp(1, "p1", ComponentRole::Produce, vec!["x"], vec![]),
            comp(2, "p2", ComponentRole::Produce, vec!["x"], vec![]),
            comp(3, "v", ComponentRole::Verify, vec![], vec!["x"]),
        ]);
        let err = Graph::build(&manifest).unwrap_err();
        match err {
            GraphError::ProducerConflict {
                attribute,
                producers,
            } => {
                assert_eq!(attribute, "x");
                assert_eq!(producers, vec!["p1".to_string(), "p2".to_string()]);
            }
            other => panic!("expected ProducerConflict, got {other:?}"),
        }
    }

    #[test]
    fn producer_conflict_ignored_in_explicit_mode() {
        // Two producers of "x" would be a conflict in implicit mode, but
        // an explicit graph takes ownership of wiring — the runtime does
        // not inspect provides/consumes for edges.
        let manifest = Manifest {
            graph: Some(ExecutionGraph {
                edges: vec![
                    GraphEdge {
                        from: "p1".into(),
                        to: "v".into(),
                    },
                    GraphEdge {
                        from: "p2".into(),
                        to: "v".into(),
                    },
                ],
                verify: vec!["v".into()],
                imports: vec![],
            }),
            ..base_manifest(vec![
                comp(1, "p1", ComponentRole::Produce, vec!["x"], vec![]),
                comp(2, "p2", ComponentRole::Produce, vec!["x"], vec![]),
                comp(3, "v", ComponentRole::Verify, vec![], vec!["x"]),
            ])
        };
        let g = Graph::build(&manifest).expect("explicit graph must not surface implicit conflict");
        assert_eq!(names(&g, &g.verify_order()), vec!["v"]);
    }

    #[test]
    fn explicit_graph_overrides_implicit_derivation() {
        // Implicit derivation would leave A and B independent (neither
        // consumes anything from the other), but the explicit graph
        // wires A -> B, forcing the topological order.
        let manifest = Manifest {
            graph: Some(ExecutionGraph {
                edges: vec![GraphEdge {
                    from: "A".into(),
                    to: "B".into(),
                }],
                verify: vec!["A".into(), "B".into()],
                imports: vec![],
            }),
            ..base_manifest(vec![
                // Declaration order deliberately B, A: without the
                // explicit edge, Kahn would emit both in level 0 in
                // declaration order [B, A]. With A -> B, A must precede.
                comp(1, "B", ComponentRole::Verify, vec![], vec![]),
                comp(2, "A", ComponentRole::Verify, vec![], vec![]),
            ])
        };
        let g = Graph::build(&manifest).unwrap();
        assert_eq!(names(&g, &g.topological_order()), vec!["A", "B"]);
        assert_eq!(names(&g, &g.verify_order()), vec!["A", "B"]);
    }

    #[test]
    fn explicit_graph_verify_role_mismatch() {
        let manifest = Manifest {
            graph: Some(ExecutionGraph {
                edges: vec![],
                verify: vec!["prod".into()],
                imports: vec![],
            }),
            ..base_manifest(vec![
                comp(1, "prod", ComponentRole::Produce, vec![], vec![]),
                comp(2, "v", ComponentRole::Verify, vec![], vec![]),
            ])
        };
        assert_eq!(
            Graph::build(&manifest).unwrap_err(),
            GraphError::GraphVerifyRoleMismatch("prod".into())
        );
    }

    #[test]
    fn explicit_graph_verify_unknown_name() {
        let manifest = Manifest {
            graph: Some(ExecutionGraph {
                edges: vec![],
                verify: vec!["ghost".into()],
                imports: vec![],
            }),
            ..base_manifest(vec![comp(
                1,
                "v",
                ComponentRole::Verify,
                vec![],
                vec![],
            )])
        };
        assert_eq!(
            Graph::build(&manifest).unwrap_err(),
            GraphError::UnknownVerifyName("ghost".into())
        );
    }

    #[test]
    fn explicit_graph_edge_endpoint_unknown() {
        let manifest = Manifest {
            graph: Some(ExecutionGraph {
                edges: vec![GraphEdge {
                    from: "a".into(),
                    to: "ghost".into(),
                }],
                verify: vec![],
                imports: vec![],
            }),
            ..base_manifest(vec![comp(
                1,
                "a",
                ComponentRole::Verify,
                vec![],
                vec![],
            )])
        };
        assert_eq!(
            Graph::build(&manifest).unwrap_err(),
            GraphError::UnknownVerifyName("ghost".into())
        );
    }

    #[test]
    fn explicit_graph_cycle_detected() {
        let manifest = Manifest {
            graph: Some(ExecutionGraph {
                edges: vec![
                    GraphEdge {
                        from: "A".into(),
                        to: "B".into(),
                    },
                    GraphEdge {
                        from: "B".into(),
                        to: "A".into(),
                    },
                ],
                verify: vec![],
                imports: vec![],
            }),
            ..base_manifest(vec![
                comp(1, "A", ComponentRole::Verify, vec![], vec![]),
                comp(2, "B", ComponentRole::Verify, vec![], vec![]),
            ])
        };
        match Graph::build(&manifest).unwrap_err() {
            GraphError::Cycle { via } => {
                assert_eq!(via, vec!["A".to_string(), "B".to_string()]);
            }
            other => panic!("expected Cycle, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_component_names_rejected() {
        let manifest = base_manifest(vec![
            comp(1, "twin", ComponentRole::Verify, vec![], vec![]),
            comp(2, "twin", ComponentRole::Verify, vec![], vec![]),
        ]);
        assert_eq!(
            Graph::build(&manifest).unwrap_err(),
            GraphError::DuplicateComponentName("twin".into())
        );
    }

    #[test]
    fn missing_producer_is_not_an_error() {
        // Per FC-0005: a consumer that names an attribute nobody provides
        // is still scheduled; ctx.get() will return none at runtime.
        let manifest = base_manifest(vec![comp(
            1,
            "solo",
            ComponentRole::Verify,
            vec![],
            vec!["missing"],
        )]);
        let g = Graph::build(&manifest).expect("missing producer is not a build-time error");
        assert_eq!(names(&g, &g.verify_order()), vec!["solo"]);
        assert_eq!(g.concurrent_batches().len(), 1);
    }

    #[test]
    fn successors_and_in_degree_reflect_edges() {
        // Producer -> Verifier through attribute "x".
        let manifest = base_manifest(vec![
            comp(1, "p", ComponentRole::Produce, vec!["x"], vec![]),
            comp(2, "v", ComponentRole::Verify, vec![], vec!["x"]),
        ]);
        let g = Graph::build(&manifest).unwrap();
        let p = NodeId(0);
        let v = NodeId(1);
        assert_eq!(g.successors(p), &[v]);
        assert!(g.successors(v).is_empty());
        assert_eq!(g.in_degree(p), 0);
        assert_eq!(g.in_degree(v), 1);
    }

    #[test]
    fn node_lookup_returns_borrowed_component() {
        let manifest = base_manifest(vec![comp(
            1,
            "only",
            ComponentRole::Verify,
            vec![],
            vec![],
        )]);
        let g = Graph::build(&manifest).unwrap();
        let node = g.node(NodeId(0));
        assert_eq!(node.id, NodeId(0));
        assert_eq!(node.component.name, "only");
        assert_eq!(node.role, ComponentRole::Verify);
    }

    #[test]
    fn manifest_declaration_order_ties_within_batch() {
        // Three independent verify components. Kahn level 0 should list
        // them in declaration order, and verify_order should preserve
        // that.
        let manifest = base_manifest(vec![
            comp(1, "third", ComponentRole::Verify, vec![], vec![]),
            comp(2, "first", ComponentRole::Verify, vec![], vec![]),
            comp(3, "second", ComponentRole::Verify, vec![], vec![]),
        ]);
        let g = Graph::build(&manifest).unwrap();
        assert_eq!(
            names(&g, &g.verify_order()),
            vec!["third", "first", "second"],
        );
        assert_eq!(g.concurrent_batches().len(), 1);
    }

    #[test]
    fn produce_explain_delegate_orders_filter_by_role() {
        // One of every role, plus a second Produce and a second Explain
        // to prove ordering follows topological order (which reduces to
        // manifest declaration order at Kahn level 0 when nothing has
        // any dependencies). Two Authorize nodes so we can assert
        // `authorize_order` returns both in declaration order.
        let manifest = base_manifest(vec![
            comp(1, "p1", ComponentRole::Produce, vec![], vec![]),
            comp(2, "v", ComponentRole::Verify, vec![], vec![]),
            comp(3, "e1", ComponentRole::Explain, vec![], vec![]),
            comp(4, "d1", ComponentRole::Delegate, vec![], vec![]),
            comp(5, "p2", ComponentRole::Produce, vec![], vec![]),
            comp(6, "e2", ComponentRole::Explain, vec![], vec![]),
            comp(7, "d2", ComponentRole::Delegate, vec![], vec![]),
            comp(8, "a1", ComponentRole::Authorize, vec![], vec![]),
            comp(9, "a2", ComponentRole::Authorize, vec![], vec![]),
        ]);
        let g = Graph::build(&manifest).unwrap();
        assert_eq!(names(&g, &g.produce_order()), vec!["p1", "p2"]);
        assert_eq!(names(&g, &g.explain_order()), vec!["e1", "e2"]);
        assert_eq!(names(&g, &g.delegate_order()), vec!["d1", "d2"]);
        assert_eq!(names(&g, &g.authorize_order()), vec!["a1", "a2"]);
        // verify_order sees Verify + Authorize; the new helpers do not
        // interfere with it.
        assert_eq!(names(&g, &g.verify_order()), vec!["v", "a1", "a2"]);
    }

    #[test]
    fn produce_explain_delegate_orders_respect_edges() {
        // producer("x") -> produce-consumer(consumes x) -> verifier(consumes y);
        // producer_two("y") is independent. The explain / delegate
        // roles hang off producer_two so they run in the second Kahn
        // batch (after producer_two runs), proving the helpers walk
        // topological order — not manifest declaration order alone.
        let manifest = base_manifest(vec![
            comp(1, "producer", ComponentRole::Produce, vec!["x"], vec![]),
            comp(2, "producer_two", ComponentRole::Produce, vec!["y"], vec![]),
            comp(
                3,
                "producer_consumer",
                ComponentRole::Produce,
                vec!["z"],
                vec!["x"],
            ),
            comp(4, "e", ComponentRole::Explain, vec![], vec!["y"]),
            comp(5, "d", ComponentRole::Delegate, vec![], vec!["y"]),
            comp(6, "v", ComponentRole::Verify, vec![], vec!["z"]),
        ]);
        let g = Graph::build(&manifest).unwrap();
        // Producer / producer_two are level 0 (declaration order); the
        // producer_consumer is level 1 alongside e and d. So the produce
        // helper sees producer, producer_two, producer_consumer.
        assert_eq!(
            names(&g, &g.produce_order()),
            vec!["producer", "producer_two", "producer_consumer"],
        );
        // e and d come after producer_two in declaration order at the
        // same Kahn level so both appear.
        assert_eq!(names(&g, &g.explain_order()), vec!["e"]);
        assert_eq!(names(&g, &g.delegate_order()), vec!["d"]);
    }

    #[test]
    fn multi_attribute_consumer_dedupes_edges() {
        // Consumer reads two attributes from the same producer — the
        // adjacency list should list the producer -> consumer edge only
        // once.
        let manifest = base_manifest(vec![
            comp(1, "p", ComponentRole::Produce, vec!["x", "y"], vec![]),
            comp(2, "c", ComponentRole::Verify, vec![], vec!["x", "y"]),
        ]);
        let g = Graph::build(&manifest).unwrap();
        assert_eq!(g.successors(NodeId(0)), &[NodeId(1)]);
        assert_eq!(g.in_degree(NodeId(1)), 1);
    }
}
