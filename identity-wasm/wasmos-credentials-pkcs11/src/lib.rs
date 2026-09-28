//! PKCS#11 hardware-backed [`CredentialProvider`] for wasmos-credentials.
//!
//! Slice C.a of the IAM consolidation arc. Wraps the [`cryptoki`]
//! crate (a Rust binding for PKCS#11 v3.0) so `CredentialHandle::sign`
//! routes to a hardware or software-simulated PKCS#11 token — SoftHSM2
//! for tests, real HSMs (YubiHSM, CloudHSM client, Luna, Entrust, …)
//! for production.
//!
//! Design references:
//! - §11 credential-as-handle (the private key never leaves the token).
//! - §12 provider-scheme dispatch (`pkcs11:` is the reference scheme).
//! - §13 PKCS#11 sits below the credential abstraction.
//! - §29 S7 non-exportability — the PKCS#11 module owns the private
//!   key; this adapter only ever asks the module to sign, never to
//!   extract.
//!
//! Slice C.a ships Ed25519 (`CKM_EDDSA`) because it matches Slice C's
//! `SoftwareProvider` shape. ES256 (`CKM_ECDSA`) and RS256
//! (`CKM_SHA256_RSA_PKCS`) slot in behind the same handle shape as
//! wasmos-credentials' `SignatureAlgorithm` grows; the adapter's
//! [`Pkcs11Handle`] caches the algorithm at open() time.
//!
//! ## Not shipped in Slice C.a
//!
//! - **Key generation.** Provision keys with `pkcs11-tool` /
//!   `softhsm2-util` / vendor tooling. The adapter finds keys by
//!   `CKA_LABEL` and signs.
//! - **Session pooling.** Each `open()` opens one session, logs in
//!   with the configured PIN, and hands ownership to the resulting
//!   [`Pkcs11Handle`]. Closed on drop. Optimizations are a follow-on.
//! - **Attestation.** PKCS#11 has no standardized remote-attestation
//!   API; [`Pkcs11Handle::attest`] returns
//!   [`CredentialError::Unsupported`]. TPM attestation lives in a
//!   separate provider (`wasmos-credentials-tpm`, Slice C.b).
//!
//! ## Test wiring
//!
//! Set `WASMOS_PKCS11_MODULE=<path to .so>` and provision a labeled
//! Ed25519 key in the slot / token this crate's tests target. See the
//! crate `README.md` for a SoftHSM2 quick-start. Absent the env var,
//! integration tests soft-skip.

#![deny(missing_docs)]

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use cryptoki::context::{CInitializeArgs, Pkcs11};
use cryptoki::mechanism::{eddsa::EddsaParams, eddsa::EddsaSignatureScheme, Mechanism};
use cryptoki::object::{Attribute, AttributeType, ObjectClass, ObjectHandle};
use cryptoki::session::{Session, UserType};
use cryptoki::slot::Slot;
use cryptoki::types::AuthPin;
use thiserror::Error;
use tokio::sync::Mutex;
use wasmos_credentials::{
    Attestation, CredentialError, CredentialHandle, CredentialHandleInner, CredentialId,
    CredentialProvider, CredentialReference, PublicKey, Signature, SignatureAlgorithm,
};
use zeroize::Zeroizing;

// -----------------------------------------------------------------------------
// SecretPin
// -----------------------------------------------------------------------------

/// PIN wrapper that zeroizes on drop and redacts under `Debug`.
///
/// Rolled locally rather than depending on `wasmos-tokens::SecretString`
/// because a PIN is a single-purpose short secret — the tokens crate's
/// abstraction is heavier than needed here, and depending on it would
/// pull the whole tokens + oidc subgraph into every consumer of the
/// PKCS#11 provider.
#[derive(Clone)]
pub struct SecretPin(Zeroizing<String>);

impl SecretPin {
    /// Construct from an owned string. The string is zeroized when this
    /// wrapper drops.
    pub fn new(pin: String) -> Self {
        Self(Zeroizing::new(pin))
    }

    /// Return the PIN's bytes for the PKCS#11 login call. Callers MUST
    /// NOT persist the returned slice past the immediate use.
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl std::fmt::Debug for SecretPin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretPin(<redacted len={}>)", self.0.len())
    }
}

// -----------------------------------------------------------------------------
// Config
// -----------------------------------------------------------------------------

