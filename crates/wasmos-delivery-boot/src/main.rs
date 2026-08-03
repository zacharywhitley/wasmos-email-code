//! `wasmos-boot` — native embedder CLI for the WasmOS delivery
//! layer. The provision-mode counterpart to the JS shim's `boot()`.
//!
//! ```text
//! wasmos-boot \
//!     --manifest-url URL \
//!     --cas-origin URL \
//!     [--cache-dir DIR] \
//!     [--snapshot-dir DIR] \
//!     [--trust KID=HEX32 [--trust KID=HEX32 ...]] \
//!     [--allow-unsigned] \
//!     [--summary-json]
//! ```
//!
//! Pipeline:
//!
//! 1. Fetch the manifest network-first.
//! 2. Look up the snapshot store (if `--snapshot-dir` given).
//! 3. On snapshot miss: fetch the signature envelope, verify
//!    against the trust root, walk digests, store snapshot.
//! 4. Resolve every digest through `Composed(FsCache, HttpSource)`
//!    — cache-first with HTTPS fallback.
//! 5. Print a summary (human by default; `--summary-json` emits
//!    machine-readable JSON to stdout for CI/scripting).
//!
//! Exit codes: 0 on success, 1 on expected error (bad args,
//! network failure, signature failure, resolve failure), 2 on
//! unexpected.

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use ed25519_dalek::VerifyingKey;
use wasmos_artifact_cache::{ArtifactSource, Composed, FsCache};
use wasmos_artifact_cache_http::HttpSource;
use wasmos_artifact_resolver::resolve_manifest;
use wasmos_manifest_codec::{
    parse, signature::verify as verify_signature, walk_digests, Envelope, TrustRoot,
};
use wasmos_snapshot_cache::{
    FsSnapshotStore, Snapshot, SnapshotKey, SnapshotStore,
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return ExitCode::SUCCESS;
    }
    match parse_args(&args) {
        Ok(cli) => match run(&cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("wasmos-boot: {msg}");
                ExitCode::from(1)
            }
        },
        Err(msg) => {
            eprintln!("wasmos-boot: {msg}");
            print_usage();
            ExitCode::from(1)
        }
    }
}

fn print_usage() {
    eprintln!(
        "\
wasmos-boot — provision-mode delivery-layer boot (ADR-0017)

USAGE:
    wasmos-boot --manifest-url URL --cas-origin URL [FLAGS]

REQUIRED:
    --manifest-url URL          absolute URL of the manifest JSON
    --cas-origin URL            CAS origin, e.g. https://cas.example.com

FLAGS:
    --cache-dir DIR             filesystem CAS cache root (else memory-only)
    --snapshot-dir DIR          snapshot-cache directory (else no snapshot)
    --trust KID=HEX32           Ed25519 public key (32 bytes hex); repeatable
    --allow-unsigned            accept unsigned manifests (default: require)
    --signature-url URL         override signature URL (default: <manifest>.sig)
    --summary-json              emit machine-readable JSON to stdout

Exit codes: 0 ok, 1 expected error, 2 unexpected error.\
        "
    );
}

struct Cli {
    manifest_url: String,
    cas_origin: String,
    cache_dir: Option<PathBuf>,
    snapshot_dir: Option<PathBuf>,
    trust: Vec<(String, [u8; 32])>,
    allow_unsigned: bool,
    signature_url: Option<String>,
    summary_json: bool,
}

fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut manifest_url: Option<String> = None;
    let mut cas_origin: Option<String> = None;
    let mut cache_dir: Option<PathBuf> = None;
    let mut snapshot_dir: Option<PathBuf> = None;
    let mut trust: Vec<(String, [u8; 32])> = Vec::new();
    let mut allow_unsigned = false;
    let mut signature_url: Option<String> = None;
    let mut summary_json = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let take = |i: usize| -> Result<&String, String> {
            args.get(i + 1)
                .ok_or_else(|| format!("missing value for `{arg}`"))
        };
        match arg.as_str() {
            "--manifest-url" => {
                manifest_url = Some(take(i)?.clone());
                i += 2;
            }
            "--cas-origin" => {
                cas_origin = Some(take(i)?.clone());
                i += 2;
            }
            "--cache-dir" => {
                cache_dir = Some(PathBuf::from(take(i)?));
                i += 2;
            }
            "--snapshot-dir" => {
                snapshot_dir = Some(PathBuf::from(take(i)?));
                i += 2;
            }
            "--trust" => {
                let v = take(i)?;
                let (kid, hex_str) = v
                    .split_once('=')
                    .ok_or_else(|| format!("--trust expects KID=HEX, got `{v}`"))?;
                let bytes =
                    hex::decode(hex_str).map_err(|e| format!("--trust hex decode: {e}"))?;
                if bytes.len() != 32 {
                    return Err(format!(
                        "--trust key must be 32 bytes (64 hex chars); got {}",
                        bytes.len()
                    ));
                }
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&bytes);
                trust.push((kid.to_string(), arr));
                i += 2;
            }
            "--allow-unsigned" => {
                allow_unsigned = true;
                i += 1;
            }
            "--signature-url" => {
                signature_url = Some(take(i)?.clone());
                i += 2;
            }
            "--summary-json" => {
                summary_json = true;
                i += 1;
            }
            other => return Err(format!("unknown flag `{other}`")),
        }
    }

    Ok(Cli {
        manifest_url: manifest_url.ok_or("--manifest-url is required")?,
        cas_origin: cas_origin.ok_or("--cas-origin is required")?,
        cache_dir,
        snapshot_dir,
        trust,
        allow_unsigned,
        signature_url,
        summary_json,
    })
}

struct Summary {
    manifest_name: Option<String>,
    verified_kid: Option<String>,
    snapshot: &'static str,
    digest_count: usize,
    total_bytes: usize,
}

