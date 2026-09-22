//! Sync HTTP polling client for `.fcrev` revocation sets.
//!
//! [`RevocationPoller`] fetches a revocation-set envelope from a
//! caller-configured URL (URL schemes per FC-0024 § Distribution),
//! verifies its COSE_Sign signature against a trust list of
//! `(Principal, PublicKey)` pairs, checks the FC-0013 monotonic-
//! epoch and expiry rules (§ Verifier lifecycle), and merges
//! accepted sets into a shared [`RevocationCache`].
//!
//! ## Scope
//!
//! The poller is intentionally **synchronous**. A background thread —
//! and the scheduling policy that drives it — is the caller's
//! responsibility. WebMachine's execd (per §3.4 of their integration
//! note) consumes this API from a worker thread; async integration
//! (tokio, `spawn_blocking`, etc.) is a separate follow-on that does
//! not belong inside `fc-revocation`.
//!
//! ## Wire behaviour
//!
//! [`RevocationPoller::poll_once`] performs, in order:
//!
//! 1. HTTP GET the configured URL; non-2xx responses surface as
//!    [`PollError::Http`].
//! 2. Read the response body up to a 32 MiB cap per FC-0024
//!    § Security considerations ("runtimes SHALL enforce a maximum
//!    revocation-set size (recommended 32 MiB)"); overflow surfaces
//!    as [`PollError::BodyTooLarge`].
//! 3. Parse the [`RevocationEnvelope`] framing; framing failures surface
//!    as [`PollError::Envelope`].
//! 4. Parse the `COSE_Sign_Tagged` structure and identify the signer
//!    principal (`fc.signer` header).
//! 5. Look the signer principal up in the configured trust list; a miss
//!    surfaces as [`PollError::UntrustedIssuer`].
//! 6. Verify the signature via [`fc_signature::SignatureTable::verify`]
//!    with the `.fcrev` external AAD; failures surface as
//!    [`PollError::Signature`].
//! 7. Parse the verified payload as a [`RevocationSet`].
//! 8. Cross-check that the payload's `issuer` matches the signer
//!    principal recovered from the COSE header; a mismatch surfaces
//!    as [`PollError::UntrustedIssuer`].
//! 9. Reject sets whose `expires` is already in the past
//!    ([`PollError::Expired`]).
//! 10. Compare `epoch` against `last_epoch_per_issuer[issuer]`; equal or
//!     older sets return [`PollOutcome::NoChange`] without touching the
//!     cache.
//! 11. Merge into the cache via [`RevocationCache::insert`] and record
//!     the new epoch; return [`PollOutcome::Merged`].

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use thiserror::Error;

use fc_manifest::Principal as ManifestPrincipal;
use fc_signature::{Principal as SigPrincipal, PublicKey, SignatureError, SignatureTable};

use crate::{
    InsertOutcome, Principal, RejectReason, RevocationCache, RevocationEnvelope, RevocationSet,
};