/// Construction inputs for a [`Pkcs11Provider`].
///
/// - `module_path` — filesystem path to the PKCS#11 shared library
///   (`.so`, `.dll`, `.dylib`). SoftHSM2 typically lives at
///   `/usr/lib/softhsm/libsofthsm2.so` on Linux or
///   `/opt/homebrew/lib/softhsm/libsofthsm2.so` on macOS. Real HSMs
///   ship their own vendor library.
/// - `slot_id` — the PKCS#11 slot number to open. `softhsm2-util
///   --show-slots` lists slot IDs.
/// - `user_pin` — the CKU_USER PIN for the target token.
#[derive(Debug, Clone)]
pub struct Pkcs11Config {
    /// Filesystem path to the PKCS#11 shared library.
    pub module_path: PathBuf,
    /// PKCS#11 slot ID whose token holds the target keys.
    pub slot_id: u64,
    /// CKU_USER PIN used to log in for signing operations.
    pub user_pin: SecretPin,
}

// -----------------------------------------------------------------------------
// Errors
// -----------------------------------------------------------------------------

/// Failure modes for the PKCS#11 provider.
///
/// Convertible into [`CredentialError`] for surfacing through the
/// wasmos-credentials trait boundary; the enum here keeps
/// provider-specific detail available for logging and diagnostics.
#[derive(Debug, Error)]
pub enum Pkcs11Error {
    /// The dynamic library at `module_path` could not be loaded.
    #[error("failed to load PKCS#11 module: {0}")]
    LoadModule(String),

    /// `C_Initialize` (or the equivalent bootstrap call) failed.
    #[error("failed to initialize PKCS#11 module: {0}")]
    Initialize(String),

    /// No slot with the requested id exists in this module.
    #[error("slot {0} not found on this module")]
    SlotNotFound(u64),

    /// Opening a session or logging in failed.
    #[error("PKCS#11 login failed: {0}")]
    Login(String),

    /// No object matched the requested `CKA_LABEL`.
    #[error("credential label not found: {0}")]
    KeyNotFound(String),

    /// The token holds a key with this label but its public-key material
    /// could not be extracted from `CKA_EC_POINT` / `CKA_MODULUS` /
    /// `CKA_PUBLIC_EXPONENT`.
    #[error("public key attribute missing or malformed: {0}")]
    PublicKeyReadFailed(String),

    /// The key's declared mechanism is not one this adapter supports.
    /// Slice C.a only signs Ed25519; broaden as [`SignatureAlgorithm`]
    /// gains variants.
    #[error("unsupported PKCS#11 key type: {0}")]
    UnsupportedKeyType(String),

    /// A signing operation failed at the primitive level.
    #[error("PKCS#11 sign failed: {0}")]
    Sign(String),

    /// Any other cryptoki error surfaced without narrower classification.
    #[error("cryptoki backing error: {0}")]
    Backing(#[from] cryptoki::error::Error),
}

impl From<Pkcs11Error> for CredentialError {
    fn from(err: Pkcs11Error) -> Self {
        match err {
            Pkcs11Error::KeyNotFound(_) => CredentialError::NotFound,
            Pkcs11Error::UnsupportedKeyType(_) => CredentialError::Unsupported,
            Pkcs11Error::Sign(msg) => CredentialError::SigningFailed(msg),
            Pkcs11Error::LoadModule(msg)
            | Pkcs11Error::Initialize(msg)
            | Pkcs11Error::Login(msg) => CredentialError::ProviderUnavailable(msg),
            Pkcs11Error::SlotNotFound(slot) => {
                CredentialError::ProviderUnavailable(format!("slot {slot} not found"))
            }
            Pkcs11Error::PublicKeyReadFailed(msg) => CredentialError::Internal(msg),
            Pkcs11Error::Backing(err) => CredentialError::Internal(format!("cryptoki: {err}")),
        }
    }
}

// -----------------------------------------------------------------------------
// Provider
// -----------------------------------------------------------------------------

/// `CredentialProvider` implementation over a PKCS#11 module.
///
/// One provider instance binds to one `(module, slot)`. Multiple
/// slots or modules construct multiple providers and register each
/// with the same [`CredentialRegistry`](wasmos_credentials::CredentialRegistry).
pub struct Pkcs11Provider {
    pkcs11: Arc<Pkcs11>,
    slot: Slot,
    pin: SecretPin,
}

impl Pkcs11Provider {
    /// Load the module, verify the slot, and stash the PIN.
    ///
    /// Does not open a session — sessions land in [`Pkcs11Handle`],
    /// one per `open()` call. Failing here means the module itself is
    /// unreachable (missing library, wrong architecture, module refuses
    /// `C_Initialize`) or the requested slot does not exist.
    pub fn new(config: Pkcs11Config) -> Result<Self, Pkcs11Error> {
        let pkcs11 = Pkcs11::new(&config.module_path)
            .map_err(|e| Pkcs11Error::LoadModule(format!("{}: {e}", config.module_path.display())))?;
        pkcs11
            .initialize(CInitializeArgs::OsThreads)
            .map_err(|e| Pkcs11Error::Initialize(e.to_string()))?;
        let slots = pkcs11
            .get_slots_with_token()
            .map_err(|e| Pkcs11Error::Initialize(format!("get_slots_with_token: {e}")))?;
        let slot = slots
            .into_iter()
            .find(|s| s.id() == config.slot_id)
            .ok_or(Pkcs11Error::SlotNotFound(config.slot_id))?;
        Ok(Self {
            pkcs11: Arc::new(pkcs11),
            slot,
            pin: config.user_pin,
        })
    }

