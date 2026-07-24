//! Layer 3 — the WasmOS resolver.
//!
//! Implements ADR 0001 (`docs/adr/0001-capability-resolved-assembly.md`)
//! Layer 3 verbatim. Given a `CapabilitySet` (bootstrap output) and a
//! flat list of `ProviderManifest`s (static metadata carried by each
//! adapter — see ADR §Consequences), the resolver picks exactly one
//! provider per interface. The chosen bindings are the "resolved
//! assembly."
//!
//! Two entry points share this crate:
//!
//! - Build-time: the `wasmos-resolve` binary in `src/bin/resolve.rs`.
//!   `tegmentum/wasmworkers` (vite/wrangler), `tegmentum/wasmbrowsers`
//!   (tsc/playwright), and native Rust builds all invoke it.
//! - Boot-time: `wasmos-runtime` will (in a later slice) link this
//!   library and call [`resolve`] at process start.
//!
//! Both modes parse the same JSON shapes over the same algorithm. The
//! crate has NO engine dependency — provider manifests are frozen
//! bytes; the resolver is a pure function.
//!
//! ## Algorithm (Layer 3, verbatim)
//!
//! 1. Compute `available` = the set of `caps.entries[].name` whose
//!    `available` flag is true.
//! 2. Collect the union of all `provides` entries across the manifests
//!    to enumerate the interfaces that need binding.
//! 3. For each interface, collect the candidate manifests that both
//!    declare that interface in `provides` AND whose `requires` set is
//!    a subset of `available`. Missing-requirement providers are
//!    silently filtered out — not an error.
//! 4. If no candidate survives for some interface, resolution fails
//!    with [`ResolveError::NoCandidate`]. Per ADR hard rule #8 this
//!    fires at build/boot, never at request time.
//! 5. Rank surviving candidates by the count of `enhanced-by`
//!    capabilities that are present in `available`; keep the top score.
//! 6. Break ties by `priority` (numerically highest wins); keep those.
//! 7. Break further ties per ADR Decided #4: if
//!    `config.preferred[interface]` names a survivor, pick it;
//!    otherwise pick the alphabetically first `name`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------
// Input types — serde-derived JSON projections of the ADR schemas.
// All external JSON is kebab-case; Rust field names stay snake_case.
// ---------------------------------------------------------------------

/// One entry in the CapabilitySet — the tri-state accessor tuple from
/// ADR Layer 2 for a single capability name. `native` and `available`
/// are independent (a capability can be `available` via a polyfill
/// without being `native`; a capability can be `native` on the engine
/// but not currently `available` if the host chose to withhold it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct CapabilityEntry {
    /// Capability name in the single vocabulary — `wasm:*`, `wasi:*`,
    /// `component-model[:*]`, `wasmos:*`, `resource-limits:*`,
    /// `<vendor>:*`. New prefixes require an ADR.
    pub name: String,
    /// True iff the underlying engine natively supports the feature.
    pub native: bool,
    /// True iff some provider is currently able to satisfy it. This is
    /// the flag the resolver actually reads.
    pub available: bool,
    /// Optional provider tag — after resolution the info-plane fills
    /// this in for observability. The resolver itself does not require
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// The full CapabilitySet as emitted by bootstrap. `source` names the
/// producer (`wasmworkers`, `wasmbrowsers`, `wasm-feature-detect`, a
/// native probe, etc.) for diagnostics only — the algorithm ignores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct CapabilitySet {
    pub entries: Vec<CapabilityEntry>,
    pub source: String,
}

impl CapabilitySet {
    /// The set of capability names whose `available` flag is true.
    /// This is the ONLY view of the CapabilitySet the algorithm uses
    /// (per ADR hard rule #7 nothing outside the resolver reads it).
    pub fn available_set(&self) -> BTreeSet<String> {
        self.entries
            .iter()
            .filter(|e| e.available)
            .map(|e| e.name.clone())
            .collect()
    }
}

/// One provider's manifest, mirroring the JSON schema pinned in the
/// ADR Consequences section. `name` is the provider's stable
/// identifier — for a `.wasm` adapter, its crate name; for a TS/npm
/// provider, its package name. It doubles as the alphabetic tiebreak
/// key in step 7 of the algorithm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ProviderManifest {
    pub name: String,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub enhanced_by: Vec<String>,
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default)]
    pub priority: u32,
}

/// Deployment-level resolver knobs — currently just the `preferred`
/// override map from ADR Decided #4. Maps an interface name (e.g.
/// `wasmos:runtime/component-model`) to the desired provider `name`
/// (e.g. `adapter-wasmtime`). Only consulted when the surviving-set
/// after enhanced-by ranking and priority tie-break still has more than
/// one candidate, and only if the named provider is one of the
/// survivors.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ResolveConfig {
    #[serde(default)]
    pub preferred: HashMap<String, String>,
}

// ---------------------------------------------------------------------
// Output types.
// ---------------------------------------------------------------------

/// One resolved binding — interface → provider `name`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Binding {
    pub interface: String,
    pub provider: String,
}

/// The full resolved assembly. Emitted deterministically (alphabetic on
/// `interface`) so build-time snapshots diff cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Resolved {
    pub bindings: Vec<Binding>,
}

