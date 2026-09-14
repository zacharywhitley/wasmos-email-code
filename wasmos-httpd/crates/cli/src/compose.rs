//! `wasmos compose <plan> --output composed.wasm` — compose several
//! WebAssembly components into one, driven by a [`PlanV1`] file.
//!
//! Uses `compose-core` from the sibling
//! `webassembly-component-orchestration` repo as a library. The
//! composition primitive is `wac-graph` (WIT-level, preserves resource
//! type identity across plug/socket boundaries — raw `wasm-compose`
//! does not). Output is a valid `wasi:http/proxy` component that
//! `wasmos http serve` runs unchanged.
//!
//! Gated behind the `compose` Cargo feature so wasmos-cli still builds
//! for users without the sibling checkout (compose-core is a path dep,
//! not a published crate). When the feature is off this module is not
//! compiled and the subcommand disappears from `wasmos --help`.
//!
//! Deferred to a later round (round-11 tracker): resolving component
//! sources over `git://`, `oci://`, or `https://`. Round 9 only reads
//! `file://` and bare/relative paths from the local filesystem.

use anyhow::{anyhow, Context, Result};
use clap::Args as ClapArgs;
use compose_core::blobs::{compute_digest, BlobStore};
use compose_core::emit::EmitHandler;
use compose_core::events::EventCollector;
use compose_core::plan::{self, compute_plan_digest};
use compose_core::types::PlanV1;
use std::fs;
use std::path::{Path, PathBuf};

/// `wasmos compose` — compose several components into one.
#[derive(ClapArgs, Debug)]
pub struct Args {
    /// Path to a composition plan. Extension picks the parser:
    /// `.cbor` (canonical CBOR, produced by `compose_core::plan::serialize`),
    /// `.json` (serde default JSON encoding of `PlanV1`), or `.toml`.
    pub plan: PathBuf,

    /// Where to write the composed `.wasm`.
    #[arg(long, short = 'o')]
    pub output: PathBuf,

    /// Directory to use as the file-backed BlobStore (content-addressed
    /// by SHA-256). Component sources named in the plan are ingested
    /// here, and the composed artifact itself is stored under its own
    /// digest before being copied to `--output`.
    #[arg(long, default_value = "./.wasmos/compose/blobs")]
    pub blob_dir: PathBuf,
}

/// Maximum blob size accepted by the BlobStore. 512 MiB is well above
/// any wasi:http/proxy component we're realistically going to compose
/// and matches the sibling orchestrator's default in host crates.
const BLOB_MAX_BYTES: u64 = 512 * 1024 * 1024;

pub fn run(args: Args) -> Result<()> {
    // 1. Load and parse the plan.
    let plan_bytes = fs::read(&args.plan)
        .with_context(|| format!("reading plan file {}", args.plan.display()))?;
    let plan = parse_plan(&args.plan, &plan_bytes)?;

    // Print the plan digest at info level for reproducibility hints.
    // compose-core computes this as SHA-256 of the canonical CBOR
    // encoding, so it's invariant across JSON/TOML/CBOR representations
    // of the same logical plan.
    let plan_digest = compute_plan_digest(&plan)
        .map_err(|e| anyhow!("compute plan digest: {}", e))?;
    tracing::info!(plan_digest = %hex::encode(&plan_digest), "loaded composition plan");

    // 2. Open the BlobStore.
    fs::create_dir_all(&args.blob_dir)
        .with_context(|| format!("creating blob dir {}", args.blob_dir.display()))?;
    let blobs = BlobStore::new(args.blob_dir.clone(), BLOB_MAX_BYTES)
        .with_context(|| format!("opening blob store at {}", args.blob_dir.display()))?;

    // 3. Ingest each component source file into the CAS and verify
    //    the plan's digest matches the file's actual contents. A source
    //    of `None` means "the caller pre-populated the blob store" —
    //    skip ingest and trust that validate_blobs will catch a missing
    //    blob later.
    for comp in &plan.components {
        let Some(source) = comp.source.as_deref() else {
            continue;
        };
        let src_path = resolve_source(&args.plan, source)?;
        let bytes = fs::read(&src_path).with_context(|| {
            format!(
                "reading component {} source {}",
                comp.id,
                src_path.display()
            )
        })?;
        let file_digest = compute_digest(&bytes);
        if file_digest != comp.digest {
            return Err(anyhow!(
                "plan digest {} != file digest {} for component {} ({})",
                hex::encode(&comp.digest),
                hex::encode(&file_digest),
                comp.id,
                src_path.display(),
            ));
        }
        blobs
            .put(&bytes)
            .map_err(|e| anyhow!("staging component {} into blob store: {}", comp.id, e))?;
    }

    // 4. Compose. EmitHandler validates the plan (schema, graph,
    //    bindings, linkage, blob availability, explicit exports)
    //    before calling wac-graph, so any authoring bug fails here
    //    with a structured Error.
    let events = EventCollector::default();
    let cache_dir = args.blob_dir.join("cache");
    let emitter = EmitHandler::new(blobs.clone(), events, cache_dir);
    let result = emitter
        .compose(&plan)
        .map_err(|e| anyhow!("compose: {}", e))?;

    // 5. Retrieve the composed bytes (they were stored in the CAS by
    //    compose()) and write them to --output.
    let composed = blobs
        .get(&result.digest)
        .map_err(|e| anyhow!("reading composed artifact from blob store: {}", e))?;

    if let Some(parent) = args.output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating output dir {}", parent.display()))?;
        }
    }
    fs::write(&args.output, &composed)
        .with_context(|| format!("writing composed artifact to {}", args.output.display()))?;

    // 6. User-facing summary on stderr — stdout is reserved for
    //    machine-consumable output if we ever add it. Matches the
    //    format documented in the round-9 spec.
    eprintln!("composed {}", args.output.display());
    eprintln!("  digest    {}", hex::encode(&result.digest));
    eprintln!("  size      {}", result.size);
    eprintln!("  emit_key  {}", hex::encode(&result.emit_key));

    Ok(())
}