    fn scheme_str() -> &'static str {
        "pkcs11"
    }
}

#[async_trait]
impl CredentialProvider for Pkcs11Provider {
    fn scheme(&self) -> &'static str {
        Self::scheme_str()
    }

    async fn open(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialHandle, CredentialError> {
        let label = reference.id().to_owned();
        let pkcs11 = self.pkcs11.clone();
        let slot = self.slot;
        let pin = self.pin.clone();

        // PKCS#11 calls are blocking FFI. Push them onto a blocking
        // thread so we do not stall a tokio worker.
        let handle = tokio::task::spawn_blocking(move || -> Result<Pkcs11Handle, Pkcs11Error> {
            let session = pkcs11.open_rw_session(slot)?;
            session.login(UserType::User, Some(&AuthPin::new(
                String::from_utf8(pin.as_bytes().to_vec()).unwrap_or_default(),
            )))
                .map_err(|e| Pkcs11Error::Login(e.to_string()))?;

            let private_key = find_private_key(&session, &label)?;
            let (algorithm, public_key_bytes) = read_public_material(&session, &label, &private_key)?;

            Ok(Pkcs11Handle {
                inner: Arc::new(HandleInner {
                    session: Mutex::new(session),
                    private_key,
                    algorithm,
                    credential_id: CredentialId::from(label),
                    public_key_bytes,
                }),
            })
        })
        .await
        .map_err(|e| CredentialError::Internal(format!("spawn_blocking join: {e}")))?
        .map_err(CredentialError::from)?;

        Ok(CredentialHandle::new(Box::new(handle)))
    }
}

// -----------------------------------------------------------------------------
// Handle
// -----------------------------------------------------------------------------

/// Handle wrapping a PKCS#11 session + object handle for one key.
///
/// Constructed by [`Pkcs11Provider::open`]. `sign()` calls route to the
/// underlying token; `attest()` returns [`CredentialError::Unsupported`]
/// because PKCS#11 has no standardized attestation API.
pub struct Pkcs11Handle {
    inner: Arc<HandleInner>,
}

struct HandleInner {
    session: Mutex<Session>,
    private_key: ObjectHandle,
    algorithm: SignatureAlgorithm,
    credential_id: CredentialId,
    public_key_bytes: Bytes,
}

#[async_trait]
impl CredentialHandleInner for Pkcs11Handle {
    async fn sign(&self, message: &[u8]) -> Result<Signature, CredentialError> {
        let inner = self.inner.clone();
        let msg = message.to_vec();
        match inner.algorithm {
            SignatureAlgorithm::Ed25519 => {}
            SignatureAlgorithm::Es256 | SignatureAlgorithm::Rs256 => {
                return Err(CredentialError::Unsupported);
            }
        }

        // Acquire the session lock synchronously — cryptoki sign is
        // blocking anyway. Move the whole thing onto a blocking thread
        // so we do not block the async runtime with the FFI wait.
        let algorithm = inner.algorithm;
        let sig_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, Pkcs11Error> {
            // Plain Ed25519 (RFC 8032 §5.1) — no context, no ph flag.
            let mechanism = Mechanism::Eddsa(EddsaParams::new(EddsaSignatureScheme::Ed25519));
            let session = inner.session.blocking_lock();
            session
                .sign(&mechanism, inner.private_key, &msg)
                .map_err(|e| Pkcs11Error::Sign(e.to_string()))
        })
        .await
        .map_err(|e| CredentialError::Internal(format!("spawn_blocking join: {e}")))?
        .map_err(CredentialError::from)?;