/// Maximum accepted `.fcrev` response body in bytes.
///
/// FC-0024 § Security considerations requires a bounded read to keep
/// a hostile or misconfigured revocation server from exhausting the
/// verifier's memory ("runtimes SHALL enforce a maximum revocation-
/// set size (recommended 32 MiB) and a maximum number of entries
/// (recommended 100 000)"). The 32 MiB cap comfortably covers the
/// largest realistic revocation set (~10^6 32-byte cookie ids plus
/// per-entry metadata) while still fitting on a small runtime.
pub const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Outcome of a successful [`RevocationPoller::poll_once`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollOutcome {
    /// A revocation set with an epoch strictly greater than the poller's
    /// cached last epoch for the same issuer was fetched, verified, and
    /// merged into the cache.
    Merged {
        /// The newly-merged set's `epoch`.
        epoch: u64,
        /// The number of revocation entries carried by the merged set.
        entries_added: usize,
    },
    /// The fetched set was well-formed and correctly signed but its
    /// `epoch` was not strictly greater than the cached last epoch for
    /// the same issuer. Nothing was changed.
    NoChange,
}

/// Companion to [`PollOutcome::Merged`] returned by
/// [`RevocationPoller::poll_once_capturing`]. Carries the raw
/// envelope bytes so a caller wiring the FC-0024 § Cache
/// directory layout can drop them through
/// [`crate::FsRevocationStore::put_envelope`] without re-fetching.
///
/// Populated only on `Merged`; `NoChange` outcomes return
/// `Option::None` for this half of the tuple.
#[derive(Debug, Clone)]
pub struct PolledEnvelope {
    /// The `.fcrev` envelope bytes exactly as the poller fetched
    /// them from the URL — signature + payload intact.
    pub envelope_bytes: Vec<u8>,
    /// The payload's issuer principal. Callers persist the
    /// envelope at
    /// `<cache_root>/revocations/<issuer_fingerprint(&issuer)>/current.fcrev`.
    pub issuer: Principal,
    /// The payload's `epoch`. Useful when the caller wants to
    /// additionally write a history file at
    /// `history/<epoch>.fcrev`.
    pub epoch: u64,
}

/// Errors surfaced by [`RevocationPoller::poll_once`] and
/// [`RevocationPollerBuilder::build`].
#[derive(Debug, Error)]
pub enum PollError {
    /// The HTTP request failed, or the response carried a non-2xx status
    /// code.
    #[error("http: {0}")]
    Http(String),

    /// The response body exceeded the [`MAX_BODY_BYTES`] cap.
    #[error("body too large ({0} bytes)")]
    BodyTooLarge(usize),

    /// The response body failed `.fcrev` envelope framing or CBOR
    /// payload parsing.
    #[error("envelope framing: {0}")]
    Envelope(String),

    /// COSE parsing or signature verification failed.
    #[error("signature verify: {0}")]
    Signature(String),

    /// The signer principal recovered from the envelope (or the payload
    /// issuer that must match it) is not present in the configured trust
    /// list.
    #[error("issuer {0} not in trust list")]
    UntrustedIssuer(String),

    /// The fetched revocation set's `expires` timestamp is in the past.
    #[error("revocation set expired at {0}")]
    Expired(i64),

    /// The builder was called with missing or invalid configuration —
    /// e.g. no URL, no cache, or a poisoned cache mutex at merge time.
    #[error("envelope build error: {0}")]
    Build(String),
}

/// Client that polls a remote `.fcrev` URL and merges verified
/// revocation sets into a shared [`RevocationCache`].
///
/// The poller is synchronous: it performs one blocking HTTP request per
/// [`Self::poll_once`] call. Callers that want periodic polling should
/// drive `poll_once` from a background thread, an executor, or a
/// scheduler of their choice.
///
/// A single [`RevocationPoller`] is bound to one URL and one trust list.
/// To poll multiple revocation authorities, spin up one poller per
/// source and hand each a clone of the same `Arc<Mutex<RevocationCache>>`.
///
/// # Examples
///
/// ```no_run
/// use std::sync::{Arc, Mutex};
/// use std::time::Duration;
/// use fc_revocation::{RevocationCache, RevocationPoller};
/// use fc_manifest::Principal;
/// use fc_signature::PublicKey;
///
/// let cache = Arc::new(Mutex::new(RevocationCache::new()));
/// let issuer = Principal::did_web("auth.example.com");
/// let mut poller = RevocationPoller::builder()
///     .url("https://revocation.example.com/current.fcrev")
///     .cache(cache.clone())
///     .trusted_signer(issuer, PublicKey::Ed25519([0u8; 32]))
///     .request_timeout(Duration::from_secs(5))
///     .build()
///     .expect("builder");
/// let _ = poller.poll_once();
/// ```
pub struct RevocationPoller {
    /// URL to fetch on every [`Self::poll_once`] call.
    url: String,
    /// Shared revocation cache; the poller only holds the lock long
    /// enough to insert a merged set.
    cache: Arc<Mutex<RevocationCache>>,
    /// Trust list of authorised revocation-set signers.
    trusted_signers: Vec<(ManifestPrincipal, PublicKey)>,
    /// Configured HTTP client. `ureq::Agent` is `Clone` and internally
    /// pooled — one per poller is fine.
    client: ureq::Agent,
    /// Newest epoch seen from each issuer, keyed by the revocation
    /// crate's [`Principal`] because it derives [`std::hash::Hash`].
    last_epoch_per_issuer: HashMap<Principal, u64>,
}

impl std::fmt::Debug for RevocationPoller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RevocationPoller")
            .field("url", &self.url)
            .field("trusted_signers", &self.trusted_signers.len())
            .field("last_epoch_per_issuer", &self.last_epoch_per_issuer)
            .finish()
    }
}

impl RevocationPoller {
    /// Start a builder for [`RevocationPoller`].
    pub fn builder() -> RevocationPollerBuilder {
        RevocationPollerBuilder::default()
    }

