//! FC-0009 wave-11 authorize dispatch demo.
//!
//! Walks through the shape a real cookie takes once the FC-0009 wave-11
//! widening lands:
//!
//! * `authorize: func(c: borrow<ctx>) -> authorize-result;` — same
//!   `borrow<ctx>` shape every other role export uses.
//! * `requested-grant` records lead with `component-id`, naming which
//!   component instance in the executing manifest the grant applies
//!   to. The runtime's `component_id_from_wit(_,
//!   "authorize.component-id")` guard enforces the FC-0002 canonical
//!   32-byte length invariant.
//!
//! The seven-step transcript mirrors the shape [`wasm-fs-cookie`]
//! ships for the FC-0004 verifier + FC-0010 fs broker fusion:
//!
//! 1. Author a Verify guest (`Phase6GuestBuilder::verify_only_allow`)
//!    and an Authorize guest
//!    (`Phase6GuestBuilder::authorize_ok(&[RequestedGrantSpec])`) that
//!    emits a canned FC-0011 `wasi:filesystem/types@0.2.3` grant
//!    anchored at a tempdir subpath.
//! 2. Build a manifest declaring both components and print its shape.
//! 3. Sign the manifest with real Ed25519 crypto, verify the envelope,
//!    and execute it through [`WasmtimeExecutor::execute`].
//! 4. Show [`RuntimeResult::grants`] carries the emitted
//!    [`RequestedGrant`] verbatim — the wave-11 `component-id` field
//!    round-trips through the WIT boundary.
//! 5. Attach unforgeable provenance (the runtime's job on the
//!    admit-and-materialise path) and materialise a
//!    [`RestrictedDirectory`] from the resulting
//!    [`EffectiveGrant`]. Read the fixture file through it — proves
//!    the guest-emitted grant is a real capability by the time the
//!    broker sees it.
//! 6. Swap the authorize guest for
//!    [`Phase6GuestBuilder::authorize_deny`] and re-run. The verify
//!    decision stays [`Decision::Allow`] (FC-0009 § Authorize
//!    dispatch treats `deny` as advisory), the grant set is empty,
//!    and the deny explanation lands on
//!    [`RuntimeResult::explanations`].
//! 7. Wrap up.
//!
//! # Normative references
//!
//! * FC-0009 — authorize dispatch. Wave-11 § widened authorize signature.
//! * FC-0010 — capability broker. The `RestrictedDirectory` materialised
//!   in step 5 is the FC-0010 fs broker's concrete surface.
//! * FC-0011 § `wasi:filesystem/types@0.2.3` — the constraint keys
//!   (`root`, `follow-symlinks`) the guest bakes into its emitted
//!   [`RequestedGrant`].
//!
//! # Determinism
//!
//! The Ed25519 seed, the manifest timestamps, the fixture bytes, and
//! the emitted grant's non-path constraints are all fixed. The
//! component bytes and envelope bytes are byte-stable across runs
//! given a fixed `wit-component` + `wat` version pair. Only the
//! tempdir path (which surfaces in one string constraint and one
//! `RestrictedDirectory` root print) varies between runs — the
//! tempdir path is not signed over.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;

use fc_artifact::component_id;
use fc_broker::{EffectiveGrant, GrantProvenance, SignerRef};
use fc_broker_fs::{
    RestrictedDirectory, CONSTRAINT_FOLLOW_SYMLINKS, CONSTRAINT_ROOT, DESCRIPTOR_RESOURCE,
    WASI_FILESYSTEM_TYPES,
};
use fc_context::{Decision, Explanation, Severity};
use fc_manifest::{ComponentRole, Principal};
use fc_runtime_wasmtime::WasmtimeExecutor;
use fc_signer_software::Ed25519Signer;
use fc_testing::{
    GuestConstraint, InterfaceIdSpec, ManifestBuilder, Phase6GuestBuilder, RequestedGrantSpec,
};
use fc_verify::Verifier as EnvelopeVerifier;

// ---------------------------------------------------------------------------
// Constants — fixed so the transcript stays deterministic.
// ---------------------------------------------------------------------------

/// Fixed Ed25519 seed. Any 32-byte value is a valid RFC 8032 seed;
/// pinning it here keeps the derived key and the resulting signature
/// bytes byte-stable across runs.
const ED25519_SEED: [u8; 32] = [77u8; 32];

/// Fixed wall-clock time used by the verifier and the executor.
/// Chosen so `issued <= now < expires`.
const NOW: i64 = 1_800_000_000;

/// Manifest `issued` timestamp.
const ISSUED: i64 = 1_700_000_000;

