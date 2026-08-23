//! Foundational service handle traits: [`AuditLog`] and
//! [`SecureLogger`]. Concrete Phase-9.1 / 9.2 impls live in
//! [`crate::signing`]; a bootstrap without any signer plumbing hands in
//! [`None`] on [`HandoffContext`].
//!
//! [`HandoffContext`]: crate::HandoffContext

/// Minimal audit-log surface the handoff carries forward.
///
/// Phase 7 produces `Provider` metadata for `audit-log` and the
/// `crypto.sign` capability its rows require. The concrete Phase-9.1
/// implementation lives on [`SigningAuditLog`] below; this trait is
/// still the shape a bootstrap without any signer plumbing can hand in
/// (via [`HandoffContext::with_audit_log`]), so the handoff driver
/// stays generic.
///
/// [`SigningAuditLog`]: crate::SigningAuditLog
/// [`HandoffContext::with_audit_log`]: crate::HandoffContext::with_audit_log
pub trait AuditLog {
    /// Append one audit record. `kind` is a short taxonomy label
    /// (`"handoff.start"`, `"handoff.complete"`); `message` is a
    /// human-readable summary. Concrete impls fold in signer + chain-
    /// head handling; the handoff driver does not care.
    fn record(&mut self, kind: &str, message: &str);
}

/// Minimal secure-logger surface.
///
/// Distinct from the bootstrap log (`wasmos_bootstrap_log::BootstrapLog`)
/// — the bootstrap log is a pre-logger for the boot phase itself; the
/// secure logger is the post-handoff, signed-log analogue whose crypto
/// backing was resolved by Phase 5 (via §17's `crypto.sign` capability).
///
/// The concrete Phase-9.2 implementation lives on
/// [`SigningSecureLogger`] below. Bootstraps without any signer wired
/// pass a `None` for the box on [`HandoffContext`] rather than a
/// stub-that-lies.
///
/// [`SigningSecureLogger`]: crate::SigningSecureLogger
/// [`HandoffContext`]: crate::HandoffContext
pub trait SecureLogger {
    /// Append one line to the secure log. Concrete impls sign+chain;
    /// the handoff driver does not care.
    fn log(&mut self, message: &str);
}
