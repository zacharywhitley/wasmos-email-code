//! FV-009 enforcement — no production crate depends on
//! `cm-verification`.
//!
//! `ADR-0037 §FV-009`: the formal-verification orchestrator is a
//! dev-time tool. It must never be reachable from a production
//! binary. This module walks the workspace's resolved dependency
//! graph and names every workspace crate that pulls `cm-verification`
//! through a non-dev edge.
//!
//! Dev-deps are permitted (that is exactly how `cm-verification`
//! consumes `component-opt` and `wasmcm-*`); only `Normal` or
//! `Build` edges from a production crate to `cm-verification` are
//! regressions.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use cargo_metadata::{DependencyKind, Metadata, Package, PackageId, Resolve};

/// Name of the orchestrator crate; the one FV-009 forbids any
/// production crate from reaching through a Normal/Build edge.
pub const CM_VERIFICATION_CRATE: &str = "cm-verification";

/// Workspace crates that reach `cm-verification` through a
/// non-dev edge.
#[derive(Debug, Clone, Default)]
pub struct Fv009Consumers {
    /// Consumer crate name → shortest Normal/Build-only path to
    /// `cm-verification`.
    pub consumers: BTreeMap<String, String>,
}

impl Fv009Consumers {
    /// Walk the resolved graph and collect every forbidden consumer.
    pub fn find(metadata: &Metadata) -> Self {
        let resolve: &Resolve = match metadata.resolve.as_ref() {
            Some(r) => r,
            None => return Self::default(),
        };
        let package_by_id: HashMap<&PackageId, &Package> =
            metadata.packages.iter().map(|p| (&p.id, p)).collect();

        // Build a prod-only edge map: for each package, the ids of its
        // Normal + Build dependencies. Dev-deps are dropped — a dev
        // consumer of cm-verification is legitimate.
        let mut prod_deps_by_id: HashMap<&PackageId, Vec<&PackageId>> = HashMap::new();
        for node in &resolve.nodes {
            let edges: Vec<&PackageId> = node
                .deps
                .iter()
                .filter(|d| {
                    d.dep_kinds
                        .iter()
                        .any(|k| matches!(k.kind, DependencyKind::Normal | DependencyKind::Build))
                })
                .map(|d| &d.pkg)
                .collect();
            prod_deps_by_id.insert(&node.id, edges);
        }

        let workspace_ids: HashSet<&PackageId> = metadata.workspace_members.iter().collect();
        let mut consumers: BTreeMap<String, String> = BTreeMap::new();

        for member_id in &workspace_ids {
            let member_name = match package_by_id.get(member_id) {
                Some(pkg) => pkg.name.as_str(),
                None => continue,
            };
            if member_name == CM_VERIFICATION_CRATE {
                continue;
            }
            if let Some(path) = shortest_prod_path(
                member_id,
                &prod_deps_by_id,
                &package_by_id,
                CM_VERIFICATION_CRATE,
            ) {
                consumers.insert(member_name.to_string(), path);
            }
        }

        Self { consumers }
    }

    /// Human-readable error label on violation. Empty when clean.
    #[must_use]
    pub fn message(&self) -> String {
        if self.consumers.is_empty() {
            return String::new();
        }
        let mut s = String::from(
            "FV-009 violation: no production crate may depend on cm-verification (ADR-0037).\n",
        );
        for (name, path) in &self.consumers {
            s.push_str(&format!("  {name}: {path}\n"));
        }
        s.push_str(
            "Move the dep behind a dev-dependency, or carve the required\n\
             type into a separate pure-metadata crate consumed by both.\n",
        );
        s
    }

    /// `true` when no consumer was found.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.consumers.is_empty()
    }
}

fn shortest_prod_path<'a>(
    from: &'a PackageId,
    prod_deps: &HashMap<&'a PackageId, Vec<&'a PackageId>>,
    pkgs: &HashMap<&'a PackageId, &'a Package>,
    target_name: &str,
) -> Option<String> {
    let mut parent: HashMap<&PackageId, &PackageId> = HashMap::new();
    let mut visited: HashSet<&PackageId> = HashSet::new();
    let mut queue: VecDeque<&PackageId> = VecDeque::new();
    queue.push_back(from);
    visited.insert(from);
    let mut hit: Option<&PackageId> = None;
    while let Some(cur) = queue.pop_front() {
        if let Some(pkg) = pkgs.get(cur) {
            if pkg.name == target_name {
                hit = Some(cur);
                break;
            }
        }
        if let Some(edges) = prod_deps.get(cur) {
            for next in edges {
                if visited.insert(next) {
                    parent.insert(next, cur);
                    queue.push_back(next);
                }
            }
        }
    }
    let mut cur = hit?;
    let mut path = vec![pkgs.get(cur).map(|p| p.name.as_str()).unwrap_or("?")];
    while let Some(&prev) = parent.get(cur) {
        path.push(pkgs.get(prev).map(|p| p.name.as_str()).unwrap_or("?"));
        cur = prev;
    }
    path.reverse();
    Some(path.join(" -> "))
}

/// CI entry point for FV-009.
///
/// Returns `Ok(())` when no production crate reaches
/// `cm-verification` through a Normal/Build edge, and `Err(message)`
/// otherwise.
///
/// # Errors
///
/// Returns the formatted violation message as the Err payload.
pub fn enforce(metadata: &Metadata) -> Result<(), String> {
    let consumers = Fv009Consumers::find(metadata);
    if consumers.is_clean() {
        Ok(())
    } else {
        Err(consumers.message())
    }
}
