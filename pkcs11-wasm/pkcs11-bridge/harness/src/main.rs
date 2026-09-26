//! Phase 4.6 verification: drive `tegmentum:key-backend.key.sign`
//! through the full Layer-3 stack (pkcs11-bridge + pkcs11-provider +
//! softhsm2.component) and verify the returned signature against the
//! returned SPKI using openssl-rs or ed25519-dalek.
//!
//! Usage:
//!
//!   bash harness/run.sh
//!
//! Or directly:
//!
//!   TOKENS_DIR=/tmp/pkcs11-shared-tokens cargo run --release -- \
//!     /tmp/pkcs11-bridge-stack.wasm \
//!     softhsm2-wasi.conf \
//!     pkcs11:slot-id=0\;slot-any=true\;object=attest\;pin-value=1234
//!
//! Prep: a SoftHSM token with a private key at `object=<LABEL>` — the
//! easiest bootstrap is softhsm-wasm's keystore-pkcs11 harness with
//! `TOKENS_DIR` set to the same directory this harness reads.
//!
//! ADR-0029 Slice 2b migrated (2026-09-25); typed_export refactor
//! (Priority 3) layered on top so the harness bodies match Slice 3's
//! shape — WitVariant/WitRecord/WitEnum Rust mirrors for
//! KeyAlgorithm/SignatureMechanism/BackendError/DigestAlgorithm +
//! records, plus `impl_typed_host_for_wit_bridge!` opts. Guest
//! export dispatch is `SyncInstance::call_typed_export<Args, Ret>`
//! throughout.

use anyhow::{anyhow, bail, Context, Result};
use std::path::PathBuf;
use std::sync::Arc;

use wasmos_runtime_api::{
    host_iface, impl_typed_host_for_wit_bridge, Bytes, ComponentSource, ExecutionContext,
    HostCallContext, HostImports, HostResourceType, Resource, RuntimeConfig, RuntimeResult, Value,
    WasiEnvironment, WitEnum, WitRecord, WitVariant,
};
use wasmos_runtime_wasmtime_v48::SyncRuntime;

// ─── HostPin stub (satisfies `pkcs11:util/util` import) ──────────

#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "pkcs11:util/util", name = "pin-provider")]
pub struct HostPinResource;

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

/// `digest-algorithm` — WitEnum handles the kebab-case case names.
/// Note: `raw` in WIT means "pre-hashed by the caller".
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

/// `key-algorithm` — single-tuple case shape per fc-broker-attenuation-host
/// gotcha (WitVariant rejects multi-field tuple cases).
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

// ─── Guest-export interface identity ─────────────────────────────

const KEY_BACKEND_IFACE: &str = "tegmentum:key-backend/key-backend@0.1.0";

/// Build the `signature-mechanism` for a given key algorithm's
/// natural signing mechanism (SHA-256 for RSA/ECDSA, pure EdDSA
/// for Ed25519/Ed448).
fn build_mech(algo: &KeyAlgorithm) -> Option<SignatureMechanism> {
    match algo {
        KeyAlgorithm::Rsa(_) => Some(SignatureMechanism::RsaPkcs1(DigestAlgorithm::Sha256)),
        KeyAlgorithm::Ec(_) => Some(SignatureMechanism::Ecdsa(DigestAlgorithm::Sha256)),
        KeyAlgorithm::Ed25519 | KeyAlgorithm::Ed448 => Some(SignatureMechanism::Eddsa),
        KeyAlgorithm::X25519 | KeyAlgorithm::X448 => None,
    }
}

