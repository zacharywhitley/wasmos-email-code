//! `wasmos-runtime-dep-check` — mechanical enforcement of the
//! ADR-0029 section 26-28 architectural invariant:
//!
//! > No crate in the wasmos workspace may transitively depend on
//! > `wasmtime` / `wasmtime-wasi` / `wasmtime-wasi-http` unless it is
//! > on the approved-adapter allowlist.
//!
//! Two lists (see [`policy`]):
//!
//! - **Adapter allowlist** — the crates authorised to ship a
//!   wasmtime dep. Grows only when a new adapter lands
//!   (`wasmos-runtime-wasmtime-v48` today, `-edge` at Phase 6,
//!   `-native` when the escape hatch is needed). Every addition is
//!   an ADR-visible architectural decision.
//! - **Migration-exceptions list** — the crates that CURRENTLY
//!   depend on wasmtime and haven't been migrated to the abstraction
//!   yet. Drains as Phase 4 progresses. When empty, the abstraction
//!   is complete.
//!
//! ## Public API
//!
//! - [`load_workspace`] — parse `cargo metadata` for a given workspace
//!   manifest.
//! - [`WasmtimeConsumers::find`] — walk the graph and list every
//!   workspace crate with a transitive wasmtime dep.
//! - [`enforce`] — the CI/test entry point. Returns `Ok(())` when
//!   the observed consumers exactly match the union of allowlist +
//!   exceptions; returns `Err(Violation)` naming the specific
//!   drift when they don't.
//!
//! ## Behaviour under CI
//!
//! `enforce` is symmetric: both "a crate NOT on the union added a
//! wasmtime dep" and "a crate on the exceptions list no longer needs
//! one" are surfaced. The former is a regression; the latter is a
//! migration success that the operator forgot to record. Both should
//! block CI until reconciled.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

pub mod api_scan;
pub mod fv009;
pub mod policy;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use cargo_metadata::{DependencyKind, Metadata, MetadataCommand, Package, PackageId, Resolve};

/// The three wasmtime-related crate names we treat as
/// "wasmtime-family" for the boundary check. Any transitive dep on
/// any of these counts.
pub const WASMTIME_CRATES: &[&str] = &["wasmtime", "wasmtime-wasi", "wasmtime-wasi-http"];

/// Parse `cargo metadata --format-version 1` for the workspace whose
/// `Cargo.toml` is at `manifest_path`. Returns the raw
/// [`cargo_metadata::Metadata`] handle — subsequent analysis wraps
/// this.
pub fn load_workspace(manifest_path: &Path) -> Result<Metadata, cargo_metadata::Error> {
    MetadataCommand::new().manifest_path(manifest_path).exec()
}

/// The set of workspace crates that transitively depend on any
/// wasmtime-family crate. Computed once per workspace load.
#[derive(Debug, Clone)]
pub struct WasmtimeConsumers {
    /// Workspace crate name → the shortest path from that crate to a
    /// wasmtime dep, rendered as `crate -> intermediate -> wasmtime`.
    /// Used to produce a diagnostic when a policy violation appears.
    pub consumers: BTreeMap<String, String>,
}

