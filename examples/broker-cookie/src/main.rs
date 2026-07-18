//! End-to-end demo: build and verify a manifest whose sole Authorize
//! component *would* emit a WASI filesystem grant, construct the
//! corresponding [`fc_broker::EffectiveGrant`] directly, materialise it
//! into an [`fc_broker_fs::RestrictedDirectory`], and walk through both
//! authorised and rejected file operations.
//!
//! This binary focuses on the *broker* half of the FortuneCookie stack.
//! Where [`examples/hello-cookie`](../hello-cookie/) drives issue → verify
//! → execute for a Verify component and
//! [`examples/audit-cookie`](../audit-cookie/) exercises the FC-0010
//! audit surface, this example shows how the broker
//! ([`fc_broker_fs::RestrictedDirectory`]) enforces FC-0011's rules on
//! `wasi:filesystem/types@0.2.3` grants once the runtime has produced
//! one.
//!
//! ```text
//! ManifestBuilder ──► Ed25519Signer ──► fc_issuer::issue ──► .fc bytes
//!                                                                 │
//!                                                                 ▼
//!                             fc_verify::Verifier (trusted_signer_key)
//!                                                                 │
//!                                                                 ▼
//!                    EffectiveGrant { wasi:filesystem/types@0.2.3 }
//!                                                                 │
//!                                                                 ▼
//!                    RestrictedDirectory::materialise(&grant, NOW)
//!                                                                 │
//!                                                                 ▼
//!             rd.read_file("data.txt")          → Ok
//!             rd.read_file("../secret.txt")     → PathEscape
//!             rd.write_file("new.txt", ..)      → NotAuthorised(Write)
//!             RestrictedDirectory::materialise(bad_iface_grant, NOW)
//!                                                → WrongInterface
//! ```
//!
//! The Authorize component is not actually invoked — this demo skips
//! FC-0005 Phase 6 execution and constructs the [`EffectiveGrant`]
//! by hand so the focus stays on the broker's materialisation and
//! enforcement rules. See `README.md` for the expected transcript and
//! the caveats.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use fc_artifact::component_id;
use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef,
};
use fc_broker_fs::{FsBrokerError, RestrictedDirectory, WASI_FILESYSTEM_TYPES};
use fc_broker_registry::{Broker, BrokerRegistry, RegistryError};
use fc_manifest::{ComponentRole, Principal};
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::Verifier;

/// Placeholder bytes for the single `authorize` component. In a real
/// deployment this would be a compiled WebAssembly Component that
/// implements `fortunecookie:authorization/authorizer`; here we only
/// need bytes stable enough to hash into a component id.
const AUTHORIZER_BYTES: &[u8] = b"grant-fs-read-authorizer-component";

/// Fixed Ed25519 seed used by the real signer. Any 32-byte value is a
/// valid RFC 8032 seed; the point is that the seed is a *constant* so
/// the derived key — and hence the signature bytes — are stable
/// across runs, which keeps the envelope pieces of the transcript
/// byte-deterministic.
const ED25519_SEED: [u8; 32] = [42u8; 32];

/// Fixed wall-clock time (Jan 15 2027 08:00:00 UTC) used by every
/// verifier and by the broker. Chosen so the timing check
/// (`issued <= now + skew < expires`) holds and any per-grant expiry
/// window used below is unambiguous.
const NOW: i64 = 1_800_000_000;

/// Far-future manifest expiry so the transcript stays valid.
const YEAR_2100: i64 = 4_102_444_800;