/// Jan 1 2100 00:00:00 UTC — far-future expiry.
const YEAR_2100: i64 = 4_102_444_800;

/// Contents of the fixture file the RestrictedDirectory reads through.
const HELLO: &[u8] = b"hello from authorize-cookie";

/// Verify component name (also its `ctx.self-name()` value).
const VERIFY_NAME: &str = "verify-only-allow";

/// Authorize component name.
const AUTHORIZE_NAME: &str = "authz-emit-fs-grant";

fn issuer_principal() -> Principal {
    Principal::DidWeb("authz.example.com".to_string())
}

fn signer_principal() -> Principal {
    Principal::DidWeb("signer.authz.example.com".to_string())
}

// ---------------------------------------------------------------------------
// Grant construction — the canned RequestedGrant our authorize guest
// emits. Constraints are baked into the guest at build time so a
// downstream broker can materialise a real RestrictedDirectory over the
// tempdir the demo just prepared.
// ---------------------------------------------------------------------------

/// Build the [`RequestedGrantSpec`] the authorize guest bakes into its
/// `ok(list<requested-grant>)` payload.
///
/// The spec names the Verify component (`target_component`) as the
/// grant's target, tags the WIT interface as FC-0011's canonical
/// `wasi:filesystem/types@0.2.3`, and anchors the fs constraint at
/// the tempdir subpath the driver prepared.
fn make_grant_spec(target_component: [u8; 32], root: &Path) -> RequestedGrantSpec {
    RequestedGrantSpec {
        component_id: target_component,
        interface: InterfaceIdSpec::new("wasi", "filesystem", "types", "0.2.3"),
        resource: Some(DESCRIPTOR_RESOURCE.into()),
        operations: vec!["read".into(), "stat".into(), "list".into()],
        constraints: vec![
            GuestConstraint::StringValue(
                CONSTRAINT_ROOT.into(),
                root.to_str()
                    .expect("tempdir path is valid UTF-8")
                    .to_string(),
            ),
            GuestConstraint::BooleanValue(CONSTRAINT_FOLLOW_SYMLINKS.into(), false),
        ],
        // Match the manifest's own expiry so the RestrictedDirectory's
        // per-grant expiry check under [`NOW`] passes.
        expires_at: Some(YEAR_2100),
    }
}

// ---------------------------------------------------------------------------
// Sign, verify, and execute — the wave-11 authorize dispatch flow.
// ---------------------------------------------------------------------------

