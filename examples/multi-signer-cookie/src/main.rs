//! Multi-signer trust demo — one Verifier trusts a SET of
//! `(principal, public_key)` pairs.
//!
//! WebMachine's integration note (`spec/notes/webmachine-integration.md`
//! § 4.1) asked FortuneCookie to make sure no spec example, and no piece
//! of runtime code, ever writes "one signer per verifier". This binary
//! is the executable-example half of the answer; FC-0006 §Multi-signer
//! trust — worked example is the specification half.
//!
//! The seven-step transcript below walks through the shape:
//!
//! 1. Build three Ed25519 signers with fixed seeds — one per WebMachine
//!    trust-set use case (root controld key, per-cell scoped ephemeral
//!    signer, peer-execd co-signer).
//! 2. Build a minimal FC-0003 manifest (no components — the
//!    signature-model shape is what we exercise here).
//! 3. Sign three separate envelopes — one per signer, all covering the
//!    same manifest bytes.
//! 4. Build ONE `Verifier` trusting all three `(principal, public_key)`
//!    pairs.
//! 5. Verify each envelope in turn. Each MUST succeed with exactly
//!    one accepted signature. `verified_signatures` is the SUBSET of
//!    trusted signers that ALSO cryptographically verified — never a
//!    superset of the trust list.
//! 6. Rotation subvariant: build a fourth signer with the SAME principal
//!    as the root (`root.example.com`) but a DIFFERENT key seed. Rebuild
//!    the verifier trusting BOTH root public keys. A cookie signed with
//!    either key still verifies — this is the standard signer-rotation
//!    pattern, and fc-verify supports it out of the box because the
//!    trust list is a `Vec<(Principal, PublicKey)>`, not a `HashMap`.
//! 7. Reject path: sign an envelope with a signer NOT in the trust
//!    list. The verifier returns `NoTrustedSignature` — the structural
//!    filter fails before the cryptographic filter is even consulted.
//!
//! Every seed is a compile-time constant, and every Ed25519 signature is
//! deterministic per RFC 8032, so the transcript is byte-stable across
//! runs. See `README.md` for the expected output.

use std::collections::BTreeMap;

use fc_issuer::issue;
use fc_manifest::Principal;
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::{Verifier, VerifierError};

/// Fixed wall-clock time (Jan 15 2027 08:00:00 UTC) — chosen so
/// `issued <= now + skew` and `now < expires` both hold with the
/// far-future `expires` below.
const NOW: i64 = 1_800_000_000;

/// Jan 1 2100 00:00:00 UTC — the far-future `expires` used throughout.
const YEAR_2100: i64 = 4_102_444_800;

/// Root controld Ed25519 seed. Same principal is reused by
/// `ROOT_NEW_SEED` in step 6's rotation subvariant.
const ROOT_SEED: [u8; 32] = [0x11; 32];
/// Per-cell scoped ephemeral signer seed.
const SCOPED_SEED: [u8; 32] = [0x22; 32];
/// Peer-execd co-signer seed.
const PEER_SEED: [u8; 32] = [0x33; 32];
/// Second-generation root signer seed. Same principal as
/// `ROOT_SEED`, different key material — the standard signer-rotation
/// shape.
const ROOT_NEW_SEED: [u8; 32] = [0x1A; 32];
/// Attacker seed — used only by the step 7 reject path.
const ATTACKER_SEED: [u8; 32] = [0xEE; 32];

