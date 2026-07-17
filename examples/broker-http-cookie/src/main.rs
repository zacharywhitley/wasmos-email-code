//! End-to-end demo: build and verify a manifest whose sole Authorize
//! component *would* emit a WASI HTTP grant, construct the
//! corresponding [`fc_broker::EffectiveGrant`] directly, materialise it
//! into an [`fc_broker_http::RestrictedOutgoingHandler`], and walk
//! through both authorised and rejected outbound requests.
//!
//! This binary focuses on the *HTTP broker* half of the FortuneCookie
//! stack. Where [`examples/broker-cookie`](../broker-cookie/) drives
//! the filesystem broker, this example shows how the HTTP broker
//! ([`fc_broker_http::RestrictedOutgoingHandler`]) enforces FC-0011's
//! rules on `wasi:http/types@0.2.0` grants once the runtime has
//! produced one.
//!
//! ```text
//! ManifestBuilder ──► Ed25519Signer ──► fc_issuer::issue ──► .fc bytes
//!                                                                 │
//!                                                                 ▼
//!                             fc_verify::Verifier (trusted_signer_key)
//!                                                                 │
//!                                                                 ▼
//!                    EffectiveGrant { wasi:http/types@0.2.0 }
//!                                                                 │
//!                                                                 ▼
//!               RestrictedOutgoingHandler::materialise(&grant, NOW)
//!                                                                 │
//!                                                                 ▼
//!    handler.send_request(GET api.example.com/v1/status)   → 200 OK
//!    handler.send_request(GET evil.example.com/...)        → AuthorityBlocked
//!    handler.send_request(POST api.example.com/...)        → MethodBlocked
//!    handler.send_request(GET api.example.com/... 5-byte body, cap=4)
//!                                                          → BodyTooLarge
//!    RestrictedOutgoingHandler::materialise(bad_iface_grant, NOW)
//!                                                          → WrongInterface
//! ```
//!
//! The Authorize component is not actually invoked — this demo skips
//! FC-0005 Phase 6 execution and constructs the [`EffectiveGrant`]
//! by hand so the focus stays on the broker's materialisation and
//! enforcement rules. No network calls: the outbound transport
//! callback returns canned responses.

use std::collections::BTreeMap;

use fc_artifact::component_id;
use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef,
};
use fc_broker_http::{
    HttpBrokerError, IncomingResponseSpec, OutgoingRequestSpec, RestrictedOutgoingHandler,
};
use fc_manifest::{ComponentRole, Principal};
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::Verifier;

/// Placeholder bytes for the single `authorize` component. In a real
/// deployment this would be a compiled WebAssembly Component that
/// implements `fortunecookie:authorization/authorizer`; here we only
/// need bytes stable enough to hash into a component id.
const AUTHORIZER_BYTES: &[u8] = b"grant-http-outgoing-authorizer-component";

/// Fixed Ed25519 seed used by the real signer. Any 32-byte value is a
/// valid RFC 8032 seed; the point is that the seed is a constant so
/// the derived key — and hence the signature bytes — are stable across
/// runs.
const ED25519_SEED: [u8; 32] = [42u8; 32];

/// Fixed wall-clock time (Jan 15 2027 08:00:00 UTC) used by every
/// verifier and by the broker.
const NOW: i64 = 1_800_000_000;

/// Far-future manifest expiry so the transcript stays valid.
const YEAR_2100: i64 = 4_102_444_800;