/// Dispatch plan parsing by file extension. Consolidated so the error
/// message ("only .cbor, .json, .toml accepted") lives in one place.
fn parse_plan(path: &Path, bytes: &[u8]) -> Result<PlanV1> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "cbor" => plan::deserialize(bytes)
            .map_err(|e| anyhow!("parse plan (cbor) from {}: {}", path.display(), e)),
        "json" => serde_json::from_slice::<PlanV1>(bytes)
            .with_context(|| format!("parse plan (json) from {}", path.display())),
        "toml" => {
            let text = std::str::from_utf8(bytes)
                .with_context(|| format!("plan {} is not valid UTF-8", path.display()))?;
            toml::from_str::<PlanV1>(text)
                .with_context(|| format!("parse plan (toml) from {}", path.display()))
        }
        other => Err(anyhow!(
            "unsupported plan extension {:?} — accepted: .cbor, .json, .toml",
            other
        )),
    }
}

/// Resolve a `ComponentSpec.source` string to an on-disk path.
///
/// * `file://…` — strip the scheme; treat the remainder as an absolute
///   path (matching the standard `file://` URI shape without host).
/// * Bare or relative path — resolve relative to the plan file's
///   directory so plans stay portable across cwds.
/// * `git://`, `oci://`, `https://` (and any other scheme) — reject
///   with a message pointing at the round-11 tracker rather than
///   silently trying and failing at the wire.
fn resolve_source(plan_path: &Path, source: &str) -> Result<PathBuf> {
    if let Some(rest) = source.strip_prefix("file://") {
        // `file:///abs/path/x.wasm` → `rest = /abs/path/x.wasm`.
        // `file://relative/path` (no leading slash after scheme) →
        // treat as relative to the plan file. This is a courtesy for
        // hand-written plans; strict URI would require an authority.
        let p = PathBuf::from(rest);
        if p.is_absolute() {
            Ok(p)
        } else {
            Ok(plan_dir(plan_path).join(p))
        }
    } else if source.contains("://") {
        // Any other scheme is a remote source. Round-9 only handles
        // local filesystem; git/oci/https resolution is spec'd for
        // round 11.
        Err(anyhow!(
            "component source {:?} uses a remote scheme; remote fetch is a round-11 feature. \
             Vendor the .wasm locally and reference it as file://… or a relative path.",
            source,
        ))
    } else {
        // Bare path: resolve relative to the plan file's directory.
        let p = PathBuf::from(source);
        if p.is_absolute() {
            Ok(p)
        } else {
            Ok(plan_dir(plan_path).join(p))
        }
    }
}

