//! Follow-up track K scaffold — remote worker transport wire format
//! for the wasmos-exec-broker.
//!
//! Design brief §10:
//!
//! > When remote workers are introduced, use authenticated transport,
//! > mutually verified worker identity, bounded streaming, and
//! > explicit job leases. Do not embed MXC-specific types in the
//! > remote protocol. The protocol should remain valid if a later
//! > provider uses Firecracker, Cloud Hypervisor, or a managed
//! > execution service.
//!
//! This crate ships the wire types + lease-generation + an
//! `AuthEnvelope` sketch. The transport implementation (mTLS or
//! signed-envelopes over HTTP) lands in a follow-on arc per
//! ADR-0041.
//!
//! Explicitly NOT included at scaffold stage:
//!
//! - A reqwest / hyper client that actually talks to a worker
//! - mTLS cert validation
//! - Worker registration + health
//! - Reconnect / retry / backoff policy
//!
//! All of the above belong to the K-full arc.

use base64::Engine;
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

/// K-full-slice-2 — broker-side HTTP transport skeleton
/// (feature-gated `http`).
#[cfg(feature = "http")]
pub mod http;

/// K-full-slice-4 — worker-side HTTP server (feature-gated
/// `worker`). Serves `/v1/remote/jobs` and
/// `/v1/remote/leases/negotiate`.
#[cfg(feature = "worker")]
pub mod worker_server;

/// K-full-slice-6 — SPKI-pinned rustls `ServerCertVerifier` so a
/// broker can refuse to talk to any TLS endpoint whose certificate
/// public key wasn't pre-authorised. Feature-gated `spki-pin`.
#[cfg(feature = "spki-pin")]
pub mod spki_pin;

/// Opaque worker-side generation number. The broker never assigns the
/// same live generation to two workers (design brief §10 lease
/// semantics); on uncertain worker failure the broker issues a new
/// generation + decides what to do with the previous one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Generation(pub u64);

impl Generation {
    pub fn initial() -> Self {
        Self(1)
    }
    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// Wire-form lease — mirrors the local `wasmos_exec_broker::WorkerLease`
/// but adds the Generation field remote workers need for safe retries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteLease {
    pub lease_id: String,
    pub worker_id: String,
    pub generation: Generation,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    /// Base64(URL-safe no-pad) of the broker's signature over this
    /// lease; the worker verifies before accepting work.
    pub broker_signature: String,
}

/// Minimal authenticated-envelope sketch. The real implementation
/// mirrors how fortunecookie wraps authorization proofs; this
/// scaffold just carries the shape so other crates can type against
/// it while the signing/verification path is designed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthEnvelope<T> {
    pub payload: T,
    /// Issuer identity (e.g. a broker-DN from the mTLS cert, or an
    /// IAM principal id).
    pub issuer: String,
    /// Audience the envelope is bound to (e.g. a specific worker id).
    pub audience: String,
    /// Base64(URL-safe no-pad) of the signature over
    /// `canonical_bytes(payload) || issuer || audience`.
    pub signature: String,
    /// Issue + expiry window; both in Unix ms.
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
}

/// Remote-worker-facing request to prepare a job. Deliberately
/// does NOT embed MXC-specific types; the worker's provider
/// decides how to realise it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteJobRequest {
    pub lease: RemoteLease,
    pub job_id: String,
    /// Base64(URL-safe no-pad) of the serialised `ExecutionRequirement`
    /// — carried as opaque bytes so this wire crate doesn't need to
    /// import wasmos-exec-broker.
    pub requirement_bytes: String,
    /// Base64(URL-safe no-pad) of the serialised `Invocation`.
    pub invocation_bytes: String,
}

/// Terminal remote-job outcome mirror of `ExecutionEvent`'s terminal
/// variants.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind")]
pub enum RemoteTerminalEvent {
    Exited { code: Option<i32> },
    Failed { reason: String },
    LeaseExpired,
    WorkerUnreachable { worker_id: String },
}

#[derive(Debug, thiserror::Error)]
pub enum RemoteProtocolError {
    #[error("lease expired at {expires_at_ms} (now {now_ms})")]
    LeaseExpired { expires_at_ms: u64, now_ms: u64 },
    #[error("generation mismatch: broker expected {expected:?}, worker reported {got:?}")]
    GenerationMismatch { expected: Generation, got: Generation },
    #[error("signature verification failed")]
    SignatureInvalid,
    #[error("audience mismatch: envelope targets {want}, worker is {have}")]
    AudienceMismatch { want: String, have: String },
}

/// Expiry check — pure function so the broker + worker share one
/// implementation.
pub fn is_lease_expired(lease: &RemoteLease, now_ms: u64) -> bool {
    now_ms >= lease.expires_at_ms
}

// -----------------------------------------------------------------------------
// K-full-slice-1 — ed25519 signing + verification
// -----------------------------------------------------------------------------

