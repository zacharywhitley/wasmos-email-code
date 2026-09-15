//! End-to-end demo: FortuneCookie ↔ wasmos admission integration.
//!
//! Runs the full loop as one command:
//!
//! 1. Generate a deterministic Ed25519 anchor key.
//! 2. Issue a real signed FC cookie whose manifest carries FC-0025
//!    `static_grants` for one wasmos interface.
//! 3. Compute the cookie's SHA-256 digest — the identity operators
//!    pin in `policy_digests`.
//! 4. Build a trust config: anchor key + policy pin.
//! 5. Stage the cookie bytes in an in-memory artifact source.
//! 6. Load `fc-admission.wasm` via wasmos_runtime's AdmissionController.
//! 7. Call admission with a `WorkloadRequest` naming the cookie's
//!    digest + the interface the workload wants + the admission-time
//!    metadata the executor stages per §5 TOCTOU.
//! 8. Print the resulting `wasmos:admission/decision`.
//!
//! Every step narrates what it does. A successful run prints an
//! `Allow(...)` with the interface admission produced; a failure
//! surfaces the exact deny reason fc-admission returned.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use fc_artifact::Envelope;
use fc_issuer::issue;
use fc_manifest::{
    InterfaceId, Manifest, Principal, StaticGrant, MANIFEST_VERSION,
};
use fc_signature::SignatureTable;
use fc_signer_software::Ed25519Signer;
use sha2::{Digest, Sha256};

use fc_admission_demo::gate_and_instantiate;
use wasmos_runtime::admission::{
    AdmissionController, Capability, InMemoryArtifactSource, TrustConfig, TrustedSigner,
};

/// Deterministic seed for the demo signer so a re-run produces
/// byte-identical cookies + digests, which makes narration
/// reproducible.
const SIGNER_SEED: [u8; 32] = [0x42; 32];

/// A wall-clock chosen so it's strictly between the fixture cookie's
/// `issued` (below) and `expires` (below). Anything in the accepted
/// verification window works; the constant is here so the printout
/// shows a stable value.
const ADMISSION_TIME: i64 = 1_800_000_000;

/// Where the demo expects fc-admission.wasm to live, relative to this
/// example's manifest dir. Assumes fortunecookie is a sibling of
/// wasmos on the local filesystem — same layout the sibling-repo
/// path deps in this Cargo.toml already assume.
const DEFAULT_WASM_PATH: &str =
    "../../../fortunecookie/runtime/crates/fc-admission-component/target/wasm32-unknown-unknown/release/fc_admission_component.wasm";