/// Bundle for the "sign + verify + execute" hop. Assembles a fresh
/// envelope for `manifest` (with `verify_bytes` + `authz_bytes` packed
/// into the embedded bag), verifies it with real crypto, then executes
/// the resulting [`Verification`] through [`WasmtimeExecutor::execute`].
///
/// The signer's public key is threaded into the verifier's trust list
/// via [`fc_verify::VerifierBuilder::trusted_signer_key`], so the
/// verify path exercises actual Ed25519 signature verification —
/// not the stub-signer determinism route [`fc_testing::StubSigner`]
/// takes.
fn sign_verify_execute(
    manifest: fc_manifest::Manifest,
    verify_bytes: Vec<u8>,
    verify_id: [u8; 32],
    authz_bytes: Vec<u8>,
    authz_id: [u8; 32],
    signer: &Ed25519Signer,
) -> (fc_runtime::RuntimeResult, [u8; 32]) {
    let mut embedded: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    embedded.insert(verify_id, verify_bytes);
    embedded.insert(authz_id, authz_bytes);
    let envelope_bytes =
        fc_issuer::issue(&manifest, &embedded, signer).expect("issuer accepts envelope");
    let cookie_id = manifest.cookie_id();

    let verifier = EnvelopeVerifier::builder()
        .now(NOW)
        .trusted_signer_key(signer_principal(), signer.public_key())
        .build()
        .expect("verifier builder complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("keyed trust path accepts the real Ed25519 signature");

    let executor = WasmtimeExecutor::new().expect("engine").with_now(NOW);
    let result = executor
        .execute(&verification)
        .expect("wasmtime executor accepts both role guests");
    (result, cookie_id)
}

// ---------------------------------------------------------------------------
// Driver.
// ---------------------------------------------------------------------------

fn main() {
    println!("authorize-cookie — FC-0009 wave-11 authorize dispatch demo");
    println!("============================================================");
    println!();

    // ── 1. Prepare a tempdir with a fixture file ──────────────────────
    println!("## 1. Set up tempdir with a fixture file");
    let tmp = tempfile::tempdir().expect("create tempdir");
    let allowed = tmp.path().join("allowed");
    std::fs::create_dir(&allowed).expect("mkdir allowed");
    std::fs::write(allowed.join("hello.txt"), HELLO).expect("write hello.txt");
    println!("  tempdir       = {}", tmp.path().display());
    println!("  allowed root  = {}", allowed.display());
    println!("  fixture       = allowed/hello.txt");
    println!();

    // ── 2. Build both guest components via Phase6GuestBuilder ─────────
    //
    // The Verify guest always returns Decision::Allow (see
    // fc_testing::Phase6GuestBuilder::verify_only_allow). The Authorize
    // guest bakes the canned grant spec into its
    // `ok(list<requested-grant>)` payload — the wave-11 `component-id`
    // field names the Verify component as the grant's target, so a
    // downstream broker can join the grant to the FC-0009 provenance
    // walked out of the envelope.
    println!("## 2. Build guest components via Phase6GuestBuilder");
    let verify_bytes = Phase6GuestBuilder::verify_only_allow().expect("verify_only_allow");
    let verify_id = component_id(&verify_bytes);
    println!(
        "  verify guest    = {} bytes, id = {}",
        verify_bytes.len(),
        hex::encode(verify_id)
    );

    let spec = make_grant_spec(verify_id, &allowed);
    let authorize_ok_bytes =
        Phase6GuestBuilder::authorize_ok(&[spec.clone()]).expect("authorize_ok");
    let authorize_ok_id = component_id(&authorize_ok_bytes);
    println!(
        "  authorize guest = {} bytes, id = {}",
        authorize_ok_bytes.len(),
        hex::encode(authorize_ok_id)
    );
    println!(
        "  grant spec      = interface = {}:{}/{}@{}, ops = {:?}, root = {}",
        spec.interface.namespace,
        spec.interface.package,
        spec.interface.interface,
        spec.interface.version,
        spec.operations,
        allowed.display(),
    );
    println!();

    // ── 3. Build the manifest declaring both components ───────────────
    println!("## 3. Build manifest via ManifestBuilder");
    let manifest_ok = ManifestBuilder::new(issuer_principal())
        .issued(ISSUED)
        .expires(YEAR_2100)
        .embed(VERIFY_NAME, ComponentRole::Verify, verify_bytes.clone())
        .embed(
            AUTHORIZE_NAME,
            ComponentRole::Authorize,
            authorize_ok_bytes.clone(),
        )
        // FC-0005 § Graph — `graph.verify` names Verify-role components
        // only; Authorize components are picked up implicitly via
        // graph traversal (see fc_graph::Graph::verify_order, which
        // yields both Verify and Authorize nodes in topological order).
        // Populating verify_order with the authorize component's name
        // trips GraphVerifyRoleMismatch. Leaving the graph unpopulated
        // lets the runtime derive an implicit ordering from
        // declaration order.
        .build();
    let cookie_id_ok = manifest_ok.cookie_id();
    println!("  cookie id     = {}", hex::encode(cookie_id_ok));
    println!("  components    = {}", manifest_ok.components.len());
    for decl in &manifest_ok.components {
        println!(
            "    - {:<20} role = {:?}, id = {}",
            decl.name,
            decl.role,
            hex::encode(decl.id)
        );
    }
    println!();

    // ── 4. Sign + verify + execute (ok branch) ────────────────────────
    println!("## 4. Sign, verify, and execute — authorize_ok branch");
    let signer = Ed25519Signer::from_seed(ED25519_SEED, signer_principal())
        .with_kid(b"authorize-cookie".to_vec());
    println!("  signer        = {:?}", signer_principal());
    let (result_ok, cookie_id_ok_seen) = sign_verify_execute(
        manifest_ok,
        verify_bytes.clone(),
        verify_id,
        authorize_ok_bytes,
        authorize_ok_id,
        &signer,
    );
    assert_eq!(cookie_id_ok, cookie_id_ok_seen);
    println!("  decision      = {:?}", result_ok.decision);
    assert_eq!(
        result_ok.decision,
        Decision::Allow,
        "verify guest always returns Decision::Allow",
    );

    // ── 5. Inspect RuntimeResult.grants ───────────────────────────────
    println!("  grants        = {} entry", result_ok.grants.len());
    assert_eq!(
        result_ok.grants.len(),
        1,
        "the authorize guest emitted exactly one requested-grant",
    );
    let emitted = &result_ok.grants[0];
    println!(
        "    - interface  = {}",
        emitted.interface.canonical()
    );
    println!("      component  = {}", hex::encode(emitted.component));
    println!("      operations = {:?}", emitted.operations);
    println!(
        "      resource   = {:?}, expires_at = {:?}",
        emitted.resource, emitted.expires_at
    );
    println!(
        "      constraints = {} entries ({})",
        emitted.constraints.len(),
        emitted
            .constraints
            .iter()
            .map(|c| c.key().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_eq!(
        emitted.component, verify_id,
        "the wave-11 `component-id` field must name the Verify component",
    );
    assert_eq!(emitted.interface.canonical(), WASI_FILESYSTEM_TYPES);
    println!();

    // ── 6. Attach provenance and materialise a RestrictedDirectory ────
    //
    // The runtime's admit-and-materialise path is what attaches
    // provenance to a RequestedGrant, promoting it into an
    // EffectiveGrant the broker can consume. This demo does the same
    // by hand — a plausible provenance record (the cookie id we just
    // verified, one signer, no delegation chain) plus the fields
    // copied verbatim from the RequestedGrant the guest emitted.
    println!("## 5. Attach provenance and materialise a RestrictedDirectory");
    let effective = EffectiveGrant {
        interface: emitted.interface.clone(),
        resource: emitted.resource.clone(),
        operations: emitted.operations.clone(),
        constraints: emitted.constraints.clone(),
        expires_at: emitted.expires_at,
        provenance: GrantProvenance {
            cookie_id: cookie_id_ok,
            signers: vec![SignerRef::new("did:web", "signer.authz.example.com")],
            delegation_chain: None,
            issued_at: ISSUED,
        },
    };
    let dir = RestrictedDirectory::materialise(&effective, NOW)
        .expect("materialise from admitted EffectiveGrant");
    println!("  root          = {}", dir.root().display());
    let bytes = dir
        .read_file(Path::new("hello.txt"))
        .expect("read allowed/hello.txt through RestrictedDirectory");
    println!(
        "  read hello    = ok, {} bytes, contents = {:?}",
        bytes.len(),
        std::str::from_utf8(&bytes).expect("HELLO is ASCII")
    );
    assert_eq!(bytes, HELLO);
    println!();

    // ── 7. Same manifest, but the authorize guest denies ──────────────
    println!("## 6. Rebuild with authorize_deny and re-run");
    let deny_explanation = Explanation {
        summary: "authorize-cookie deny branch".to_string(),
        details: vec![fc_context::ExplanationDetail {
            component: AUTHORIZE_NAME.to_string(),
            severity: Severity::Warning,
            message: "advisory refusal — verify decision must still stand".into(),
        }],
    };
    let authorize_deny_bytes = Phase6GuestBuilder::authorize_deny(deny_explanation.clone())
        .expect("authorize_deny");
    let authorize_deny_id = component_id(&authorize_deny_bytes);
    println!(
        "  authorize guest = {} bytes, id = {}",
        authorize_deny_bytes.len(),
        hex::encode(authorize_deny_id)
    );

    let manifest_deny = ManifestBuilder::new(issuer_principal())
        .issued(ISSUED)
        .expires(YEAR_2100)
        .embed(VERIFY_NAME, ComponentRole::Verify, verify_bytes.clone())
        .embed(
            AUTHORIZE_NAME,
            ComponentRole::Authorize,
            authorize_deny_bytes.clone(),
        )
        .build();
    let (result_deny, cookie_id_deny) = sign_verify_execute(
        manifest_deny,
        verify_bytes,
        verify_id,
        authorize_deny_bytes,
        authorize_deny_id,
        &signer,
    );
    println!("  cookie id     = {}", hex::encode(cookie_id_deny));
    println!("  decision      = {:?}", result_deny.decision);
    println!("  grants        = {}", result_deny.grants.len());
    println!("  explanations  = {}", result_deny.explanations.len());
    assert_eq!(
        result_deny.decision,
        Decision::Allow,
        "an authorize deny MUST NOT disturb the aggregated verify decision \
         (FC-0009 § Authorize dispatch — advisory failure semantics)",
    );
    assert!(
        result_deny.grants.is_empty(),
        "the authorize guest denied; RuntimeResult.grants must be empty",
    );
    assert_eq!(
        result_deny.explanations.len(),
        1,
        "the authorize deny explanation lands on RuntimeResult.explanations",
    );
    let landed = &result_deny.explanations[0];
    assert_eq!(landed.summary, deny_explanation.summary);
    assert_eq!(landed.details.len(), 1);
    println!(
        "  landed summary = {:?}",
        landed.summary,
    );
    println!();

    // ── 8. Wrap up ────────────────────────────────────────────────────
    println!("All runs completed as expected — authorize-cookie demo done.");
}
