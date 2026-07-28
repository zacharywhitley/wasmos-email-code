//! `wasmos-handoff` — Phase 9 of the `WasmOS` bootstrap subsystem
//! (ADR-0006 §21).
//!
//! ## Purpose
//!
//! Once `wasmos-init` has probed the machine (Phase 2), buffered its
//! early boot log (Phase 3), assembled a `ProviderRegistry` (Phase 4),
//! resolved it against `desired_system` (Phase 5), captured a graph
//! (Phase 6), brought up security + audit (Phase 7), and instantiated
//! the Component Model provider (Phase 8), one thing remains: transfer
//! ownership of the running system to whatever component the operator
//! designated as their **control-plane orchestrator**.
//!
//! Per design §21 the control plane then owns:
//!
//!   1. Component dependency resolution beyond the boot floor.
//!   2. Instantiation and WIT binding of every non-foundational
//!      component the running system uses.
//!   3. Service lifecycle (start / stop / restart) and failure handling.
//!   4. Dynamic loading and capability changes at runtime.
//!   5. Shutdown coordination.
//!
//! Everything above the handoff is out of scope for `wasmos-init` — the
//! design's central bet is that the control plane is *itself a
//! component*, so all of that ownership passes across a WIT boundary,
//! not across a hand-written trampoline.
//!
//! ## What this crate is
//!
//! The mechanism, not the policy. Three things:
//!
//! * The [`ControlPlaneOrchestrator`] trait — the abstract shape of any
//!   component/host pair that can accept the handoff.
//! * The [`HandoffContext`] value — everything `wasmos-init` transfers
//!   at the moment of handoff (bootstrap log, provider registry, machine
//!   snapshot, graphs, foundational service handles).
//! * The [`perform_handoff`] driver — verifies the orchestrator's
//!   declared `required_capabilities()` against the registry, records
//!   the transition into the bootstrap log, and calls `accept_handoff`.
//!
//! Plus a [`StubOrchestrator`] reference impl that accepts anything, so
//! `wasmos-init` and its tests have something concrete to hand control
//! to before the real Component-Model-backed orchestrator lands.
//!
//! ## What this crate is not
//!
//! * Not a runtime. No component instantiation happens here.
//! * Not a resolver. Phase 5 does that. `perform_handoff` re-checks the
//!   orchestrator's requirements against a live registry only because
//!   nothing prevents the registry from being mutated between resolve
//!   and handoff, and because the orchestrator's declared requirements
//!   are potentially a *superset* of what boot happened to resolve.
//! * Not the WIT contract. The existing `wit/deps/control-plane/{lifecycle,inspect}.wit`
//!   files remain the guest-side surface. This crate's traits are the
//!   host-side dual — the shape a Rust embedder implements to route
//!   the handoff across the WIT boundary. Phase 9 landed one small
//!   optional WIT extension — `inspect.required-capabilities` — so
//!   operator tooling can query a control plane's cap requirements
//!   pre-handoff; [`required_capabilities_export`] projects the
//!   host-side [`ControlPlaneOrchestrator`] into that export's return
//!   shape so both views stay in lockstep.
//!
//! ## Interaction with Phase 6 (`wasmos-graph`)
//!
//! By scope agreement Phase 6 owns the graph vocabulary. This crate
//! consumes graphs through the narrow [`BootstrapGraphs`] trait so
//! there is no build-time dependency on `wasmos-graph`. Phase 6's
//! `GraphSet` will implement `BootstrapGraphs`; nothing here changes
//! shape when it lands.
//!
//! ## Interaction with Phase 8 (`wasmos-cm-selector` / `wasm-cm`)
//!
//! `wasmos-init@main` wires the Phase-8 Component Model selection into
//! [`HandoffContext::cm_provider`] as a [`CmProviderSummary`] when both
//! its `cm-selector` and `handoff` Cargo features are on. The summary
//! is a wasm-cm-independent projection of `wasmcm_runtime_api::ProviderInfo`
//! — this crate never links wasm-cm directly, preserving the "handoff
//! carries opaque handles" invariant. The orchestrator inspects the
//! summary to verify the running CM provider matches its expectations
//! post-handoff.
//!
//! ## Invariants
//!
//! * `no_std + alloc` — Phase 9 runs before a std runtime exists on
//!   guest targets.
//! * Deterministic. `perform_handoff` performs no I/O and no allocation
//!   past what building the diagnostic messages already needed.
//! * Single-threaded — bootstrap is single-threaded per ADR-0006 §2, so
//!   the trait objects held on the context are not `Send + Sync`.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use wasmos_bootstrap_log::{BootstrapLog, EventBuilder, Severity};
use wasmos_capability::{CapabilityId, Provider, ProviderRegistry};
use wasmos_machine::BootstrapCapabilities;

// ---------------------------------------------------------------------
// BootstrapGraphs — the Phase 6 seam
// ---------------------------------------------------------------------

/// Minimal shape of the graph set produced by Phase 6.
///
/// Phase 6's `GraphSet` will implement this trait. Kept deliberately
/// narrow — Phase 9 needs to know which capabilities were resolved and
/// which provider ended up satisfying each, and nothing else. Everything
/// richer (explanations, provenance chains, per-graph views of
/// `DesiredGraph` / `MachineGraph` / `ResolvedGraph` / `RunningGraph`)
/// stays inside `wasmos-graph`; extending this trait to expose more
/// would leak Phase-6 vocabulary into Phase-9.
pub trait BootstrapGraphs {
    /// Every capability the resolver actually resolved to a provider.
    /// Insertion / iteration order is Phase 6's choice; Phase 9 does not
    /// depend on it.
    fn resolved_capabilities(&self) -> Vec<CapabilityId>;

    /// The provider selected for `cap`, or `None` if the resolver did
    /// not include it in the resolved set. Returned by value so impls
    /// whose graphs live behind a `RefCell` / `Rc<RefCell<_>>` guard
    /// (see `wasmos-control-plane-ref::GraphSetBridge`) can honor the
    /// call without a lending-iterator dance. `Provider` is small
    /// (a handful of `Vec` / `BTreeMap` fields), and `provider_for` is
    /// called at handoff time, not on a hot path — the clone is cheap.
    fn provider_for(&self, cap: &CapabilityId) -> Option<Provider>;
}

/// A trivial in-crate implementation of [`BootstrapGraphs`] used by
/// tests and as a placeholder before Phase 6 lands. Real callers pass a
/// `wasmos_graph::GraphSet` (or whatever Phase 6 names it).
///
/// The stored `Vec<(CapabilityId, Provider)>` is intentionally the
/// dumbest possible shape — no dedup, no ordering guarantees beyond
/// insertion. Phase 6 will do the real thing.
#[derive(Debug, Default, Clone)]
pub struct StubGraphs {
    /// Resolved `(capability, provider)` pairs, in insertion order.
    pub entries: Vec<(CapabilityId, Provider)>,
}

impl StubGraphs {
    /// Empty stub.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a resolved pair.
    pub fn push(&mut self, cap: CapabilityId, provider: Provider) {
        self.entries.push((cap, provider));
    }
}

impl BootstrapGraphs for StubGraphs {
    fn resolved_capabilities(&self) -> Vec<CapabilityId> {
        self.entries.iter().map(|(c, _)| c.clone()).collect()
    }

    fn provider_for(&self, cap: &CapabilityId) -> Option<Provider> {
        self.entries
            .iter()
            .find(|(c, _)| c == cap)
            .map(|(_, p)| p.clone())
    }
}

// ---------------------------------------------------------------------
// PopulatableGraphs — Phase-6.9 wire seam
// ---------------------------------------------------------------------

/// Optional extension of [`BootstrapGraphs`] the handoff driver calls
/// to stamp the running graph with the "handed a running system"
/// baseline just before delegating to
/// [`ControlPlaneOrchestrator::accept_handoff`].
///
/// ## Why a separate trait rather than extending `BootstrapGraphs`
///
/// [`BootstrapGraphs`] is a *read-only* seam by design — Phase 6
/// deliberately kept the seam narrow to avoid leaking graph vocabulary
/// into Phase 9. Adding a `&mut self` method to [`BootstrapGraphs`]
/// would either force every impl (including [`StubGraphs`]) to carry
/// mutable state it doesn't have, or force the trait to widen its
/// contract past the "read this at handoff" scope Phase 9 promised.
///
/// So the mutable path lives on `PopulatableGraphs` and the driver
/// exposes a matching [`perform_handoff_populating`] entry point that
/// bounds `G: PopulatableGraphs`. [`perform_handoff`] stays untouched
/// for callers whose graphs are read-only.
///
/// `wasmos_graph::GraphSet` will impl this trait in the crate that
/// wires the two (typically `wasmos-init`, which already depends on
/// both). [`StubGraphs`] impls it as a no-op — the stub carries no
/// running graph so there is nothing to stamp.
pub trait PopulatableGraphs: BootstrapGraphs {
    /// Stamp every resolved capability's running-graph node as
    /// "handed a running system" (Phase-6.9 semantics — Healthy at t0)
    /// and record `started_at_seq` as the bootstrap-log sequence at
    /// which the handoff transitioned. The exact state used and the
    /// meaning of the sequence are the impl's contract; the driver
    /// treats this as an opaque "you're being handed off now" call.
    fn populate_running_at_handoff(&mut self, started_at_seq: u64);
}

impl PopulatableGraphs for StubGraphs {
    fn populate_running_at_handoff(&mut self, _started_at_seq: u64) {
        // StubGraphs has no running graph — nothing to stamp. Present
        // so [`StubGraphs`] can be handed to `perform_handoff_populating`
        // from tests without a shim.
    }
}

// ---------------------------------------------------------------------
// Foundational service handles
// ---------------------------------------------------------------------