const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Canonical bytes for RemoteLease signing. Fields in struct order
/// (NOT including broker_signature itself). Keep the field list in
/// sync with [`RemoteLease`].
fn remote_lease_canonical(l: &RemoteLease) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(l.lease_id.as_bytes());
    v.push(0);
    v.extend_from_slice(l.worker_id.as_bytes());
    v.push(0);
    v.extend_from_slice(&l.generation.0.to_le_bytes());
    v.extend_from_slice(&l.issued_at_ms.to_le_bytes());
    v.extend_from_slice(&l.expires_at_ms.to_le_bytes());
    v
}

/// Canonical bytes for AuthEnvelope<T: Serialize>. Payload is
/// serialized via `serde_json::to_vec` so the signer and verifier
/// agree byte-for-byte (as long as T has a stable serde layout).
fn auth_envelope_canonical<T: Serialize>(e: &AuthEnvelope<T>) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(
        &serde_json::to_vec(&e.payload).expect("auth envelope payload serialises"),
    );
    v.push(0);
    v.extend_from_slice(e.issuer.as_bytes());
    v.push(0);
    v.extend_from_slice(e.audience.as_bytes());
    v.extend_from_slice(&e.issued_at_ms.to_le_bytes());
    v.extend_from_slice(&e.expires_at_ms.to_le_bytes());
    v
}

impl RemoteLease {
    /// Sign the lease with the broker's ed25519 key. The signature
    /// goes into `broker_signature` (base64 URL-safe no-pad).
    pub fn sign(mut self, key: &SigningKey) -> Self {
        let sig = key.sign(&remote_lease_canonical(&self));
        self.broker_signature = B64.encode(sig.to_bytes());
        self
    }

    /// Verify the lease signature against the broker's public key.
    pub fn verify_with_key(&self, pk: &VerifyingKey) -> Result<(), RemoteProtocolError> {
        let sig_bytes = B64
            .decode(&self.broker_signature)
            .map_err(|_| RemoteProtocolError::SignatureInvalid)?;
        if sig_bytes.len() != 64 {
            return Err(RemoteProtocolError::SignatureInvalid);
        }
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| RemoteProtocolError::SignatureInvalid)?;
        let sig = ed25519_dalek::Signature::from_bytes(&sig_arr);
        pk.verify(&remote_lease_canonical(self), &sig)
            .map_err(|_| RemoteProtocolError::SignatureInvalid)
    }
}

impl<T: Serialize + for<'de> Deserialize<'de>> AuthEnvelope<T> {
    /// Sign an envelope with the issuer's ed25519 key. The signature
    /// goes into `signature` (base64 URL-safe no-pad).
    pub fn sign(mut self, key: &SigningKey) -> Self {
        let sig = key.sign(&auth_envelope_canonical(&self));
        self.signature = B64.encode(sig.to_bytes());
        self
    }