// ---------------------------------------------------------------------
// Errors.
// ---------------------------------------------------------------------

/// Resolver failure modes. Missing-requirement providers are NOT an
/// error — per the ADR they are filtered out silently in step 3 of the
/// algorithm; the failure only bubbles up if that filtering leaves an
/// interface with zero candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// No provider survives requirement filtering for `interface`.
    /// `tried` lists every provider that declared it in `provides`, so
    /// diagnostics can tell the operator which requirements were the
    /// blockers.
    NoCandidate {
        interface: String,
        tried: Vec<String>,
    },
    /// Escape hatch for future variants (e.g. a `preferred` config
    /// referencing a provider that does not even exist). Not currently
    /// produced by [`resolve`] but reserved so downstream match sites
    /// stay non-exhaustive-safe.
    Other(String),
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolveError::NoCandidate { interface, tried } => {
                if tried.is_empty() {
                    write!(
                        f,
                        "no candidate provider for interface `{}` (no manifest declared it)",
                        interface
                    )
                } else {
                    write!(
                        f,
                        "no candidate provider for interface `{}` — tried [{}] but each had unmet `requires`",
                        interface,
                        tried.join(", ")
                    )
                }
            }
            ResolveError::Other(msg) => write!(f, "{}", msg),
        }
    }
}

impl std::error::Error for ResolveError {}

// ---------------------------------------------------------------------
// The algorithm.
// ---------------------------------------------------------------------

/// Resolve a set of providers against a CapabilitySet.
///
/// Pure — no I/O, no globals, deterministic for identical inputs. See
/// the module-level docstring for the algorithm in full.
pub fn resolve(
    caps: &CapabilitySet,
    providers: &[ProviderManifest],
    config: &ResolveConfig,
) -> Result<Resolved, ResolveError> {
    let available = caps.available_set();

    // Enumerate every interface any provider claims to provide, in
    // sorted order so output is deterministic and diffable.
    let mut interfaces: BTreeSet<&str> = BTreeSet::new();
    for m in providers {
        for iface in &m.provides {
            interfaces.insert(iface.as_str());
        }
    }

    let mut bindings: Vec<Binding> = Vec::with_capacity(interfaces.len());

    for interface in interfaces {
        // Step 3 — collect declarants (providers that name this
        // interface in `provides`), then keep only those whose
        // `requires` are all in `available`. `tried` remembers every
        // declarant regardless so the error message can be helpful.
        let mut tried: Vec<String> = Vec::new();
        let mut candidates: Vec<&ProviderManifest> = Vec::new();

        for m in providers {
            if !m.provides.iter().any(|p| p == interface) {
                continue;
            }
            tried.push(m.name.clone());
            if m.requires.iter().all(|r| available.contains(r)) {
                candidates.push(m);
            }
        }

        if candidates.is_empty() {
            // `tried` deduplicated only if a manifest is doubled in
            // input — unlikely in practice, but sort+dedup for
            // stable messages.
            tried.sort();
            tried.dedup();
            return Err(ResolveError::NoCandidate {
                interface: interface.to_string(),
                tried,
            });
        }

        // Step 5 — rank by count of matched enhanced-by. Keep the top
        // score.
        let scored: Vec<(usize, &ProviderManifest)> = candidates
            .iter()
            .map(|m| {
                let score = m
                    .enhanced_by
                    .iter()
                    .filter(|c| available.contains(c.as_str()))
                    .count();
                (score, *m)
            })
            .collect();

        let top_score = scored.iter().map(|(s, _)| *s).max().unwrap_or(0);
        let top_scored: Vec<&ProviderManifest> = scored
            .into_iter()
            .filter(|(s, _)| *s == top_score)
            .map(|(_, m)| m)
            .collect();

        // Step 6 — max priority wins the next round.
        let max_prio = top_scored.iter().map(|m| m.priority).max().unwrap_or(0);
        let mut survivors: Vec<&ProviderManifest> =
            top_scored.into_iter().filter(|m| m.priority == max_prio).collect();

        // Step 7 — deployment `preferred` override, then alphabetic.
        let chosen: &ProviderManifest = if survivors.len() == 1 {
            survivors.remove(0)
        } else if let Some(pref) = config.preferred.get(interface) {
            if let Some(idx) = survivors.iter().position(|m| &m.name == pref) {
                survivors.remove(idx)
            } else {
                // Preferred name absent from surviving set — the ADR
                // says alphabetic breaks the tie deterministically in
                // that case.
                survivors.sort_by(|a, b| a.name.cmp(&b.name));
                survivors.remove(0)
            }
        } else {
            survivors.sort_by(|a, b| a.name.cmp(&b.name));
            survivors.remove(0)
        };

        bindings.push(Binding {
            interface: interface.to_string(),
            provider: chosen.name.clone(),
        });
    }

    // interfaces was a BTreeSet iterated in order; bindings is already
    // sorted by `interface`. Belt-and-braces: sort again in case
    // future edits change the iteration source.
    let mut by_iface: BTreeMap<String, String> = BTreeMap::new();
    for b in bindings {
        by_iface.insert(b.interface, b.provider);
    }
    let bindings = by_iface
        .into_iter()
        .map(|(interface, provider)| Binding { interface, provider })
        .collect();

    Ok(Resolved { bindings })
}
