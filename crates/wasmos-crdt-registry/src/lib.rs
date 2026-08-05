//! Host-side registry + resolver for the `wasmos:crdt@0.1.0`
//! capability.
//!
//! Holds registered [`CrdtProvider`] values, picks one covering a
//! requested sub-cap set, and produces the explanation surface
//! wasmos-graph's Phase 6 pick-explanation eventually consumes.
//!
//! The resolver is deliberately small: rank + registration-order
//! tie-break, structured rejection when nothing matches. It does not
//! know about the `wasmos-capability` grammar (that lives in the
//! wasmos crate); a follow-up will map the outputs of this crate
//! into `Provider` / `ResolvedGraph` values there.
//!
//! # Shape
//!
//! ```no_run
//! use std::sync::Arc;
//! use wasmos_crdt_provider::SubCap;
//! use wasmos_crdt_registry::{CrdtRegistry, RankHint};
//!
//! # fn example(loro_provider: Arc<dyn wasmos_crdt_provider::CrdtProvider>,
//! #            yrs_provider: Arc<dyn wasmos_crdt_provider::CrdtProvider>) {
//! let mut reg = CrdtRegistry::new();
//! reg.register(loro_provider, RankHint::Prefer);
//! reg.register(yrs_provider, RankHint::Neutral);
//!
//! // Awareness is only served by yrs — resolver ignores loro's
//! // preferred rank because it doesn't cover the request.
//! let pick = reg
//!     .pick(&[SubCap::Doc, SubCap::Map, SubCap::Awareness])
//!     .expect("a provider covers this closure");
//! assert_eq!(pick.provider_id, "yrs");
//! # }
//! ```

#![forbid(unsafe_code)]

use std::fmt;
use std::sync::Arc;

use thiserror::Error;
use wasmos_crdt_provider::{CrdtDocument, CrdtProvider, SubCap};
use wasmos_crdt_types::{CrdtError, DocConfig};

// --- Rank hint ------------------------------------------------------

/// Registration-time hint for tie-breaking when more than one
/// provider covers a request. Matches the design's
/// `.rank(RankHint::Prefer)` language (§6, §11).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RankHint {
    /// Deprioritise this provider — only pick if nothing else covers.
    Fallback,
    /// Default. Registration-order tie-break within neutrals.
    #[default]
    Neutral,
    /// Prefer this provider whenever it covers the request.
    Prefer,
}

// --- Registry -------------------------------------------------------

/// A registered provider entry.
struct Entry {
    provider: Arc<dyn CrdtProvider>,
    rank: RankHint,
    /// Registration order — the deterministic tie-breaker inside a
    /// rank tier.
    seq: usize,
}

/// Host-side registry. Not `Send` on purpose — the design's provider
/// contract is single-instance, and wiring cross-thread sharing is
/// a wasmos-runtime concern outside this crate.
#[derive(Default)]
pub struct CrdtRegistry {
    entries: Vec<Entry>,
    next_seq: usize,
}

impl fmt::Debug for CrdtRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrdtRegistry")
            .field("providers", &self.provider_ids())
            .finish()
    }
}

impl CrdtRegistry {
    /// Fresh, empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a provider with a rank hint. Returns `self` for
    /// call-chaining at construction time.
    pub fn register(&mut self, provider: Arc<dyn CrdtProvider>, rank: RankHint) -> &mut Self {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.entries.push(Entry {
            provider,
            rank,
            seq,
        });
        self
    }