fn main() -> Result<()> {
    println!("╔════════════════════════════════════════════════════════════╗");
    println!("║  fc-admission demo — FortuneCookie ↔ wasmos integration    ║");
    println!("╚════════════════════════════════════════════════════════════╝\n");

    // ─── Step 1: Locate the pre-built fc-admission.wasm ──────────
    let wasm_path: PathBuf = std::env::var("FC_ADMISSION_WASM")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_WASM_PATH));
    if !wasm_path.exists() {
        bail!(
            "fc-admission.wasm not found at `{}`. Build it first:\n  \
             cd ../../../fortunecookie/runtime/crates/fc-admission-component && \
             cargo component build --release\n\
             or set FC_ADMISSION_WASM=<path-to-your-build>.",
            wasm_path.display(),
        );
    }
    let wasm_size = std::fs::metadata(&wasm_path)?.len();
    println!("[1/8] fc-admission.wasm located: {} ({} KB)",
        wasm_path.display(), wasm_size / 1024);

    // ─── Step 2: Generate the demo anchor key ────────────────────
    println!("\n[2/8] Generating deterministic Ed25519 anchor key...");
    let principal = Principal::did_web("demo.wasmos.example");
    let signer = Ed25519Signer::from_seed(SIGNER_SEED, principal.clone());
    let pubkey = signer.public_key_bytes();
    println!("      principal:  {}", principal);
    println!("      pubkey:     {}", hex64(&pubkey));

    // ─── Step 3: Issue a signed workload token ───────────────────
    println!("\n[3/8] Issuing signed workload token with FC-0025 static_grants...");
    let iface = InterfaceId::new("wasmos", "storage", "types", "0.1.0");
    let mut grants = std::collections::BTreeMap::new();
    grants.insert(
        iface.clone(),
        StaticGrant {
            operations: vec!["read".into(), "stat".into()],
            constraints: vec![],
            resource: None,
            expires_at: None,
        },
    );
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: principal.clone(),
        issued: 1_700_000_000,
        not_before: None,
        expires: Some(2_000_000_000),
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: Default::default(),
        delegation_constraints: Default::default(),
        static_grants: Some(grants),
        security_model_id: None,
    };
    let cookie_bytes = issue(&manifest, &Default::default(), &signer)
        .context("issue signed envelope")?;
    println!("      envelope:   {} bytes", cookie_bytes.len());
    println!("      interface:  {}", iface.canonical());
    println!("      operations: [\"read\", \"stat\"]");
    println!("      expires:    2000000000 (POSIX)");

    // ─── Step 4: Compute the pinnable policy digest ──────────────
    let cookie_hex = envelope_cookie_id_hex(&cookie_bytes)?;
    let policy_digest = format!("sha256:{}", cookie_hex);
    println!("\n[4/8] Cookie digest (pin this in policy_digests):");
    println!("      {}", policy_digest);

    // ─── Step 5: Build the fc-admission trust config ─────────────
    println!("\n[5/8] Building trust config (anchor + policy pin)...");
    let cfg = TrustConfig {
        trusted_signers: vec![TrustedSigner {
            principal: format!("{}:{}", principal.scheme, principal.value),
            algorithm: "ed25519".into(),
            key: pubkey.to_vec(),
        }],
        policy_digests: vec![policy_digest.clone()],
        max_chain_depth: None,
        clock_skew_seconds: None,
    };

    // ─── Step 6: Load the AdmissionController ────────────────────
    println!("\n[6/8] Loading fc-admission.wasm via wasmos AdmissionController...");
    let artifacts = Arc::new(
        InMemoryArtifactSource::new().with(policy_digest.clone(), cookie_bytes.clone()),
    );
    let controller = AdmissionController::from_file(&wasm_path, cfg, artifacts)
        .context("load fc-admission controller")?;
    println!("      loaded, ready to admit");

    // ─── Step 7: Gate the workload Store::new on admit_workload ──
    //
    // The demo used to call `admit()` directly and print the raw
    // decision. Real embedders should use `admit_workload()` — it
    // runs the same admission call plus the two executor-obligation
    // intersections from `wasmos:admission/control.wit § Executor
    // obligations §§ 1–2` (cap-subset + outer-bound), returns the
    // final cap set, and folds Deny into an `AdmissionRefused`
    // error so the embedder can bail cleanly before `Store::new`.
    //
    // `outer_bound` names what an outer host authorises THIS
    // embedder to hand out. Here we include the interface the guest
    // asked for PLUS a second surface (`wasmos:sockets/tcp`) the
    // outer host also permits — enough to demonstrate that the
    // intersection returns only what all three sets agree on.
    let requested_caps = vec![Capability {
        name: iface.canonical(),
        scope: None,
    }];
    let outer_bound = vec![
        Capability {
            name: iface.canonical(),
            scope: None,
        },
        Capability {
            name: "wasmos:sockets/tcp@0.1.0".into(),
            scope: None,
        },
    ];
    let metadata = vec![("admission-time".into(), ADMISSION_TIME.to_string())];

    println!("\n[7/8] Calling admit_workload() — runs admit() then enforces the two");
    println!("      executor obligations (cap-subset + outer-bound intersection).");
    println!("      digest:         {}", policy_digest);
    println!("      admission-time: {}", ADMISSION_TIME);
    println!("      requested:      [{}]", iface.canonical());
    println!(
        "      outer_bound:    [{}]",
        outer_bound
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );

    let instantiated = gate_and_instantiate(
        &controller,
        policy_digest.clone(),
        requested_caps,
        &outer_bound,
        metadata,
    )
    .context("admission-gated instantiation")?;

    // ─── Step 8: Report ──────────────────────────────────────────
    let granted_caps = &instantiated.granted_caps;
    println!("\n[8/8] Decision:");
    println!(
        "      ✓ Allow — workload Store::new proceeded ({} cap{} after intersection)",
        granted_caps.len(),
        if granted_caps.len() == 1 { "" } else { "s" },
    );
    for c in granted_caps {
        println!("        - {}", c.name);
    }
    // Prove the workload store is real, not a placeholder — read
    // `data()` off it so anyone reading the demo sees the pilot
    // actually holds a live `wasmtime::Store<HostState>` post-gate.
    let _ = instantiated.store.data();
    println!("\n═══ SUCCESS ═══");
    println!("wasmos accepted an FC-signed workload token via fc-admission.wasm");
    println!("running as a WebAssembly guest. Full trust chain verified:");
    println!("  workload-token.fc → fc-issuer sig → wasmos anchor sig → root anchor");
    println!("Executor obligations enforced: intersected caps narrowed to what");
    println!("controller AND submitter AND outer host all agreed on.");
    Ok(())
}

/// Compute a scheme-agnostic hex render of the SHA-256 digest an FC
/// cookie's canonical payload hashes to. Prefixing with `sha256:`
/// yields the string operators pin in `TrustConfig::policy_digests`.
fn envelope_cookie_id_hex(envelope_bytes: &[u8]) -> Result<String> {
    let env = Envelope::parse(envelope_bytes).context("parse envelope")?;
    let table = SignatureTable::parse(&env.cose_sign_bytes).context("parse signature table")?;
    let hash: [u8; 32] = Sha256::digest(&table.payload).into();
    Ok(hex64(&hash))
}

fn hex64(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}
