//! Stable string keys the discovery driver stamps into
//! [`Provider::configuration`]. Grouped in one module so the citadel
//! and fortunecookie embedder-shims consume a single symbolic
//! reference; a rename shows up in a single diff on both sides.
//!
//! [`Provider::configuration`]: wasmos_capability::Provider::configuration

/// TPM tier stamp (`"hardware"` / `"vtpm"` / `"mock"`).
pub const TPM_TIER: &str = "tier";
/// TPM device path (`/dev/tpmrm0`) or vTPM state root.
pub const TPM_DEVICE_PATH: &str = "device";
/// TPM spec version (`"2.0"` today).
pub const TPM_SPEC_VERSION: &str = "spec-version";
/// Constant `"pkcs11"` scheme stamp on the aggregate + per-key rows.
pub const PKCS11_SCHEME: &str = "scheme";
/// PKCS#11 module URL (path or `file://` URI).
pub const PKCS11_MODULE_URL: &str = "module-url";
/// PKCS#11 slot index (decimal string).
pub const PKCS11_SLOT_INDEX: &str = "slot-index";
/// Full RFC 7512 URI of one token-resident key (per-key rows only).
pub const PKCS11_URI: &str = "pkcs11-uri";
/// Symbolic COSE algorithm (`"EdDSA"`, `"ES256"`, `"PS256"`, …).
pub const PKCS11_ALGORITHM: &str = "algorithm";
/// Symbolic COSE `kid` (per-key rows only).
pub const PKCS11_KID: &str = "kid";
/// Number of `CKO_PUBLIC_KEY` objects the walker enumerated on the
/// token (Phase-7.3.next). Stamped as a decimal string on the
/// aggregate + per-key rows so operators can see the token inventory
/// without re-walking.
pub const PKCS11_OBJECT_COUNT_PUBLIC_KEY: &str = "object-count-public-key";
/// Number of `CKO_CERTIFICATE` objects the walker enumerated on the
/// token (Phase-7.3.next). Same stamping rule as
/// [`PKCS11_OBJECT_COUNT_PUBLIC_KEY`].
pub const PKCS11_OBJECT_COUNT_CERTIFICATE: &str = "object-count-certificate";
/// Software-signer algorithm list stamp.
pub const SW_ALGORITHMS: &str = "algorithms";