fn run(cli: &Cli) -> Result<(), String> {
    // ---- 1. fetch manifest ---------------------------------------------
    let manifest_bytes = http_get(&cli.manifest_url, Duration::from_secs(30))
        .map_err(|e| format!("manifest fetch: {e}"))?;
    let manifest = parse(&manifest_bytes).map_err(|e| format!("manifest parse: {e}"))?;

    // ---- 2. snapshot lookup --------------------------------------------
    let snapshot_store = cli
        .snapshot_dir
        .as_ref()
        .map(|p| FsSnapshotStore::open(p).map_err(|e| format!("snapshot dir: {e}")))
        .transpose()?;
    let snapshot_key = SnapshotKey::from_manifest_bytes(&manifest_bytes);
    let cached = if let Some(store) = &snapshot_store {
        store.get(&snapshot_key).map_err(|e| format!("snapshot get: {e}"))?
    } else {
        None
    };

    // ---- 3. signature verify (skip on snapshot hit) --------------------
    let (verified_kid, digests, snapshot_outcome): (Option<String>, Vec<String>, &'static str) =
        if let Some(cached_snapshot) = cached {
            (
                cached_snapshot.verified_kid,
                cached_snapshot.digest_closure,
                "hit",
            )
        } else {
            let trust_root = build_trust_root(&cli.trust)
                .map_err(|e| format!("trust root: {e}"))?;
            let verified = verify_or_policy(
                &manifest_bytes,
                cli.signature_url.as_deref(),
                &cli.manifest_url,
                &trust_root,
                cli.allow_unsigned,
            )?;
            let digests = walk_digests(&manifest);
            if let Some(store) = &snapshot_store {
                let mut snap = Snapshot::new(manifest_bytes.clone());
                snap.verified_kid.clone_from(&verified);
                snap.digest_closure.clone_from(&digests);
                store
                    .put(&snapshot_key, &snap)
                    .map_err(|e| format!("snapshot put: {e}"))?;
            }
            let outcome = if snapshot_store.is_some() { "miss" } else { "disabled" };
            (verified, digests, outcome)
        };

    // ---- 4. resolve digest closure -------------------------------------
    let source = build_source(cli.cache_dir.as_ref(), &cli.cas_origin)?;
    let resolved = resolve_manifest(&manifest, &*source)
        .map_err(|e| format!("resolve: {e}"))?;
    // If we came from a snapshot, walk_digests wasn't rerun; the
    // resolver's own walk covers the same closure, so we don't need
    // to cross-check counts here — but we DO want to report the count
    // the snapshot recorded for accuracy against a hit.
    let digest_count = digests.len().max(resolved.len());
    let total_bytes: usize = resolved.values().map(Vec::len).sum();

    // ---- 5. summary ----------------------------------------------------
    let summary = Summary {
        manifest_name: manifest.name.clone(),
        verified_kid,
        snapshot: snapshot_outcome,
        digest_count,
        total_bytes,
    };

    if cli.summary_json {
        let json = serde_json::json!({
            "manifest_name": summary.manifest_name,
            "verified_kid": summary.verified_kid,
            "snapshot": summary.snapshot,
            "digest_count": summary.digest_count,
            "total_bytes": summary.total_bytes,
        });
        println!("{json}");
    } else {
        println!(
            "manifest:     {}",
            summary.manifest_name.as_deref().unwrap_or("(unnamed)")
        );
        println!(
            "verified-by:  {}",
            summary.verified_kid.as_deref().unwrap_or("(unsigned)")
        );
        println!("snapshot:     {}", summary.snapshot);
        println!("digests:      {}", summary.digest_count);
        println!("bytes:        {}", summary.total_bytes);
    }

    Ok(())
}

fn build_trust_root(pairs: &[(String, [u8; 32])]) -> Result<TrustRoot, String> {
    let mut trust = TrustRoot::new();
    for (kid, key_bytes) in pairs {
        let key = VerifyingKey::from_bytes(key_bytes)
            .map_err(|e| format!("kid `{kid}`: {e}"))?;
        trust.insert(kid.clone(), key);
    }
    Ok(trust)
}

fn verify_or_policy(
    manifest_bytes: &[u8],
    signature_url: Option<&str>,
    manifest_url: &str,
    trust: &TrustRoot,
    allow_unsigned: bool,
) -> Result<Option<String>, String> {
    if trust.is_empty() {
        if allow_unsigned {
            return Ok(None);
        }
        return Err(
            "signature required but no --trust key was configured (or pass --allow-unsigned)"
                .into(),
        );
    }

    let sig_url = signature_url.map_or_else(
        || format!("{manifest_url}.sig"),
        str::to_string,
    );
    let sig_bytes = match http_get(&sig_url, Duration::from_secs(30)) {
        Ok(b) => b,
        Err(e) if allow_unsigned => {
            eprintln!("wasmos-boot: warning: signature fetch failed ({e}); proceeding unsigned");
            return Ok(None);
        }
        Err(e) => return Err(format!("signature fetch: {e}")),
    };

    let envelope: Envelope =
        serde_json::from_slice(&sig_bytes).map_err(|e| format!("signature envelope: {e}"))?;
    let kid = verify_signature(&envelope, manifest_bytes, trust)
        .map_err(|e| format!("signature verify: {e}"))?;
    Ok(Some(kid))
}

fn build_source(
    cache_dir: Option<&PathBuf>,
    cas_origin: &str,
) -> Result<Box<dyn ArtifactSource>, String> {
    let http = HttpSource::new(cas_origin);
    if let Some(dir) = cache_dir {
        let fs = FsCache::open(dir).map_err(|e| format!("cache dir: {e}"))?;
        // Cache-first, HTTPS fallback. `.with_cache()` puts the
        // FsCache in populate-backwards position: a network hit
        // writes the bytes back into the fs cache so subsequent
        // boots (and other digests in the same run) find them
        // locally without a network round trip.
        let composed = Composed::new()
            .with_cache(Box::new(fs))
            .with_source(Box::new(http));
        Ok(Box::new(composed))
    } else {
        Ok(Box::new(http))
    }
}

fn http_get(url: &str, timeout: Duration) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new().timeout(timeout).build();
    let response = agent
        .get(url)
        .call()
        .map_err(|e| format!("GET {url}: {e}"))?;
    let mut body = Vec::new();
    response
        .into_reader()
        .read_to_end(&mut body)
        .map_err(|e| format!("read body from {url}: {e}"))?;
    Ok(body)
}