    /// Perform one poll cycle.
    ///
    /// See the module-level docs for the exact ordering of HTTP, framing,
    /// signature, expiry, and epoch checks. Returns
    /// [`PollOutcome::Merged`] when a strictly-newer set was accepted,
    /// [`PollOutcome::NoChange`] when the fetched set was equal-or-older
    /// than the poller's cached epoch, and a variant of [`PollError`] on
    /// every other failure.
    pub fn poll_once(&mut self) -> Result<PollOutcome, PollError> {
        self.poll_once_capturing().map(|(outcome, _)| outcome)
    }

    /// Sibling of [`Self::poll_once`] that also hands back the raw
    /// `.fcrev` envelope bytes on a `Merged` outcome so callers
    /// persisting to the FC-0024 § Cache directory layout can
    /// drop them through
    /// [`crate::FsRevocationStore::put_envelope`] without a
    /// second network round-trip.
    ///
    /// The extra tuple half is `None` on
    /// [`PollOutcome::NoChange`] — the poller already had a set
    /// at least as fresh, so there's nothing new to persist. On
    /// `Merged`, `Some(PolledEnvelope)` carries the envelope
    /// bytes + issuer + epoch.
    pub fn poll_once_capturing(
        &mut self,
    ) -> Result<(PollOutcome, Option<PolledEnvelope>), PollError> {
        // 1. HTTP GET + read body with cap.
        let body = self.fetch_body()?;

        // 2. Parse the `.fcrev` envelope framing.
        let envelope =
            RevocationEnvelope::parse(&body).map_err(|e| PollError::Envelope(e.to_string()))?;

        // 3. Parse the COSE_Sign structure.
        let table = SignatureTable::parse(&envelope.cose_sign_bytes)
            .map_err(|e| PollError::Signature(e.to_string()))?;
        // FC-0013 sets are typically single-signer; we verify the first
        // signature entry and treat its principal as the authoritative
        // signer identity. `SignatureTable::parse` guarantees the
        // signatures array is non-empty, so `first()` is safe.
        let entry = table
            .entries
            .first()
            .ok_or_else(|| PollError::Signature("empty signature table".to_string()))?;

        // 4. Convert the signer's principal into the crate-local form
        //    used for trust-list matching and cache keys.
        let signer_manifest = sig_principal_to_manifest(&entry.signer);
        let signer_revocation = manifest_principal_to_revocation(&signer_manifest);

        // 5. Look up the signer in the trust list.
        let public_key = self
            .trusted_signers
            .iter()
            .find(|(p, _)| principals_equal(p, &signer_manifest))
            .map(|(_, k)| k)
            .ok_or_else(|| PollError::UntrustedIssuer(render_principal(&signer_revocation)))?;

        // 6. Verify the signature.
        let aad = envelope.external_aad();
        table
            .verify(entry, &aad, public_key)
            .map_err(map_verify_error)?;

        // 7. Parse the verified payload as a RevocationSet.
        let set = RevocationSet::parse_payload(&table.payload)
            .map_err(|e| PollError::Envelope(e.to_string()))?;

        // 8. Cross-check payload issuer against the signer we already
        //    trust. A mismatch means either the signer is claiming
        //    authority they don't have, or the payload was substituted
        //    across a shared key — both are trust-list violations.
        if set.issuer != signer_revocation {
            return Err(PollError::UntrustedIssuer(format!(
                "payload issuer {} does not match signer {}",
                render_principal(&set.issuer),
                render_principal(&signer_revocation),
            )));
        }

        // 9. Check expiry against the wall clock.
        let now = current_unix_secs();
        if set.expires < now {
            return Err(PollError::Expired(set.expires));
        }

        // 10. Compare against the last-known epoch for this issuer.
        //     An equal-or-older epoch is a no-op — the cache is already
        //     at least as fresh as what we just fetched.
        if let Some(&prior) = self.last_epoch_per_issuer.get(&set.issuer) {
            if set.epoch <= prior {
                return Ok((PollOutcome::NoChange, None));
            }
        }

        // 11. Merge into the cache and record the new epoch.
        let issuer = set.issuer.clone();
        let epoch = set.epoch;
        let entries_added = set.revocations.len();
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| PollError::Build("cache mutex poisoned".to_string()))?;
        match cache
            .insert(set)
            .map_err(|e| PollError::Build(e.to_string()))?
        {
            InsertOutcome::Added | InsertOutcome::Replaced { .. } => {}
            InsertOutcome::Rejected(RejectReason::StaleEpoch) => {
                // The cache already has a set with `>= epoch` for this
                // issuer — treat as a no-op and align our local record.
                self.last_epoch_per_issuer.insert(issuer, epoch);
                return Ok((PollOutcome::NoChange, None));
            }
            InsertOutcome::Rejected(RejectReason::Expired) => {
                return Err(PollError::Expired(epoch as i64));
            }
            InsertOutcome::Rejected(RejectReason::ScopeMismatch) => {
                return Err(PollError::Build(
                    "cache rejected the set: scope mismatch".to_string(),
                ));
            }
        }
        drop(cache);
        self.last_epoch_per_issuer.insert(issuer.clone(), epoch);
        Ok((
            PollOutcome::Merged {
                epoch,
                entries_added,
            },
            Some(PolledEnvelope {
                envelope_bytes: body,
                issuer,
                epoch,
            }),
        ))
    }

    /// Fetch and read the response body, capping at [`MAX_BODY_BYTES`].
    fn fetch_body(&self) -> Result<Vec<u8>, PollError> {
        let response = match self.client.get(&self.url).call() {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, _)) => {
                return Err(PollError::Http(format!("HTTP status {code}")));
            }
            Err(ureq::Error::Transport(t)) => {
                return Err(PollError::Http(t.to_string()));
            }
        };
        let mut buf: Vec<u8> = Vec::new();
        // Read one byte beyond the cap so we can detect overflow — if we
        // stopped at exactly MAX_BODY_BYTES we could not distinguish a
        // set that fits exactly from one that is truncated.
        let cap = MAX_BODY_BYTES as u64 + 1;
        response
            .into_reader()
            .take(cap)
            .read_to_end(&mut buf)
            .map_err(|e| PollError::Http(e.to_string()))?;
        if buf.len() > MAX_BODY_BYTES {
            return Err(PollError::BodyTooLarge(buf.len()));
        }
        Ok(buf)
    }
}