fn plan_dir(plan_path: &Path) -> PathBuf {
    plan_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use compose_core::types::{ComponentSpec, ImportBinding, Policy};
    use tempfile::tempdir;

    /// Minimal but valid WebAssembly component header. Same 8 bytes
    /// compose-core's own tests use — wasmparser accepts it; wasmtime
    /// 47 loads it as an empty Component.
    fn minimal_component() -> Vec<u8> {
        vec![0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]
    }

    #[test]
    fn resolve_source_file_scheme_absolute() {
        let plan = PathBuf::from("/somewhere/plan.json");
        let r = resolve_source(&plan, "file:///abs/x.wasm").unwrap();
        assert_eq!(r, PathBuf::from("/abs/x.wasm"));
    }

    #[test]
    fn resolve_source_bare_relative_is_relative_to_plan() {
        let plan = PathBuf::from("/somewhere/plan.json");
        let r = resolve_source(&plan, "leaf.wasm").unwrap();
        assert_eq!(r, PathBuf::from("/somewhere/leaf.wasm"));
    }

    #[test]
    fn resolve_source_rejects_remote_schemes() {
        let plan = PathBuf::from("/somewhere/plan.json");
        for s in [
            "git://github.com/x/y",
            "oci://registry.example/foo:v1",
            "https://example.com/x.wasm",
        ] {
            let err = resolve_source(&plan, s).unwrap_err().to_string();
            assert!(err.contains("round-11"), "source {} gave: {}", s, err);
        }
    }

    #[test]
    fn parse_plan_dispatches_on_extension() {
        // Build a trivial plan and round-trip it through each format.
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: vec![0u8; 32],
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy::default(),
            linkage: Default::default(),
            explicit_exports: vec![],
        };
        let json = serde_json::to_vec(&plan).unwrap();
        let out = parse_plan(Path::new("p.json"), &json).unwrap();
        assert_eq!(out.root, "root");

        let cbor = plan::serialize(&plan).unwrap();
        let out = parse_plan(Path::new("p.cbor"), &cbor).unwrap();
        assert_eq!(out.root, "root");

        let toml_text = toml::to_string(&plan).unwrap();
        let out = parse_plan(Path::new("p.toml"), toml_text.as_bytes()).unwrap();
        assert_eq!(out.root, "root");

        let err = parse_plan(Path::new("p.yaml"), b"anything").unwrap_err();
        assert!(err.to_string().contains(".cbor, .json, .toml"));
    }

    #[test]
    fn digest_mismatch_between_plan_and_file_is_a_hard_error() {
        // End-to-end via `run()`: stage a component file with a
        // deliberately-wrong digest in the plan and expect a
        // structured "plan digest ... != file digest ..." error.
        let dir = tempdir().unwrap();
        let root_wasm = dir.path().join("root.wasm");
        fs::write(&root_wasm, minimal_component()).unwrap();

        // Deliberately wrong digest — all zeros.
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: vec![0u8; 32],
                source: Some(format!("file://{}", root_wasm.display())),
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy::default(),
            linkage: Default::default(),
            explicit_exports: vec![],
        };
        let plan_path = dir.path().join("plan.json");
        fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();

        let args = Args {
            plan: plan_path,
            output: dir.path().join("out.wasm"),
            blob_dir: dir.path().join("blobs"),
        };
        let err = run(args).unwrap_err().to_string();
        assert!(err.contains("plan digest"), "err was: {}", err);
        assert!(err.contains("file digest"), "err was: {}", err);
    }

    #[test]
    fn single_component_round_trip_is_deterministic() {
        // Composing a single-component plan (no bindings, no explicit
        // exports) round-trips the component bytes unchanged. Doing it
        // twice with different blob dirs (so the emit-cache doesn't
        // trivially hit) must produce byte-identical output — that's
        // the whole determinism claim.
        let bytes = minimal_component();
        let digest = compute_digest(&bytes);

        let make = |work: &Path| -> Vec<u8> {
            let src = work.join("root.wasm");
            fs::write(&src, &bytes).unwrap();
            let plan = PlanV1 {
                version: "1".into(),
                root: "root".into(),
                components: vec![ComponentSpec {
                    id: "root".into(),
                    digest: digest.clone(),
                    source: Some(format!("file://{}", src.display())),
                }],
                bindings: vec![],
                secrets: vec![],
                policy: Policy::default(),
                linkage: Default::default(),
                explicit_exports: vec![],
            };
            let plan_path = work.join("plan.json");
            fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
            let out = work.join("out.wasm");
            run(Args {
                plan: plan_path,
                output: out.clone(),
                blob_dir: work.join("blobs"),
            })
            .unwrap();
            fs::read(&out).unwrap()
        };

        let dir_a = tempdir().unwrap();
        let dir_b = tempdir().unwrap();
        let a = make(dir_a.path());
        let b = make(dir_b.path());
        assert_eq!(a, b, "two composes of the same single-component plan must match");
        assert_eq!(a, bytes, "single-component plan should surface the root bytes");
    }

    /// End-to-end sanity that a composed artifact loads under
    /// wasmos-httpd's own wasmtime 47, even though compose-core's
    /// wac-graph is pinned against wasmtime 46. Component Model bytes
    /// are wasmtime-version-independent — this test locks that in.
    #[test]
    fn composed_artifact_loads_under_wasmtime_47() {
        let bytes = minimal_component();
        let digest = compute_digest(&bytes);

        let work = tempdir().unwrap();
        let src = work.path().join("root.wasm");
        fs::write(&src, &bytes).unwrap();
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest,
                source: Some(format!("file://{}", src.display())),
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy::default(),
            linkage: Default::default(),
            explicit_exports: vec![],
        };
        let plan_path = work.path().join("plan.json");
        fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
        let out = work.path().join("out.wasm");
        run(Args {
            plan: plan_path,
            output: out.clone(),
            blob_dir: work.path().join("blobs"),
        })
        .unwrap();

        let composed = fs::read(&out).unwrap();
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        let engine = wasmtime::Engine::new(&cfg).unwrap();
        wasmtime::component::Component::new(&engine, &composed)
            .expect("composed bytes must load as a Component in wasmtime 47");
    }
}
