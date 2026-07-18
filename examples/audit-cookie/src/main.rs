//! End-to-end demo: issue a cookie whose only component is an
//! *authorizer*, verify it under real Ed25519 crypto, execute it via
//! `fc-runtime` with a `secure-log`-backed audit sink, then walk the
//! resulting tamper-evident audit trail.
//!
//! Where `examples/hello-cookie` covers issue → verify → execute for a
//! single `verify` component and `examples/delegated-cookie` covers the
//! FC-0007 delegation half of the pipeline, this example closes the
//! FC-0010 § Audit loop: an [`fc_audit::EventKind::Materialised`] event
//! travels from `fc-runtime` through `fc-audit-secure-log` into a
//! `secure-log` hash-chain that we then read back, verify, and seal
//! into a Merkle-rooted segment.
//!
//! ```text
//! ManifestBuilder ──► Ed25519Signer ──► fc_issuer::issue ──► .fc bytes
//!                                                                 │
//!                                                                 ▼
//!                             fc_verify::Verifier (trusted_signer_key)
//!                                                                 │
//!                                                                 ▼
//!             fc_runtime::Executor.with_audit_sink(SecureLogSink)
//!                                                                 │
//!                                                                 ▼
//!            secure_log::NativeSecureLog ──► SqliteSecureLogStore (:memory:)
//!                                                                 │
//!                                                                 ▼
//!         guard.head() → guard.read(seq) → guard.verify_chain(..) →
//!         guard.close_segment() → segment.merkle_root
//! ```
//!
//! See the crate-level `README.md` for the expected transcript. The
//! transcript is NOT byte-deterministic — `secure-log` stamps every
//! entry with a wall-clock `timestamp_rfc3339`, so the entry payload
//! bytes vary run-to-run. Everything the demo *asserts* on (event
//! count, event type, hash-chain verification, segment bounds) is
//! deterministic.

use std::sync::Arc;

use fc_audit::AuditSink;
use fc_broker::{Constraint, InterfaceId, RequestedGrant};
use fc_context::Decision;
use fc_manifest::{ComponentRole, Principal};
use fc_runtime::{AuthorizeOutput, ComponentBehaviour, ComponentRegistry, Executor};
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::Verifier;

use secure_log::{CborEncoder, NativeSecureLog, SecureLog};
use secure_log_sqlite::SqliteSecureLogStore;

use fc_audit_secure_log::SecureLogSink;
use fc_artifact::component_id;

/// Placeholder bytes for the single `authorize` component. In a real
/// deployment this would be a compiled WebAssembly Component that
/// implements `fortunecookie:authorization/authorizer`; here we only
/// need bytes stable enough to hash into a component id.
const AUTHORIZER_BYTES: &[u8] = b"grant-fs-read-authorizer-component";

/// Fixed Ed25519 seed used by the real signer. Any 32-byte value is a
/// valid RFC 8032 seed; the point is that the seed is a *constant* so
/// the derived key — and hence the signature bytes — are stable
/// across runs, which keeps the *envelope-level* pieces of the
/// transcript byte-stable.
const ED25519_SEED: [u8; 32] = [0xCC; 32];

/// Fixed wall-clock time (Jan 15 2027 08:00:00 UTC) used by the
/// verifier and the runtime. Chosen so the timing check
/// (`issued <= now + skew < expires`) holds.
const NOW: i64 = 1_800_000_000;

/// Far-future manifest expiry so the transcript stays valid.
const YEAR_2100: i64 = 4_102_444_800;

/// Stream identifier for the `secure-log` audit stream this demo
/// writes to. In a real deployment one stream per audience is
/// typical; here a single stream keeps the walk-through simple.
const STREAM_ID: &str = "audit-cookie-demo";

/// Producer identifier stamped on every entry. Runtimes typically use
/// a short stable string such as their build id or hostname.
const PRODUCER: &str = "runtime@example.com";