/// Builder for [`RevocationPoller`].
///
/// Configure the URL, shared cache, trusted signers, and per-request
/// timeout, then call [`Self::build`]. `url` and `cache` are mandatory;
/// `trusted_signer` may be called zero or more times but is effectively
/// mandatory in practice (a poller with no signers rejects every
/// response with [`PollError::UntrustedIssuer`]).
#[derive(Default)]
pub struct RevocationPollerBuilder {
    url: Option<String>,
    cache: Option<Arc<Mutex<RevocationCache>>>,
    trusted_signers: Vec<(ManifestPrincipal, PublicKey)>,
    timeout: Option<Duration>,
}

impl RevocationPollerBuilder {
    /// Set the URL to fetch on every poll.
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// Set the shared cache the poller merges into.
    pub fn cache(mut self, cache: Arc<Mutex<RevocationCache>>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Append one trusted signer principal and its verification key.
    ///
    /// Call once per authorised revocation authority. Duplicate
    /// principals are permitted; the first match wins during signature
    /// verification.
    pub fn trusted_signer(mut self, principal: ManifestPrincipal, key: PublicKey) -> Self {
        self.trusted_signers.push((principal, key));
        self
    }

    /// Set a per-request timeout applied to every HTTP GET.
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Finalise the poller.
    ///
    /// # Errors
    ///
    /// Returns [`PollError::Build`] when `url` or `cache` were not set.
    pub fn build(self) -> Result<RevocationPoller, PollError> {
        let url = self
            .url
            .ok_or_else(|| PollError::Build("url is required".to_string()))?;
        let cache = self
            .cache
            .ok_or_else(|| PollError::Build("cache is required".to_string()))?;
        let mut agent = ureq::AgentBuilder::new();
        if let Some(t) = self.timeout {
            agent = agent.timeout(t);
        }
        let client = agent.build();
        Ok(RevocationPoller {
            url,
            cache,
            trusted_signers: self.trusted_signers,
            client,
            last_epoch_per_issuer: HashMap::new(),
        })
    }
}

// ─── Internal helpers ────────────────────────────────────────────────

/// Map a [`SignatureError`] to the coarser [`PollError::Signature`]
/// string, preserving the underlying failure message for logs.
fn map_verify_error(err: SignatureError) -> PollError {
    PollError::Signature(err.to_string())
}

/// Convert an [`fc_signature::Principal`] (still a closed FC-0006 enum)
/// into the equivalent [`fc_manifest::Principal`] (an open FC-0021
/// `(scheme, value)` struct). Every FC-0006 signer principal has an
/// exact analogue in FC-0003, so this is total.
fn sig_principal_to_manifest(p: &SigPrincipal) -> ManifestPrincipal {
    match p {
        SigPrincipal::DidWeb(s) => ManifestPrincipal::did_web(s.clone()),
        SigPrincipal::DidKey(s) => ManifestPrincipal::did_key(s.clone()),
        SigPrincipal::Spiffe(s) => ManifestPrincipal::spiffe(s.clone()),
        SigPrincipal::Opaque(s) => ManifestPrincipal::opaque(s.clone()),
    }
}

/// Convert an [`fc_manifest::Principal`] into the revocation-crate's
/// [`Principal`] struct-form. Both are (scheme, value) tuples after
/// FC-0021, so this is a straight field-for-field copy.
fn manifest_principal_to_revocation(p: &ManifestPrincipal) -> Principal {
    Principal {
        scheme: p.scheme.clone(),
        value: p.value.clone(),
    }
}

/// Compare two [`fc_manifest::Principal`] values structurally. Kept
/// explicit rather than relying on `PartialEq` so the intent (matching
/// only within the same variant) is obvious at the call site.
fn principals_equal(a: &ManifestPrincipal, b: &ManifestPrincipal) -> bool {
    a == b
}

/// Render a [`Principal`] for error diagnostics. The output is
/// `"<scheme>:<value>"`; it is only used inside error strings, never
/// as a wire identifier.
fn render_principal(p: &Principal) -> String {
    format!("{}:{}", p.scheme, p.value)
}

/// The current wall-clock time in unix seconds. Callers that need
/// deterministic time in tests can bypass this by driving `poll_once`
/// with a wall clock they control; this helper is only used inside the
/// production path.
fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ─── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::thread::{self, JoinHandle};