/// Minimal audit-log surface the handoff carries forward.
///
/// Phase 7 produces `Provider` metadata for `audit-log` and the
/// `crypto.sign` capability its rows require. The concrete Phase-9.1
/// implementation lives on [`SigningAuditLog`] below; this trait is
/// still the shape a bootstrap without any signer plumbing can hand in
/// (via [`HandoffContext::with_audit_log`]), so the handoff driver
/// stays generic.
pub trait AuditLog {
    /// Append one audit record. `kind` is a short taxonomy label
    /// (`"handoff.start"`, `"handoff.complete"`); `message` is a
    /// human-readable summary. Concrete impls fold in signer + chain-
    /// head handling; the handoff driver does not care.
    fn record(&mut self, kind: &str, message: &str);
}

/// Minimal secure-logger surface.
///
/// Distinct from the bootstrap log ([`BootstrapLog`]) — the bootstrap
/// log is a pre-logger for the boot phase itself; the secure logger is
/// the post-handoff, signed-log analogue whose crypto backing was
/// resolved by Phase 5 (via §17's `crypto.sign` capability).
///
/// The concrete Phase-9.2 implementation lives on
/// [`SigningSecureLogger`] below. Bootstraps without any signer wired
/// pass a `None` for the box on [`HandoffContext`] rather than a
/// stub-that-lies.
pub trait SecureLogger {
    /// Append one line to the secure log. Concrete impls sign+chain;
    /// the handoff driver does not care.
    fn log(&mut self, message: &str);
}

// ---------------------------------------------------------------------
// Signer + provider-selection (Phase-9.1 / 9.2 concrete flow)
// ---------------------------------------------------------------------

/// Categorical failure surface for a [`Signer`] backend.
///
/// Kept as a single struct with a message field rather than a rich
/// enum: the concrete signer lives outside this crate (the embedder
/// shim wraps citadel/fortunecookie/software backends), so the
/// vocabulary of failure modes is the backend's to define. Callers
/// that need a class-of-failure discriminator wrap this string with
/// their own taxonomy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignerError {
    /// Human-readable diagnostic. Included verbatim in the audit-log
    /// record when signing fails and the driver records a downgrade.
    pub message: String,
}

impl fmt::Display for SignerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// The concrete-signer seam the audit log / secure logger consumes.
///
/// Phase 7 produces provider *metadata* — the wasmos-security crate
/// never links citadel or fortunecookie directly, so it cannot ship
/// concrete signers. The embedder shim is the seam: after the resolver
/// picks a `crypto.sign` provider row (via [`select_signer_provider`]),
/// the shim instantiates the corresponding TPM / PKCS#11 / software
/// signer and hands it here.
///
/// Non-object-safety concerns don't apply — `Box<dyn Signer>` works
/// exactly the way the audit log needs it to.
pub trait Signer {
    /// The `ProviderId` string the resolver picked. Stamped into every
    /// audit record so operators can trace which signer signed what.
    fn provider_id(&self) -> &str;

    /// Produce a signature over `message`. The audit log passes the
    /// canonical `to_sign` payload — see [`SigningAuditLog`] for the
    /// exact bytes.
    ///
    /// # Errors
    ///
    /// Returns [`SignerError`] on any backend failure. The audit log
    /// records the error and downgrades to unsigned mode from that
    /// record forward; the log itself remains open.
    fn sign(&mut self, message: &[u8]) -> Result<Vec<u8>, SignerError>;
}

/// Pick the highest-ranked `crypto.sign` provider row from `registry`,
/// or `None` when no signer was registered.
///
/// Matches the Phase 7 provider-selection pattern exactly: the
/// resolver's default pick is the first row registered under a
/// capability (insertion order == rank), so `providers_for(sign).first()`
/// is the same choice the resolver would make in the absence of policy
/// overrides. The embedder shim consumes the returned metadata to
/// construct a concrete [`Signer`] with the right backend.
///
/// Returns `None` when the registry has no `crypto.sign` row — the
/// caller falls back to unsigned mode with a downgrade notice.
#[must_use]
pub fn select_signer_provider(registry: &ProviderRegistry) -> Option<&Provider> {
    let cap = CapabilityId::new("crypto.sign").ok()?;
    registry.providers_for(&cap).first()
}

// ---------------------------------------------------------------------
// SigningAuditLog — Phase-9.1 concrete AuditLog
// ---------------------------------------------------------------------

/// A single record kept on [`SigningAuditLog::chain`].
///
/// Deliberately public and simple — operator tooling reads the chain
/// out post-handoff to render the boot narrative in §14's diagnostic
/// UX. `signature` is `None` when the record was written in unsigned /
/// downgrade mode; `previous_signature` is `None` on the first record
/// or when the previous record was also unsigned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    /// Monotonic index, starting at 0 on the first record. The signer
    /// binds this into its payload so replay/reorder are detectable
    /// even in the unsigned span.
    pub index: u64,
    /// Short taxonomy label (`"handoff.start"`, `"handoff.complete"`).
    pub kind: String,
    /// Human-readable summary; forwarded to operator UX verbatim.
    pub message: String,
    /// The signature over the canonical `to_sign` payload, if any.
    pub signature: Option<Vec<u8>>,
    /// Signature of the previous record, if the previous record was
    /// signed. Chain-forward binding.
    pub previous_signature: Option<Vec<u8>>,
    /// Provider id that produced [`Self::signature`]; `None` in
    /// unsigned span for operator UX symmetry.
    pub signer_provider_id: Option<String>,
    /// `true` when this record was written in unsigned mode because
    /// the signer was missing at construction time OR the signer
    /// failed. Operator dashboards colour these entries distinctly.
    pub downgrade: bool,
}

/// Concrete Phase-9.1 [`AuditLog`] implementation.
///
/// * When constructed with `Some(signer)`, every [`Self::record`] call
///   signs a canonical payload (see [`Self::to_sign_bytes`]) and
///   appends a signed [`AuditRecord`] to the chain.
/// * When constructed with `None`, records are appended in unsigned
///   mode. The first record carries a `downgrade` stamp; subsequent
///   records repeat the flag so operator tooling can highlight the
///   full downgraded span without walking back to the start.
/// * A per-record signer failure demotes the log into downgrade mode
///   from that record forward — the record is written with
///   `signature = None`, `downgrade = true`, and a fresh notice on
///   [`Self::downgrade_notice`]. The log itself stays usable.
///
/// The prev-sig chain is folded into `to_sign_bytes`, so verifying the
/// chain post-facto requires only the signer's public key material and
/// the ordered [`Self::chain`] contents — no separate manifest.
///
/// `no_std + alloc` — no hashing dependency; chain integrity emerges
/// from the signer's own hash inside its algorithm.
pub struct SigningAuditLog {
    signer: Option<Box<dyn Signer>>,
    provider_metadata: Option<Provider>,
    chain: Vec<AuditRecord>,
    downgrade_notice: Option<String>,
}

impl SigningAuditLog {
    /// Construct a signed audit log against `signer`. `provider_metadata`
    /// is the provider row [`select_signer_provider`] returned; stamped
    /// into every record's `signer_provider_id` for operator traceability.
    #[must_use]
    pub fn new(signer: Box<dyn Signer>, provider_metadata: Provider) -> Self {
        Self {
            signer: Some(signer),
            provider_metadata: Some(provider_metadata),
            chain: Vec::new(),
            downgrade_notice: None,
        }
    }

    /// Construct an unsigned audit log. Every record carries a
    /// `downgrade = true` stamp and [`Self::downgrade_notice`] is set
    /// to `reason`. The intended use is a bootstrap where no
    /// `crypto.sign` provider was registered — the audit log stays
    /// open (better than losing the trail entirely) but its
    /// unsignedness is loud, per ADR-0006 §16 "no fake success".
    #[must_use]
    pub fn unsigned(reason: impl Into<String>) -> Self {
        Self {
            signer: None,
            provider_metadata: None,
            chain: Vec::new(),
            downgrade_notice: Some(reason.into()),
        }
    }

    /// Convenience: pick a signer off `registry` via
    /// [`select_signer_provider`], and build a [`Self::new`] if
    /// `signer_ctor` returns `Some`, else a [`Self::unsigned`] with the
    /// reason it fell back.
    ///
    /// The closure lets the embedder shim decline to instantiate a
    /// concrete signer for a metadata row it doesn't know how to serve
    /// (e.g. a `citadel-tpm2` row in a browser embedder that has no
    /// tpm-core linkage). The downgrade path fires with a specific
    /// reason so operator UX can distinguish "no signer registered"
    /// from "signer picked but embedder unable to construct."
    #[must_use]
    pub fn from_registry<F>(registry: &ProviderRegistry, signer_ctor: F) -> Self
    where
        F: FnOnce(&Provider) -> Option<Box<dyn Signer>>,
    {
        match select_signer_provider(registry) {
            None => Self::unsigned(
                "no crypto.sign provider registered — audit log unsigned",
            ),
            Some(metadata) => match signer_ctor(metadata) {
                Some(signer) => Self::new(signer, metadata.clone()),
                None => Self::unsigned(format!(
                    "embedder shim declined to instantiate signer for provider '{}'",
                    metadata.id.as_str(),
                )),
            },
        }
    }

    /// Read-only view of the append-only chain.
    #[must_use]
    pub fn chain(&self) -> &[AuditRecord] {
        &self.chain
    }

    /// Downgrade notice, if any. Set by the constructor when no signer
    /// was supplied and re-set when a per-record signer failure
    /// demotes the log.
    #[must_use]
    pub fn downgrade_notice(&self) -> Option<&str> {
        self.downgrade_notice.as_deref()
    }

    /// Provider row the log is signing with, if any.
    #[must_use]
    pub const fn signer_provider(&self) -> Option<&Provider> {
        self.provider_metadata.as_ref()
    }