fn main() {
    println!("multi-signer-cookie — trust a SET, not a singleton");
    println!("===================================================");
    println!();

    // ── 1. Build three Ed25519 signers with fixed seeds ──────────────
    //
    // The three use cases correspond to WebMachine's § 4.1 trust set:
    // a root controld key, a per-cell scoped ephemeral signer, and a
    // peer-execd co-signer. All three carry distinct `did:web`
    // principals so the trust-filter's structural check has something
    // concrete to compare against.
    println!("## 1. Build three Ed25519 signers with fixed seeds");
    let root_principal = Principal::DidWeb("root.example.com".to_string());
    let scoped_principal = Principal::DidWeb("scoped.example.com".to_string());
    let peer_principal = Principal::DidWeb("peer.example.com".to_string());

    let root_signer =
        Ed25519Signer::from_seed(ROOT_SEED, root_principal.clone()).with_kid(b"root-k0".to_vec());
    let scoped_signer = Ed25519Signer::from_seed(SCOPED_SEED, scoped_principal.clone())
        .with_kid(b"scoped-k0".to_vec());
    let peer_signer =
        Ed25519Signer::from_seed(PEER_SEED, peer_principal.clone()).with_kid(b"peer-k0".to_vec());

    let root_public_key = root_signer.public_key();
    let scoped_public_key = scoped_signer.public_key();
    let peer_public_key = peer_signer.public_key();

    println!("  root:   principal = {:?}", root_principal);
    println!(
        "          pub_key   = {}",
        hex::encode(root_signer.public_key_bytes())
    );
    println!("  scoped: principal = {:?}", scoped_principal);
    println!(
        "          pub_key   = {}",
        hex::encode(scoped_signer.public_key_bytes())
    );
    println!("  peer:   principal = {:?}", peer_principal);
    println!(
        "          pub_key   = {}",
        hex::encode(peer_signer.public_key_bytes())
    );
    println!();

    // ── 2. Build a manifest via ManifestBuilder ──────────────────────
    //
    // The multi-signer shape does not depend on any component — every
    // check the trust filter runs is a property of the signature table,
    // not the component graph. Keeping the component list empty makes
    // the transcript smaller and the intent unambiguous.
    println!("## 2. Build manifest (no components)");
    let manifest_issuer = Principal::DidWeb("issuer.example.com".to_string());
    let manifest = ManifestBuilder::new(manifest_issuer.clone())
        .issued(0)
        .expires(YEAR_2100)
        .build();
    let cookie_id = manifest.cookie_id();
    println!("  issuer     = {:?}", manifest.issuer);
    println!("  issued     = {}", manifest.issued);
    println!("  expires    = {:?}", manifest.expires);
    println!("  components = {}", manifest.components.len());
    println!("  cookie_id  = {}", hex::encode(cookie_id));
    println!();

    // ── 3. Sign three separate envelopes — one per signer ────────────
    //
    // The manifest bytes are identical across the three envelopes; only
    // the COSE_Sign signature (and its `fc.signer` protected header)
    // differ. A production issuer that wanted a single envelope with
    // three co-signatures would drive `CoseSignBuilder::add_created_signature`
    // three times — see `fc-signer-software`'s
    // `all_three_signers_can_share_one_cose_sign` test. That co-signed
    // shape is out of scope here; this demo focuses on the trust-set
    // semantics.
    println!("## 3. Sign three separate envelopes");
    let embedded: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    let root_envelope =
        issue(&manifest, &embedded, &root_signer).expect("root signer issues cleanly");
    let scoped_envelope =
        issue(&manifest, &embedded, &scoped_signer).expect("scoped signer issues cleanly");
    let peer_envelope =
        issue(&manifest, &embedded, &peer_signer).expect("peer signer issues cleanly");
    println!("  root envelope   bytes = {}", root_envelope.len());
    println!("  scoped envelope bytes = {}", scoped_envelope.len());
    println!("  peer envelope   bytes = {}", peer_envelope.len());
    println!();

    // ── 4. Build ONE Verifier trusting all three signers ─────────────
    //
    // The load-bearing shape: `.trusted_signer_key` is chained three
    // times, once per `(principal, public_key)` pair. Every entry is a
    // peer — there is no primary and no fallback. FC-0006 §Multi-signer
    // trust — worked example carries the same snippet.
    println!("## 4. Build ONE verifier trusting all three signers");
    let verifier = Verifier::builder()
        .now(NOW)
        .trusted_signer_key(root_principal.clone(), root_public_key.clone())
        .trusted_signer_key(scoped_principal.clone(), scoped_public_key.clone())
        .trusted_signer_key(peer_principal.clone(), peer_public_key.clone())
        .build()
        .expect("builder inputs are complete");
    println!("  trusted set size = 3");
    println!("    - {:?}", root_principal);
    println!("    - {:?}", scoped_principal);
    println!("    - {:?}", peer_principal);
    println!();

    // ── 5. Verify each envelope in turn ──────────────────────────────
    //
    // The invariant we assert: `verified_signatures` is the SUBSET of
    // `trusted_signers` whose cryptographic check also passed. Each
    // envelope has exactly one signature, so every count is 1.
    println!("## 5. Verify each envelope");
    for (label, bytes) in [
        ("root", &root_envelope),
        ("scoped", &scoped_envelope),
        ("peer", &peer_envelope),
    ] {
        let verification = verifier
            .verify(bytes)
            .unwrap_or_else(|e| panic!("verifier must accept the {label} envelope: {e}"));
        assert_eq!(
            verification.verified_signatures.len(),
            1,
            "exactly one entry must verify cryptographically",
        );
        let accepted_idx = verification.verified_signatures[0];
        let accepted_principal = &verification.signatures.entries[accepted_idx].signer;
        println!(
            "  {:<6} envelope: trusted={} verified={} accepted_principal={:?}",
            label,
            verification.trusted_signers.len(),
            verification.verified_signatures.len(),
            accepted_principal,
        );
    }
    println!();

    // ── 6. Rotation demo — same principal, two keys ──────────────────
    //
    // Adding two `.trusted_signer_key` entries with the same principal
    // and different `PublicKey`s is the standard signer-rotation shape.
    // fc-verify walks the keyed-trust list in insertion order and
    // accepts the first key that verifies a given signature entry, so a
    // cookie signed with EITHER K_old or K_new is accepted — no
    // reissuance of downstream cookies, no schema break.
    println!("## 6. Rotation subvariant — root.example.com with two keys");
    let root_new_signer = Ed25519Signer::from_seed(ROOT_NEW_SEED, root_principal.clone())
        .with_kid(b"root-k1".to_vec());
    let root_new_public_key = root_new_signer.public_key();
    println!(
        "  root_new: pub_key = {}",
        hex::encode(root_new_signer.public_key_bytes())
    );
    let rotation_verifier = Verifier::builder()
        .now(NOW)
        .trusted_signer_key(root_principal.clone(), root_public_key.clone())
        .trusted_signer_key(root_principal.clone(), root_new_public_key.clone())
        .trusted_signer_key(scoped_principal.clone(), scoped_public_key.clone())
        .trusted_signer_key(peer_principal.clone(), peer_public_key.clone())
        .build()
        .expect("builder inputs are complete");
    let rotated_envelope = issue(&manifest, &embedded, &root_new_signer)
        .expect("rotated root signer issues cleanly");
    let rotated_verification = rotation_verifier
        .verify(&rotated_envelope)
        .expect("verifier trusting both keys must accept the K_new envelope");
    assert_eq!(
        rotated_verification.verified_signatures.len(),
        1,
        "exactly one entry must verify",
    );
    let rotated_entry =
        &rotated_verification.signatures.entries[rotated_verification.verified_signatures[0]];
    println!(
        "  rotated envelope verifies under K_new: kid = {:?}",
        rotated_entry.kid.as_deref().map(|k| String::from_utf8_lossy(k).into_owned()),
    );
    // And the K_old envelope from step 3 is still accepted by the same
    // verifier — that is the "no reissuance" property of rotation.
    let legacy_verification = rotation_verifier
        .verify(&root_envelope)
        .expect("verifier trusting both keys must still accept the K_old envelope");
    let legacy_entry =
        &legacy_verification.signatures.entries[legacy_verification.verified_signatures[0]];
    println!(
        "  legacy envelope verifies under K_old: kid = {:?}",
        legacy_entry.kid.as_deref().map(|k| String::from_utf8_lossy(k).into_owned()),
    );
    println!();

    // ── 7. Reject path — untrusted signer ────────────────────────────
    //
    // The attacker holds a valid Ed25519 keypair and can produce a
    // syntactically-perfect envelope, but their principal is not in
    // the trust list. The structural trust filter fails on the very
    // first entry, so the crypto stage is not even reached. The error
    // surfaced is `NoTrustedSignature`, distinct from
    // `NoVerifiedSignature` (which means "principal matched but the
    // key did not").
    println!("## 7. Reject path — signer NOT in the trust list");
    let attacker_principal = Principal::DidWeb("attacker.example.com".to_string());
    let attacker_signer =
        Ed25519Signer::from_seed(ATTACKER_SEED, attacker_principal.clone()).with_kid(b"atk".to_vec());
    let attacker_envelope =
        issue(&manifest, &embedded, &attacker_signer).expect("attacker envelope issues cleanly");
    match verifier.verify(&attacker_envelope) {
        Err(VerifierError::NoTrustedSignature { total }) => {
            println!(
                "  rejected as expected: NoTrustedSignature (total = {})",
                total
            );
        }
        Err(other) => panic!("expected NoTrustedSignature, got {other:?}"),
        Ok(_) => panic!("verifier must reject a signer outside the trust set"),
    }
    println!();

    println!("All steps completed — multi-signer-cookie demo done.");
}
