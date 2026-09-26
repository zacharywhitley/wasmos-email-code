//! Shared library for the pkcs11-bridge harness — WIT-mirror types
//! (`KeyAlgorithm`/`SignatureMechanism`/`BackendError`/etc.),
//! `HostPinHost` (satisfies the `pkcs11:util/util` import), the
//! `tegmentum:key-backend@0.1.0` interface constant, algorithm-to-
//! mech dispatch, and native signature verification helpers.
//!
//! Consumed by both `src/main.rs` (sync via `SyncRuntime`) and
//! `examples/smoke_async.rs` (async via the raw `Runtime` trait).

use anyhow::{anyhow, bail, Context, Result};

use wasmos_runtime_api::{
    host_iface, impl_typed_host_for_wit_bridge, HostCallContext, HostImports, HostResourceType,
    Resource, RuntimeResult, WitEnum, WitRecord, WitVariant,
};

// ─── HostPin stub (satisfies `pkcs11:util/util` import) ──────────

/// Resource marker for `pkcs11:util/util.pin-provider`. Never
/// constructed at runtime — the WIT has no constructor — but the
/// type has to exist so the `Resource<HostPinResource>` argument
/// on the trait methods below has a concrete parameter.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "pkcs11:util/util", name = "pin-provider")]
pub struct HostPinResource;

/// Host-side implementation. Unit struct because no state is kept.
pub struct HostPinHost;

impl HostPinHost {
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync("pkcs11:util/util", self)
    }
}

#[host_iface(sync)]
impl HostPinHost {
    #[method("[method]pin-provider.request-secret")]
    fn request_secret(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _this: Resource<HostPinResource>,
        _label: Option<String>,
        _attempts_remaining: Option<u8>,
    ) -> RuntimeResult<Vec<u8>> {
        Ok(Vec::new())
    }

    #[method("[method]pin-provider.clear")]
    fn clear(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _this: Resource<HostPinResource>,
    ) -> RuntimeResult<()> {
        Ok(())
    }

    #[method("[drop]pin-provider")]
    fn drop_(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _this: Resource<HostPinResource>,
    ) -> RuntimeResult<()> {
        Ok(())
    }
}

// ─── WIT-mirroring types for tegmentum:key-backend@0.1.0 ─────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum DigestAlgorithm {
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
    #[allow(dead_code)]
    Sha3S256,
    #[allow(dead_code)]
    Sha3S384,
    #[allow(dead_code)]
    Sha3S512,
    #[allow(dead_code)]
    Raw,
}

#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct RsaInfo {
    pub modulus_bits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct EcInfo {
    pub curve: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct RsaPssParams {
    pub digest: DigestAlgorithm,
    pub mgf1_digest: DigestAlgorithm,
    pub salt_len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum KeyAlgorithm {
    Rsa(RsaInfo),
    Ec(EcInfo),
    Ed25519,
    Ed448,
    #[allow(dead_code)]
    X25519,
    #[allow(dead_code)]
    X448,
}

#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum SignatureMechanism {
    RsaPkcs1(DigestAlgorithm),
    #[allow(dead_code)]
    RsaPss(RsaPssParams),
    Ecdsa(DigestAlgorithm),
    Eddsa,
    #[allow(dead_code)]
    RsaRaw,
}

#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum BackendError {
    KeyNotFound(String),
    AlgorithmMismatch(String),
    MechanismNotSupported(String),
    AuthenticationFailed(String),
    TransportError(String),
    Internal(String),
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (case, msg) = match self {
            BackendError::KeyNotFound(m) => ("key-not-found", m),
            BackendError::AlgorithmMismatch(m) => ("algorithm-mismatch", m),
            BackendError::MechanismNotSupported(m) => ("mechanism-not-supported", m),
            BackendError::AuthenticationFailed(m) => ("authentication-failed", m),
            BackendError::TransportError(m) => ("transport-error", m),
            BackendError::Internal(m) => ("internal", m),
        };
        write!(f, "backend-error::{case}({msg})")
    }
}

impl_typed_host_for_wit_bridge!(RsaInfo);
impl_typed_host_for_wit_bridge!(EcInfo);
impl_typed_host_for_wit_bridge!(RsaPssParams);
impl_typed_host_for_wit_bridge!(DigestAlgorithm);
impl_typed_host_for_wit_bridge!(KeyAlgorithm);
impl_typed_host_for_wit_bridge!(SignatureMechanism);
impl_typed_host_for_wit_bridge!(BackendError);

// ─── Guest-export interface identity + mech dispatch ────────────

pub const KEY_BACKEND_IFACE: &str = "tegmentum:key-backend/key-backend@0.1.0";