    use ciborium::Value as CborValue;
    use coset::{
        iana, CoseSignBuilder, CoseSignatureBuilder, HeaderBuilder, TaggedCborSerializable,
    };
    // Bring `fc_issuer::Signer` into scope so trait methods (`sign`,
    // `signer_principal`) resolve on `Ed25519Signer`. The `as _` alias
    // avoids polluting the outer namespace with a bare `Signer`.
    use fc_issuer::Signer as _;
    use fc_signer_software::Ed25519Signer;

    use crate::{
        external_aad, RevocationEntry, RevocationSet, COOKIE_ID_LEN, ENVELOPE_VERSION_1,
        REVOCATION_SET_VERSION,
    };
    use fc_signature::SIGNER_LABEL;

    // ── Test signer + envelope helpers ─────────────────────────────

    fn test_signer(host: &str) -> Ed25519Signer {
        // Deterministic seed keeps the derived public key stable across
        // test runs; every test builds its signer freshly to avoid
        // sharing state across the process.
        let seed: [u8; 32] = {
            let mut s = [0u8; 32];
            let bytes = host.as_bytes();
            for (i, b) in bytes.iter().take(32).enumerate() {
                s[i] = *b;
            }
            s
        };
        Ed25519Signer::from_seed(seed, ManifestPrincipal::did_web(host.to_string()))
    }

    fn principal_to_cbor(p: &ManifestPrincipal) -> CborValue {
        // FC-0021: fc_manifest::Principal is an open (scheme, value)
        // tuple; the two struct fields map straight onto the FC-0006
        // `fc.signer` header shape.
        CborValue::Map(vec![
            (
                CborValue::Text("type".to_string()),
                CborValue::Text(p.scheme.clone()),
            ),
            (
                CborValue::Text("value".to_string()),
                CborValue::Text(p.value.clone()),
            ),
        ])
    }

    /// Build a real, signed `.fcrev` byte string from `set` and
    /// `signer`. The signer principal is written into the `fc.signer`
    /// header verbatim, and the signature covers the canonical
    /// Sig_structure exactly the way `fc-issuer` does for `.fc`
    /// artifacts — only the AAD (5-byte `.fcrev` header) and the payload
    /// (canonical revocation-set CBOR) differ.
    fn build_signed_fcrev(set: &RevocationSet, signer: &Ed25519Signer) -> Vec<u8> {
        let payload = set.write_payload().expect("write payload");
        let aad = external_aad(ENVELOPE_VERSION_1);

        let signer_principal = signer.signer_principal();
        let sig_entry = CoseSignatureBuilder::new()
            .protected(
                HeaderBuilder::new()
                    .algorithm(iana::Algorithm::EdDSA)
                    .text_value(
                        SIGNER_LABEL.to_string(),
                        principal_to_cbor(&signer_principal),
                    )
                    .build(),
            )
            .build();

        let signed = CoseSignBuilder::new()
            .payload(payload)
            .add_created_signature(sig_entry, &aad, |tbs| signer.sign(tbs).expect("sign"))
            .build();
        let cose_bytes = signed.to_tagged_vec().expect("to_tagged_vec");

        let env = RevocationEnvelope {
            version: ENVELOPE_VERSION_1,
            cose_sign_bytes: cose_bytes,
        };
        env.write().expect("write envelope")
    }

