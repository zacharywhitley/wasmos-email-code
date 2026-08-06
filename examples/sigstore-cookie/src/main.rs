//! End-to-end demo of the sigstore integration.
//!
//! Signs a minimal FortuneCookie manifest using [`SigstoreSigner`]:
//! an ephemeral Ed25519 keypair, a Fulcio-issued short-lived X.509
//! certificate (attached as `x5chain` evidence), and (unless
//! `--no-rekor` is set) a Rekor transparency-log inclusion proof
//! (attached as `rekor-inclusion` evidence). Then verifies the
//! resulting envelope under a Shape-1 trust list — a single
//! `did:key:z<multibase>` principal keyed to the ephemeral pubkey —
//! and dumps the evidence surface.
//!
//! # Two modes
//!
//! * **Mocked (default)** — Fulcio and Rekor are `mockito` loopback
//!   servers spawned in-process. `cargo run` works with no
//!   infrastructure; the transcript is completely offline.
//!
//! * **Live (`--live`)** — hits the URLs from `--fulcio-url` /
//!   `--rekor-url` (defaulting to sigstore.dev) with an `OIDC_TOKEN`
//!   the caller supplies via environment. Requires a working sigstore
//!   deployment; see the README for a `sigstore-scaffolding`
//!   docker-compose recipe.
//!
//! Same signer, same issuer, same verifier — only the two HTTP
//! clients change source.
//!
//! # Determinism
//!
//! In mocked mode the transcript is **not** byte-deterministic across
//! runs: the ephemeral Ed25519 key is generated from `OsRng`, so the
//! pubkey, `kid`, `did:key` principal, and every signature change
//! per run. That is faithful to the sigstore keyless model — the
//! whole point of an ephemeral key is that it exists only for this
//! signing. The `wasm-cookie` example is byte-deterministic because
//! its Ed25519 seed is a compiled-in constant; that shape does not
//! apply here.

use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ciborium::value::Value as CborValue;
use clap::Parser;
use fc_artifact::Envelope;
use fc_issuer::Signer;
use fc_manifest::{Manifest, Principal};
use fc_sign_sigstore::{FulcioClient, RekorClient, SigstoreSigner};
use fc_signature::{SignatureTable, EVIDENCE_KIND_REKOR, EVIDENCE_KIND_X5CHAIN};
use fc_testing::ManifestBuilder;
use fc_verify::Verifier;

/// Fixed wall-clock so the manifest expiry check is stable. The
/// ephemeral key is fresh per run, but the manifest fields are not.
const NOW: i64 = 1_800_000_000;
const EXPIRES_AT: i64 = 4_102_444_800; // 2100-01-01, well past any run.

#[derive(Debug, Parser)]
#[command(name = "sigstore-cookie", version)]
struct Args {
    /// Run against a real Fulcio + Rekor instead of the in-process
    /// mocks. Requires `OIDC_TOKEN` in the environment.
    #[arg(long, default_value_t = false)]
    live: bool,

    /// Fulcio base URL (live mode only).
    #[arg(long, default_value = "https://fulcio.sigstore.dev")]
    fulcio_url: String,

    /// Rekor base URL (live mode only).
    #[arg(long, default_value = "https://rekor.sigstore.dev")]
    rekor_url: String,

    /// Skip Rekor submission entirely — the resulting envelope
    /// carries only `x5chain` evidence.
    #[arg(long, default_value_t = false)]
    no_rekor: bool,

    /// OIDC subject to attest as, in live mode. Ignored when
    /// mocked — the mock Fulcio does not inspect the OIDC token.
    #[arg(long, default_value = "sigstore-cookie-demo@example.com")]
    oidc_subject: String,
}

fn main() {
    let args = Args::parse();
    match run(&args) {
        Ok(()) => println!("\nsigstore-cookie: OK"),
        Err(e) => {
            eprintln!("sigstore-cookie: FAILED: {e}");
            std::process::exit(1);
        }
    }
}

fn run(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    print_banner(args);

    let manifest = build_manifest();
    let manifest_bytes = manifest.write()?;
    println!(
        "1. built minimal manifest ({} bytes canonical CBOR)",
        manifest_bytes.len()
    );

    // Two branches, one shape. In mocked mode the mock servers stay
    // alive for the whole `run` because `mockito::Server` drops shut
    // its listener when the value goes out of scope.
    let (signer, _mock_guards) = if args.live {
        let oidc_token = std::env::var("OIDC_TOKEN").map_err(|_| {
            "live mode requires OIDC_TOKEN in the environment (see README)"
        })?;
        println!(
            "2. live sigstore: fulcio={} rekor={}",
            args.fulcio_url,
            if args.no_rekor { "<skipped>" } else { &args.rekor_url },
        );
        let signer = build_live_signer(args, &oidc_token, &manifest_bytes)?;
        (signer, None)
    } else {
        println!("2. mocked sigstore (loopback Fulcio + Rekor)");
        let (signer, guards) =
            build_mocked_signer(args.oidc_subject.as_str(), &manifest_bytes, args.no_rekor)?;
        (signer, Some(guards))
    };

    print_signer_bootstrap(&signer);

    let envelope = fc_issuer::issue(&manifest, &BTreeMap::new(), &signer)?;
    println!("4. issued .fc envelope ({} bytes)", envelope.len());

    verify_envelope(&envelope, &signer)?;
    println!("5. verified under Shape-1 did:key trust list");

    dump_evidence(&envelope)?;
    Ok(())
}