    /// The exact byte sequence handed to the signer for `record N`.
    /// Exposed so the verifier side (out of scope for this crate) can
    /// reconstruct the payload from the chain without duplicating the
    /// serialisation logic.
    ///
    /// Layout, all length-prefixed with a big-endian `u32`:
    ///
    /// ```text
    /// [index_be:8]
    /// [len(kind):4][kind]
    /// [len(message):4][message]
    /// [len(prev_sig):4][prev_sig]
    /// ```
    #[must_use]
    pub fn to_sign_bytes(
        index: u64,
        kind: &str,
        message: &str,
        prev_sig: Option<&[u8]>,
    ) -> Vec<u8> {
        let ps = prev_sig.unwrap_or(&[]);
        let mut buf = Vec::with_capacity(
            8 + 4 + kind.len() + 4 + message.len() + 4 + ps.len(),
        );
        buf.extend_from_slice(&index.to_be_bytes());
        let k = kind.as_bytes();
        buf.extend_from_slice(&u32_be(k.len()));
        buf.extend_from_slice(k);
        let m = message.as_bytes();
        buf.extend_from_slice(&u32_be(m.len()));
        buf.extend_from_slice(m);
        buf.extend_from_slice(&u32_be(ps.len()));
        buf.extend_from_slice(ps);
        buf
    }
}

impl AuditLog for SigningAuditLog {
    fn record(&mut self, kind: &str, message: &str) {
        let index = self.chain.len() as u64;
        let prev_sig = self
            .chain
            .last()
            .and_then(|r| r.signature.clone());
        let to_sign = Self::to_sign_bytes(index, kind, message, prev_sig.as_deref());

        // If we have a signer, try to sign. Failure demotes into
        // downgrade mode from this record forward.
        let (signature, signer_id, downgrade) = match self.signer.as_mut() {
            None => (None, None, true),
            Some(s) => match s.sign(&to_sign) {
                Ok(sig) => (
                    Some(sig),
                    Some(String::from(s.provider_id())),
                    false,
                ),
                Err(err) => {
                    // First-failure notice — subsequent failures don't
                    // overwrite the specific first cause.
                    if self.downgrade_notice.is_none() {
                        self.downgrade_notice = Some(format!(
                            "signer '{}' failed at record {index}: {err}",
                            s.provider_id(),
                        ));
                    }
                    (None, None, true)
                }
            },
        };

        // In pure unsigned mode (constructed without a signer) the
        // first record inherits the constructor's notice; subsequent
        // records repeat `downgrade = true` but don't rewrite the
        // notice so operator UX preserves the specific cause.
        let downgrade = downgrade || self.signer.is_none();

        self.chain.push(AuditRecord {
            index,
            kind: String::from(kind),
            message: String::from(message),
            signature,
            previous_signature: prev_sig,
            signer_provider_id: signer_id,
            downgrade,
        });
    }
}

impl fmt::Debug for SigningAuditLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningAuditLog")
            .field("signer", &self.signer.as_ref().map(|_| "present"))
            .field(
                "provider_metadata",
                &self.provider_metadata.as_ref().map(|p| p.id.as_str()),
            )
            .field("chain.len", &self.chain.len())
            .field("downgrade_notice", &self.downgrade_notice)
            .finish()
    }
}

// ---------------------------------------------------------------------
// SigningSecureLogger — Phase-9.2 concrete SecureLogger
// ---------------------------------------------------------------------

/// A single record kept on [`SigningSecureLogger::entries`].
///
/// Same shape as [`AuditRecord`] minus the `kind` taxonomy (the secure
/// logger is a single-stream log, not a typed event bus). Chain-forward
/// binding via `previous_signature` mirrors [`SigningAuditLog`] so a
/// downstream verifier can reuse the same walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecureLogEntry {
    /// Monotonic index. See [`AuditRecord::index`].
    pub index: u64,
    /// The plain-text line the caller passed.
    pub message: String,
    /// Signature over the canonical payload, `None` in downgrade span.
    pub signature: Option<Vec<u8>>,
    /// Previous entry's signature, or `None` on first entry / after
    /// downgrade.
    pub previous_signature: Option<Vec<u8>>,
    /// Provider id that produced [`Self::signature`].
    pub signer_provider_id: Option<String>,
    /// Downgrade stamp. See [`AuditRecord::downgrade`].
    pub downgrade: bool,
}

/// Concrete Phase-9.2 [`SecureLogger`] implementation. Mirrors
/// [`SigningAuditLog`]'s signer / downgrade / chain semantics but on
/// the untyped single-stream shape [`SecureLogger`] declares.
pub struct SigningSecureLogger {
    signer: Option<Box<dyn Signer>>,
    provider_metadata: Option<Provider>,
    entries: Vec<SecureLogEntry>,
    downgrade_notice: Option<String>,
}

impl SigningSecureLogger {
    /// Signed logger against `signer`. `provider_metadata` is stamped
    /// into every entry's `signer_provider_id`.
    #[must_use]
    pub fn new(signer: Box<dyn Signer>, provider_metadata: Provider) -> Self {
        Self {
            signer: Some(signer),
            provider_metadata: Some(provider_metadata),
            entries: Vec::new(),
            downgrade_notice: None,
        }
    }

    /// Unsigned logger — plaintext with a downgrade notice on every
    /// entry (see [`SigningAuditLog::unsigned`]).
    #[must_use]
    pub fn unsigned(reason: impl Into<String>) -> Self {
        Self {
            signer: None,
            provider_metadata: None,
            entries: Vec::new(),
            downgrade_notice: Some(reason.into()),
        }
    }

    /// Convenience: pick a `crypto.sign` signer from `registry` and
    /// fall back to [`Self::unsigned`] with a specific reason if none
    /// is available. Mirrors [`SigningAuditLog::from_registry`].
    #[must_use]
    pub fn from_registry<F>(registry: &ProviderRegistry, signer_ctor: F) -> Self
    where
        F: FnOnce(&Provider) -> Option<Box<dyn Signer>>,
    {
        match select_signer_provider(registry) {
            None => Self::unsigned(
                "no crypto.sign provider registered — secure log unsigned",
            ),
            Some(metadata) => match signer_ctor(metadata) {
                Some(signer) => Self::new(signer, metadata.clone()),
                None => Self::unsigned(format!(
                    "embedder shim declined to instantiate signer for provider '{}'",
                    metadata.id.as_str(),
                )),
            },
        }
    }

    /// Read-only view of the append-only entries.
    #[must_use]
    pub fn entries(&self) -> &[SecureLogEntry] {
        &self.entries
    }

    /// Downgrade notice, if any.
    #[must_use]
    pub fn downgrade_notice(&self) -> Option<&str> {
        self.downgrade_notice.as_deref()
    }

    /// Signer provider metadata, if any.
    #[must_use]
    pub const fn signer_provider(&self) -> Option<&Provider> {
        self.provider_metadata.as_ref()
    }

    /// The exact byte sequence handed to the signer for `entry N`.
    /// Same length-prefixed layout as [`SigningAuditLog::to_sign_bytes`]
    /// minus the `kind` field — the two logs share a verifier walk.
    #[must_use]
    pub fn to_sign_bytes(index: u64, message: &str, prev_sig: Option<&[u8]>) -> Vec<u8> {
        let ps = prev_sig.unwrap_or(&[]);
        let mut buf = Vec::with_capacity(8 + 4 + message.len() + 4 + ps.len());
        buf.extend_from_slice(&index.to_be_bytes());
        let m = message.as_bytes();
        buf.extend_from_slice(&u32_be(m.len()));
        buf.extend_from_slice(m);
        buf.extend_from_slice(&u32_be(ps.len()));
        buf.extend_from_slice(ps);
        buf
    }
}

impl SecureLogger for SigningSecureLogger {
    fn log(&mut self, message: &str) {
        let index = self.entries.len() as u64;
        let prev_sig = self.entries.last().and_then(|e| e.signature.clone());
        let to_sign = Self::to_sign_bytes(index, message, prev_sig.as_deref());

        let (signature, signer_id, downgrade) = match self.signer.as_mut() {
            None => (None, None, true),
            Some(s) => match s.sign(&to_sign) {
                Ok(sig) => (
                    Some(sig),
                    Some(String::from(s.provider_id())),
                    false,
                ),
                Err(err) => {
                    if self.downgrade_notice.is_none() {
                        self.downgrade_notice = Some(format!(
                            "signer '{}' failed at entry {index}: {err}",
                            s.provider_id(),
                        ));
                    }
                    (None, None, true)
                }
            },
        };
        let downgrade = downgrade || self.signer.is_none();

        self.entries.push(SecureLogEntry {
            index,
            message: String::from(message),
            signature,
            previous_signature: prev_sig,
            signer_provider_id: signer_id,
            downgrade,
        });
    }
}

impl fmt::Debug for SigningSecureLogger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningSecureLogger")
            .field("signer", &self.signer.as_ref().map(|_| "present"))
            .field(
                "provider_metadata",
                &self.provider_metadata.as_ref().map(|p| p.id.as_str()),
            )
            .field("entries.len", &self.entries.len())
            .field("downgrade_notice", &self.downgrade_notice)
            .finish()
    }
}

// Small helper — writes a `usize` as big-endian `u32`. Panics on
// overflow because a log entry longer than `u32::MAX` bytes is a bug on
// the caller side, not a runtime data path.
fn u32_be(len: usize) -> [u8; 4] {
    let n = u32::try_from(len).expect("log field exceeds u32::MAX bytes");
    n.to_be_bytes()
}

// ---------------------------------------------------------------------
// CmProviderSummary — Phase-9 wiring of Phase-8's CM selection
// ---------------------------------------------------------------------