    /// Ids of every registered provider, in registration order.
    #[must_use]
    pub fn provider_ids(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|e| e.provider.id().to_string())
            .collect()
    }

    /// Number of registered providers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Pick a provider covering every sub-cap in `requested`.
    ///
    /// The resolution is deterministic:
    ///
    /// 1. Filter to providers whose `implements()` covers every
    ///    requested sub-cap.
    /// 2. Sort by [`RankHint`] descending
    ///    ([`RankHint::Prefer`] wins).
    /// 3. Break ties by registration order.
    ///
    /// A pick may still be [`PickReason::UniqueMatch`] even when
    /// multiple providers are registered — the `others` list on
    /// [`PickReason::ChosenByRank`] only fires when more than one
    /// provider covers the request.
    ///
    /// # Errors
    ///
    /// [`PickFailure`] describes every considered provider and which
    /// requested sub-cap ruled it out — the same shape wasmos-graph
    /// Phase 6 hands to consumers.
    pub fn pick(&self, requested: &[SubCap]) -> Result<Pick, PickFailure> {
        let mut matches: Vec<&Entry> = Vec::new();
        let mut rejections: Vec<ProviderRejection> = Vec::new();

        for entry in &self.entries {
            let covered = entry.provider.implements();
            let missing = requested.iter().find(|c| !covered.contains(c)).copied();
            match missing {
                Some(cap) => rejections.push(ProviderRejection {
                    provider_id: entry.provider.id().to_string(),
                    missing: cap,
                }),
                None => matches.push(entry),
            }
        }

        if matches.is_empty() {
            return Err(PickFailure {
                requested: requested.to_vec(),
                considered: rejections,
            });
        }

        // Sort by rank descending (Prefer wins), then by seq ascending
        // (earliest registration wins inside a tier).
        matches.sort_by(|a, b| b.rank.cmp(&a.rank).then_with(|| a.seq.cmp(&b.seq)));
        let winner = matches[0];
        let others: Vec<String> = matches
            .iter()
            .skip(1)
            .map(|e| e.provider.id().to_string())
            .collect();

        let reason = if others.is_empty() {
            PickReason::UniqueMatch
        } else {
            PickReason::ChosenByRank {
                rank: winner.rank,
                others,
            }
        };

        Ok(Pick {
            provider_id: winner.provider.id().to_string(),
            reason,
        })
    }

    /// Open a document.
    ///
    /// If `config.provider_id` is `Some`, that provider is used
    /// directly (subject to it being registered and covering the
    /// request). Otherwise the resolver picks per [`Self::pick`].
    ///
    /// # Errors
    ///
    /// [`OpenError`] discriminates between:
    /// - a pinned provider that isn't registered,
    /// - a pinned provider that misses a requested sub-cap,
    /// - the resolver failing to pick anything,
    /// - the picked provider's own `open` call failing.
    pub fn open(
        &self,
        config: DocConfig,
        requested: &[SubCap],
    ) -> Result<Box<dyn CrdtDocument>, OpenError> {
        let picked = if let Some(pinned) = &config.provider_id {
            self.entries
                .iter()
                .find(|e| e.provider.id() == pinned.as_str())
                .ok_or_else(|| OpenError::ProviderNotRegistered(pinned.clone()))?
                .provider
                .clone()
        } else {
            let pick = self.pick(requested).map_err(OpenError::PickFailed)?;
            self.entries
                .iter()
                .find(|e| e.provider.id() == pick.provider_id)
                .expect("resolver produced an id that came from our own entries")
                .provider
                .clone()
        };

        // Verify coverage — a pinned provider that doesn't cover
        // the sub-cap closure should fail here, not later in the
        // caller's sub-cap dispatch.
        let covered = picked.implements();
        if let Some(missing) = requested.iter().find(|c| !covered.contains(c)) {
            return Err(OpenError::PinnedProviderMissesSubCap {
                pinned: picked.id().to_string(),
                missing: *missing,
            });
        }

        picked.open(config).map_err(OpenError::OpenFailed)
    }
}

// --- Pick + failure shapes -----------------------------------------

/// A successful pick, with a structured explanation.
#[derive(Debug, Clone)]
pub struct Pick {
    pub provider_id: String,
    pub reason: PickReason,
}

#[derive(Debug, Clone)]
pub enum PickReason {
    /// This was the only provider covering the request.
    UniqueMatch,
    /// Multiple providers qualified; the winner beat `others` at
    /// `rank` (rank ties broken by registration order).
    ChosenByRank { rank: RankHint, others: Vec<String> },
}

impl fmt::Display for Pick {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.reason {
            PickReason::UniqueMatch => {
                write!(
                    f,
                    "picked {} (only registered provider covering the request)",
                    self.provider_id
                )
            }
            PickReason::ChosenByRank { rank, others } => {
                let others = if others.is_empty() {
                    "none".to_string()
                } else {
                    others.join(", ")
                };
                write!(
                    f,
                    "picked {} (rank {:?}; other qualifying providers: {})",
                    self.provider_id, rank, others
                )
            }
        }
    }
}

