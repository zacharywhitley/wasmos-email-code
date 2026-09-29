//! TPM 2.0 hardware-backed [`CredentialProvider`] for wasmos-credentials.
//!
//! Drives TPM 2.0 commands through the [`tpm2_commands`] codec crate,
//! transmitting them via [`vtpm_wasm::VtpmEngine::process`]. The vtpm
//! implementation used here is the libtpms-based software TPM already
//! carried under `wasmos/tpm-wasm/`; the same adapter shape works
//! against any TPM whose transmit surface accepts raw TPM2 command
//! bytes (real /dev/tpm0, tabrmd, etc. via a different Provider).
//!
//! # Design constraints
//!
//! * **ECDSA-P256 only in Slice C.b.** libtpms supports the NIST
//!   P-256 curve universally; EdDSA and P-384 are follow-ons.
//! * **Ephemeral primary key.** The provider creates one primary
//!   signing object in the storage (owner) hierarchy at construction
//!   time. Slice C.b does NOT persist the handle across drops.
//! * **No attestation.** [`CredentialHandleInner::attest`] returns
//!   [`CredentialError::Unsupported`]. Real attestation is
//!   TPM2_Quote and requires PCR-selection design work — a
//!   follow-on slice.
//! * **Zero-secret.** The private key never leaves the TPM. Handles
//!   route sign() through the vtpm; the raw scalar is inaccessible
//!   by design (§29 S7 hardware non-exportability).

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::Mutex;

use tpm2_commands::{
    create_primary_ecdsa_p256_owner, parse_create_primary, parse_self_test, parse_sign_ecdsa,
    parse_startup, self_test_full, sign_ecdsa_p256, startup_clear, EcdsaSignature,
    TpmError as CodecError, TpmHandle as WireHandle,
};
use vtpm_wasm::{TpmVersion, VtpmEngine, VtpmError};
use wasmos_credentials::{
    Attestation, CredentialError, CredentialHandle, CredentialHandleInner, CredentialId,
    CredentialProvider, CredentialReference, PublicKey, Signature, SignatureAlgorithm,
};