    // ── Test HTTP responder ────────────────────────────────────────

    struct HttpServer {
        url: String,
        _handle: JoinHandle<()>,
    }

    impl HttpServer {
        /// Spin up a one-shot HTTP responder that accepts a single
        /// connection, reads the request headers, then writes
        /// `response`. The listener binds to `127.0.0.1:0` so many
        /// tests can run in parallel without port collisions.
        fn spawn(response: Vec<u8>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let addr = listener.local_addr().expect("addr");
            let url = format!("http://{}", addr);
            let handle = thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    drain_request(&mut stream);
                    // Write the response verbatim; ignore write errors —
                    // some tests deliberately trigger client-side errors
                    // before the response finishes, which is fine.
                    let _ = stream.write_all(&response);
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                }
            });
            Self {
                url,
                _handle: handle,
            }
        }
    }

    /// Read a whole HTTP request from `stream` — headers only, we drop
    /// any body. Enough to make the client believe we're a real server.
    fn drain_request(stream: &mut TcpStream) {
        let mut buf = [0u8; 4096];
        let mut total = Vec::new();
        while total.windows(4).all(|w| w != b"\r\n\r\n") {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => total.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
            if total.len() > 16 * 1024 {
                break;
            }
        }
    }

    fn ok_response(body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write!(
            out,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        out.extend_from_slice(body);
        out
    }

    fn status_response(code: u16, reason: &str) -> Vec<u8> {
        let mut out = Vec::new();
        write!(
            out,
            "HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
        out
    }

    // ── Test fixture factories ─────────────────────────────────────

    fn sample_cookie_id(seed: u8) -> [u8; COOKIE_ID_LEN] {
        let mut out = [0u8; COOKIE_ID_LEN];
        for (i, b) in out.iter_mut().enumerate() {
            *b = seed.wrapping_add(i as u8);
        }
        out
    }

    fn sample_set(host: &str, epoch: u64, expires_in: i64) -> RevocationSet {
        let now = current_unix_secs();
        RevocationSet {
            version: REVOCATION_SET_VERSION,
            issuer: Principal {
                scheme: "did:web".to_string(),
                value: host.to_string(),
            },
            issued: now - 60,
            expires: now + expires_in,
            epoch,
            scope: None,
            revocations: vec![RevocationEntry::Cookie {
                id: sample_cookie_id(epoch as u8),
                since: None,
                reason: None,
            }],
        }
    }

    fn build_poller(
        url: &str,
        signer: &Ed25519Signer,
    ) -> (Arc<Mutex<RevocationCache>>, RevocationPoller) {
        let cache = Arc::new(Mutex::new(RevocationCache::new()));
        let poller = RevocationPoller::builder()
            .url(url)
            .cache(cache.clone())
            .trusted_signer(signer.signer_principal(), signer.public_key())
            .request_timeout(Duration::from_secs(5))
            .build()
            .expect("build poller");
        (cache, poller)
    }

    // ── Actual tests ───────────────────────────────────────────────

    #[test]
    fn poll_once_fetches_and_merges_a_valid_revocation_set() {
        let signer = test_signer("auth.example.com");
        let set = sample_set("auth.example.com", 5, 3_600);
        let bytes = build_signed_fcrev(&set, &signer);

        let server = HttpServer::spawn(ok_response(&bytes));
        let (cache, mut poller) = build_poller(&server.url, &signer);

        let outcome = poller.poll_once().expect("poll_once");
        assert!(
            matches!(
                outcome,
                PollOutcome::Merged {
                    epoch: 5,
                    entries_added: 1
                }
            ),
            "expected Merged {{ epoch: 5, entries_added: 1 }}, got {outcome:?}"
        );

        // The cache now knows about the issuer at epoch 5, and the
        // revoked cookie is queryable.
        let guard = cache.lock().unwrap();
        assert_eq!(guard.len(), 1);
        assert!(guard.is_cookie_revoked(&sample_cookie_id(5), current_unix_secs()));
    }

    #[test]
    fn poll_once_returns_no_change_on_equal_epoch() {
        let signer = test_signer("auth.example.com");
        let set = sample_set("auth.example.com", 7, 3_600);
        let bytes = build_signed_fcrev(&set, &signer);

        // First poll merges.
        let server = HttpServer::spawn(ok_response(&bytes));
        let (_cache, mut poller) = build_poller(&server.url, &signer);
        assert!(matches!(
            poller.poll_once().unwrap(),
            PollOutcome::Merged { epoch: 7, .. }
        ));

        // Second poll fetches the SAME bytes: same epoch, same signer.
        // The poller must short-circuit to NoChange without touching the
        // cache.
        let server2 = HttpServer::spawn(ok_response(&bytes));
        poller.url = server2.url.clone();
        assert_eq!(poller.poll_once().unwrap(), PollOutcome::NoChange);
    }

    #[test]
    fn poll_once_rejects_untrusted_issuer() {
        // Sign the set with `attacker` — but only `signer` is in the
        // trust list. `SignatureTable::parse` succeeds because the
        // envelope is well-formed, and only the trust-list lookup
        // rejects it.
        let signer = test_signer("auth.example.com");
        let attacker = test_signer("attacker.example.com");
        let set = sample_set("attacker.example.com", 1, 3_600);
        let bytes = build_signed_fcrev(&set, &attacker);

        let server = HttpServer::spawn(ok_response(&bytes));
        let (_cache, mut poller) = build_poller(&server.url, &signer);

        let err = poller.poll_once().expect_err("expected UntrustedIssuer");
        assert!(
            matches!(err, PollError::UntrustedIssuer(_)),
            "expected UntrustedIssuer, got {err:?}"
        );
    }

    #[test]
    fn poll_once_rejects_expired_set() {
        let signer = test_signer("auth.example.com");
        // Expired one hour ago.
        let set = sample_set("auth.example.com", 1, -3_600);
        let bytes = build_signed_fcrev(&set, &signer);

        let server = HttpServer::spawn(ok_response(&bytes));
        let (_cache, mut poller) = build_poller(&server.url, &signer);

        let err = poller.poll_once().expect_err("expected Expired");
        assert!(matches!(err, PollError::Expired(_)), "got {err:?}");
    }

    #[test]
    fn poll_once_rejects_invalid_signature() {
        // Build a valid signed envelope, then flip a byte inside the
        // COSE_Sign payload to break the signature. Everything up to
        // verify() succeeds; the crypto check is what should fail.
        let signer = test_signer("auth.example.com");
        let set = sample_set("auth.example.com", 1, 3_600);
        let mut bytes = build_signed_fcrev(&set, &signer);

        // The last byte of the envelope is inside the signature — flip
        // it and the signature can no longer verify. We deliberately
        // don't touch the envelope header (bytes 0..5) so the framing
        // still parses.
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;

        let server = HttpServer::spawn(ok_response(&bytes));
        let (_cache, mut poller) = build_poller(&server.url, &signer);

        let err = poller.poll_once().expect_err("expected Signature");
        assert!(matches!(err, PollError::Signature(_)), "got {err:?}");
    }

    #[test]
    fn poll_once_rejects_http_non_2xx() {
        let signer = test_signer("auth.example.com");
        let server = HttpServer::spawn(status_response(500, "Internal Server Error"));
        let (_cache, mut poller) = build_poller(&server.url, &signer);

        let err = poller.poll_once().expect_err("expected Http");
        assert!(matches!(err, PollError::Http(_)), "got {err:?}");
    }

    #[test]
    fn poll_once_rejects_body_too_large() {
        // Instead of actually sending 32 MiB (which is slow), we lie
        // about Content-Length and stream junk bytes just past the cap.
        // The reader in fetch_body reads MAX_BODY_BYTES + 1 bytes then
        // trips BodyTooLarge.
        let signer = test_signer("auth.example.com");

        // Serve a 33 MiB body of zeros. The server writes it verbatim
        // and the client reads only cap + 1 bytes, so the whole write
        // does not need to complete before the client hangs up.
        let body = vec![0u8; MAX_BODY_BYTES + 1024];
        let server = HttpServer::spawn(ok_response(&body));
        let (_cache, mut poller) = build_poller(&server.url, &signer);

        let err = poller.poll_once().expect_err("expected BodyTooLarge");
        assert!(matches!(err, PollError::BodyTooLarge(_)), "got {err:?}");
    }

    #[test]
    fn poll_once_rejects_malformed_envelope() {
        // Serve two zero bytes as the "envelope" — well under the
        // 5-byte header length. The framing parser trips first and we
        // never reach the COSE layer.
        let signer = test_signer("auth.example.com");
        let server = HttpServer::spawn(ok_response(&[0x00, 0x00]));
        let (_cache, mut poller) = build_poller(&server.url, &signer);

        let err = poller.poll_once().expect_err("expected Envelope");
        assert!(matches!(err, PollError::Envelope(_)), "got {err:?}");
    }

    #[test]
    fn poll_once_epoch_less_than_cached_is_no_change() {
        // Seed the poller by merging epoch=10, then fetch epoch=5:
        // strictly older, must NoChange (not error, not merge).
        let signer = test_signer("auth.example.com");
        let fresh = build_signed_fcrev(&sample_set("auth.example.com", 10, 3_600), &signer);
        let older = build_signed_fcrev(&sample_set("auth.example.com", 5, 3_600), &signer);

        let server_a = HttpServer::spawn(ok_response(&fresh));
        let (_cache, mut poller) = build_poller(&server_a.url, &signer);
        assert!(matches!(
            poller.poll_once().unwrap(),
            PollOutcome::Merged { epoch: 10, .. }
        ));

        let server_b = HttpServer::spawn(ok_response(&older));
        poller.url = server_b.url.clone();
        assert_eq!(poller.poll_once().unwrap(), PollOutcome::NoChange);
    }

    #[test]
    fn poll_once_updates_last_epoch_after_merge() {
        // After a successful merge, `last_epoch_per_issuer` for the
        // signer's principal must reflect the merged epoch. Subsequent
        // polls at the same epoch see it and short-circuit.
        let signer = test_signer("auth.example.com");
        let set = sample_set("auth.example.com", 42, 3_600);
        let bytes = build_signed_fcrev(&set, &signer);

        let server = HttpServer::spawn(ok_response(&bytes));
        let (_cache, mut poller) = build_poller(&server.url, &signer);
        poller.poll_once().expect("merge");

        let issuer = Principal {
            scheme: "did:web".to_string(),
            value: "auth.example.com".to_string(),
        };
        assert_eq!(poller.last_epoch_per_issuer.get(&issuer), Some(&42));
    }

    #[test]
    fn poll_builder_rejects_missing_url_or_cache() {
        // Missing URL is rejected.
        let cache = Arc::new(Mutex::new(RevocationCache::new()));
        let err = RevocationPoller::builder()
            .cache(cache.clone())
            .build()
            .expect_err("missing url must be rejected");
        assert!(matches!(err, PollError::Build(ref s) if s.contains("url")));

        // Missing cache is rejected.
        let err = RevocationPoller::builder()
            .url("http://example.com/rev")
            .build()
            .expect_err("missing cache must be rejected");
        assert!(matches!(err, PollError::Build(ref s) if s.contains("cache")));
    }

    #[test]
    fn poll_once_rejects_payload_issuer_signer_mismatch() {
        // Sign a set whose payload declares a different issuer than the
        // signer principal. Both are trusted individually, but a set
        // signed by A that claims to be issued by B is a trust-list
        // violation.
        let signer = test_signer("auth.example.com");
        let other = test_signer("other.example.com");
        // Payload issuer = other.example.com; signer = auth.example.com.
        let set = sample_set("other.example.com", 1, 3_600);
        let bytes = build_signed_fcrev(&set, &signer);

        // Trust both signers so the trust-list lookup succeeds — the
        // cross-check between payload issuer and signer principal is
        // what should reject the set.
        let cache = Arc::new(Mutex::new(RevocationCache::new()));
        let mut poller = RevocationPoller::builder()
            .url("http://placeholder/")
            .cache(cache)
            .trusted_signer(signer.signer_principal(), signer.public_key())
            .trusted_signer(other.signer_principal(), other.public_key())
            .build()
            .expect("build");

        let server = HttpServer::spawn(ok_response(&bytes));
        poller.url = server.url.clone();

        let err = poller.poll_once().expect_err("expected UntrustedIssuer");
        assert!(
            matches!(err, PollError::UntrustedIssuer(ref s) if s.contains("does not match")),
            "expected mismatch UntrustedIssuer, got {err:?}"
        );
    }
}