fn print_banner(args: &Args) {
    println!("sigstore-cookie");
    println!("===============");
    println!(
        "mode        : {}",
        if args.live { "live" } else { "mocked (offline)" }
    );
    println!(
        "evidence    : x5chain{}",
        if args.no_rekor { "" } else { " + rekor-inclusion" }
    );
    println!("oidc subject: {}", args.oidc_subject);
    println!();
}

fn build_manifest() -> Manifest {
    // Minimal viable manifest: an issuer, an issued timestamp before
    // `NOW`, an expiry after `NOW`. No components. A production
    // deployment would embed at least one verify component; this
    // example focuses on the signature path rather than execution.
    ManifestBuilder::new(Principal::did_web("sigstore-cookie.example.com"))
        .issued(NOW - 3600)
        .expires(EXPIRES_AT)
        .build()
}

/// Build a SigstoreSigner against two in-process mock servers. The
/// mocks return canned responses that satisfy the Fulcio and Rekor
/// wire shapes without a live network.
fn build_mocked_signer(
    oidc_subject: &str,
    manifest_bytes: &[u8],
    no_rekor: bool,
) -> Result<(SigstoreSigner, MockGuards), Box<dyn std::error::Error>> {
    // Fulcio mock: one POST returns a two-cert chain (end-entity +
    // intermediate). Cert contents are opaque bytes — the demo only
    // cares that they round-trip through the evidence surface.
    let mut fulcio = mockito::Server::new();
    let fulcio_body = serde_json::json!({
        "signedCertificateEmbeddedSct": {
            "chain": {
                "certificates": [
                    mock_pem_cert(0xEE),
                    mock_pem_cert(0x11),
                ]
            }
        }
    });
    let _fulcio_mock = fulcio
        .mock("POST", "/api/v2/signingCert")
        .with_status(201)
        .with_header("content-type", "application/json")
        .with_body(fulcio_body.to_string())
        .expect_at_most(1)
        .create();

    let rekor_client = if no_rekor {
        None
    } else {
        let mut rekor = mockito::Server::new();
        let uuid = "24296fb24b8ad77aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let rekor_body = serde_json::json!({
            uuid: {
                "logIndex": 42_000,
                "integratedTime": NOW,
                "body": "eyJmYWtlIjoiZW50cnkifQ==",
                "verification": {
                    "inclusionProof": {
                        "logIndex": 42_000,
                        "treeSize": 100_000,
                        "rootHash": "deadbeef",
                        "hashes": ["hh1", "hh2"]
                    }
                }
            }
        });
        let _rekor_mock = rekor
            .mock("POST", "/api/v1/log/entries")
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(rekor_body.to_string())
            .expect_at_most(1)
            .create();

        let url = rekor.url();
        // Guard: keep both mockito::Server values alive for the
        // whole run.
        let signer = SigstoreSigner::new(
            FulcioClient::new(fulcio.url()),
            Some(RekorClient::new(&url)),
            "mocked-oidc-jwt",
            oidc_subject,
            manifest_bytes,
        )?;
        return Ok((signer, MockGuards::Both(fulcio, rekor)));
    };

    let signer = SigstoreSigner::new(
        FulcioClient::new(fulcio.url()),
        rekor_client,
        "mocked-oidc-jwt",
        oidc_subject,
        manifest_bytes,
    )?;
    Ok((signer, MockGuards::FulcioOnly(fulcio)))
}