/// Structured "nothing qualifies" result. Used by wasmos-graph to
/// build the ResolvedGraph explanation surface (design §11 Phase 6).
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("no registered provider covers the requested sub-cap set")]
pub struct PickFailure {
    pub requested: Vec<SubCap>,
    pub considered: Vec<ProviderRejection>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRejection {
    pub provider_id: String,
    /// First uncovered sub-cap that ruled this provider out. Others
    /// may also be missing; the resolver reports the first one for
    /// message-length reasons.
    pub missing: SubCap,
}

impl PickFailure {
    /// Human-readable rendering — one line per considered provider.
    #[must_use]
    pub fn explain(&self) -> String {
        use std::fmt::Write as _;
        let requested: Vec<String> =
            self.requested.iter().map(|c| c.qualified()).collect();
        let mut out = format!(
            "no provider covers requested {{{}}}\n",
            requested.join(", ")
        );
        if self.considered.is_empty() {
            out.push_str("  (no providers registered)");
        } else {
            for r in &self.considered {
                let _ = writeln!(
                    &mut out,
                    "  - {} missing {}",
                    r.provider_id,
                    r.missing.qualified()
                );
            }
        }
        out
    }
}

// --- Open error -----------------------------------------------------

#[derive(Debug, Error)]
pub enum OpenError {
    #[error("provider {0:?} pinned by DocConfig but not registered")]
    ProviderNotRegistered(String),

    #[error(
        "pinned provider {pinned:?} does not cover requested sub-cap {}",
        missing.qualified()
    )]
    PinnedProviderMissesSubCap { pinned: String, missing: SubCap },

    #[error(transparent)]
    PickFailed(PickFailure),

    #[error("picked provider open() failed: {0}")]
    OpenFailed(CrdtError),
}

// --- Tests ----------------------------------------------------------

#[cfg(test)]
// See §12.5 note in the loro provider: `Box<dyn CrdtDocument>` does
// not implement `Debug`, so `.unwrap_err()` / `.expect_err()` won't
// resolve. `.err().expect(...)` reads similarly and works.
#[allow(clippy::err_expect)]
mod tests {
    use super::*;

    // A doc-only fake provider so unit tests don't depend on a real
    // backend crate. Real backend integration tests live in
    // `tests/two_provider_resolution.rs`.
    struct FakeProvider {
        id: &'static str,
        caps: &'static [SubCap],
    }