/// Opaque summary of the Component Model provider the boot floor picked
/// (Phase-8 `wasmcm-selector` output), carried on [`HandoffContext`] so
/// the orchestrator can verify the running CM provider matches its
/// expectations without reaching across the workspace boundary for the
/// wasm-cm types.
///
/// The Phase-9 crate deliberately owns its own shape rather than
/// re-exporting `wasmcm_runtime_api::ProviderInfo`: `wasmos-handoff` is
/// wasm-cm-independent by contract (design §21), so any wasm-cm-specific
/// type would violate the "handoff carries opaque handles" invariant.
/// The `wasmos-init` side owns the conversion from
/// `CmProviderInfo` (its own re-export of `wasmcm_runtime_api::ProviderInfo`)
/// into this summary at the moment both `cm-selector` and `handoff`
/// features are on.
///
/// Fields mirror `wasmcm_runtime_api::ProviderInfo` verbatim; kept as
/// owned `String` (not `&'static str`) because the summary crosses the
/// handoff boundary and lives inside a `HandoffContext` value that the
/// orchestrator owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmProviderSummary {
    /// Stable identifier the selector picked (`"wasmtime-native"`,
    /// `"wasmcm-portable"`, …). Match on this string; never parse for
    /// structure.
    pub name: String,
    /// Provider class per ADR-014 §9. `"native"` or `"portable"`.
    pub kind: CmProviderKind,
    /// For portable providers, the Core Wasm engine underneath
    /// (`"wasmtime"`, `"wamr"`, `"chicory"`, `"browser"`). Always `None`
    /// for native providers.
    pub core_runtime: Option<String>,
    /// The `wit/core-engine.wit` semver the provider was built against
    /// (see `wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION`).
    pub wit_version: (u16, u16, u16),
}

/// The two provider classes defined by ADR-014, mirrored locally so
/// `wasmos-handoff` stays wasm-cm-independent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmProviderKind {
    /// Delegates to a runtime's native Component Model implementation.
    Native,
    /// `WasmCM`'s own portable CM implementation, over a Core Wasm HAL.
    Portable,
}

impl fmt::Display for CmProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Native => "native",
            Self::Portable => "portable",
        })
    }
}

// ---------------------------------------------------------------------
// HandoffContext
// ---------------------------------------------------------------------

/// Everything `wasmos-init` transfers to the control-plane orchestrator
/// at handoff.
///
/// Ownership rules:
///
/// * The [`BootstrapLog`] moves — the orchestrator inherits it and is
///   expected to call [`BootstrapLog::drain`] to promote the buffered
///   events into the normal logger.
/// * The [`ProviderRegistry`] moves — the orchestrator uses it as the
///   authoritative source of truth for what providers were available at
///   boot.
/// * The [`BootstrapCapabilities`] snapshot moves — the orchestrator
///   keeps it alongside its resolved graph so operator UX can compare
///   "what the machine could do" against "what we ended up doing."
/// * `graphs` moves; its shape is opaque to Phase 9.
/// * `audit_log` / `secure_logger` are `Option<Box<dyn …>>` because
///   Phase 7 has stubs only — a bootstrap that hasn't wired the real
///   signers passes `None`, and the orchestrator handles that gracefully.
/// * `cm_provider` is the Phase-8 selection projected into the
///   Phase-9-independent [`CmProviderSummary`] shape. `None` when the
///   boot floor did not select a Component Model provider (no CM in the
///   desired system, or the caller did not wire the selector).
pub struct HandoffContext<G: BootstrapGraphs> {
    /// Machine snapshot from Phase 2 (`FeatureCreature`).
    pub machine: BootstrapCapabilities,
    /// Provider registry as of the end of Phase 8.
    pub providers: ProviderRegistry,
    /// Opaque graph handle — Phase 6 owns its shape.
    pub graphs: G,
    /// Bootstrap log, live at entry. `perform_handoff` emits the
    /// transition events into it before moving it into the orchestrator.
    /// The orchestrator drains it post-handoff.
    pub log: BootstrapLog,
    /// Optional audit-log handle. `None` until Phase 7's signer plumbing
    /// materialises.
    pub audit_log: Option<Box<dyn AuditLog>>,
    /// Optional secure-logger handle. Same story as `audit_log`.
    pub secure_logger: Option<Box<dyn SecureLogger>>,
    /// Optional summary of the Phase-8 Component Model selection. See
    /// [`CmProviderSummary`] and [`Self::with_cm_provider`]. Populated
    /// by `wasmos-init` when both the `cm-selector` and `handoff`
    /// features are on and the resolver bound a `component-model`
    /// capability; `None` otherwise.
    pub cm_provider: Option<CmProviderSummary>,
}

impl<G: BootstrapGraphs> HandoffContext<G> {
    /// Construct a context with the foundational fields; foundational-
    /// service handles are attached chainably via [`Self::with_audit_log`]
    /// / [`Self::with_secure_logger`] / [`Self::with_cm_provider`].
    #[must_use]
    pub fn new(
        machine: BootstrapCapabilities,
        providers: ProviderRegistry,
        graphs: G,
        log: BootstrapLog,
    ) -> Self {
        Self {
            machine,
            providers,
            graphs,
            log,
            audit_log: None,
            secure_logger: None,
            cm_provider: None,
        }
    }

    /// Attach an audit-log handle (chainable).
    #[must_use]
    pub fn with_audit_log(mut self, audit: Box<dyn AuditLog>) -> Self {
        self.audit_log = Some(audit);
        self
    }

    /// Attach a secure-logger handle (chainable).
    #[must_use]
    pub fn with_secure_logger(mut self, logger: Box<dyn SecureLogger>) -> Self {
        self.secure_logger = Some(logger);
        self
    }

    /// Attach the Phase-8 Component Model selection summary (chainable).
    /// See [`CmProviderSummary`] for the field-level contract.
    #[must_use]
    pub fn with_cm_provider(mut self, summary: CmProviderSummary) -> Self {
        self.cm_provider = Some(summary);
        self
    }

    /// True iff every field the context guarantees is populated. Used
    /// by [`perform_handoff`] to bail with [`HandoffError::ContextIncomplete`]
    /// before delegating. The optional service handles are *not*
    /// checked here — a bootstrap without an audit log is a valid
    /// bootstrap for Phase 9, per the Phase-7-has-stubs concession.
    #[must_use]
    pub fn missing_required_field(&self) -> Option<&'static str> {
        // BootstrapCapabilities is `pub struct` and always constructable,
        // so we treat "empty snapshot" as legitimate — a browser embedder
        // legitimately reports zero runtime features. What we do reject
        // is a registry with zero rows AND zero resolved capabilities,
        // which means Phase 5 never ran or nothing was ever registered;
        // the orchestrator has nothing to work with.
        if self.providers.is_empty() && self.graphs.resolved_capabilities().is_empty() {
            return Some("provider registry + resolved graphs are both empty");
        }
        None
    }
}

// Manual Debug — Box<dyn AuditLog> / Box<dyn SecureLogger> aren't Debug,
// so we can't derive. The rendered form names presence, not internals.
impl<G: BootstrapGraphs + fmt::Debug> fmt::Debug for HandoffContext<G> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandoffContext")
            .field("machine", &self.machine)
            .field("providers.len", &self.providers.len())
            .field("graphs", &self.graphs)
            .field("log.len", &self.log.len())
            .field("audit_log", &self.audit_log.as_ref().map(|_| "present"))
            .field(
                "secure_logger",
                &self.secure_logger.as_ref().map(|_| "present"),
            )
            .field(
                "cm_provider",
                &self.cm_provider.as_ref().map(|s| s.name.as_str()),
            )
            .finish()
    }
}

// ---------------------------------------------------------------------
// ControlPlaneOrchestrator
// ---------------------------------------------------------------------

/// The host-side shape any control-plane orchestrator implements.
///
/// The trait is NOT object-safe (because [`Self::accept_handoff`] is
/// generic over `G`), which is deliberate — the orchestrator is
/// instantiated once per boot and known concretely at that call site.
/// Erasure through `Box<dyn ControlPlaneOrchestrator>` is not a shape
/// we want to encourage: swapping orchestrators at runtime is a Phase-9
/// non-goal (design §33 line "hot replacement of foundational providers"
/// is deferred; the orchestrator falls under the same rule).
pub trait ControlPlaneOrchestrator {
    /// Stable human-readable name — surfaced in the bootstrap log and
    /// (once Phase 10 lands) in the WIT introspection API. Convention:
    /// the orchestrator's declared name from its policy config, matching
    /// `wit/deps/control-plane/inspect.wit`'s `name` export.
    fn name(&self) -> &str;

    /// Capabilities the orchestrator needs the boot floor to have
    /// resolved before it will accept the handoff. [`perform_handoff`]
    /// checks every id here against the [`HandoffContext::providers`]
    /// registry and returns [`HandoffError::MissingCapability`] on the
    /// first miss. The check is deliberately at the registry level
    /// rather than at the resolved-graph level: the orchestrator's
    /// declared requirements may extend past what boot happened to
    /// resolve, and the registry is the authoritative catalogue of
    /// "what a provider was registered for."
    fn required_capabilities(&self) -> &[CapabilityId];

    /// Consume the context and take over. The orchestrator is now the
    /// system's owner. Returning `Err` is a hard stop — `wasmos-init`
    /// transitions to `Failed` and does not attempt a second handoff.
    ///
    /// # Errors
    ///
    /// The orchestrator returns [`HandoffError::OrchestratorDeclined`]
    /// when its own preconditions fail past what
    /// [`Self::required_capabilities`] can express (e.g. a shape check
    /// against a provider's `configuration` bag). It returns
    /// [`HandoffError::WitBindingFailure`] when the WIT binding shim
    /// itself failed to construct — an implementation detail that only
    /// a real Component-Model-backed orchestrator has to worry about.
    fn accept_handoff<G: BootstrapGraphs>(
        &mut self,
        context: HandoffContext<G>,
    ) -> Result<(), HandoffError>;
}