        Ok(Signature {
            raw: Bytes::from(sig_bytes),
            algorithm,
        })
    }

    async fn public_key(&self) -> Result<PublicKey, CredentialError> {
        Ok(PublicKey {
            raw: self.inner.public_key_bytes.clone(),
            algorithm: self.inner.algorithm,
        })
    }

    async fn attest(&self, _nonce: &[u8]) -> Result<Attestation, CredentialError> {
        Err(CredentialError::Unsupported)
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        self.inner.algorithm
    }

    fn credential_id(&self) -> &CredentialId {
        &self.inner.credential_id
    }
}

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

fn find_private_key(session: &Session, label: &str) -> Result<ObjectHandle, Pkcs11Error> {
    let template = vec![
        Attribute::Class(ObjectClass::PRIVATE_KEY),
        Attribute::Label(label.as_bytes().to_vec()),
    ];
    let found = session
        .find_objects(&template)
        .map_err(|e| Pkcs11Error::Backing(e))?;
    found
        .into_iter()
        .next()
        .ok_or_else(|| Pkcs11Error::KeyNotFound(label.to_owned()))
}

fn read_public_material(
    session: &Session,
    label: &str,
    private_key: &ObjectHandle,
) -> Result<(SignatureAlgorithm, Bytes), Pkcs11Error> {
    // Determine algorithm from the private key's CKA_KEY_TYPE, then
    // read the matching public key's material by CKA_LABEL. SoftHSM2
    // and most other modules store the public and private halves under
    // the same label; where they diverge, callers can lift this logic
    // into a config option.
    let key_type_attrs = session
        .get_attributes(*private_key, &[AttributeType::KeyType])
        .map_err(|e| Pkcs11Error::Backing(e))?;
    let algorithm = match key_type_attrs.into_iter().next() {
        Some(Attribute::KeyType(cryptoki::object::KeyType::EC_EDWARDS)) => {
            SignatureAlgorithm::Ed25519
        }
        Some(other) => {
            return Err(Pkcs11Error::UnsupportedKeyType(format!("{:?}", other)));
        }
        None => {
            return Err(Pkcs11Error::UnsupportedKeyType(
                "CKA_KEY_TYPE not readable".to_owned(),
            ));
        }
    };

    let public_template = vec![
        Attribute::Class(ObjectClass::PUBLIC_KEY),
        Attribute::Label(label.as_bytes().to_vec()),
    ];
    let public_handles = session
        .find_objects(&public_template)
        .map_err(|e| Pkcs11Error::Backing(e))?;
    let public_handle = public_handles.into_iter().next().ok_or_else(|| {
        Pkcs11Error::PublicKeyReadFailed(format!("no public key with label {label}"))
    })?;

    let point_attrs = session
        .get_attributes(public_handle, &[AttributeType::EcPoint])
        .map_err(|e| Pkcs11Error::Backing(e))?;
    let raw_point = match point_attrs.into_iter().next() {
        Some(Attribute::EcPoint(bytes)) => bytes,
        _ => {
            return Err(Pkcs11Error::PublicKeyReadFailed(
                "CKA_EC_POINT not present".to_owned(),
            ));
        }
    };

    // PKCS#11 v3.0 stores CKA_EC_POINT wrapped as an ASN.1 OCTET STRING:
    // `04 20 <32 bytes>` for Ed25519. Some implementations return the
    // raw 32 bytes directly. Handle both.
    let public_bytes = unwrap_ec_point(&raw_point, algorithm)?;

    Ok((algorithm, Bytes::from(public_bytes)))
}

fn unwrap_ec_point(raw: &[u8], algorithm: SignatureAlgorithm) -> Result<Vec<u8>, Pkcs11Error> {
    match algorithm {
        SignatureAlgorithm::Ed25519 => {
            // Expected inner length: 32 bytes.
            if raw.len() == 32 {
                return Ok(raw.to_vec());
            }
            // ASN.1 OCTET STRING: tag 0x04, length 0x20, then 32 bytes.
            if raw.len() >= 34 && raw[0] == 0x04 && raw[1] == 0x20 && raw.len() == 34 {
                return Ok(raw[2..].to_vec());
            }
            Err(Pkcs11Error::PublicKeyReadFailed(format!(
                "expected 32-byte Ed25519 CKA_EC_POINT (raw or DER-wrapped), got {} bytes",
                raw.len()
            )))
        }
        SignatureAlgorithm::Es256 | SignatureAlgorithm::Rs256 => {
            // Slice C.a: Ed25519 only. Broader algorithm coverage lands
            // when the guarded arms in sign() come online.
            Err(Pkcs11Error::UnsupportedKeyType(format!(
                "public-key unwrap for {:?} not implemented",
                algorithm
            )))
        }
    }
}