    /// Verify the envelope against the issuer's public key.
    pub fn verify_with_key(&self, pk: &VerifyingKey) -> Result<(), RemoteProtocolError> {
        let sig_bytes = B64
            .decode(&self.signature)
            .map_err(|_| RemoteProtocolError::SignatureInvalid)?;
        if sig_bytes.len() != 64 {
            return Err(RemoteProtocolError::SignatureInvalid);
        }
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| RemoteProtocolError::SignatureInvalid)?;
        let sig = ed25519_dalek::Signature::from_bytes(&sig_arr);
        pk.verify(&auth_envelope_canonical(self), &sig)
            .map_err(|_| RemoteProtocolError::SignatureInvalid)
    }

    /// Convenience: verify + check audience matches the given worker id.
    pub fn verify_for_worker(
        &self,
        pk: &VerifyingKey,
        worker_id: &str,
    ) -> Result<(), RemoteProtocolError> {
        self.verify_with_key(pk)?;
        if self.audience != worker_id {
            return Err(RemoteProtocolError::AudienceMismatch {
                want: self.audience.clone(),
                have: worker_id.to_string(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_increments() {
        let g = Generation::initial();
        assert_eq!(g.0, 1);
        assert_eq!(g.next().0, 2);
        assert_eq!(g.next().next().0, 3);
    }

    #[test]
    fn lease_expiry_detection() {
        let lease = RemoteLease {
            lease_id: "l-1".into(),
            worker_id: "w-1".into(),
            generation: Generation::initial(),
            issued_at_ms: 0,
            expires_at_ms: 1000,
            broker_signature: "sig".into(),
        };
        assert!(!is_lease_expired(&lease, 500));
        assert!(is_lease_expired(&lease, 1000));
        assert!(is_lease_expired(&lease, 2000));
    }

    #[test]
    fn remote_lease_json_roundtrip() {
        let lease = RemoteLease {
            lease_id: "l-1".into(),
            worker_id: "w-1".into(),
            generation: Generation(42),
            issued_at_ms: 100,
            expires_at_ms: 200,
            broker_signature: "sig".into(),
        };
        let j = serde_json::to_string(&lease).unwrap();
        let back: RemoteLease = serde_json::from_str(&j).unwrap();
        assert_eq!(back, lease);
    }

    #[test]
    fn remote_terminal_event_shapes() {
        let a = RemoteTerminalEvent::Exited { code: Some(0) };
        let b = RemoteTerminalEvent::Exited { code: None };
        let c = RemoteTerminalEvent::Failed {
            reason: "boom".into(),
        };
        let d = RemoteTerminalEvent::LeaseExpired;
        let e = RemoteTerminalEvent::WorkerUnreachable {
            worker_id: "w-7".into(),
        };
        for ev in [a, b, c, d, e] {
            let j = serde_json::to_string(&ev).unwrap();
            let back: RemoteTerminalEvent = serde_json::from_str(&j).unwrap();
            assert_eq!(back, ev);
        }
    }

    fn mk_key() -> SigningKey {
        use rand_core::OsRng;
        SigningKey::generate(&mut OsRng)
    }

    #[test]
    fn remote_lease_sign_verify_roundtrips() {
        let key = mk_key();
        let lease = RemoteLease {
            lease_id: "l-1".into(),
            worker_id: "w-1".into(),
            generation: Generation(1),
            issued_at_ms: 100,
            expires_at_ms: 200,
            broker_signature: String::new(),
        }
        .sign(&key);
        lease.verify_with_key(&key.verifying_key()).unwrap();
    }

    #[test]
    fn remote_lease_tampered_payload_fails_verify() {
        let key = mk_key();
        let mut lease = RemoteLease {
            lease_id: "l-1".into(),
            worker_id: "w-1".into(),
            generation: Generation(1),
            issued_at_ms: 100,
            expires_at_ms: 200,
            broker_signature: String::new(),
        }
        .sign(&key);
        lease.generation = Generation(999);
        let err = lease.verify_with_key(&key.verifying_key()).unwrap_err();
        assert!(matches!(err, RemoteProtocolError::SignatureInvalid));
    }

    #[test]
    fn remote_lease_wrong_key_fails_verify() {
        let signer = mk_key();
        let other = mk_key();
        let lease = RemoteLease {
            lease_id: "l-1".into(),
            worker_id: "w-1".into(),
            generation: Generation(1),
            issued_at_ms: 100,
            expires_at_ms: 200,
            broker_signature: String::new(),
        }
        .sign(&signer);
        let err = lease.verify_with_key(&other.verifying_key()).unwrap_err();
        assert!(matches!(err, RemoteProtocolError::SignatureInvalid));
    }

    #[test]
    fn auth_envelope_sign_verify_roundtrips() {
        let key = mk_key();
        let env: AuthEnvelope<String> = AuthEnvelope {
            payload: "hello".into(),
            issuer: "broker-A".into(),
            audience: "worker-7".into(),
            signature: String::new(),
            issued_at_ms: 1,
            expires_at_ms: 2,
        }
        .sign(&key);
        env.verify_with_key(&key.verifying_key()).unwrap();
    }

    #[test]
    fn auth_envelope_tampered_payload_fails() {
        let key = mk_key();
        let mut env: AuthEnvelope<String> = AuthEnvelope {
            payload: "hello".into(),
            issuer: "broker-A".into(),
            audience: "worker-7".into(),
            signature: String::new(),
            issued_at_ms: 1,
            expires_at_ms: 2,
        }
        .sign(&key);
        env.payload = "goodbye".into();
        let err = env.verify_with_key(&key.verifying_key()).unwrap_err();
        assert!(matches!(err, RemoteProtocolError::SignatureInvalid));
    }

    #[test]
    fn auth_envelope_verify_for_worker_checks_audience() {
        let key = mk_key();
        let env: AuthEnvelope<String> = AuthEnvelope {
            payload: "hello".into(),
            issuer: "broker-A".into(),
            audience: "worker-7".into(),
            signature: String::new(),
            issued_at_ms: 1,
            expires_at_ms: 2,
        }
        .sign(&key);
        env.verify_for_worker(&key.verifying_key(), "worker-7")
            .unwrap();
        let err = env
            .verify_for_worker(&key.verifying_key(), "worker-8")
            .unwrap_err();
        assert!(matches!(err, RemoteProtocolError::AudienceMismatch { .. }));
    }

    #[test]
    fn auth_envelope_round_trips_generically() {
        let env: AuthEnvelope<String> = AuthEnvelope {
            payload: "hello".into(),
            issuer: "broker-A".into(),
            audience: "worker-7".into(),
            signature: "sig".into(),
            issued_at_ms: 1,
            expires_at_ms: 2,
        };
        let j = serde_json::to_string(&env).unwrap();
        let back: AuthEnvelope<String> = serde_json::from_str(&j).unwrap();
        assert_eq!(back, env);
    }
}
