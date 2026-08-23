//! Namespaced capability ids Phase 7 owns.
//!
//! These are the strings any resolver, policy controller, or audit
//! consumer references — kept in one module so a rename shows up in a
//! single diff. The vocabulary is exactly the one design §17
//! enumerates, plus [`AUDIT_LOG`] because Phase 7 wires the audit log's
//! signer requirement here.

/// Cryptographically strong random bytes.
pub const RANDOM: &str = "crypto.random";
/// Digital signatures (any registered algorithm).
pub const SIGN: &str = "crypto.sign";
/// Signature verification.
pub const VERIFY: &str = "crypto.verify";
/// Named / persistent key material storage.
pub const KEY_STORAGE: &str = "crypto.key-storage";
/// TPM-style sealing under a policy.
pub const SEAL: &str = "crypto.seal";
/// Sealed-blob release.
pub const UNSEAL: &str = "crypto.unseal";
/// Remote attestation (quote generation).
pub const ATTESTATION: &str = "crypto.attestation";
/// Wasmos audit log capability — Phase 7 wires its `crypto.sign`
/// requirement to whichever signer the resolver picks.
pub const AUDIT_LOG: &str = "audit-log";