impl WasmtimeConsumers {
    /// Walk the resolved graph and identify every workspace member
    /// that reaches a wasmtime-family crate.
    pub fn find(metadata: &Metadata) -> Self {
        // Build (id -> package) and (id -> deps) maps for the resolved
        // graph. `metadata.resolve` carries the resolved dependency
        // edges (as opposed to `packages[i].dependencies`, which is
        // the manifest-declared shape).
        let resolve: &Resolve = metadata
            .resolve
            .as_ref()
            .expect("cargo metadata always populates .resolve for a workspace");

        let package_by_id: HashMap<&PackageId, &Package> =
            metadata.packages.iter().map(|p| (&p.id, p)).collect();

        // Build TWO edge maps against the resolved graph:
        //
        // 1. `all_deps_by_id` — every resolved edge including dev-deps.
        //    Used when the BFS is stepping OUT OF the workspace member
        //    we started from: `cargo test -p <member>` builds that
        //    member's dev-deps, so a member reaches wasmtime via its
        //    own dev-dep even though no production consumer builds
        //    that path.
        // 2. `prod_deps_by_id` — only edges with at least one `Normal`
        //    or `Build` kind; dev-only edges dropped. Used for every
        //    hop AFTER the first, because a dev-dep of an
        //    intermediate package is only built when THAT package's
        //    tests are built, not when the starting member is.
        //
        // ADR-0029 Phase 4.3.a (2026-08-28): the earlier scan used
        // `n.dependencies` (all-in-one) at every hop, which meant a
        // consumer whose ONLY reach to wasmtime was through a
        // dev-dep-of-a-dep chain (e.g. `wasmos-sql -> wasmos-capability-
        // authority -> wasmos-runtime -> wasmtime`, where the last
        // hop is a dev-dep of cap-authority) was flagged even though
        // `cargo build -p wasmos-sql` never builds wasmtime. The
        // two-map split matches build-time reality without losing
        // sensitivity to a member's own dev-deps.
        let all_deps_by_id: HashMap<&PackageId, Vec<&PackageId>> = resolve
            .nodes
            .iter()
            .map(|n| (&n.id, n.dependencies.iter().collect()))
            .collect();
        let prod_deps_by_id: HashMap<&PackageId, Vec<&PackageId>> = resolve
            .nodes
            .iter()
            .map(|n| {
                let production_deps = n
                    .deps
                    .iter()
                    .filter(|d| {
                        d.dep_kinds.iter().any(|k| {
                            matches!(k.kind, DependencyKind::Normal | DependencyKind::Build)
                        })
                    })
                    .map(|d| &d.pkg)
                    .collect();
                (&n.id, production_deps)
            })
            .collect();

        // For each workspace member, run a BFS toward wasmtime-family
        // packages. Record the shortest path when found.
        let mut consumers = BTreeMap::new();
        for member_id in &metadata.workspace_members {
            let member = package_by_id[member_id];
            if let Some(path) = shortest_path_to_wasmtime(
                member_id,
                &package_by_id,
                &all_deps_by_id,
                &prod_deps_by_id,
            ) {
                consumers.insert(member.name.to_string(), path);
            }
        }
        Self { consumers }
    }

    /// The workspace crate names, sorted, in deterministic order.
    /// Useful for stable diff output.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.consumers.keys().map(String::as_str)
    }
}

/// BFS from `start` toward any wasmtime-family package. Returns
/// `Some(path)` where `path` is a `->` joined chain of package names
/// from `start` to the first wasmtime-family package reached.
///
/// The first hop out of `start` uses `all_deps_by_id` (dev-deps of
/// the starting member DO count — `cargo test -p <start>` builds
/// them). Every subsequent hop uses `prod_deps_by_id` (dev-deps of
/// interior nodes DO NOT count — those are only built when THAT
/// node's own tests are built). This is the semantics the
/// dep-boundary check actually wants; see the `find` comment for the
/// full rationale.
fn shortest_path_to_wasmtime(
    start: &PackageId,
    package_by_id: &HashMap<&PackageId, &Package>,
    all_deps_by_id: &HashMap<&PackageId, Vec<&PackageId>>,
    prod_deps_by_id: &HashMap<&PackageId, Vec<&PackageId>>,
) -> Option<String> {
    // Queue element: (node, path, distance from start). Distance
    // gates the dev-dep-visibility switch: distance 0 (still at
    // `start`) uses all-including-dev edges; distance >= 1 uses
    // production-only edges.
    let mut queue: std::collections::VecDeque<(PackageId, Vec<String>, usize)> =
        std::collections::VecDeque::new();
    let mut seen: BTreeSet<PackageId> = BTreeSet::new();
    let start_name = package_by_id
        .get(start)
        .map(|p| p.name.to_string())
        .unwrap_or_default();
    queue.push_back((start.clone(), vec![start_name], 0));
    seen.insert(start.clone());

    while let Some((node, path, distance)) = queue.pop_front() {
        let edges = if distance == 0 {
            all_deps_by_id
        } else {
            prod_deps_by_id
        };
        if let Some(deps) = edges.get(&node) {
            for dep in deps {
                if !seen.insert((*dep).clone()) {
                    continue;
                }
                let dep_name = package_by_id
                    .get(dep)
                    .map(|p| p.name.to_string())
                    .unwrap_or_default();
                let mut next_path = path.clone();
                next_path.push(dep_name.clone());

                if WASMTIME_CRATES.iter().any(|w| *w == dep_name.as_str()) {
                    return Some(next_path.join(" -> "));
                }

                queue.push_back(((*dep).clone(), next_path, distance + 1));
            }
        }
    }
    None
}