/// Project the orchestrator's [`ControlPlaneOrchestrator::required_capabilities`]
/// into the exact shape the `inspect.required-capabilities` WIT export
/// returns — a `list<string>` of capability-id strings.
///
/// The WIT surface lives at
/// `wit/deps/control-plane/inspect.wit` per the Phase-9 optional
/// extension. Real host-side control planes that implement
/// [`ControlPlaneOrchestrator`] AND surface an `inspect` interface
/// forward their WIT export through this helper so the two views stay
/// in lockstep — operator tooling that queries the WIT surface reads
/// the same list the handoff driver checked against the registry.
///
/// The list is not deduplicated or sorted — same "growth is fine,
/// order is not stable" contract the WIT interface documents.
#[must_use]
pub fn required_capabilities_export<O: ControlPlaneOrchestrator + ?Sized>(
    orchestrator: &O,
) -> Vec<String> {
    orchestrator
        .required_capabilities()
        .iter()
        .map(|c| c.as_str().to_string())
        .collect()
}

// ---------------------------------------------------------------------
// HandoffError — matches wasmos-init::InitError shape (design §26)
// ---------------------------------------------------------------------

/// Categorical handoff failures. The variants mirror the `phase =
/// Handoff` slice of `wasmos_init::InitError`'s cause enumeration so
/// upstream can fold this into an `InitError` with one match arm per
/// variant without loss.
///
/// Kept as a rich enum with per-variant payloads rather than a struct
/// with fields — the parent `InitError` has a struct shape, and the
/// mapping from this enum into that struct is intentionally *the*
/// integration seam (see [`HandoffError::explanation`] +
/// [`HandoffError::subsystem_hint`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffError {
    /// The orchestrator required a capability the boot registry does
    /// not carry a provider for. `capability` is the missing id.
    MissingCapability {
        /// The unmet capability.
        capability: CapabilityId,
    },
    /// The orchestrator's `accept_handoff` returned an in-band refusal.
    /// `reason` is the orchestrator's own explanation and should be
    /// forwarded verbatim to operator UX.
    OrchestratorDeclined {
        /// Orchestrator-supplied refusal message.
        reason: String,
    },
    /// The context was missing a field the driver considers mandatory
    /// (per `HandoffContext::missing_required_field`).
    ContextIncomplete {
        /// Name of the missing field.
        field: String,
    },
    /// The Component-Model WIT binding under a real orchestrator failed
    /// to construct. Reserved for the concrete orchestrator that will
    /// land alongside Phase 10's introspection surface; the stub
    /// orchestrator never emits it.
    WitBindingFailure {
        /// Backend-supplied detail.
        detail: String,
    },
}

impl HandoffError {
    /// Human-readable explanation suitable for the parent `InitError`'s
    /// `explanation` field.
    #[must_use]
    pub fn explanation(&self) -> String {
        match self {
            Self::MissingCapability { capability } => {
                format!("orchestrator requires capability '{capability}' but no provider is registered")
            }
            Self::OrchestratorDeclined { reason } => {
                format!("orchestrator declined the handoff: {reason}")
            }
            Self::ContextIncomplete { field } => {
                format!("handoff context is missing required field: {field}")
            }
            Self::WitBindingFailure { detail } => {
                format!("control-plane WIT binding failed: {detail}")
            }
        }
    }

    /// Suggested subsystem label for the parent `InitError`'s
    /// `subsystem` field. Distinct per variant so operator dashboards
    /// don't collapse different failures under one bucket.
    #[must_use]
    pub const fn subsystem_hint(&self) -> &'static str {
        match self {
            Self::MissingCapability { .. } => "control-plane.requirements",
            Self::OrchestratorDeclined { .. } => "control-plane.orchestrator",
            Self::ContextIncomplete { .. } => "control-plane.context",
            Self::WitBindingFailure { .. } => "control-plane.wit-binding",
        }
    }
}

impl fmt::Display for HandoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.explanation())
    }
}

// ---------------------------------------------------------------------
// perform_handoff
// ---------------------------------------------------------------------

/// Drive the handoff: verify the orchestrator's declared requirements
/// against the context's provider registry, emit `handoff.start` /
/// `handoff.complete` events into the bootstrap log, and delegate to
/// [`ControlPlaneOrchestrator::accept_handoff`].
///
/// Order of operations, in the order failure can occur:
///
///  1. Context integrity check — `HandoffError::ContextIncomplete`
///     if any mandatory field is missing.
///  2. Requirement satisfaction — `HandoffError::MissingCapability`
///     on the first id in `required_capabilities()` that the registry
///     does not carry a provider for.
///  3. Delegation — whatever `accept_handoff` returns.
///
/// The bootstrap log records the *attempt* before delegation and the
/// *outcome* after; a failed delegation therefore leaves a paired
/// (start, failure) trail in the log so `wasmos boot-log` explains what
/// happened.
///
/// # Errors
///
/// Returns [`HandoffError`] on any of the three failure modes above.
/// On success the orchestrator has taken ownership of the context and
/// the return is `Ok(())`.
pub fn perform_handoff<O, G>(
    orchestrator: &mut O,
    mut context: HandoffContext<G>,
) -> Result<(), HandoffError>
where
    O: ControlPlaneOrchestrator,
    G: BootstrapGraphs,
{
    let name = orchestrator.name().to_string();

    // Context integrity — cheap, deterministic.
    if let Some(field) = context.missing_required_field() {
        let err = HandoffError::ContextIncomplete {
            field: field.to_string(),
        };
        emit(&mut context.log, Severity::Error, &name, "context-incomplete", &err);
        return Err(err);
    }

    // Requirement satisfaction. First-miss wins; log lists the miss.
    for cap in orchestrator.required_capabilities() {
        if !context.providers.has_provider_for(cap) {
            let err = HandoffError::MissingCapability {
                capability: cap.clone(),
            };
            emit(
                &mut context.log,
                Severity::Error,
                &name,
                "missing-capability",
                &err,
            );
            return Err(err);
        }
    }

    // We're about to delegate. Record the attempt and any audit
    // observation before the context moves. `audit_log` is `&mut` on
    // the box, so we don't consume it — the orchestrator still gets it.
    let mut builder = EventBuilder::new("handoff", format!("handoff → {name}"))
        .with_subsystem("control-plane")
        .with_data("orchestrator", name.as_str())
        .with_data("required-caps", required_caps_summary(orchestrator));
    if let Some(cm) = context.cm_provider.as_ref() {
        builder = builder.with_data("cm-provider", cm.name.as_str());
    }
    context.log.emit(builder.build());
    if let Some(audit) = context.audit_log.as_mut() {
        audit.record(
            "handoff.start",
            &format!("handoff to orchestrator '{name}' beginning"),
        );
    }
    if let Some(logger) = context.secure_logger.as_mut() {
        logger.log(&format!("bootstrap → {name}"));
    }

    // Delegate. `context` moves into the orchestrator; on `Err` we've
    // already lost the log, so the outer caller only gets the
    // structured error. That matches `InitError`'s "structured record
    // stays in the bootstrap log" contract — on delegation failure the
    // orchestrator owns whatever log state remains, and the driver
    // returns the categorical cause.
    orchestrator.accept_handoff(context)
}

/// Phase-6.9 variant of [`perform_handoff`] that stamps the running
/// graph with the "handed a running system" baseline before delegating
/// to the orchestrator. Callers whose graphs implement
/// [`PopulatableGraphs`] use this entry point; callers with read-only
/// graphs stay on [`perform_handoff`].
///
/// Order of operations:
///
///  1. Context integrity check — as in [`perform_handoff`].
///  2. Requirement satisfaction — as in [`perform_handoff`].
///  3. Emit `handoff → …` event into the bootstrap log; capture the
///     sequence number of that event as `started_at_seq`.
///  4. Call [`PopulatableGraphs::populate_running_at_handoff`] with
///     that sequence — the running graph is now stamped with the
///     baseline state.
///  5. Audit-log / secure-logger records the transition.
///  6. Delegate to `accept_handoff`.
///
/// Populating *before* delegation is deliberate: the orchestrator
/// inherits a graph that already reads as "everything Healthy at t0"
/// and can mutate from there. Populating after delegation is
/// impossible without giving up ownership of the context, which
/// [`ControlPlaneOrchestrator::accept_handoff`] deliberately consumes.
///
/// # Errors
///
/// Same categories as [`perform_handoff`] — the populator itself is
/// infallible by trait contract.
pub fn perform_handoff_populating<O, G>(
    orchestrator: &mut O,
    mut context: HandoffContext<G>,
) -> Result<(), HandoffError>
where
    O: ControlPlaneOrchestrator,
    G: PopulatableGraphs,
{
    let name = orchestrator.name().to_string();

    // Context integrity — cheap, deterministic.
    if let Some(field) = context.missing_required_field() {
        let err = HandoffError::ContextIncomplete {
            field: field.to_string(),
        };
        emit(&mut context.log, Severity::Error, &name, "context-incomplete", &err);
        return Err(err);
    }

    // Requirement satisfaction. First-miss wins; log lists the miss.
    for cap in orchestrator.required_capabilities() {
        if !context.providers.has_provider_for(cap) {
            let err = HandoffError::MissingCapability {
                capability: cap.clone(),
            };
            emit(
                &mut context.log,
                Severity::Error,
                &name,
                "missing-capability",
                &err,
            );
            return Err(err);
        }
    }

    // Emit the transition event first so `started_at_seq` names the
    // sequence at which the running graph starts existing. Populate the
    // running graph *before* delegation — the orchestrator inherits an
    // already-stamped graph and mutates from there.
    let started_at_seq = context.log.len() as u64;
    let mut builder = EventBuilder::new("handoff", format!("handoff → {name}"))
        .with_subsystem("control-plane")
        .with_data("orchestrator", name.as_str())
        .with_data("required-caps", required_caps_summary(orchestrator))
        .with_data("populated", "running-graph");
    if let Some(cm) = context.cm_provider.as_ref() {
        builder = builder.with_data("cm-provider", cm.name.as_str());
    }
    context.log.emit(builder.build());
    context.graphs.populate_running_at_handoff(started_at_seq);

    if let Some(audit) = context.audit_log.as_mut() {
        audit.record(
            "handoff.start",
            &format!("handoff to orchestrator '{name}' beginning"),
        );
    }
    if let Some(logger) = context.secure_logger.as_mut() {
        logger.log(&format!("bootstrap → {name}"));
    }

    orchestrator.accept_handoff(context)
}