/// The mockito Servers must outlive the signer bootstrap; drop kills
/// their listener. `mockito::Server::new()` returns a `ServerGuard`
/// (RAII shutdown), so that is what the enum stores.
enum MockGuards {
    FulcioOnly(#[allow(dead_code)] mockito::ServerGuard),
    Both(
        #[allow(dead_code)] mockito::ServerGuard,
        #[allow(dead_code)] mockito::ServerGuard,
    ),
}

fn build_live_signer(
    args: &Args,
    oidc_token: &str,
    manifest_bytes: &[u8],
) -> Result<SigstoreSigner, Box<dyn std::error::Error>> {
    let rekor = if args.no_rekor {
        None
    } else {
        Some(RekorClient::new(&args.rekor_url))
    };
    Ok(SigstoreSigner::new(
        FulcioClient::new(&args.fulcio_url),
        rekor,
        oidc_token,
        &args.oidc_subject,
        manifest_bytes,
    )?)
}

fn print_signer_bootstrap(signer: &SigstoreSigner) {
    let principal = signer.signer_principal();
    println!("3. bootstrapped SigstoreSigner");
    println!(
        "     ephemeral pubkey : {}",
        hex::encode(signer.verifying_key().to_bytes())
    );
    println!(
        "     did:key principal: {}:{}",
        principal.scheme, principal.value
    );
    println!(
        "     kid              : {}",
        hex::encode(signer.kid())
    );
    println!(
        "     cert chain length: {}",
        signer.cert_chain().len()
    );
    if let Some(proof) = signer.rekor_proof() {
        println!(
            "     rekor log entry  : logIndex={} time={}",
            proof.log_index, proof.integrated_time
        );
    } else {
        println!("     rekor log entry  : <skipped>");
    }
}

fn verify_envelope(
    envelope: &[u8],
    signer: &SigstoreSigner,
) -> Result<(), Box<dyn std::error::Error>> {
    let verifier = Verifier::builder()
        .trusted_signer_key(
            signer.signer_principal(),
            fc_signature::PublicKey::Ed25519(signer.verifying_key().to_bytes()),
        )
        .now(NOW)
        .build()?;
    let out = verifier.verify(envelope)?;
    if out.verified_signatures != vec![0] {
        return Err(format!(
            "expected signature 0 to verify, got trusted={:?} verified={:?}",
            out.trusted_signers, out.verified_signatures
        )
        .into());
    }
    Ok(())
}

fn dump_evidence(envelope: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let env = Envelope::parse(envelope)?;
    let table = SignatureTable::parse(&env.cose_sign_bytes)?;
    println!("6. evidence surface:");
    for (i, entry) in table.entries.iter().enumerate() {
        println!(
            "     signature #{i}  alg={:?}  signer={}",
            entry.algorithm,
            render_sig_principal(&entry.signer),
        );
        for ev in &entry.evidence {
            let summary = match ev.kind.as_str() {
                EVIDENCE_KIND_X5CHAIN => summarise_x5chain(&ev.data),
                EVIDENCE_KIND_REKOR => summarise_rekor(&ev.data),
                _ => format!("{} bytes", ev.data.len()),
            };
            println!("       - {}: {}", ev.kind, summary);
        }
    }
    Ok(())
}

fn summarise_x5chain(data: &[u8]) -> String {
    let value: CborValue = match ciborium::de::from_reader(data) {
        Ok(v) => v,
        Err(e) => return format!("decode error: {e}"),
    };
    match value {
        CborValue::Array(items) => {
            let sizes: Vec<usize> = items
                .iter()
                .filter_map(|v| match v {
                    CborValue::Bytes(b) => Some(b.len()),
                    _ => None,
                })
                .collect();
            format!("{}-cert chain, sizes={:?}", sizes.len(), sizes)
        }
        other => format!("unexpected shape: {other:?}"),
    }
}

fn summarise_rekor(data: &[u8]) -> String {
    let value: CborValue = match ciborium::de::from_reader(data) {
        Ok(v) => v,
        Err(e) => return format!("decode error: {e}"),
    };
    let map = match value {
        CborValue::Map(m) => m,
        other => return format!("unexpected shape: {other:?}"),
    };
    let mut log_id = "<absent>".to_string();
    let mut log_index = "<absent>".to_string();
    let mut has_proof = false;
    for (k, v) in &map {
        let key = match k {
            CborValue::Text(t) => t.as_str(),
            _ => continue,
        };
        match (key, v) {
            ("logID", CborValue::Text(t)) => log_id = t.clone(),
            ("logIndex", CborValue::Integer(i)) => {
                let raw: i128 = (*i).into();
                log_index = raw.to_string();
            }
            ("inclusionProof", _) => has_proof = true,
            _ => {}
        }
    }
    format!(
        "logID={} logIndex={} inclusionProof={}",
        log_id,
        log_index,
        if has_proof { "present" } else { "absent" }
    )
}

fn render_sig_principal(p: &fc_signature::Principal) -> String {
    match p {
        fc_signature::Principal::DidWeb(v) => format!("did:web:{v}"),
        fc_signature::Principal::DidKey(v) => format!("did:key:{v}"),
        fc_signature::Principal::Spiffe(v) => format!("spiffe:{v}"),
        fc_signature::Principal::Opaque(v) => format!("opaque:{v}"),
    }
}

fn mock_pem_cert(seed: u8) -> String {
    // pem::parse accepts any valid PEM framing; content is opaque.
    let body = STANDARD.encode([seed; 48]);
    format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n")
}