/// Build the `signature-mechanism` for a key algorithm's default
/// signing mechanism (SHA-256 for RSA/ECDSA, pure EdDSA for
/// Ed25519/Ed448).
///
/// The `SIG_MECH` env var overrides the RSA default:
/// - `rsa-pkcs1` (default) → `SignatureMechanism::RsaPkcs1(Sha256)`
/// - `rsa-pss`             → `SignatureMechanism::RsaPss(RsaPssParams { Sha256, Sha256, salt_len=32 })`
///
/// Non-RSA algorithms ignore `SIG_MECH`; the natural mechanism is
/// used.
pub fn build_mech(algo: &KeyAlgorithm) -> Option<SignatureMechanism> {
    match algo {
        KeyAlgorithm::Rsa(_) => Some(match std::env::var("SIG_MECH").as_deref() {
            Ok("rsa-pss") => SignatureMechanism::RsaPss(RsaPssParams {
                digest: DigestAlgorithm::Sha256,
                mgf1_digest: DigestAlgorithm::Sha256,
                salt_len: 32,
            }),
            _ => SignatureMechanism::RsaPkcs1(DigestAlgorithm::Sha256),
        }),
        KeyAlgorithm::Ec(_) => Some(SignatureMechanism::Ecdsa(DigestAlgorithm::Sha256)),
        KeyAlgorithm::Ed25519 | KeyAlgorithm::Ed448 => Some(SignatureMechanism::Eddsa),
        KeyAlgorithm::X25519 | KeyAlgorithm::X448 => None,
    }
}

// ─── Native signature verification ──────────────────────────────

/// Verify `signature` over `message` against the returned `spki`,
/// dispatching on `algo`. Uses openssl-rs for RSA/ECDSA (via
/// SHA-256) and ed25519-dalek for Ed25519.
pub fn verify_signature(
    algo: &KeyAlgorithm,
    spki: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<()> {
    match algo {
        KeyAlgorithm::Rsa(_) | KeyAlgorithm::Ec(_) => {
            let pubkey = openssl::pkey::PKey::public_key_from_der(spki).context("SPKI parse")?;
            let mut verifier =
                openssl::sign::Verifier::new(openssl::hash::MessageDigest::sha256(), &pubkey)
                    .context("verifier")?;
            // If we signed with RSA-PSS, tell the verifier to use PSS
            // padding (default is PKCS#1 v1.5 for RSA keys).
            if matches!(algo, KeyAlgorithm::Rsa(_))
                && std::env::var("SIG_MECH").as_deref() == Ok("rsa-pss")
            {
                verifier
                    .set_rsa_padding(openssl::rsa::Padding::PKCS1_PSS)
                    .context("set_rsa_padding PSS")?;
                verifier
                    .set_rsa_mgf1_md(openssl::hash::MessageDigest::sha256())
                    .context("set_rsa_mgf1_md")?;
                verifier
                    .set_rsa_pss_saltlen(openssl::sign::RsaPssSaltlen::custom(32))
                    .context("set_rsa_pss_saltlen")?;
            }
            verifier.update(message)?;
            let ok = verifier.verify(signature).context("verify")?;
            if !ok {
                bail!(
                    "signature did NOT verify under the returned SPKI -- \
                     pkcs11-bridge mech mapping or SPKI assembly is wrong"
                );
            }
            Ok(())
        }
        KeyAlgorithm::Ed25519 => {
            if spki.len() < 32 {
                bail!("SPKI too short for ed25519: {} bytes", spki.len());
            }
            let raw: [u8; 32] = spki[spki.len() - 32..]
                .try_into()
                .context("SPKI tail to 32-byte ed25519 key")?;
            let vk = ed25519_dalek::VerifyingKey::from_bytes(&raw)
                .context("ed25519 verifying-key from raw")?;
            let sig_bytes: [u8; 64] = signature
                .try_into()
                .map_err(|_| anyhow!("64-byte ed25519 signature expected"))?;
            let sig = ed25519_dalek::Signature::from_bytes(&sig_bytes);
            use ed25519_dalek::Verifier;
            vk.verify(message, &sig).context("ed25519 verify")
        }
        KeyAlgorithm::Ed448 | KeyAlgorithm::X25519 | KeyAlgorithm::X448 => {
            bail!("verification for {algo:?} not implemented in harness")
        }
    }
}

// ─── Filesystem prep ────────────────────────────────────────────

/// Resolve config + data dirs from the `TOKENS_DIR` env var, or fall
/// back to a per-PID temp dir under `std::env::temp_dir()`.
pub fn resolve_dirs() -> (std::path::PathBuf, std::path::PathBuf) {
    if let Ok(dir) = std::env::var("TOKENS_DIR") {
        let base = std::path::PathBuf::from(dir);
        (base.join("config"), base.join("data"))
    } else {
        let run = std::env::temp_dir()
            .join(format!("pkcs11-bridge-harness-{}", std::process::id()));
        (run.join("config"), run.join("data"))
    }
}

/// Common WASI-mount prep: create the dirs, copy the softhsm2 conf
/// into `<cfg_dir>/softhsm2-wasi.conf`, and mkdir `<data_dir>/tokens`.
pub fn prep_wasi_mounts(
    cfg_dir: &std::path::Path,
    data_dir: &std::path::Path,
    conf_path: &std::path::Path,
) -> Result<()> {
    std::fs::create_dir_all(cfg_dir)?;
    std::fs::create_dir_all(data_dir.join("tokens"))?;
    let conf = std::fs::read(conf_path)
        .with_context(|| format!("reading softhsm conf at {}", conf_path.display()))?;
    std::fs::write(cfg_dir.join("softhsm2-wasi.conf"), conf)?;
    Ok(())
}

/// Drain the wasmos-runtime-api stderr-capture buffer.
pub fn drain_stderr(buf: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> Vec<u8> {
    let mut g = buf.lock().expect("stderr capture mutex poisoned");
    std::mem::take(&mut *g)
}