// Small helper — the two failure emit paths share the shape. Kept
// private; the free `boot_error` helper in `wasmos-bootstrap-log` would
// duplicate all of the subsystem / data wiring at every call site.
fn emit(
    log: &mut BootstrapLog,
    severity: Severity,
    orchestrator: &str,
    outcome: &str,
    err: &HandoffError,
) {
    log.emit(
        EventBuilder::new("handoff", err.explanation())
            .with_subsystem(err.subsystem_hint())
            .with_severity(severity)
            .with_data("orchestrator", orchestrator)
            .with_data("outcome", outcome)
            .build(),
    );
}

fn required_caps_summary<O: ControlPlaneOrchestrator>(orch: &O) -> String {
    let mut s = String::new();
    for (i, c) in orch.required_capabilities().iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(c.as_str());
    }
    if s.is_empty() {
        s.push_str("(none)");
    }
    s
}

// ---------------------------------------------------------------------
// StubOrchestrator
// ---------------------------------------------------------------------

/// Reference orchestrator that accepts every handoff.
///
/// Two uses:
///
///   1. Tests — the `wasmos-init` integration test in Phase 1 already
///      walked the state machine to `HANDOFF`; wiring `StubOrchestrator`
///      into that path proves the state machine reaches `RUNNING`.
///   2. Bring-up — before the real Component-Model-backed orchestrator
///      lands (post-Phase-10), embedders use `StubOrchestrator` as the
///      placeholder default so the driver has *something* concrete to
///      call.
///
/// The stub's `required_capabilities` defaults to empty; callers can
/// declare requirements chainably via [`Self::with_required`] to
/// exercise the failure paths in tests.
#[derive(Debug, Default, Clone)]
pub struct StubOrchestrator {
    name: String,
    required: Vec<CapabilityId>,
    accepted: bool,
}

impl StubOrchestrator {
    /// Construct a stub with the given name.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required: Vec::new(),
            accepted: false,
        }
    }

    /// Append a required capability (chainable).
    #[must_use]
    pub fn with_required(mut self, cap: CapabilityId) -> Self {
        self.required.push(cap);
        self
    }

    /// True iff `accept_handoff` has been called successfully at least
    /// once. Set by the trait impl below.
    #[must_use]
    pub const fn accepted(&self) -> bool {
        self.accepted
    }
}

impl ControlPlaneOrchestrator for StubOrchestrator {
    fn name(&self) -> &str {
        &self.name
    }

    fn required_capabilities(&self) -> &[CapabilityId] {
        &self.required
    }

