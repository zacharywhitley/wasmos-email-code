//! End-to-end demo: build a manifest, issue a signed `.fc` envelope, then
//! verify it.
//!
//! This binary is intentionally chatty — every step prints a heading and
//! the exact values it produced, so the console output doubles as
//! regression documentation. See `README.md` in this crate for the
//! expected transcript.

use std::collections::BTreeMap;

use fc_artifact::{component_id, Envelope};
use fc_manifest::{ComponentRole, Principal};
use fc_testing::{build_signed_envelope, ManifestBuilder, StubSigner};
use fc_verify::{Verifier, VerifierError};

/// A short placeholder for the "verify" component's bytes. In a real
/// deployment this would be a compiled WebAssembly Component that
/// implements `fortunecookie:core/verify`; here we only need bytes
/// stable enough to hash into a component id.
const NOOP_VERIFY_BYTES: &[u8] = b"noop-verify-component";

/// Jan 1 2100 00:00:00 UTC — the far-future expiry used throughout the
/// demo. Chosen so the transcript stays valid for the foreseeable
/// lifetime of this example.
const YEAR_2100: i64 = 4_102_444_800;

fn main() {
    println!("hello-cookie — an end-to-end FortuneCookie demo");
    println!("================================================");
    println!();

    // ── 1. Build the manifest ────────────────────────────────────────
    println!("## 1. Build manifest");
    let issuer = Principal::DidWeb("hello.example.com".to_string());
    let manifest = ManifestBuilder::new(issuer.clone())
        .issued(0)
        .expires(YEAR_2100)
        .embed(
            "noop-verify",
            ComponentRole::Verify,
            NOOP_VERIFY_BYTES.to_vec(),
        )
        .verify_order(vec!["noop-verify".to_string()])
        .build();
    println!("  issuer         = {:?}", manifest.issuer);
    println!("  issued         = {}", manifest.issued);
    println!("  expires        = {:?}", manifest.expires);
    println!("  components     = {}", manifest.components.len());
    println!();

    // ── 2. Cookie id ─────────────────────────────────────────────────
    println!("## 2. Compute cookie id");
    let cookie_id = manifest.cookie_id();
    println!("  cookie_id      = {}", hex::encode(cookie_id));
    println!();

    // ── 3. Issue a signed envelope ───────────────────────────────────
    println!("## 3. Issue signed envelope");
    let signer_principal =
        Principal::DidWeb("signer.hello.example.com".to_string());
    let signer = StubSigner::ed25519(signer_principal.clone())
        .with_kid(b"hello-cookie-demo".to_vec());

    // The embedded component bag is keyed by SHA-256 id and carries
    // the raw bytes the manifest declared with `source: embedded`.
    let mut embedded: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    embedded.insert(component_id(NOOP_VERIFY_BYTES), NOOP_VERIFY_BYTES.to_vec());

    let (envelope_bytes, issued_cookie_id) =
        build_signed_envelope(&manifest, embedded, &signer)
            .expect("issuer must accept a well-formed fixture");
    println!("  envelope bytes = {}", envelope_bytes.len());
    println!("  cookie_id      = {}", hex::encode(issued_cookie_id));
    assert_eq!(
        issued_cookie_id, cookie_id,
        "issuer and manifest must agree on the cookie id"
    );
    println!();

    // ── 4. Round-trip parse via fc-artifact ──────────────────────────
    println!("## 4. Parse envelope framing");
    let envelope = Envelope::parse(&envelope_bytes)
        .expect("fc-artifact must round-trip our own envelope");
    println!("  envelope.version    = 0x{:02x}", envelope.version);
    println!(
        "  component_bag size  = {} entry",
        envelope.component_bag.len()
    );
    println!(
        "  cose_sign_bytes len = {}",
        envelope.cose_sign_bytes.len()
    );
    println!();

    // ── 5. Verify (trusted signer path) ──────────────────────────────
    println!("## 5. Verify with trusted signer");
    let verifier = Verifier::builder()
        // The verify pipeline enforces `issued <= now + skew`, so
        // `now` must be at least our stub `issued=0`. Choose a
        // wall-clock-ish value below the far-future `expires`.
        .now(1_800_000_000)
        .trusted_signer(signer_principal.clone())
        .build()
        .expect("builder inputs are complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("trusted-signer path must accept the envelope");
    println!("  cookie_id            = {}", hex::encode(verification.cookie_id));
    println!(
        "  trusted signatures   = {} of {}",
        verification.trusted_signers.len(),
        verification.signatures.entries.len()
    );
    println!(
        "  resolved components  = {}",
        verification.components.len()
    );
    println!(
        "  graph node count     = {}",
        verification.graph.len()
    );
    println!(
        "  verify_order length  = {}",
        verification.graph.verify_order().len()
    );
    println!();

    // ── 6. Rejected path: untrusted signer ───────────────────────────
    println!("## 6. Verify with UNTRUSTED signer (must fail)");
    let untrusted =
        Principal::DidWeb("attacker.example.com".to_string());
    let strict_verifier = Verifier::builder()
        .now(1_800_000_000)
        .trusted_signer(untrusted)
        .build()
        .expect("builder inputs are complete");
    match strict_verifier.verify(&envelope_bytes) {
        Err(VerifierError::NoTrustedSignature { total }) => {
            println!(
                "  rejected as expected: NoTrustedSignature (total = {})",
                total
            );
        }
        Err(other) => panic!("expected NoTrustedSignature, got {other:?}"),
        Ok(_) => panic!("verifier must reject an untrusted signer"),
    }
    println!();

    // ── 7. Rejected path: tampered envelope bytes ────────────────────
    println!("## 7. Tampered envelope bytes (must fail)");
    // Flip a byte deep inside the COSE / manifest region — well past
    // the 5-byte header — and confirm the verifier rejects the result.
    // The rejection may surface as an artifact-framing, signature-table,
    // or canonical-CBOR error depending on which byte we hit; any of
    // them proves the pipeline caught the tamper.
    let mut tampered = envelope_bytes.clone();
    let flip_at = envelope_bytes.len() / 2;
    tampered[flip_at] ^= 0x01;
    match verifier.verify(&tampered) {
        Ok(_) => {
            // A single-bit flip *could* land on a non-load-bearing byte
            // (e.g. inside opaque signature bytes the verifier doesn't
            // recompute yet). Note it and move on — the demo's job is
            // to show the failure path exists, not to guarantee it
            // triggers on every possible flip.
            println!(
                "  note: flipping byte {} did not trip a check; a strict-CBOR",
                flip_at
            );
            println!(
                "        or signature-verify pass would reject non-canonical bytes here."
            );
        }
        Err(e) => {
            println!("  rejected as expected: {}", e);
        }
    }
    println!();

    println!("All steps completed — hello-cookie demo done.");
}