fn main() {
    println!("broker-http-cookie — an fc-broker-http materialisation demo");
    println!("===========================================================");
    println!();

    // ── 1. Set up the outbound transport ─────────────────────────────
    //
    // The broker delegates the actual network call to a caller-supplied
    // closure. This example never touches the network — the transport
    // is a canned function that returns a synthetic 200 response, and
    // panics if it is invoked with anything other than the authorised
    // request the walk-through expects.
    println!("## 1. Set up canned outbound transport");
    let outbound = |req: &OutgoingRequestSpec| -> Result<IncomingResponseSpec, String> {
        // The rejected requests never reach the transport — the broker
        // stops them at the gate. Any request the transport does see
        // must be the fully-authorised one.
        assert_eq!(req.method, "GET");
        assert_eq!(req.authority, "api.example.com:443");
        assert!(
            req.path.starts_with("/v1"),
            "transport received unexpected path: {}",
            req.path
        );
        Ok(IncomingResponseSpec {
            status: 200,
            headers: vec![("content-type".into(), "text/plain".into())],
            // Keep the response body within the grant's 4-byte
            // max-body-bytes cap so the round-trip succeeds. Step 10
            // exercises the same cap on the outbound side.
            body: b"ok!!".to_vec(),
        })
    };
    println!("  transport      = canned; returns 200 for GET api.example.com/v1/*");
    println!();

    // ── 2. Build a manifest with an Authorize component ──────────────
    println!("## 2. Build manifest with an Authorize component");
    let issuer = Principal::DidWeb("broker.example.com".to_string());
    let manifest = ManifestBuilder::new(issuer.clone())
        .issued(0)
        .expires(YEAR_2100)
        .embed(
            "grant-http-outgoing",
            ComponentRole::Authorize,
            AUTHORIZER_BYTES.to_vec(),
        )
        .build();
    let cookie_id = manifest.cookie_id();
    println!("  issuer         = {:?}", manifest.issuer);
    println!("  components     = {}", manifest.components.len());
    println!("  cookie_id      = {}", hex::encode(cookie_id));
    println!();

    // ── 3. Sign with real Ed25519 crypto ─────────────────────────────
    println!("## 3. Sign envelope with real Ed25519 crypto");
    let signer_principal = Principal::DidWeb("signer.example.com".to_string());
    let signer = Ed25519Signer::from_seed(ED25519_SEED, signer_principal.clone());

    let mut embedded: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    embedded.insert(component_id(AUTHORIZER_BYTES), AUTHORIZER_BYTES.to_vec());

    let envelope_bytes = fc_issuer::issue(&manifest, &embedded, &signer)
        .expect("issuer must accept the authorize-only manifest");
    println!("  signer         = {:?}", signer_principal);
    println!("  envelope bytes = {}", envelope_bytes.len());
    println!();

    // ── 4. Verify with real Ed25519 crypto ───────────────────────────
    println!("## 4. Verify with real Ed25519 crypto");
    let verifier = Verifier::builder()
        .now(NOW)
        .trusted_signer_key(signer_principal.clone(), signer.public_key())
        .build()
        .expect("verifier builder inputs are complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("keyed-trust path must accept the real Ed25519 signature");
    println!(
        "  verified signatures = {}",
        verification.verified_signatures.len()
    );
    assert_eq!(
        verification.verified_signatures.len(),
        1,
        "exactly one entry must verify cryptographically",
    );
    println!();

    // ── 5. Construct the EffectiveGrant directly ─────────────────────
    //
    // FC-0011's HTTP vocabulary: a `wasi:http/types@0.2.0` grant with
    // an outgoing-handler resource, a `send` operation, and four
    // constraint keys — authorities, methods, path-prefix, and
    // max-body-bytes.
    println!("## 5. Construct EffectiveGrant (skipping Phase 6 execution)");
    let grant = EffectiveGrant {
        interface: InterfaceId::new("wasi", "http", "types", "0.2.0"),
        resource: Some("outgoing-handler".into()),
        operations: vec!["send".into()],
        constraints: vec![
            Constraint::ListStringValue(
                "authorities".into(),
                vec!["api.example.com:443".into()],
            ),
            Constraint::ListStringValue("methods".into(), vec!["GET".into()]),
            Constraint::StringValue("path-prefix".into(), "/v1".into()),
            Constraint::IntegerValue("max-body-bytes".into(), 4),
        ],
        expires_at: None,
        provenance: GrantProvenance {
            cookie_id: verification.cookie_id,
            signers: vec![SignerRef::new("did:web", "signer.example.com")],
            delegation_chain: None,
            issued_at: 0,
        },
    };
    println!("  interface      = {}", grant.interface.canonical());
    println!("  resource       = {:?}", grant.resource);
    println!("  operations     = {:?}", grant.operations);
    println!("  authorities    = [api.example.com:443]");
    println!("  methods        = [GET]");
    println!("  path-prefix    = /v1");
    println!("  max-body-bytes = 4");
    println!();

    // ── 6. Materialise the RestrictedOutgoingHandler ─────────────────
    println!("## 6. Materialise RestrictedOutgoingHandler");
    let handler = RestrictedOutgoingHandler::materialise(&grant, NOW)
        .expect("materialise must accept the well-formed grant");
    println!("  authorities    = {:?}", handler.authority_allowlist());
    println!("  methods        = {:?}", handler.method_allowlist());
    println!("  path_prefix    = {:?}", handler.path_prefix());
    println!("  max_body_bytes = {:?}", handler.max_body_bytes());
    println!();

    // ── 7. Send an authorised request ────────────────────────────────
    println!("## 7. Send authorised GET api.example.com:443/v1/status");
    let ok_req = OutgoingRequestSpec {
        method: "GET".into(),
        authority: "api.example.com:443".into(),
        path: "/v1/status".into(),
        headers: vec![("accept".into(), "application/json".into())],
        body: Vec::new(),
    };
    let resp = handler
        .send_request(ok_req, outbound)
        .expect("authorised request must succeed");
    println!("  status         = {}", resp.status);
    println!(
        "  body           = {:?}",
        String::from_utf8_lossy(&resp.body)
    );
    println!();

    // ── 8. Reject a blocked authority ────────────────────────────────
    println!("## 8. Attempt evil.example.com (must fail — authority blocked)");
    let bad_authority = OutgoingRequestSpec {
        method: "GET".into(),
        authority: "evil.example.com:443".into(),
        path: "/v1/status".into(),
        headers: Vec::new(),
        body: Vec::new(),
    };
    let err = handler
        .send_request(bad_authority, outbound)
        .expect_err("blocked authority must be rejected");
    match err {
        HttpBrokerError::AuthorityBlocked(a) => {
            println!("  rejected as expected: AuthorityBlocked({a})");
        }
        other => panic!("expected AuthorityBlocked, got {other:?}"),
    }
    println!();

    // ── 9. Reject a blocked method ───────────────────────────────────
    println!("## 9. Attempt POST api.example.com:443/v1 (must fail — method blocked)");
    let bad_method = OutgoingRequestSpec {
        method: "POST".into(),
        authority: "api.example.com:443".into(),
        path: "/v1".into(),
        headers: Vec::new(),
        body: b"nope".to_vec(),
    };
    let err = handler
        .send_request(bad_method, outbound)
        .expect_err("blocked method must be rejected");
    match err {
        HttpBrokerError::MethodBlocked(m) => {
            println!("  rejected as expected: MethodBlocked({m})");
        }
        other => panic!("expected MethodBlocked, got {other:?}"),
    }
    println!();

    // ── 10. Reject an oversize body ──────────────────────────────────
    //
    // max-body-bytes = 4 in the grant. A body of 5 bytes trips the
    // request-side cap before the transport ever runs.
    println!("## 10. Attempt oversize request body (must fail — body too large)");
    let oversized = OutgoingRequestSpec {
        method: "GET".into(),
        authority: "api.example.com:443".into(),
        path: "/v1/upload".into(),
        headers: Vec::new(),
        body: b"12345".to_vec(),
    };
    let err = handler
        .send_request(oversized, outbound)
        .expect_err("oversize body must be rejected");
    match err {
        HttpBrokerError::BodyTooLarge => {
            println!("  rejected as expected: BodyTooLarge");
        }
        other => panic!("expected BodyTooLarge, got {other:?}"),
    }
    println!();

    // ── 11. Reject a grant with the wrong interface ──────────────────
    //
    // The interface identity check is the very first gate in
    // `materialise`. A grant tagged `wasi:filesystem/types@0.2.3`
    // cannot be handed to the HTTP broker, even if every other field
    // looks valid.
    println!("## 11. Materialise with wrong interface (must fail)");
    let bad_iface_grant = EffectiveGrant {
        interface: InterfaceId::new("wasi", "filesystem", "types", "0.2.3"),
        resource: Some("outgoing-handler".into()),
        operations: vec!["send".into()],
        constraints: vec![Constraint::ListStringValue(
            "authorities".into(),
            vec!["api.example.com:443".into()],
        )],
        expires_at: None,
        provenance: GrantProvenance {
            cookie_id: verification.cookie_id,
            signers: vec![SignerRef::new("did:web", "signer.example.com")],
            delegation_chain: None,
            issued_at: 0,
        },
    };
    let err = RestrictedOutgoingHandler::materialise(&bad_iface_grant, NOW)
        .expect_err("wrong-interface grant must be rejected");
    match err {
        HttpBrokerError::WrongInterface(s) => {
            println!("  rejected as expected: WrongInterface({s})");
        }
        other => panic!("expected WrongInterface, got {other:?}"),
    }
    println!();

    println!("All steps completed — broker-http-cookie demo done.");
}