// ─── main ────────────────────────────────────────────────────────

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let component_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/full-pkcs11-stack.wasm"));
    let conf_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("harness/softhsm2-wasi.conf"));
    let uri = args
        .next()
        .unwrap_or_else(|| "pkcs11:slot-id=0;object=demo-rsa;pin-value=1234".to_string());

    // TOKENS_DIR env var lets the caller point at a persistent tokens
    // dir shared with a bootstrap process (e.g. softhsm-wasm's
    // keystore-pkcs11 harness). Default is a per-PID temp dir.
    let (cfg_dir, data_dir) = if let Ok(dir) = std::env::var("TOKENS_DIR") {
        let base = PathBuf::from(dir);
        (base.join("config"), base.join("data"))
    } else {
        let run =
            std::env::temp_dir().join(format!("pkcs11-bridge-harness-{}", std::process::id()));
        (run.join("config"), run.join("data"))
    };
    std::fs::create_dir_all(&cfg_dir)?;
    std::fs::create_dir_all(data_dir.join("tokens"))?;
    let conf = std::fs::read(&conf_path)
        .with_context(|| format!("reading softhsm conf at {}", conf_path.display()))?;
    std::fs::write(cfg_dir.join("softhsm2-wasi.conf"), conf)?;

    let component_bytes = std::fs::read(&component_path)
        .with_context(|| format!("reading component at {}", component_path.display()))?;

    let runtime = SyncRuntime::new(RuntimeConfig::default())
        .map_err(|e| anyhow!("initialising wasmos-runtime-wasmtime-v48: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: component_bytes.into(),
                name: Some("pkcs11-bridge-harness".into()),
            },
            Default::default(),
        )
        .map_err(|e| anyhow!("compile: {e}"))?;

    let (env, stderr_buf) = WasiEnvironment::sandboxed()
        .with_env("SOFTHSM2_CONF", "/config/softhsm2-wasi.conf")
        .with_preopen(wasmos_runtime_api::Preopen::read_only(&cfg_dir, "/config"))
        .with_preopen(wasmos_runtime_api::Preopen::read_write(&data_dir, "/data"))
        .with_stderr_capture();

    let imports = HostPinHost.install_on(HostImports::new());

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(env)
                .with_host_imports(imports),
        )
        .map_err(|e| anyhow!("instantiate: {e}"))?;

    let mut run_smoke = || -> Result<()> {
        println!("[1] key.new({uri:?})");
        // Constructor returns a resource handle; keep it as an opaque
        // Value since typed resource-return dispatch for guest-
        // exported resources isn't in the wasmos-runtime-api typed
        // surface today. Args pass through as (String,).
        let handle: Value = instance
            .call_typed_export::<_, Value>(
                &format!("{KEY_BACKEND_IFACE}#[constructor]key"),
                (uri.clone(),),
            )
            .map_err(|e| anyhow!("key.new: {e}"))?;
        if !matches!(handle, Value::Resource { .. }) {
            bail!("key.new: expected resource, got {}", handle.kind());
        }

        println!("[2] key.algorithm()");
        let algo: KeyAlgorithm = instance
            .call_typed_export::<_, KeyAlgorithm>(
                &format!("{KEY_BACKEND_IFACE}#[method]key.algorithm"),
                (handle.clone(),),
            )
            .map_err(|e| anyhow!("key.algorithm: {e}"))?;
        println!("    algorithm = {algo:?}");

        println!("[3] key.public-key-info()");
        let spki_bytes: Result<Bytes, BackendError> = instance
            .call_typed_export(
                &format!("{KEY_BACKEND_IFACE}#[method]key.public-key-info"),
                (handle.clone(),),
            )
            .map_err(|e| anyhow!("key.public-key-info: {e}"))?;
        let spki: Vec<u8> = spki_bytes
            .map(|b| b.to_vec())
            .map_err(|e| anyhow!("key.public-key-info: {e}"))?;
        println!("    SPKI = {} bytes", spki.len());

        let mech = build_mech(&algo)
            .ok_or_else(|| anyhow!("unsupported algorithm for this harness: {algo:?}"))?;
        println!("[4] key.sign(message, {mech:?})");
        let message = b"phase-4 pkcs11-bridge end-to-end smoke".to_vec();
        let sig_bytes: Result<Bytes, BackendError> = instance
            .call_typed_export(
                &format!("{KEY_BACKEND_IFACE}#[method]key.sign"),
                (handle.clone(), message.clone(), mech),
            )
            .map_err(|e| anyhow!("key.sign: {e}"))?;
        let signature: Vec<u8> = sig_bytes
            .map(|b| b.to_vec())
            .map_err(|e| anyhow!("key.sign: {e}"))?;
        println!("    signature = {} bytes", signature.len());

        println!("[5] verify against the returned SPKI");
        match algo {
            KeyAlgorithm::Rsa(_) | KeyAlgorithm::Ec(_) => {
                let pubkey = openssl::pkey::PKey::public_key_from_der(&spki)
                    .context("SPKI parse")?;
                let mut verifier = openssl::sign::Verifier::new(
                    openssl::hash::MessageDigest::sha256(),
                    &pubkey,
                )
                .context("verifier")?;
                verifier.update(&message)?;
                let ok = verifier.verify(&signature).context("verify")?;
                if !ok {
                    bail!(
                        "signature did NOT verify under the returned SPKI -- \
                         pkcs11-bridge mech mapping or SPKI assembly is wrong"
                    );
                }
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
                    .as_slice()
                    .try_into()
                    .context("64-byte ed25519 signature")?;
                let sig = ed25519_dalek::Signature::from_bytes(&sig_bytes);
                use ed25519_dalek::Verifier;
                vk.verify(&message, &sig).context("ed25519 verify")?;
            }
            KeyAlgorithm::Ed448 | KeyAlgorithm::X25519 | KeyAlgorithm::X448 => {
                bail!("verification for {algo:?} not implemented in harness");
            }
        }
        println!(
            "\nOK -- pkcs11-bridge signed via SoftHSM in-sandbox; signature verifies natively."
        );
        Ok(())
    };

    let result = run_smoke();

    let logs = drain_stderr(&stderr_buf);
    if !logs.is_empty() {
        eprintln!("\n--- guest stderr ---");
        eprint!("{}", String::from_utf8_lossy(&logs));
        eprintln!("--- end guest stderr ---");
    }
    result
}

fn drain_stderr(buf: &Arc<std::sync::Mutex<Vec<u8>>>) -> Vec<u8> {
    let mut g = buf.lock().expect("stderr capture mutex poisoned");
    std::mem::take(&mut *g)
}