    impl CrdtProvider for FakeProvider {
        fn id(&self) -> &str {
            self.id
        }
        fn version(&self) -> semver::Version {
            semver::Version::new(0, 1, 0)
        }
        fn implements(&self) -> &'static [SubCap] {
            self.caps
        }
        fn open(&self, _config: DocConfig) -> Result<Box<dyn CrdtDocument>, CrdtError> {
            Err(CrdtError::Io("fake provider open".into()))
        }
    }

    fn fake(id: &'static str, caps: &'static [SubCap]) -> Arc<dyn CrdtProvider> {
        Arc::new(FakeProvider { id, caps })
    }

    #[test]
    fn empty_registry_pick_fails_with_no_considered() {
        let reg = CrdtRegistry::new();
        let err = reg.pick(&[SubCap::Doc]).expect_err("no providers");
        assert!(err.considered.is_empty());
        assert!(err.explain().contains("no providers registered"));
    }

    #[test]
    fn unique_match_when_only_one_covers() {
        let mut reg = CrdtRegistry::new();
        reg.register(
            fake("a", &[SubCap::Doc, SubCap::Map]),
            RankHint::Neutral,
        );
        reg.register(fake("b", &[SubCap::Doc]), RankHint::Neutral);
        let pick = reg.pick(&[SubCap::Doc, SubCap::Map]).unwrap();
        assert_eq!(pick.provider_id, "a");
        assert!(matches!(pick.reason, PickReason::UniqueMatch));
    }

    #[test]
    fn prefer_rank_wins_over_neutral() {
        let mut reg = CrdtRegistry::new();
        reg.register(
            fake("first", &[SubCap::Doc, SubCap::Map]),
            RankHint::Neutral,
        );
        reg.register(
            fake("second", &[SubCap::Doc, SubCap::Map]),
            RankHint::Prefer,
        );
        let pick = reg.pick(&[SubCap::Doc]).unwrap();
        assert_eq!(pick.provider_id, "second");
        match pick.reason {
            PickReason::ChosenByRank { rank, others } => {
                assert_eq!(rank, RankHint::Prefer);
                assert_eq!(others, vec!["first".to_string()]);
            }
            PickReason::UniqueMatch => panic!("expected ChosenByRank, got UniqueMatch"),
        }
    }

    #[test]
    fn registration_order_breaks_ties_inside_a_rank() {
        let mut reg = CrdtRegistry::new();
        reg.register(fake("first", &[SubCap::Doc]), RankHint::Neutral);
        reg.register(fake("second", &[SubCap::Doc]), RankHint::Neutral);
        let pick = reg.pick(&[SubCap::Doc]).unwrap();
        assert_eq!(pick.provider_id, "first");
    }

    #[test]
    fn fallback_is_last_resort() {
        let mut reg = CrdtRegistry::new();
        reg.register(fake("fb", &[SubCap::Doc]), RankHint::Fallback);
        reg.register(
            fake("neutral", &[SubCap::Doc]),
            RankHint::Neutral,
        );
        let pick = reg.pick(&[SubCap::Doc]).unwrap();
        assert_eq!(pick.provider_id, "neutral");
    }

    #[test]
    fn pick_failure_records_missing_cap_per_provider() {
        let mut reg = CrdtRegistry::new();
        reg.register(fake("no-map", &[SubCap::Doc]), RankHint::Neutral);
        reg.register(fake("no-text", &[SubCap::Doc, SubCap::Map]), RankHint::Neutral);
        let err = reg
            .pick(&[SubCap::Doc, SubCap::Map, SubCap::Text])
            .expect_err("nothing covers");
        assert_eq!(err.considered.len(), 2);
        assert_eq!(err.considered[0].provider_id, "no-map");
        assert_eq!(err.considered[0].missing, SubCap::Map);
        assert_eq!(err.considered[1].provider_id, "no-text");
        assert_eq!(err.considered[1].missing, SubCap::Text);
    }

    #[test]
    fn pick_display_produces_a_line_per_provider() {
        let mut reg = CrdtRegistry::new();
        reg.register(fake("a", &[SubCap::Doc]), RankHint::Neutral);
        reg.register(fake("b", &[SubCap::Doc, SubCap::Map]), RankHint::Neutral);
        let err = reg
            .pick(&[SubCap::Doc, SubCap::Text])
            .expect_err("nothing covers");
        let msg = err.explain();
        assert!(msg.contains("wasmos:crdt/text-ops@0.1.0"));
        assert!(msg.contains("- a missing"));
        assert!(msg.contains("- b missing"));
    }

    #[test]
    fn open_with_pinned_unknown_provider_errors() {
        let reg = CrdtRegistry::new();
        let cfg = DocConfig {
            document_id: "d".into(),
            provider_id: Some("nobody".into()),
            peer_id: None,
        };
        let err = reg
            .open(cfg, &[SubCap::Doc])
            .err()
            .expect("not registered");
        assert!(matches!(err, OpenError::ProviderNotRegistered(id) if id == "nobody"));
    }

    #[test]
    fn open_with_pinned_provider_missing_sub_cap_errors() {
        let mut reg = CrdtRegistry::new();
        reg.register(fake("bare", &[SubCap::Doc]), RankHint::Neutral);
        let cfg = DocConfig {
            document_id: "d".into(),
            provider_id: Some("bare".into()),
            peer_id: None,
        };
        let err = reg
            .open(cfg, &[SubCap::Doc, SubCap::Map])
            .err()
            .expect("misses map");
        match err {
            OpenError::PinnedProviderMissesSubCap { pinned, missing } => {
                assert_eq!(pinned, "bare");
                assert_eq!(missing, SubCap::Map);
            }
            other => panic!("expected PinnedProviderMissesSubCap, got {other:?}"),
        }
    }
}