/// Errors produced while bringing up the TPM or driving a command.
#[derive(Debug, Error)]
pub enum TpmProviderError {
    /// Failed to load the vtpm component.
    #[error("vtpm load: {0}")]
    Load(VtpmError),
    /// TPM2_Startup or vtpm lifecycle command failed.
    #[error("startup: {0}")]
    Startup(String),
    /// TPM2_CreatePrimary failed at the wire level or with a non-zero RC.
    #[error("create-primary: {0}")]
    CreatePrimary(String),
    /// TPM command marshalling or response parsing failed.
    #[error("codec: {0}")]
    Codec(#[from] CodecError),
    /// vtpm transmit failed.
    #[error("vtpm transmit: {0}")]
    Backing(#[from] VtpmError),
}

impl From<TpmProviderError> for CredentialError {
    fn from(e: TpmProviderError) -> Self {
        match e {
            TpmProviderError::Load(err) => CredentialError::ProviderUnavailable(err.to_string()),
            TpmProviderError::Startup(msg) => CredentialError::ProviderUnavailable(msg),
            TpmProviderError::CreatePrimary(msg) => CredentialError::ProviderUnavailable(msg),
            TpmProviderError::Codec(err) => CredentialError::SigningFailed(err.to_string()),
            TpmProviderError::Backing(err) => CredentialError::SigningFailed(err.to_string()),
        }
    }
}

/// A [`CredentialProvider`] backed by a TPM 2.0 device.
///
/// Constructed via [`TpmProvider::new_ephemeral`] which brings up the
/// vtpm, runs TPM2_Startup(CLEAR), and creates an ephemeral ECDSA
/// P-256 signing key in the owner hierarchy.
pub struct TpmProvider {
    inner: Arc<TpmSession>,
}

/// Shared state held behind an [`Arc`] so both the provider and its
/// handed-out handles route through the same TPM instance.
struct TpmSession {
    engine: Mutex<VtpmEngine>,
    key_handle: WireHandle,
    public_key_sec1: Bytes,
}

impl TpmProvider {
    /// Boot the vtpm at `component_path`, initialise it, and create an
    /// ephemeral ECDSA-P256 signing key. Slice C.b binds one key per
    /// provider; open() returns a handle to that key regardless of the
    /// requested id.
    ///
    /// Synchronous by design: [`VtpmEngine`] owns a private tokio
    /// runtime (`SelectedSyncRuntime`), and dropping that runtime
    /// inside an active async task panics. Callers construct the
    /// provider from sync code, then drive `open()` / `sign()` /
    /// etc. through their own async executor.
    pub fn new_ephemeral(component_path: PathBuf) -> Result<Self, TpmProviderError> {
        // Bring the vtpm component up.
        let mut engine = VtpmEngine::new(&component_path).map_err(TpmProviderError::Load)?;
        engine
            .choose_version(TpmVersion::Tpm20)
            .map_err(|e| TpmProviderError::Startup(format!("choose_version: {e}")))?;
        engine
            .init_tpm()
            .map_err(|e| TpmProviderError::Startup(format!("init_tpm: {e}")))?;

        // TPM2_Startup(TPM_SU_CLEAR).
        let startup_response = engine
            .process(&startup_clear())
            .map_err(|e| TpmProviderError::Startup(format!("startup transmit: {e}")))?;
        parse_startup(&startup_response)
            .map_err(|e| TpmProviderError::Startup(format!("startup response: {e}")))?;

        // TPM2_SelfTest(fullTest=YES). libtpms requires self-test to
        // have run before some crypto operations (ECDSA signing among
        // them).
        let selftest_response = engine
            .process(&self_test_full())
            .map_err(|e| TpmProviderError::Startup(format!("self_test transmit: {e}")))?;
        parse_self_test(&selftest_response)
            .map_err(|e| TpmProviderError::Startup(format!("self_test response: {e}")))?;

        // TPM2_CreatePrimary(owner, ECC-P256, sign).
        let create_response = engine
            .process(&create_primary_ecdsa_p256_owner())
            .map_err(|e| TpmProviderError::CreatePrimary(format!("transmit: {e}")))?;
        let created = parse_create_primary(&create_response)
            .map_err(|e| TpmProviderError::CreatePrimary(format!("response: {e}")))?;

        // Encode the ECC point in SEC1 uncompressed form: 0x04 || X || Y.
        // Left-pad each coordinate to 32 bytes in case libtpms returned a
        // shorter representation for a value with high-order zero bytes.
        let x = left_pad(&created.public_x, 32);
        let y = left_pad(&created.public_y, 32);
        let mut sec1 = Vec::with_capacity(65);
        sec1.push(0x04);
        sec1.extend_from_slice(&x);
        sec1.extend_from_slice(&y);

        Ok(Self {
            inner: Arc::new(TpmSession {
                engine: Mutex::new(engine),
                key_handle: created.handle,
                public_key_sec1: Bytes::from(sec1),
            }),
        })
    }
}

fn left_pad(bytes: &[u8], target: usize) -> Vec<u8> {
    if bytes.len() >= target {
        bytes[bytes.len() - target..].to_vec()
    } else {
        let mut out = vec![0u8; target - bytes.len()];
        out.extend_from_slice(bytes);
        out
    }
}

#[async_trait]
impl CredentialProvider for TpmProvider {
    fn scheme(&self) -> &'static str {
        "tpm"
    }

    async fn open(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialHandle, CredentialError> {
        // Slice C.b: multi-key support is a follow-on. The reference's
        // id becomes the returned handle's credential_id so callers
        // still get a stable identifier for logging.
        let credential_id = CredentialId(reference.id().to_string());
        let handle = TpmSigningHandle {
            session: Arc::clone(&self.inner),
            credential_id,
        };
        Ok(CredentialHandle::new(Box::new(handle)))
    }
}

/// Per-credential handle: holds a reference to the shared TPM session
/// plus the CredentialId chosen by the caller.
struct TpmSigningHandle {
    session: Arc<TpmSession>,
    credential_id: CredentialId,
}

#[async_trait]
impl CredentialHandleInner for TpmSigningHandle {
    async fn sign(&self, message: &[u8]) -> Result<Signature, CredentialError> {
        // TPM2_Sign takes a digest, not the raw message.
        let mut hasher = Sha256::new();
        hasher.update(message);
        let digest: [u8; 32] = hasher.finalize().into();

        let cmd = sign_ecdsa_p256(self.session.key_handle, &digest);
        // The vtpm's SyncRuntime does its own block_on internally; we
        // must NOT be inside a tokio task when it does that on some
        // paths. Using blocking_lock() outside a task is fine; inside
        // a task we'd need spawn_blocking. Slice C.b callers drive
        // sign() from their own async executor and hand off through
        // the shared engine mutex.
        let response = {
            let mut engine = self.session.engine.lock().await;
            engine
                .process(&cmd)
                .map_err(|e| CredentialError::SigningFailed(format!("vtpm transmit: {e}")))?
        };
        let EcdsaSignature { r, s } = parse_sign_ecdsa(&response)
            .map_err(|e| CredentialError::SigningFailed(format!("parse sign: {e}")))?;

        // JWS ES256 signature is IEEE P1363 raw (r || s), 64 bytes total.
        let r = left_pad(&r, 32);
        let s = left_pad(&s, 32);
        let mut raw = Vec::with_capacity(64);
        raw.extend_from_slice(&r);
        raw.extend_from_slice(&s);

        Ok(Signature {
            raw: Bytes::from(raw),
            algorithm: SignatureAlgorithm::Es256,
        })
    }

    async fn public_key(&self) -> Result<PublicKey, CredentialError> {
        Ok(PublicKey {
            raw: self.session.public_key_sec1.clone(),
            algorithm: SignatureAlgorithm::Es256,
        })
    }

    async fn attest(&self, _nonce: &[u8]) -> Result<Attestation, CredentialError> {
        // Real TPM2_Quote attestation is a follow-on slice. Slice C.b
        // returns Unsupported so callers can branch on hardware-shape
        // credentials that do not attest yet.
        Err(CredentialError::Unsupported)
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::Es256
    }

    fn credential_id(&self) -> &CredentialId {
        &self.credential_id
    }
}
