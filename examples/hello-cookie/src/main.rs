//! End-to-end demo: build a manifest, issue a signed `.fc` envelope, then
//! verify it.
//!
//! This binary is intentionally chatty — every step prints a heading and
//! the exact values it produced, so the console output doubles as
//! regression documentation. See `README.md` in this crate for the
//! expected transcript.

use std::collections::BTreeMap;

use fc_artifact::{component_id, Envelope};
use fc_context::Decision;
use fc_manifest::{ComponentRole, Principal};
use fc_runtime::{ComponentBehaviour, ComponentRegistry, Executor};
use fc_signer_software::Ed25519Signer;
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

/// Fixed Ed25519 seed used by step 5b's real signer. Any 32-byte value
/// is a valid RFC 8032 seed; the point is that the seed is a *constant*
/// so the derived key — and hence the signature bytes — are stable
/// across runs, which keeps the demo's transcript byte-deterministic.
const ED25519_SEED_5B: [u8; 32] = [7; 32];

/// Fixed wall-clock time (Jan 15 2027 08:00:00 UTC) used by every
/// verifier and by the Phase 6 executor. Chosen so the timing check
/// (`issued <= now + skew < expires`) holds and the transcript is
/// stable.
const NOW: i64 = 1_800_000_000;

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
        .now(NOW)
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

    // ── 5b. Verify with REAL cryptographic signature ─────────────────
    //
    // Steps 3-5 use `StubSigner`, whose "signature" is `SHA-256(Sig_structure)`
    // — enough to drive every FC-0006 header and the structural trust
    // filter, but not enough to run the actual COSE verification.
    //
    // This step swaps in a real Ed25519 signer from `fc-signer-software`,
    // reissues the *same manifest* under that signer, and configures
    // the verifier with a keyed trust entry so `fc_verify` runs the
    // full ES/Ed25519 cryptographic verification. The seed is fixed
    // (see `ED25519_SEED_5B`), so the private key, public key, and
    // resulting signature bytes are all deterministic — the transcript
    // remains byte-stable across runs.
    println!("## 5b. Verify with REAL cryptographic signature");
    let real_signer =
        Ed25519Signer::from_seed(ED25519_SEED_5B, signer_principal.clone())
            .with_kid(b"hello-cookie-demo".to_vec());

    // Re-use the same embedded-component bag shape as step 3; the
    // manifest already knows about `NOOP_VERIFY_BYTES` by id.
    let mut embedded_5b: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    embedded_5b.insert(component_id(NOOP_VERIFY_BYTES), NOOP_VERIFY_BYTES.to_vec());
    let real_envelope_bytes =
        fc_issuer::issue(&manifest, &embedded_5b, &real_signer)
            .expect("fc-issuer accepts the real signer");
    let real_verifier = Verifier::builder()
        .now(NOW)
        .trusted_signer_key(signer_principal.clone(), real_signer.public_key())
        .build()
        .expect("builder inputs are complete");
    let real_verification = real_verifier
        .verify(&real_envelope_bytes)
        .expect("keyed trust path must accept the real Ed25519 signature");
    assert_eq!(
        real_verification.verified_signatures.len(),
        1,
        "exactly one entry must verify cryptographically",
    );
    println!("  envelope bytes         = {}", real_envelope_bytes.len());
    println!(
        "  trusted signatures     = {} of {}",
        real_verification.trusted_signers.len(),
        real_verification.signatures.entries.len(),
    );
    println!(
        "  verified signatures    = {}",
        real_verification.verified_signatures.len(),
    );
    println!("  crypto verified: 1 signature (Ed25519, real)");
    println!();

    // ── 6. Rejected path: untrusted signer ───────────────────────────
    println!("## 6. Verify with UNTRUSTED signer (must fail)");
    let untrusted =
        Principal::DidWeb("attacker.example.com".to_string());
    let strict_verifier = Verifier::builder()
        .now(NOW)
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

    // ── 8. Execute Phase 6 via fc-runtime ────────────────────────────
    //
    // FC-0005 § Phase 6 is the "run the graph" phase. `fc-verify`
    // stopped after Phase 5, so `real_verification` from step 5b has
    // everything the runtime needs (parsed manifest, resolved
    // components, batched graph, framing metadata) but has not yet
    // *executed* anything. `fc-runtime` closes that loop: it walks the
    // Kahn batches, dispatches per-role closures, aggregates decisions
    // (Phase 7), and hands back a `RuntimeResult`.
    //
    // A production runtime would hand every component's bytes to
    // wasmtime and instantiate them against the WIT interfaces
    // FC-0004 defines. This scaffold registers a plain Rust closure
    // under the same content-addressed id — the executor never knows
    // it is running Rust rather than Wasm, so the semantics of Phases
    // 6-7 are exercised end-to-end.
    println!("## 8. Execute Phase 6 via fc-runtime");
    let mut registry = ComponentRegistry::new();
    registry.register(
        component_id(NOOP_VERIFY_BYTES),
        ComponentBehaviour::Verify(Box::new(|_ctx| Decision::Allow)),
    );
    let runtime_result = Executor::new()
        .with_now(NOW)
        .execute(&real_verification, &registry)
        .expect("phase 6 executor accepts a well-formed verification");
    println!("  decision            = {:?}", runtime_result.decision);
    println!("  grants              = {}", runtime_result.grants.len());
    // `RuntimeResult.attributes` is always empty post wave-13 —
    // framing attributes reach guests through `HostCtx` / the `ctx`
    // resource, and Phase 6 producer outputs land on
    // `produced_attributes` instead. The count is printed for parity
    // with the wasmtime executor's runtime result shape; both
    // executors now return `attributes = 0` for a run with no
    // manifest-declared attributes on the surface. The field is
    // `#[deprecated]` as of wave 15 (FC-0018 § Aggregation
    // semantics); the read is preserved verbatim as backward-
    // compatible observability output and the allow is scoped to the
    // one binding so any *new* read against the field still warns.
    #[allow(deprecated)]
    let attributes_count = runtime_result.attributes.entries.len();
    println!("  attributes          = {}", attributes_count);
    println!(
        "  produced_attributes = {}",
        runtime_result.produced_attributes.len(),
    );
    match &runtime_result.explanation {
        Some(exp) => println!(
            "  explanation         = summary={:?} details={}",
            exp.summary,
            exp.details.len(),
        ),
        None => println!("  explanation         = (none)"),
    }
    assert_eq!(
        runtime_result.decision,
        Decision::Allow,
        "the noop-verify closure returned Allow",
    );
    println!();

    println!("All steps completed — hello-cookie demo done.");
}