fn main() {
    println!("broker-cookie — an fc-broker-fs materialisation demo");
    println!("=====================================================");
    println!();

    // ── 1. Set up a tempdir with fixture files ───────────────────────
    //
    // The layout is:
    //
    //   <tempdir>/
    //     allowed/data.txt   <- inside the grant's root; readable
    //     secret.txt         <- OUTSIDE the grant's root; must be denied
    //
    // `tempfile::tempdir()` picks a fresh random name inside
    // `std::env::temp_dir()`, which is exactly the "std::env::temp_dir()
    // / uuid-suffix directory" shape the task calls for. The `TempDir`
    // guard is held for the entire main() so cleanup runs on the way
    // out even if the demo panics.
    println!("## 1. Set up tempdir with fixture files");
    let tmp = tempfile::tempdir().expect("create tempdir under std::env::temp_dir()");
    let allowed_root = tmp.path().join("allowed");
    std::fs::create_dir(&allowed_root).expect("mkdir <tempdir>/allowed");
    std::fs::write(allowed_root.join("data.txt"), b"hello from broker-cookie")
        .expect("write <tempdir>/allowed/data.txt");
    std::fs::write(tmp.path().join("secret.txt"), b"you should not see this")
        .expect("write <tempdir>/secret.txt");
    println!("  tempdir        = {}", tmp.path().display());
    println!("  allowed root   = {}", allowed_root.display());
    println!("  fixtures       = allowed/data.txt (inside), secret.txt (outside)");
    println!();

    // ── 2. Build a manifest with an Authorize component ──────────────
    //
    // The manifest lists exactly one embedded component whose role is
    // `Authorize`. In a real run this component would emit the
    // `RequestedGrant` that the runtime materialises into an
    // `EffectiveGrant`; here we just want a well-formed cookie that
    // *could* have produced the grant we construct in step 4.
    println!("## 2. Build manifest with an Authorize component");
    let issuer = Principal::DidWeb("broker.example.com".to_string());
    let manifest = ManifestBuilder::new(issuer.clone())
        .issued(0)
        .expires(YEAR_2100)
        .embed(
            "grant-fs-read",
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
    //
    // `.trusted_signer_key(...)` opts the run into cryptographic mode
    // (FC-0006 / RFC 9052 §4.4): `fc_verify` reconstructs the
    // Sig_structure and rejects any entry whose 64-byte Ed25519
    // signature does not verify against the configured key.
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
    // In a normal execution `fc_runtime` would drive the Authorize
    // component and aggregate its `RequestedGrant`s into
    // `EffectiveGrant`s via the runtime broker. This demo skips Phase 6
    // and hand-constructs the grant so the walk-through stays focused
    // on `fc-broker-fs`'s materialisation and enforcement semantics.
    //
    // The `root` constraint pins the grant to `<tempdir>/allowed`;
    // everything below in steps 6-8 exercises `RestrictedDirectory`
    // against that root.
    println!("## 5. Construct EffectiveGrant (skipping Phase 6 execution)");
    let grant = EffectiveGrant {
        interface: InterfaceId::new("wasi", "filesystem", "types", "0.2.3"),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into(), "list".into()],
        constraints: vec![Constraint::StringValue(
            "root".into(),
            allowed_root
                .to_str()
                .expect("tempdir path is valid UTF-8")
                .to_string(),
        )],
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
    println!(
        "  constraint     = root = {}",
        allowed_root.display(),
    );
    println!();

    // ── 6. Materialise a RestrictedDirectory from the grant ──────────
    //
    // `materialise` runs FC-0011's checks: interface identity, resource
    // class, subset of the six known operations, presence of the
    // `root` constraint, and expiry. It canonicalises the root path
    // (`std::fs::canonicalize`) so per-call resolution is a simple
    // prefix check against the recorded root.
    println!("## 6. Materialise RestrictedDirectory");
    let rd = Arc::new(
        RestrictedDirectory::materialise(&grant, NOW)
            .expect("materialise must accept the well-formed grant"),
    );
    println!("  root                 = {}", rd.root().display());
    println!("  allowed_ops          = {}", rd.allowed_ops());
    println!("  follow_symlinks      = {}", rd.follow_symlinks());
    println!("  currently_open       = {}", rd.currently_open());
    println!();

    // ── 6b. Register the broker in a `BrokerRegistry` ────────────────
    //
    // FC-0015 § Migration path — the runtime's start-up sequence
    // registers every broker under its canonical interface-id so
    // downstream code can discover the concrete implementation
    // dynamically rather than hand-passing broker handles through the
    // call site. `RestrictedDirectory` implements
    // [`fc_broker_registry::Broker`], returning
    // [`WASI_FILESYSTEM_TYPES`] as its interface-id. Registration is
    // one call; duplicate registration under the same id is rejected
    // with [`RegistryError::DuplicateInterface`].
    println!("## 6b. Register the broker under its interface-id");
    let mut registry = BrokerRegistry::new();
    registry
        .register(rd.clone())
        .expect("first registration under wasi:filesystem/types must succeed");
    let registry = Arc::new(registry);
    println!("  registered           = {}", rd.interface_id().canonical());
    println!(
        "  known_interfaces     = {:?}",
        registry
            .known_interfaces()
            .into_iter()
            .map(|i| i.canonical())
            .collect::<Vec<_>>(),
    );
    println!();

    // ── 7. Look up the broker by interface-id ────────────────────────
    //
    // The lookup by interface-id is the shape FC-0015 § Migration path
    // expects on the hot path: given an [`EffectiveGrant`], the runtime
    // asks the registry which concrete broker owns the grant's
    // interface, then hands it the grant to materialise a typed
    // resource. Here we drive the lookup directly so the transcript
    // shows both the successful case (registered) and the miss (any
    // other interface).
    //
    // `get_or_error` returns a structured [`RegistryError::UnknownInterface`]
    // that names both the requested interface and the currently-known
    // set — that's the diagnostic FC-0015 promises operators.
    println!("## 7. Look up the broker by interface-id");
    let fs_iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
    assert_eq!(fs_iface.canonical(), WASI_FILESYSTEM_TYPES);
    let looked_up = registry
        .get_or_error(&fs_iface)
        .expect("lookup must succeed for a registered interface-id");
    println!("  lookup(wasi:filesystem/types@0.2.3) = ok");
    println!("  broker.interface_id  = {}", looked_up.interface_id().canonical());
    assert!(
        Arc::ptr_eq(&(rd.clone() as Arc<dyn Broker>), &looked_up),
        "registry MUST hand back the same Arc that was registered",
    );

    // A negative lookup surfaces the structured error verbatim.
    let unregistered = InterfaceId::new("wasi", "http", "types", "0.2.0");
    let miss = registry
        .get_or_error(&unregistered)
        .err()
        .expect("wasi:http/types was never registered");
    match miss {
        RegistryError::UnknownInterface { requested, known } => {
            println!(
                "  lookup({}) = err UnknownInterface, known = {:?}",
                requested.canonical(),
                known.into_iter().map(|i| i.canonical()).collect::<Vec<_>>(),
            );
        }
        other => panic!("expected UnknownInterface, got {other:?}"),
    }
    println!();

    // ── 8. Read the authorised file via the looked-up broker ────────
    //
    // `data.txt` lives inside the grant's root. `read` is in the
    // authorised op set. The call must succeed. The read is driven
    // through the concrete `RestrictedDirectory` returned by the
    // lookup — [`Broker`] is a marker trait for registry keying, so
    // the concrete API (`read_file`, `write_file`, ...) still lives on
    // the inherent impl.
    println!("## 8. Read authorised file `data.txt` via the looked-up broker");
    let bytes = rd
        .read_file(Path::new("data.txt"))
        .expect("read of an authorised path must succeed");
    println!("  bytes read           = {}", bytes.len());
    println!(
        "  contents             = {:?}",
        String::from_utf8_lossy(&bytes)
    );
    println!();

    // ── 9. Reject a path escape ─────────────────────────────────────
    //
    // `secret.txt` is one level above the grant's root — asking for it
    // via `..` is a lexical path escape. `reject_lexical_escape`
    // (invoked before touching the filesystem) surfaces this as
    // `FsBrokerError::PathEscape` without ever opening a descriptor.
    println!("## 9. Attempt to read `../secret.txt` (must fail)");
    let err = rd
        .read_file(Path::new("../secret.txt"))
        .expect_err("path escape must be rejected");
    match err {
        FsBrokerError::PathEscape(p) => {
            println!("  rejected as expected: PathEscape({})", p.display());
        }
        other => panic!("expected PathEscape, got {other:?}"),
    }
    println!();

    // ── 10. Reject an unauthorised operation ────────────────────────
    //
    // The grant's operation set is `{read, stat, list}` — no `write`.
    // `check_op` fails the request before any I/O runs.
    println!("## 10. Attempt to write `new.txt` (must fail — write not authorised)");
    let err = rd
        .write_file(Path::new("new.txt"), b"nope")
        .expect_err("unauthorised op must be rejected");
    match err {
        FsBrokerError::NotAuthorised(op) => {
            println!("  rejected as expected: NotAuthorised({:?})", op);
        }
        other => panic!("expected NotAuthorised(Write), got {other:?}"),
    }
    println!();

    // ── 11. Reject a grant with the wrong interface ─────────────────
    //
    // The interface identity check is the very first gate in
    // `materialise`. A grant tagged `wasi:http/types@0.2.3` cannot be
    // handed to the filesystem broker, even if every other field looks
    // valid.
    println!("## 11. Materialise with wrong interface (must fail)");
    let bad_iface_grant = EffectiveGrant {
        interface: InterfaceId::new("wasi", "http", "types", "0.2.3"),
        resource: Some("descriptor".into()),
        operations: vec!["read".into()],
        constraints: vec![Constraint::StringValue(
            "root".into(),
            allowed_root
                .to_str()
                .expect("tempdir path is valid UTF-8")
                .to_string(),
        )],
        expires_at: None,
        provenance: GrantProvenance {
            cookie_id: verification.cookie_id,
            signers: vec![SignerRef::new("did:web", "signer.example.com")],
            delegation_chain: None,
            issued_at: 0,
        },
    };
    let err = RestrictedDirectory::materialise(&bad_iface_grant, NOW)
        .expect_err("wrong-interface grant must be rejected");
    match err {
        FsBrokerError::WrongInterface(s) => {
            println!("  rejected as expected: WrongInterface({})", s);
        }
        other => panic!("expected WrongInterface, got {other:?}"),
    }
    println!();

    println!("All steps completed — broker-cookie demo done.");
}
