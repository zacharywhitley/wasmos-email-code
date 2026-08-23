//! Phase-9.1 [`SigningAuditLog`] and Phase-9.2 [`SigningSecureLogger`]
//! — the concrete signed-log implementations of [`AuditLog`] and
//! [`SecureLogger`]. Share a `u32_be` length-prefix helper and a common
//! chain-forward binding shape so a verifier walk covers both.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use wasmos_capability::{Provider, ProviderRegistry};

use crate::foundational::{AuditLog, SecureLogger};
use crate::signer::{select_signer_provider, Signer};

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