fn main() {
    println!("audit-cookie — an FC-0010 audit-trail demo");
    println!("===========================================");
    println!();

    // ── 1. Build manifest with an Authorize component ────────────────
    println!("## 1. Build manifest with an Authorize component");
    let issuer = Principal::DidWeb("auth.example.com".to_string());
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
    let authorizer_id = component_id(AUTHORIZER_BYTES);
    println!("  issuer         = {:?}", manifest.issuer);
    println!("  components     = {}", manifest.components.len());
    println!("  cookie_id      = {}", hex::encode(cookie_id));
    println!();

    // ── 2. Sign with real Ed25519 crypto ─────────────────────────────
    println!("## 2. Sign envelope with real Ed25519 crypto");
    let signer_principal = Principal::DidWeb("signer.example.com".to_string());
    let signer = Ed25519Signer::from_seed(ED25519_SEED, signer_principal.clone());

    let mut embedded: std::collections::BTreeMap<[u8; 32], Vec<u8>> =
        std::collections::BTreeMap::new();
    embedded.insert(authorizer_id, AUTHORIZER_BYTES.to_vec());

    let envelope_bytes = fc_issuer::issue(&manifest, &embedded, &signer)
        .expect("issuer must accept the authorize-only manifest");
    println!("  signer         = {:?}", signer_principal);
    println!("  envelope bytes = {}", envelope_bytes.len());
    println!();

    // ── 3. Verify with real crypto ───────────────────────────────────
    println!("## 3. Verify with real Ed25519 crypto");
    let verifier = Verifier::builder()
        .now(NOW)
        .trusted_signer_key(signer_principal.clone(), signer.public_key())
        .build()
        .expect("builder inputs are complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("keyed-trust path must accept the real Ed25519 signature");
    println!(
        "  verified signatures = {}",
        verification.verified_signatures.len(),
    );
    assert_eq!(
        verification.verified_signatures.len(),
        1,
        "exactly one entry must verify cryptographically",
    );
    println!();

    // ── 4. Wire up a secure-log-backed audit sink ────────────────────
    //
    // The sink layer takes an `Arc<Mutex<Box<dyn SecureLog>>>` handle
    // and hands out an `AuditSink` that the runtime treats as any
    // other sink. `sink.log()` clones the shared handle so we can
    // inspect the underlying log after execution has produced entries.
    println!("## 4. Wire up secure-log-backed audit sink");
    let store = SqliteSecureLogStore::open_in_memory()
        .expect("in-memory SQLite store opens cleanly");
    let log: Box<dyn SecureLog> = Box::new(NativeSecureLog::new(
        Box::new(store),
        Box::new(CborEncoder),
    ));
    let sink = SecureLogSink::new(log, STREAM_ID, PRODUCER)
        .expect("stream_id and producer are non-empty");
    // Grab the shared log handle *before* we consume `sink` into an
    // `Arc<dyn AuditSink>`. `SecureLogSink::log` returns a fresh clone
    // of the internal `Arc`, so this and the runtime write to the
    // same underlying log.
    let log_handle = sink.log();
    let sink_arc: Arc<dyn AuditSink> = Arc::new(sink);
    println!("  audit sink wired: secure-log/sqlite (:memory:)");
    println!();

    // ── 5. Execute the graph via fc-runtime ──────────────────────────
    //
    // The Authorize behaviour requests a single read/stat grant on
    // `wasi:filesystem/types@0.2.3` narrowed to a specific root path.
    // `Executor` emits one Materialised audit event per granted
    // RequestedGrant when the final decision is Allow.
    println!("## 5. Execute the graph via fc-runtime");
    let mut registry = ComponentRegistry::new();
    registry.register(
        authorizer_id,
        ComponentBehaviour::Authorize(Box::new(|_ctx| {
            AuthorizeOutput::Ok(vec![RequestedGrant {
                component: [0u8; 32],
                interface: InterfaceId {
                    namespace: "wasi".into(),
                    package: "filesystem".into(),
                    interface: "types".into(),
                    version: "0.2.3".into(),
                },
                resource: Some("descriptor".into()),
                operations: vec!["read".into(), "stat".into()],
                constraints: vec![Constraint::StringValue(
                    "root".into(),
                    "/srv/customers/acme/reports".into(),
                )],
                expires_at: None,
            }])
        })),
    );
    let runtime_result = Executor::new()
        .with_now(NOW)
        .with_audit_sink(Arc::clone(&sink_arc))
        .execute(&verification, &registry)
        .expect("phase 6 executor accepts a well-formed verification");
    println!("  decision       = {:?}", runtime_result.decision);
    println!("  grants         = {}", runtime_result.grants.len());
    // `RuntimeResult.attributes` is `#[deprecated]` as of wave 15
    // (FC-0018 § Aggregation semantics); the read is preserved as
    // backward-compatible observability output and the allow is
    // scoped to this one binding so any *new* read still warns.
    #[allow(deprecated)]
    let attributes_count = runtime_result.attributes.entries.len();
    println!("  attributes     = {}", attributes_count);
    match &runtime_result.explanation {
        Some(exp) => println!(
            "  explanation    = summary={:?} details={}",
            exp.summary,
            exp.details.len(),
        ),
        None => println!("  explanation    = (none)"),
    }
    assert_eq!(
        runtime_result.decision,
        Decision::Allow,
        "the authorize closure returned Ok with grants",
    );
    assert_eq!(
        runtime_result.grants.len(),
        1,
        "the authorize closure requested a single grant",
    );
    println!();

    // ── 6. Inspect the audit trail ───────────────────────────────────
    //
    // `sink.log()` gave us the shared `Arc<Mutex<Box<dyn SecureLog>>>`
    // handle. `head(stream_id)` returns the highest seqno; we walk
    // 1..=head and print a one-line summary per entry.
    println!("## 6. Inspect the audit trail");
    let materialised_count;
    let head;
    {
        let guard = log_handle
            .lock()
            .expect("log mutex not poisoned");
        head = guard
            .head(STREAM_ID)
            .expect("head lookup succeeds")
            .expect("stream has at least one entry");
        println!("  head seqno     = {}", head);

        let mut count = 0usize;
        for seqno in 1..=head {
            let entry = guard.read(seqno).expect("entry present at reported seqno");
            println!(
                "  seq {:>2}: event_type={:>16} severity={:>7} producer={} payload_bytes={}",
                seqno,
                entry.event_type,
                entry.severity,
                entry.producer,
                entry.payload.len(),
            );
            if entry.event_type == "materialised" {
                count += 1;
            }
        }
        materialised_count = count;
    }
    assert_eq!(
        materialised_count, 1,
        "exactly one materialised event should have been written",
    );
    assert_eq!(head, 1, "one grant → one entry");
    println!();

    // ── 7. Verify the hash chain ─────────────────────────────────────
    println!("## 7. Verify the hash chain");
    {
        let guard = log_handle
            .lock()
            .expect("log mutex not poisoned");
        guard
            .verify_chain(STREAM_ID, 1, head)
            .expect("hash chain must verify across every entry we wrote");
    }
    println!("  chain verified: entries 1..{}", head);
    println!();

    // ── 8. Close a segment and print the Merkle root ─────────────────
    //
    // `close_segment` seals the current run of entries into a
    // Merkle-rooted checkpoint. The root is the tamper-evident anchor
    // an external witness would eventually sign — this demo stops at
    // sealing; checkpoint-signing wiring is a follow-up.
    println!("## 8. Close a segment and print the Merkle root");
    let segment = {
        let guard = log_handle
            .lock()
            .expect("log mutex not poisoned");
        guard
            .close_segment(STREAM_ID)
            .expect("segment closes cleanly for a non-empty stream")
    };
    println!("  segment_id     = {}", segment.segment_id);
    println!(
        "  seq_start..end = {}..{}",
        segment.seq_start, segment.seq_end
    );
    println!("  merkle_root    = {}", hex::encode(segment.merkle_root));
    println!();

    println!("All steps completed — audit-cookie demo done.");
}