/// Result of an [`enforce`] check.
#[derive(Debug)]
pub struct Violation {
    /// Workspace crates with a wasmtime dep that are NOT on the
    /// allowlist and NOT on the migration-exceptions list. These are
    /// architectural regressions — a new consumer of wasmtime showed
    /// up in the workspace since the last CI run.
    pub unexpected: BTreeMap<String, String>,
    /// Crates that were on the migration-exceptions list but no
    /// longer have a wasmtime dep. Not a regression — a migration
    /// success — but recorded here so the operator drains the
    /// exceptions list.
    pub obsolete_exceptions: BTreeSet<String>,
}

impl Violation {
    /// True when there is nothing to reconcile. When [`enforce`]
    /// returns `Ok`, this is not consulted.
    pub fn is_clean(&self) -> bool {
        self.unexpected.is_empty() && self.obsolete_exceptions.is_empty()
    }
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.unexpected.is_empty() {
            writeln!(
                f,
                "Unexpected wasmtime consumers (add to allowlist OR remove the dep):"
            )?;
            for (name, path) in &self.unexpected {
                writeln!(f, "  {name}: {path}")?;
            }
        }
        if !self.obsolete_exceptions.is_empty() {
            writeln!(
                f,
                "Obsolete migration exceptions (drop from the exceptions list; the crate no longer depends on wasmtime):"
            )?;
            for name in &self.obsolete_exceptions {
                writeln!(f, "  {name}")?;
            }
        }
        Ok(())
    }
}

/// The CI entry point. Compares the observed set of wasmtime
/// consumers against the union of the allowlist + migration
/// exceptions.
///
/// - Returns `Ok(())` when the two sets match exactly.
/// - Returns `Err(Violation)` naming both unexpected consumers and
///   obsolete exceptions, so both directions of drift are surfaced
///   in one run.
pub fn enforce(metadata: &Metadata) -> Result<(), Violation> {
    let observed = WasmtimeConsumers::find(metadata);
    let allowlist: BTreeSet<&str> = policy::ADAPTER_ALLOWLIST.iter().copied().collect();
    let exceptions: BTreeSet<&str> = policy::MIGRATION_EXCEPTIONS.iter().copied().collect();
    let permitted: BTreeSet<&str> = allowlist.union(&exceptions).copied().collect();

    let mut unexpected = BTreeMap::new();
    for (name, path) in &observed.consumers {
        if !permitted.contains(name.as_str()) {
            unexpected.insert(name.clone(), path.clone());
        }
    }

    let observed_names: BTreeSet<&str> = observed.names().collect();
    let obsolete_exceptions: BTreeSet<String> = exceptions
        .iter()
        .filter(|e| !observed_names.contains(*e))
        .map(|e| e.to_string())
        .collect();

    let violation = Violation {
        unexpected,
        obsolete_exceptions,
    };
    if violation.is_clean() {
        Ok(())
    } else {
        Err(violation)
    }
}