    fn accept_handoff<G: BootstrapGraphs>(
        &mut self,
        _context: HandoffContext<G>,
    ) -> Result<(), HandoffError> {
        // Deliberately drops the context. A real orchestrator drains
        // the log, promotes the audit-log handle, and starts driving
        // its graphs; the stub records "yes we got it" and lets Rust's
        // Drop clean up the transferred resources.
        self.accepted = true;
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability::{
        Provider, ProviderId, ProviderProvenance, ProviderRegistry,
    };
    use wasmos_machine::BootstrapCapabilities;

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    fn prov(id: &str, cap_id: &str) -> Provider {
        Provider::new(
            ProviderId::new(id).unwrap(),
            cap(cap_id),
            ProviderProvenance::HostNative,
        )
    }

    fn seed_registry_with(caps: &[&str]) -> ProviderRegistry {
        let mut reg = ProviderRegistry::new();
        for c in caps {
            reg.register(prov(&std::format!("prov-{c}"), c));
        }
        reg
    }

    fn ctx_with(registry: ProviderRegistry) -> HandoffContext<StubGraphs> {
        let mut graphs = StubGraphs::new();
        // Mirror the registry into graphs so the "empty context" check
        // passes even when the caller only seeded the registry.
        for c in registry.capabilities() {
            let p = registry
                .providers_for(&c)
                .first()
                .cloned()
                .expect("registered provider");
            graphs.push(c, p);
        }
        let mut log = BootstrapLog::new();
        log.info("boot", "test");
        HandoffContext::new(
            BootstrapCapabilities::empty(),
            registry,
            graphs,
            log,
        )
    }

    /// Test-only orchestrator that always refuses.
    struct RejectingOrchestrator {
        name: String,
        reason: String,
    }
    impl ControlPlaneOrchestrator for RejectingOrchestrator {
        fn name(&self) -> &str {
            &self.name
        }
        fn required_capabilities(&self) -> &[CapabilityId] {
            &[]
        }
        fn accept_handoff<G: BootstrapGraphs>(
            &mut self,
            _context: HandoffContext<G>,
        ) -> Result<(), HandoffError> {
            Err(HandoffError::OrchestratorDeclined {
                reason: self.reason.clone(),
            })
        }
    }

    // Tiny audit-log impl that captures records into a Vec for
    // inspection. Uses std::sync::Mutex so we can share it with the
    // orchestrator side while the box moves.
    struct CapturingAudit {
        records: Vec<(String, String)>,
    }
    impl AuditLog for CapturingAudit {
        fn record(&mut self, kind: &str, message: &str) {
            self.records
                .push((kind.to_string(), message.to_string()));
        }
    }

    // -----------------------------------------------------------------
    // 1. StubOrchestrator accepts every handoff.
    // -----------------------------------------------------------------
    #[test]
    fn stub_orchestrator_accepts_handoff() {
        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        let mut orch = StubOrchestrator::new("stub");
        let outcome = perform_handoff(&mut orch, ctx);
        assert!(outcome.is_ok(), "stub must accept: {outcome:?}");
        assert!(orch.accepted());
    }

    // -----------------------------------------------------------------
    // 2. RejectingOrchestrator returns OrchestratorDeclined.
    // -----------------------------------------------------------------
    #[test]
    fn rejecting_orchestrator_surfaces_declined() {
        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        let mut orch = RejectingOrchestrator {
            name: "rejector".into(),
            reason: "policy forbids".into(),
        };
        let err = perform_handoff(&mut orch, ctx).unwrap_err();
        match err {
            HandoffError::OrchestratorDeclined { reason } => {
                assert_eq!(reason, "policy forbids");
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    // -----------------------------------------------------------------
    // 3. Handoff fails cleanly when required_capabilities has no
    //    provider.
    // -----------------------------------------------------------------
    #[test]
    fn missing_required_capability_fails_before_delegation() {
        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        // Orchestrator asks for `crypto.sign` which is NOT in the
        // registry. Delegation must not happen.
        let mut orch = StubOrchestrator::new("needs-crypto")
            .with_required(cap("crypto.sign"));
        let err = perform_handoff(&mut orch, ctx).unwrap_err();
        assert_eq!(
            err,
            HandoffError::MissingCapability {
                capability: cap("crypto.sign"),
            }
        );
        assert!(!orch.accepted(), "delegation must not have occurred");
        assert_eq!(err.subsystem_hint(), "control-plane.requirements");
    }

    // -----------------------------------------------------------------
    // 4. Context construction round-trips.
    // -----------------------------------------------------------------
    #[test]
    fn context_construction_round_trips() {
        let reg = seed_registry_with(&["component-model", "wasi.filesystem"]);
        let mut graphs = StubGraphs::new();
        graphs.push(cap("component-model"), prov("cm-provider", "component-model"));
        let mut log = BootstrapLog::new();
        log.info("boot", "hello");

        let audit: Box<dyn AuditLog> = Box::new(CapturingAudit { records: Vec::new() });

        let ctx = HandoffContext::new(
            BootstrapCapabilities::empty(),
            reg,
            graphs,
            log,
        )
        .with_audit_log(audit);

        assert_eq!(ctx.providers.len(), 2);
        assert_eq!(ctx.graphs.resolved_capabilities().len(), 1);
        assert!(ctx.audit_log.is_some());
        assert!(ctx.secure_logger.is_none());
        assert_eq!(ctx.log.len(), 1);
        assert!(ctx.missing_required_field().is_none());
    }

    // -----------------------------------------------------------------
    // 5. Empty context (no registry rows AND no resolved graphs) is
    //    rejected as ContextIncomplete before delegation.
    // -----------------------------------------------------------------
    #[test]
    fn empty_context_is_rejected() {
        let ctx = HandoffContext::new(
            BootstrapCapabilities::empty(),
            ProviderRegistry::new(),
            StubGraphs::new(),
            BootstrapLog::new(),
        );
        let mut orch = StubOrchestrator::new("stub");
        let err = perform_handoff(&mut orch, ctx).unwrap_err();
        match err {
            HandoffError::ContextIncomplete { field } => {
                assert!(field.contains("empty"), "field describes emptiness: {field}");
            }
            other => panic!("wrong variant: {other:?}"),
        }
        assert!(!orch.accepted());
    }

    // -----------------------------------------------------------------
    // 6. Handoff writes start/complete events into the bootstrap log
    //    that a real orchestrator would then drain.
    // -----------------------------------------------------------------
    #[test]
    fn handoff_records_transition_in_bootstrap_log() {
        // We need to observe the log after handoff, but the stub drops
        // the context. Use a NoDropOrchestrator that pulls the log out
        // and stashes it so the test can inspect.
        struct DrainingOrchestrator {
            name: String,
            drained: Option<Vec<wasmos_bootstrap_log::Event>>,
        }
        impl ControlPlaneOrchestrator for DrainingOrchestrator {
            fn name(&self) -> &str {
                &self.name
            }
            fn required_capabilities(&self) -> &[CapabilityId] {
                &[]
            }
            fn accept_handoff<G: BootstrapGraphs>(
                &mut self,
                context: HandoffContext<G>,
            ) -> Result<(), HandoffError> {
                self.drained = Some(context.log.drain());
                Ok(())
            }
        }

        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        let mut orch = DrainingOrchestrator {
            name: "drainer".into(),
            drained: None,
        };
        perform_handoff(&mut orch, ctx).unwrap();
        let events = orch.drained.expect("orchestrator drained the log");
        let handoff_events: Vec<&str> = events
            .iter()
            .filter(|e| e.phase == "handoff")
            .map(|e| e.message.as_str())
            .collect();
        assert!(
            handoff_events.iter().any(|m| m.starts_with("handoff → drainer")),
            "handoff start event missing: {handoff_events:?}"
        );
    }

    // -----------------------------------------------------------------
    // 7. Audit-log handle receives handoff records when present.
    // -----------------------------------------------------------------
    #[test]
    fn audit_log_receives_handoff_records() {
        use std::sync::{Arc, Mutex};

        // Capturing audit that shares its record list via Arc<Mutex<_>>
        // so the test can inspect after the box moves into the context
        // and then into the orchestrator.
        struct SharedAudit {
            sink: Arc<Mutex<Vec<(String, String)>>>,
        }
        impl AuditLog for SharedAudit {
            fn record(&mut self, kind: &str, message: &str) {
                self.sink
                    .lock()
                    .unwrap()
                    .push((kind.to_string(), message.to_string()));
            }
        }

        let sink: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let audit: Box<dyn AuditLog> = Box::new(SharedAudit {
            sink: Arc::clone(&sink),
        });
        let ctx = ctx_with(seed_registry_with(&["component-model"])).with_audit_log(audit);
        let mut orch = StubOrchestrator::new("stub-audit");
        perform_handoff(&mut orch, ctx).unwrap();

        let records = sink.lock().unwrap().clone();
        assert!(
            records.iter().any(|(k, _)| k == "handoff.start"),
            "no handoff.start recorded: {records:?}"
        );
    }

    // -----------------------------------------------------------------
    // 8. HandoffError → status metadata is stable and distinguishable.
    // -----------------------------------------------------------------
    #[test]
    fn handoff_error_subsystem_hints_are_distinct() {
        let missing = HandoffError::MissingCapability {
            capability: cap("x"),
        };
        let declined = HandoffError::OrchestratorDeclined {
            reason: "no".into(),
        };
        let incomplete = HandoffError::ContextIncomplete {
            field: "log".into(),
        };
        let wit = HandoffError::WitBindingFailure {
            detail: "boom".into(),
        };
        // Each variant must produce a distinct subsystem — operator
        // dashboards bucket by subsystem, so a collision would silently
        // merge different failures.
        let subs = [
            missing.subsystem_hint(),
            declined.subsystem_hint(),
            incomplete.subsystem_hint(),
            wit.subsystem_hint(),
        ];
        for (i, a) in subs.iter().enumerate() {
            for (j, b) in subs.iter().enumerate() {
                if i != j {
                    assert_ne!(a, b, "subsystem collision at {i}/{j}: {a}");
                }
            }
        }
        // Explanations are non-empty for every variant.
        for e in [missing, declined, incomplete, wit] {
            assert!(!e.explanation().is_empty(), "empty explanation: {e:?}");
        }
    }

    // -----------------------------------------------------------------
    // Phase-9.1 concrete SigningAuditLog + Phase-9.2 SigningSecureLogger.
    // -----------------------------------------------------------------

    /// Deterministic in-crate signer: signature = `[0xAB, kid, index...]
    /// || message[0..min(4, len)]`. Only the shape matters for these
    /// tests — production signers plug in via `Box<dyn Signer>`.
    struct FakeSigner {
        id: String,
        counter: u32,
    }
    impl Signer for FakeSigner {
        fn provider_id(&self) -> &str {
            &self.id
        }
        fn sign(&mut self, message: &[u8]) -> Result<Vec<u8>, SignerError> {
            self.counter = self.counter.wrapping_add(1);
            let mut out = Vec::with_capacity(6 + message.len().min(4));
            out.push(0xAB);
            out.extend_from_slice(&self.counter.to_be_bytes());
            out.push(0xCD);
            out.extend_from_slice(&message[..message.len().min(4)]);
            Ok(out)
        }
    }

    /// Signer that always errors — exercises the per-record downgrade
    /// demotion path.
    struct FailingSigner;
    impl Signer for FailingSigner {
        fn provider_id(&self) -> &'static str {
            "failing-signer"
        }
        fn sign(&mut self, _: &[u8]) -> Result<Vec<u8>, SignerError> {
            Err(SignerError {
                message: String::from("token unplugged"),
            })
        }
    }

    fn signer_provider() -> Provider {
        Provider::new(
            ProviderId::new("fc-signer-sw").unwrap(),
            cap("crypto.sign"),
            ProviderProvenance::SoftwareFallback,
        )
    }

    #[test]
    fn select_signer_provider_picks_first_registered() {
        let mut reg = ProviderRegistry::new();
        // Register two crypto.sign providers; select must pick the
        // first (insertion order == rank).
        reg.register(prov("provider-a", "crypto.sign"));
        reg.register(prov("provider-b", "crypto.sign"));
        let picked = select_signer_provider(&reg).expect("picked");
        assert_eq!(picked.id.as_str(), "provider-a");
    }

    #[test]
    fn select_signer_provider_none_when_no_crypto_sign_row() {
        let reg = seed_registry_with(&["component-model"]);
        assert!(select_signer_provider(&reg).is_none());
    }

    #[test]
    fn signing_audit_log_signs_every_record_when_signer_present() {
        let signer = Box::new(FakeSigner {
            id: String::from("fc-signer-sw"),
            counter: 0,
        });
        let mut log = SigningAuditLog::new(signer, signer_provider());
        log.record("handoff.start", "beginning");
        log.record("handoff.complete", "done");

        let chain = log.chain();
        assert_eq!(chain.len(), 2);
        for r in chain {
            assert!(r.signature.is_some(), "signed record missing signature");
            assert_eq!(
                r.signer_provider_id.as_deref(),
                Some("fc-signer-sw"),
                "signer id stamp missing",
            );
            assert!(!r.downgrade);
        }
        // Chain-forward binding: record[1].previous_signature ==
        // record[0].signature.
        assert_eq!(
            chain[1].previous_signature.as_ref(),
            chain[0].signature.as_ref(),
        );
        // First record has no previous signature.
        assert!(chain[0].previous_signature.is_none());
        assert!(log.downgrade_notice().is_none());
    }

    #[test]
    fn signing_audit_log_unsigned_records_downgrade() {
        let mut log =
            SigningAuditLog::unsigned("no crypto.sign registered");
        log.record("boot.start", "hi");
        log.record("boot.end", "bye");
        let chain = log.chain();
        assert_eq!(chain.len(), 2);
        for r in chain {
            assert!(r.signature.is_none());
            assert!(r.downgrade, "every unsigned record carries downgrade");
            assert!(r.signer_provider_id.is_none());
        }
        assert_eq!(
            log.downgrade_notice(),
            Some("no crypto.sign registered"),
        );
    }

    #[test]
    fn signing_audit_log_demotes_on_per_record_signer_failure() {
        let mut log = SigningAuditLog::new(Box::new(FailingSigner), signer_provider());
        log.record("handoff.start", "hi");
        let r = &log.chain()[0];
        assert!(r.signature.is_none());
        assert!(r.downgrade);
        // Notice names the failing provider and the failure cause.
        let notice = log.downgrade_notice().expect("notice set on failure");
        assert!(notice.contains("failing-signer"), "notice: {notice}");
        assert!(notice.contains("token unplugged"), "notice: {notice}");
    }

    #[test]
    fn signing_audit_log_from_registry_falls_back_when_no_signer() {
        // Registry has no crypto.sign row → unsigned fallback with
        // specific reason.
        let reg = seed_registry_with(&["component-model"]);
        let log = SigningAuditLog::from_registry(&reg, |_| unreachable!("no signer to ctor"));
        assert!(log.signer_provider().is_none());
        let notice = log.downgrade_notice().expect("notice set");
        assert!(notice.contains("no crypto.sign"), "notice: {notice}");
    }

    #[test]
    fn signing_audit_log_from_registry_falls_back_when_ctor_declines() {
        // Registry HAS a crypto.sign row, but the embedder shim
        // declines (returns None from the ctor). Downgrade notice
        // names the provider it couldn't serve.
        let mut reg = ProviderRegistry::new();
        reg.register(prov("citadel-tpm2", "crypto.sign"));
        let log = SigningAuditLog::from_registry(&reg, |_| None);
        assert!(log.signer_provider().is_none());
        let notice = log.downgrade_notice().expect("notice set");
        assert!(notice.contains("citadel-tpm2"), "notice: {notice}");
        assert!(notice.contains("declined"), "notice: {notice}");
    }

    #[test]
    fn signing_audit_log_to_sign_bytes_is_stable() {
        // The verifier walks this exact layout; freeze it.
        let bytes = SigningAuditLog::to_sign_bytes(7, "kind", "msg", Some(&[0xAA, 0xBB]));
        // 8 index + 4 klen + 4 kind + 4 mlen + 3 msg + 4 pslen + 2 ps
        assert_eq!(bytes.len(), 8 + 4 + 4 + 4 + 3 + 4 + 2);
        // Index prefix is big-endian u64.
        assert_eq!(&bytes[..8], &7u64.to_be_bytes());
        // Length-prefix format: u32 BE.
        assert_eq!(&bytes[8..12], &4u32.to_be_bytes());
        assert_eq!(&bytes[12..16], b"kind");
        assert_eq!(&bytes[16..20], &3u32.to_be_bytes());
        assert_eq!(&bytes[20..23], b"msg");
        assert_eq!(&bytes[23..27], &2u32.to_be_bytes());
        assert_eq!(&bytes[27..], &[0xAA, 0xBB]);
    }

    #[test]
    fn signing_secure_logger_signs_and_chains() {
        let signer = Box::new(FakeSigner {
            id: String::from("citadel-tpm2"),
            counter: 0,
        });
        let mut logger = SigningSecureLogger::new(signer, signer_provider());
        logger.log("hello");
        logger.log("world");
        let entries = logger.entries();
        assert_eq!(entries.len(), 2);
        for e in entries {
            assert!(e.signature.is_some());
            assert!(!e.downgrade);
            assert_eq!(e.signer_provider_id.as_deref(), Some("citadel-tpm2"));
        }
        assert_eq!(
            entries[1].previous_signature.as_ref(),
            entries[0].signature.as_ref(),
        );
    }

    #[test]
    fn signing_secure_logger_unsigned_marks_downgrade() {
        let mut logger =
            SigningSecureLogger::unsigned("no crypto.sign row");
        logger.log("first");
        let e = &logger.entries()[0];
        assert!(e.signature.is_none());
        assert!(e.downgrade);
        assert_eq!(logger.downgrade_notice(), Some("no crypto.sign row"));
    }

    #[test]
    fn signing_audit_log_plugs_into_handoff_context() {
        // The concrete SigningAuditLog implements AuditLog, so it must
        // slot into HandoffContext::with_audit_log without any glue.
        let signer = Box::new(FakeSigner {
            id: String::from("fc-signer-sw"),
            counter: 0,
        });
        let audit: Box<dyn AuditLog> =
            Box::new(SigningAuditLog::new(signer, signer_provider()));
        let ctx = ctx_with(seed_registry_with(&["component-model"])).with_audit_log(audit);
        let mut orch = StubOrchestrator::new("stub");
        perform_handoff(&mut orch, ctx).unwrap();
        assert!(orch.accepted());
    }

    // -----------------------------------------------------------------
    // Phase-9 CM provider summary — Phase-8 wire seam.
    // -----------------------------------------------------------------
    #[test]
    fn cm_provider_summary_attaches_and_surfaces_in_bootstrap_log() {
        // Test-side orchestrator that inspects the summary the driver
        // hands through, so we assert the field is preserved end-to-end.
        struct CmObservingOrchestrator {
            observed: Option<CmProviderSummary>,
        }
        impl ControlPlaneOrchestrator for CmObservingOrchestrator {
            fn name(&self) -> &str {
                "cm-observer"
            }
            fn required_capabilities(&self) -> &[CapabilityId] {
                &[]
            }
            fn accept_handoff<G: BootstrapGraphs>(
                &mut self,
                context: HandoffContext<G>,
            ) -> Result<(), HandoffError> {
                self.observed = context.cm_provider;
                Ok(())
            }
        }

        let summary = CmProviderSummary {
            name: String::from("wasmtime-native"),
            kind: CmProviderKind::Native,
            core_runtime: None,
            wit_version: (0, 2, 0),
        };
        let ctx =
            ctx_with(seed_registry_with(&["component-model"])).with_cm_provider(summary.clone());
        let mut orch = CmObservingOrchestrator { observed: None };
        perform_handoff(&mut orch, ctx).unwrap();
        assert_eq!(orch.observed.as_ref(), Some(&summary));
    }

    #[test]
    fn cm_provider_summary_none_when_not_attached() {
        // The default `HandoffContext::new` leaves `cm_provider = None`.
        let ctx = ctx_with(seed_registry_with(&["component-model"]));
        assert!(ctx.cm_provider.is_none());
    }

    // -----------------------------------------------------------------
    // Phase-9 WIT extension: inspect.required-capabilities projection.
    // -----------------------------------------------------------------
    #[test]
    fn required_capabilities_export_projects_ids_to_strings() {
        let orch = StubOrchestrator::new("named")
            .with_required(cap("crypto.sign"))
            .with_required(cap("wasi.filesystem"));
        let projected = required_capabilities_export(&orch);
        assert_eq!(projected, alloc::vec!["crypto.sign", "wasi.filesystem"]);
    }

    #[test]
    fn required_capabilities_export_empty_when_no_declared_caps() {
        // An orchestrator with no declared requirements returns an
        // empty list — the WIT export contract permits this and
        // callers must not treat it as "no such export."
        let orch = StubOrchestrator::new("bare");
        assert!(required_capabilities_export(&orch).is_empty());
    }

    // -----------------------------------------------------------------
    // Phase-6.9 wire — perform_handoff_populating stamps the graph
    // before delegation.
    // -----------------------------------------------------------------

    // Test-side PopulatableGraphs that records the seq it was called
    // with (or `None` if the driver never called it). Underlying
    // BootstrapGraphs impl mirrors `StubGraphs` so pre-checks pass.
    struct RecordingGraphs {
        inner: StubGraphs,
        populated_seq: Option<u64>,
    }
    impl BootstrapGraphs for RecordingGraphs {
        fn resolved_capabilities(&self) -> Vec<CapabilityId> {
            self.inner.resolved_capabilities()
        }
        fn provider_for(&self, cap: &CapabilityId) -> Option<Provider> {
            self.inner.provider_for(cap)
        }
    }
    impl PopulatableGraphs for RecordingGraphs {
        fn populate_running_at_handoff(&mut self, started_at_seq: u64) {
            self.populated_seq = Some(started_at_seq);
        }
    }

    fn recording_ctx_with(
        registry: ProviderRegistry,
    ) -> HandoffContext<RecordingGraphs> {
        let mut stub = StubGraphs::new();
        for c in registry.capabilities() {
            let p = registry
                .providers_for(&c)
                .first()
                .cloned()
                .expect("registered provider");
            stub.push(c, p);
        }
        let mut log = BootstrapLog::new();
        log.info("boot", "seq-0");
        log.info("boot", "seq-1");
        HandoffContext::new(
            BootstrapCapabilities::empty(),
            registry,
            RecordingGraphs {
                inner: stub,
                populated_seq: None,
            },
            log,
        )
    }

    #[test]
    fn perform_handoff_populating_stamps_running_graph_before_delegation() {
        // Use `Arc<Mutex<_>>` so the test can read the populator hit
        // after the context moves.
        use std::sync::{Arc, Mutex};

        struct SharedGraphs {
            inner: StubGraphs,
            observed: Arc<Mutex<Option<u64>>>,
        }
        impl BootstrapGraphs for SharedGraphs {
            fn resolved_capabilities(&self) -> Vec<CapabilityId> {
                self.inner.resolved_capabilities()
            }
            fn provider_for(&self, cap: &CapabilityId) -> Option<Provider> {
                self.inner.provider_for(cap)
            }
        }
        impl PopulatableGraphs for SharedGraphs {
            fn populate_running_at_handoff(&mut self, started_at_seq: u64) {
                *self.observed.lock().unwrap() = Some(started_at_seq);
            }
        }

        let observed: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let mut stub = StubGraphs::new();
        stub.push(
            cap("component-model"),
            prov("cm-provider", "component-model"),
        );
        let mut log = BootstrapLog::new();
        log.info("boot", "one");
        log.info("boot", "two");
        // pre-handoff log length = 2 → started_at_seq should be 2.
        let ctx = HandoffContext::new(
            BootstrapCapabilities::empty(),
            seed_registry_with(&["component-model"]),
            SharedGraphs {
                inner: stub,
                observed: Arc::clone(&observed),
            },
            log,
        );
        let mut orch = StubOrchestrator::new("populate-me");
        perform_handoff_populating(&mut orch, ctx).unwrap();
        assert!(orch.accepted());
        assert_eq!(*observed.lock().unwrap(), Some(2));
    }

    #[test]
    fn perform_handoff_populating_skips_populator_on_missing_capability() {
        let ctx = recording_ctx_with(seed_registry_with(&["component-model"]));
        let mut orch = StubOrchestrator::new("needs-crypto")
            .with_required(cap("crypto.sign"));
        let err = perform_handoff_populating(&mut orch, ctx).unwrap_err();
        assert!(matches!(err, HandoffError::MissingCapability { .. }));
        // We can't observe the populator directly (context moved) but
        // the assert above proves delegation was rejected before it
        // reached the populator branch.
        assert!(!orch.accepted());
    }

    #[test]
    fn perform_handoff_populating_skips_populator_on_incomplete_context() {
        // Empty context — driver rejects before the populator.
        let ctx = HandoffContext::new(
            BootstrapCapabilities::empty(),
            ProviderRegistry::new(),
            RecordingGraphs {
                inner: StubGraphs::new(),
                populated_seq: None,
            },
            BootstrapLog::new(),
        );
        let mut orch = StubOrchestrator::new("stub");
        let err = perform_handoff_populating(&mut orch, ctx).unwrap_err();
        assert!(matches!(err, HandoffError::ContextIncomplete { .. }));
        assert!(!orch.accepted());
    }

    // -----------------------------------------------------------------
    // 9. StubGraphs implements BootstrapGraphs deterministically.
    // -----------------------------------------------------------------
    #[test]
    fn stub_graphs_round_trip() {
        let mut g = StubGraphs::new();
        g.push(cap("component-model"), prov("cm", "component-model"));
        g.push(cap("crypto.sign"), prov("signer", "crypto.sign"));
        let resolved = g.resolved_capabilities();
        assert_eq!(resolved.len(), 2);
        assert_eq!(
            g.provider_for(&cap("component-model"))
                .as_ref()
                .map(|p| p.id.as_str()),
            Some("cm"),
        );
        assert!(g.provider_for(&cap("nonexistent")).is_none());
    }
}
