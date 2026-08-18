//! Layer 3 — the WasmOS resolver.
//!
//! Implements ADR 0001 (`docs/adr/ADR-0001-capability-resolved-assembly.md`)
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
//! 4. If `config.strict` names the interface, apply the hardware
//!    filter: keep only candidates whose `security_level == Some(
//!    SecurityLevel::Hardware)`. Unclassified providers (no
//!    `security-level` field) are treated as non-hardware and dropped
//!    — a deployment insisting on hardware for that interface must
//!    receive candidates that explicitly claim hardware. If nothing
//!    survives, resolution fails with
//!    [`ResolveError::NoHardwareProvider`] (distinct from
//!    `NoCandidate` so operators see immediately that a working
//!    provider EXISTED but was software).
//! 5. If no candidate survives at all, resolution fails with
//!    [`ResolveError::NoCandidate`]. Per ADR hard rule #8 both this
//!    and step 4 fire at build/boot, never at request time — no
//!    silent downgrade to a software fallback.
//! 6. Rank surviving candidates by the count of `enhanced-by`
//!    capabilities that are present in `available`; keep the top score.
//! 7. Break ties by `priority` (numerically highest wins); keep those.
//! 8. Break further ties per ADR Decided #4: if
//!    `config.preferred[interface]` names a survivor, pick it;
//!    otherwise pick the alphabetically first `name`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

/// Phase 5 boot-time resolver (ADR-0006 §31). Lives beside the
/// classic Layer-3 `resolve` entry and is consumed by
/// `wasmos-init::run_bootstrap` — see `system::SystemResolver`.
pub mod system;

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
/// producer (`wasmworkers`, `wasmbrowsers`, `feature-creature`, a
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
/// key in step 8 of the algorithm.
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
    /// Optional security posture — `hardware` asserts key material /
    /// trust roots terminate in a device (HSM/TPM/Enclave/TEE); `software`
    /// asserts everything happens in process memory. `None` means the
    /// provider has not classified itself and the strict-mode filter
    /// (step 4 of the algorithm) treats it as non-hardware.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_level: Option<SecurityLevel>,
}

/// Provider security classification — see the `security_level` field
/// on [`ProviderManifest`] and ADR 0001 Decided #7 (fail-closed
/// hardware-strict resolution).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecurityLevel {
    /// Key material / trust roots live in a hardware device (HSM, TPM,
    /// Secure Enclave, TEE, physical token) and never touch process
    /// memory in the clear.
    Hardware,
    /// Everything the provider does happens in process memory.
    /// SoftHSMv2, swtpm, on-disk keys, in-crate signers.
    Software,
}

/// Deployment-level resolver knobs.
///
/// `preferred` maps an interface name (e.g. `wasmos:runtime/component-model`)
/// to the desired provider `name` (e.g. `adapter-wasmtime`). Only
/// consulted when the surviving-set after enhanced-by ranking and
/// priority tie-break still has more than one candidate, and only if
/// the named provider is one of the survivors (ADR Decided #4).
///
/// `strict` is the set of interfaces for which the deployment refuses
/// to accept a software fallback (ADR Decided #7 — the "fail-closed
/// by intent" guardrail). For any interface in this set, the resolver
/// keeps only candidates whose `security_level == Some(Hardware)`;
/// providers that omit `security-level`, or set it to `software`, are
/// filtered out. If nothing survives that filter for a strict
/// interface, resolution fails with [`ResolveError::NoHardwareProvider`]
/// — distinct from `NoCandidate` so the operator can see that a
/// working provider EXISTED but was software.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ResolveConfig {
    #[serde(default)]
    pub preferred: HashMap<String, String>,
    #[serde(default)]
    pub strict: HashSet<String>,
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
    /// `interface` was in `config.strict` (hardware-required) but no
    /// candidate that survived `requires` filtering declared
    /// `security-level: "hardware"`. `software_candidates` lists the
    /// providers that WOULD have satisfied the interface if strict-mode
    /// were relaxed — a clear signal that the deployment is choosing
    /// fail-closed over an available software fallback. Per ADR hard
    /// rule #8 this fires at build/boot, never at request time.
    NoHardwareProvider {
        interface: String,
        software_candidates: Vec<String>,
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
            ResolveError::NoHardwareProvider {
                interface,
                software_candidates,
            } => {
                if software_candidates.is_empty() {
                    write!(
                        f,
                        "no hardware provider for interface `{}` (strict-mode requested, no software fallback available either)",
                        interface
                    )
                } else {
                    write!(
                        f,
                        "no hardware provider for interface `{}` — strict-mode filtered out [{}] because they declared security-level != hardware (or were unclassified); remove `{}` from ResolveConfig.strict to accept the software fallback",
                        interface,
                        software_candidates.join(", "),
                        interface,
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

        // Step 4 — hardware-strict filter. If the deployment insists
        // this interface be satisfied by a hardware-backed provider,
        // drop every survivor that is Software or Unclassified. If
        // that empties the set, fail with NoHardwareProvider (distinct
        // from NoCandidate so the operator sees that a working
        // software provider EXISTED but was rejected by intent).
        if config.strict.contains(interface) {
            let (hardware, software_or_unclassified): (
                Vec<&ProviderManifest>,
                Vec<&ProviderManifest>,
            ) = candidates
                .iter()
                .copied()
                .partition(|m| m.security_level == Some(SecurityLevel::Hardware));
            if hardware.is_empty() {
                let mut software_names: Vec<String> = software_or_unclassified
                    .into_iter()
                    .map(|m| m.name.clone())
                    .collect();
                software_names.sort();
                software_names.dedup();
                return Err(ResolveError::NoHardwareProvider {
                    interface: interface.to_string(),
                    software_candidates: software_names,
                });
            }
            candidates = hardware;
        }

        // Step 6 — rank by count of matched enhanced-by. Keep the top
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

        // Step 7 — max priority wins the next round.
        let max_prio = top_scored.iter().map(|m| m.priority).max().unwrap_or(0);
        let mut survivors: Vec<&ProviderManifest> = top_scored
            .into_iter()
            .filter(|m| m.priority == max_prio)
            .collect();

        // Step 8 — deployment `preferred` override, then alphabetic.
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
        .map(|(interface, provider)| Binding {
            interface,
            provider,
        })
        .collect();

    Ok(Resolved { bindings })
}
