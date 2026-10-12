//! Native (non-wasm) body of `executorch-native-host`. See the crate
//! root docs for the end-to-end flow — this module is where the
//! wasmtime Engine / Linker / Store are actually stitched.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use clap::Parser;
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Cache, CacheConfig, Config, Engine, Store};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::p2::add_to_linker_sync;
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

#[cfg(feature = "executorch")]
use executorch_runtime_native_w48::{ExecutorchRuntimeHost, GraphLoaderHost, SessionCache};
#[cfg(feature = "executorch")]
use tvm_wasmtime::SharedTvmHost;

// ── CLI ─────────────────────────────────────────────────────────────

#[derive(Parser, Debug)]
#[command(
    name = "executorch-native-host",
    about = "Wasmtime host for the wasi-nn-executorch composed smoke wasm. Satisfies host:executorch-runtime@0.1.0 natively via the executorch crate."
)]
struct Args {
    /// Path to the composed wasm produced by
    /// `scripts/compose-wasi-nn-executorch-cpu.sh` (usually
    /// `target/wasm32-wasip1/release/inflect.composed.wasi-nn-executorch-native.wasm`).
    #[arg(long)]
    component: PathBuf,

    /// Path to the `.pte` model fixture, INSIDE the guest preopen —
    /// i.e. the path the smoke wasm will pass to `std::fs::read`.
    /// Combined with `--dir` this is typically something like
    /// `/models/mobilenet_v2.pte`.
    ///
    /// Also accepts a `model://<namespace>/<name>[@<revision>]`
    /// reference. When the path starts with `model://`, the host
    /// resolves it against the `--cognition-cache` CAS at boot: the
    /// first artifact matching optional `--model-runtime` /
    /// `--model-precision` constraints is picked, its object path in
    /// the CAS is computed, and `--model` is rewritten to
    /// `/cognition-cache/objects/sha256/<aa>/<bb>/<hex>?encoding=
    /// <runtime>`. `--cognition-cache` is required in this mode. See
    /// `docs/xet-wasm-integration.md` for the resolver flow.
    #[arg(long)]
    model: String,

    /// Constraint filter for `model://` refs — matched against the
    /// manifest's ArtifactRecord.runtime (e.g. `onnx`, `tflite`,
    /// `pytorch`). Ignored when `--model` is a plain path.
    #[arg(long, value_name = "RUNTIME")]
    model_runtime: Option<String>,

    /// Constraint filter for `model://` refs — matched against the
    /// manifest's ArtifactRecord.precision (e.g. `fp32`, `fp16`).
    /// Ignored when `--model` is a plain path.
    #[arg(long, value_name = "PRECISION")]
    model_precision: Option<String>,

    /// Trust-gate: when set with `--trusted-key`, the model:// resolver
    /// only accepts artifacts carrying at least one SignedCertification
    /// whose signer is one of the trusted keys AND whose policy
    /// (CertificationPolicy::require_certified() — status=Certified)
    /// is satisfied. Otherwise resolve fails with a clear error.
    ///
    /// Off by default so pre-signing manifests still resolve.
    #[arg(long)]
    require_certification: bool,

    /// Trusted ed25519 verifying key for the require-certification
    /// trust gate. Accepts either a bare 64-char hex string or the
    /// `ed25519:<hex>` prefixed form emitted by
    /// `cognition-cert keygen --out <path>` (reads .pub file contents
    /// if a file path is passed). Repeatable — pass once per trusted
    /// signer.
    #[arg(long, value_name = "KEY_OR_PATH")]
    trusted_key: Vec<String>,

    /// Path to the input tensor bytes fixture, INSIDE the guest
    /// preopen (raw fp32 little-endian, sized to the model). E.g.
    /// `/models/mobilenet_v2_sample.bin`. Ignored when `--image` is
    /// set (the image-classify smoke discovers input bytes via
    /// wasmos:image decode, not from a pre-baked tensor file).
    #[arg(long, default_value = "")]
    input: String,

    /// Path to an image file, INSIDE the guest preopen. When set,
    /// swaps the argv shape to `[prog, image, model]` — matches the
    /// wasi-nn-image-classify-smoke's driver contract, which takes
    /// `classify(image-path, model-path)` (opposite of the
    /// executorch/ORT smokes' `model, input` order). `--image` is
    /// mutually exclusive with the default `--model, --input` argv;
    /// if `--image` is set, `--input` is ignored and `--model`
    /// becomes the model path.
    ///
    /// Follow-up planned in the bench script header comment: rename
    /// this binary to `wasi-nn-native-host` when it serves >2
    /// primitives so the CLI arg names stop mentioning ExecuTorch
    /// specifics.
    #[arg(long)]
    image: Option<String>,

    /// Preopen a host directory into the guest, `HOST[:GUEST]`. If
    /// `:GUEST` is omitted the guest sees the same path as the host.
    /// Repeatable — pass once per preopen. The fixture directory
    /// should typically be preopened at `/models`.
    #[arg(long = "dir", value_name = "HOST[:GUEST]", num_args = 1..)]
    dirs: Vec<String>,

    /// Delegate hint forwarded to the smoke wasm via the
    /// `WASI_NN_EXECUTORCH_SMOKE_TARGET` env var. Accepted values:
    /// `cpu`, `xnnpack`, `gpu`, `coreml`, `metal`, `mps`, `vulkan`,
    /// `gpu-auto`. Empty / omitted → the smoke defaults to `cpu`.
    /// The .pte's own partitioning ultimately decides which backend
    /// runs which subgraph; this is a hint only.
    #[arg(long)]
    delegate: Option<String>,

    /// Iterations to run inside a single host process. Emits one
    /// `RUN:` line per iteration on stdout for the bench harness to
    /// aggregate. Defaults to 1 (single-shot smoke); the bench script
    /// still typically launches the host N times for cold-process
    /// isolation, but for warm-inside-one-process measurements this
    /// is the knob.
    #[arg(long, default_value_t = 1)]
    runs: u32,

    /// Extra env pass-through — `KEY=VALUE`. Repeatable. Any
    /// `WASI_NN_EXECUTORCH_SMOKE_*` variables the smoke reads (see
    /// `crates/wasi-nn-executorch-mobilenet-smoke/src/lib.rs`) can
    /// also be surfaced through --model / --input / --delegate
    /// directly; --env is the escape hatch for anything else.
    #[arg(long = "env", value_name = "KEY=VALUE")]
    envs: Vec<String>,

    /// Wire wasmtime's built-in code-cache at PATH so
    /// `Component::from_file` becomes a fast deserialize on a cache
    /// hit (typical drop: ~613 ms cold -> <50 ms warm on 15-25 MB
    /// inference components). The special value `default` selects
    /// wasmtime's own project-dirs location (`~/Library/Caches/*`
    /// on macOS, `~/.cache/*` on Linux). Env var
    /// `EXECUTORCH_NATIVE_HOST_CACHE_DIR` is the flag-free
    /// equivalent — CLI wins when both are set. Off by default;
    /// leaving it unset preserves byte-identical pre-mitigation
    /// behavior. Cache key is content-addressed (SHA of wasm bytes
    /// + hash of every wasmtime compile setting), so a wasmtime
    /// upgrade or config change invalidates entries automatically.
    #[arg(long, value_name = "PATH")]
    cache_dir: Option<String>,

    /// xet-wasm cognition model store cache root (host-side path). When
    /// set, this directory is preopened into the guest at `/cognition-cache`
    /// AND `COGNITION_CACHE=/cognition-cache` is added to the guest
    /// environment. Composed artifacts that wac-plug
    /// `cognition-model-component` pick up both — the component reads
    /// the env, the wasi:filesystem preopen backs its CAS ops.
    ///
    /// The directory is auto-created if missing (mkdir -p). Same layout
    /// as `cognition-store`: `{root}/objects/sha256/<aa>/<bb>/<hex>` +
    /// `{root}/manifests/<hash>.cbor`.
    ///
    /// Composes ADDITIVELY with `--dir` — passing both is fine, and the
    /// existing `--model` / `--image` preopens are unchanged. Non-model-
    /// store lanes (any existing smoke that reads model bytes off
    /// `--dir` directly) never touch this preopen.
    #[arg(long, value_name = "PATH")]
    cognition_cache: Option<PathBuf>,
}

// ── model:// resolver ───────────────────────────────────────────────
//
// When `--model` starts with `model://`, look up the manifest in the
// cognition cache, pick the first ArtifactRecord matching optional
// runtime/precision filters, and rewrite `--model` to the object's
// path inside the /cognition-cache preopen. Downstream code sees a
// standard file path with an `?encoding=<runtime>` suffix — same
// shape the smoke consumers already parse.

fn resolve_model_ref_arg(args: &mut Args) -> Result<()> {
    let raw = args.model.clone();
    let (ref_part, existing_query) = match raw.split_once('?') {
        Some((r, q)) => (r.to_string(), Some(q.to_string())),
        None => (raw.clone(), None),
    };
    if !ref_part.starts_with("model://") {
        return Ok(());
    }
    let cache_root = args.cognition_cache.as_ref().ok_or_else(|| {
        anyhow!(
            "--model uses model:// scheme but --cognition-cache is not set — the CAS \
             preopen is required to resolve refs"
        )
    })?;
    let rest = &ref_part["model://".len()..];
    let (ns, rest) = rest.split_once('/').ok_or_else(|| {
        anyhow!("--model {ref_part}: expected model://<namespace>/<name>[@<revision>]")
    })?;
    let (name, revision) = match rest.split_once('@') {
        Some((n, r)) => (n.to_string(), Some(r.to_string())),
        None => (rest.to_string(), None),
    };
    let model_ref = cognition_model::ModelRef::new(ns.to_string(), name, revision);

    let cache_root = cache_root.clone();
    let runtime_filter = args.model_runtime.clone();
    let precision_filter = args.model_precision.clone();
    let require_certification = args.require_certification;
    let trusted_keys = args.trusted_key.clone();
    let (object_path, runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("tokio runtime for model:// resolve")?
        .block_on(async move {
            let store = cognition_store::LocalStore::open(cache_root)
                .await
                .with_context(|| format!("LocalStore::open for {model_ref}"))?;
            let manifest = store
                .get_manifest(&model_ref)
                .await
                .with_context(|| format!("get_manifest {model_ref}"))?
                .ok_or_else(|| anyhow!("no manifest registered for {model_ref}"))?;
            let mut candidates = manifest.artifacts.iter();
            let artifact = candidates
                .find(|a| {
                    runtime_filter.as_deref().is_none_or(|r| a.runtime == r)
                        && precision_filter
                            .as_deref()
                            .is_none_or(|p| a.precision.as_deref() == Some(p))
                })
                .ok_or_else(|| {
                    anyhow!(
                        "no artifact in {model_ref} manifest matches runtime={:?} precision={:?}",
                        runtime_filter,
                        precision_filter,
                    )
                })?;

            // Trust-gate: when --require-certification is set, at least one
            // of the artifact's certifications MUST verify against the
            // trusted keyring AND satisfy the require_certified policy.
            if require_certification {
                use cognition_certification::{CertificationPolicy, KeyRing, VerifyingKey};
                let mut ring = KeyRing::new();
                for spec in &trusted_keys {
                    // Path or bare/prefixed hex. Path wins if the file exists.
                    let text = if std::path::Path::new(spec).exists() {
                        std::fs::read_to_string(spec)
                            .with_context(|| format!("read trusted-key file {spec}"))?
                            .trim()
                            .to_string()
                    } else {
                        spec.clone()
                    };
                    let key: VerifyingKey = text.parse().with_context(|| {
                        format!("parse trusted-key {spec:?} (expected ed25519:<hex> or 64-char hex)")
                    })?;
                    ring.add(key);
                }
                if ring.len() == 0 {
                    return Err(anyhow!(
                        "--require-certification set but no --trusted-key given — nothing to trust against"
                    ));
                }
                let policy = CertificationPolicy::require_certified();
                let mut any_ok = false;
                let mut last_err: Option<String> = None;
                for cert in &artifact.certifications {
                    match policy.allows(cert, &ring) {
                        Ok(_) => {
                            any_ok = true;
                            break;
                        }
                        Err(e) => {
                            last_err = Some(e.to_string());
                        }
                    }
                }
                if !any_ok {
                    return Err(anyhow!(
                        "trust-gate rejected artifact in {model_ref}: no certification satisfies policy \
                         (last error: {})",
                        last_err.as_deref().unwrap_or("no certifications on artifact"),
                    ));
                }
            }
            let hex = hex::encode(artifact.content.bytes());
            let algo = artifact.content.algo().name();
            let (aa, bb) = (&hex[..2], &hex[2..4]);
            let object_path = format!("/cognition-cache/objects/{algo}/{aa}/{bb}/{hex}");
            Ok::<_, anyhow::Error>((object_path, artifact.runtime.clone()))
        })?;

    // Rebuild args.model, preferring the caller's ?encoding= if
    // present (so `model://foo/bar@v1?encoding=onnx` picks the
    // caller's encoding hint over the manifest's runtime field).
    args.model = match existing_query {
        Some(q) => format!("{object_path}?{q}"),
        None => format!("{object_path}?encoding={runtime}"),
    };
    eprintln!(
        "executorch-native-host: resolved {ref_part} -> {} (runtime={runtime})",
        args.model
    );
    Ok(())
}

// ── HostState — the wasmtime store data ─────────────────────────────
//
// One ResourceTable shared across wasi:* resources (files, streams,
// pollables, ...) and the executorch primitive's `ExecutorchSession`
// resources. Wasmtime's ResourceTable is type-generic so heterogeneous
// resources coexist without conflict — same pattern the ORT / TVM
// wasmos-host-primitives impls use.
//
// This shape (single-table + WasiCtx) matches the documented
// wasmtime-wasi 47 recipe (see
// `wasmtime-wasi-47.0.2/src/view.rs` docstring).

pub struct HostState {
    ctx: WasiCtx,
    table: ResourceTable,
    /// v0.3 graph-handle retention. Every iteration in a multi-`--runs`
    /// process clones the same `SessionCache` into its `HostState` —
    /// the cache's internals are Arc-wrapped so all iterations
    /// observe the same content-hash → hydrated `Module` map. On a
    /// warm iteration `session::load` skips both the tempfile spool
    /// write AND `Module::new` + `module.load` (typically ~30-40 ms
    /// combined on a 14 MB `.pte`), closing much of the 12x/120x gap
    /// vs the native-Rust parity target (see
    /// `docs/executorch-adopt-v03-graph-retention.md`).
    ///
    /// `None` here would preserve v0.1/v0.2 byte-transparent behavior
    /// (no caching); we default to `Some(...)` because the whole
    /// point of this binary is to bench + run the adopt lane, and
    /// there is no correctness downside — cache hits are content-
    /// hash-keyed, so byte-identical `.pte` bytes reuse the same
    /// hydrated `Module`.
    #[cfg(feature = "executorch")]
    session_cache: SessionCache,
    /// Phase 5.1 — Tiered VM (tvm-wasm, NOT Apache TVM) host. Wired
    /// behind BOTH `host:graph-loader/loader` AND
    /// `host:executorch-runtime/runtime.session::load-by-handle(s)`
    /// so a handle graph-loader stores in a region can be read back
    /// on the runtime side. Every iteration's `HostState` is a fresh
    /// struct built from the caller-provided `SharedTvmHost` clone —
    /// the internals are Arc-wrapped, so all iterations observe the
    /// same region map. See
    /// `docs/tvm-tiered-vm-integration-plan.md` §Phase 5.
    ///
    /// Backward compat: the non-tiered composed artifact (built by
    /// `scripts/compose-wasi-nn-executorch-cpu.sh`) never touches the
    /// tiered path — its smoke consumer calls `graph::load([bytes])`,
    /// the satisfier's TIER magic check misses, and the concat path
    /// runs as before. This field is just standing by; it costs
    /// nothing at load time and is byte-transparent to that lane.
    ///
    /// Gated on the `executorch` feature: both consumers of the field
    /// live behind the executorch primitive, so a host built
    /// `--no-default-features` (executorch off) has no code path that
    /// reads it.
    #[cfg(feature = "executorch")]
    tvm_host: SharedTvmHost,
    /// `wasmos:image@0.1.0` per-instance context. Registered on the
    /// linker so composed artifacts from
    /// `scripts/compose-wasi-nn-image-classify-executorch.sh` (which
    /// import `wasmos:image/*`) instantiate natively. Non-image lanes
    /// never touch it — the linker registration is a no-op on
    /// artifacts that don't import the interface.
    image: wasmos_image_host::HostImageCtx,
    /// `wasi:http` context. Enables the wasi:http types + outgoing-
    /// handler interfaces on the linker. Wire is unconditional so a
    /// composed CAS artifact that imports wasi:http (as
    /// cognition-model-component grew to on the xet-wasm side)
    /// instantiates natively. Non-http lanes never touch it.
    http: wasmtime_wasi_http::WasiHttpCtx,
}

/// Build the standard [`HostState`] cognition's CLI uses. Embedders
/// with their own state struct can either wrap this or hand-roll a
/// HostState + wire `add_all_wasi_nn_primitives` around it.
///
/// Note: `artifact-service` is no longer part of `HostState`. As of
/// wasmos v0.3.0 the crate's wasmtime bindgen path is retired; the
/// abstraction handler installs directly onto the linker via
/// [`install_artifact_service_abstraction`] and holds its own state
/// (side-table of resolved artifacts) via an `Arc<SyncHostCall>`
/// captured in the linker's per-method closures. Nothing on the store
/// side needs to carry it.
#[cfg(feature = "executorch")]
pub fn build_host_state(
    ctx: WasiCtx,
    session_cache: SessionCache,
    tvm_host: SharedTvmHost,
) -> HostState {
    HostState::new(ctx, session_cache, tvm_host)
}

/// Builder variant for hosts built without the `executorch` feature.
///
/// Drops the `session_cache` + `tvm_host` params (both live behind
/// `executorch-runtime-native`) — the returned [`HostState`] omits the
/// corresponding fields and every executorch call site is compiled
/// out.  Callers that want the full trilateral+ shape should build
/// with the default features.
#[cfg(not(feature = "executorch"))]
pub fn build_host_state(ctx: WasiCtx) -> HostState {
    HostState::new(ctx)
}

/// Feature-agnostic entry point that constructs a [`HostState`] from
/// just a [`WasiCtx`], filling any executorch-only fields with
/// `Default::default()`.
///
/// Use this from downstream crates that don't want their own compile
/// to depend on whether the workspace-unified `wasi-nn-native-host`
/// build has the `executorch` feature enabled.  Under feature
/// unification a downstream crate that sets
/// `wasi-nn-native-host = { default-features = false }` can still see
/// the 3-arg [`HostState::new`] because another workspace member turned
/// executorch on; the sibling [`build_host_state`] then rejects a
/// single-arg call.  This helper picks the right form via an internal
/// `#[cfg]` gate so callers write one line either way.
pub fn build_host_state_default(ctx: WasiCtx) -> HostState {
    #[cfg(feature = "executorch")]
    {
        HostState::new(ctx, SessionCache::default(), SharedTvmHost::default())
    }
    #[cfg(not(feature = "executorch"))]
    {
        HostState::new(ctx)
    }
}

/// Register every wasi:nn Layer-1 primitive cognition's trilateral+
/// depends on (host:executorch-runtime, host:onnx-runtime,
/// host:tvm-runtime, host:litert-runtime) plus wasmos:image and
/// host:graph-loader on a wasmtime Linker parametrized over
/// [`HostState`].
///
/// Does NOT register wasi:* — callers wire `wasmtime_wasi::p2::
/// add_to_linker_sync` before or after this, per taste.
///
/// Does NOT register `host:artifact-service` — its wasmtime bindgen
/// path was retired in wasmos v0.3.0. Call
/// [`install_artifact_service_abstraction`] AFTER `Component::from_file`
/// (it needs the component reference to walk imports) and BEFORE
/// `Linker::instantiate_pre` to satisfy that interface.
///
/// Composability: a composed wasm that only imports one of the
/// primitives is unaffected by the other registrations (linker
/// registration is a lookup-time, not instantiate-time, cost).
pub fn add_all_wasi_nn_primitives(
    engine: &Engine,
    component: &Component,
    linker: &mut Linker<HostState>,
) -> Result<()> {
    #[cfg(feature = "executorch")]
    let shared_tvm_host: SharedTvmHost = {
        // Process-wide SharedTvmHost shared between the Executorch
        // runtime handler and the graph-loader handler. Both bridge
        // installs below take their own clone; graph-loader's
        // `load-into-tvm` writes bytes under this host, executorch's
        // `session.load-by-handle(s)` reads them back out — a
        // different clone-set would decode to a dead region.
        use std::sync::OnceLock;
        static SHARED: OnceLock<SharedTvmHost> = OnceLock::new();
        SHARED.get_or_init(SharedTvmHost::new).clone()
    };
    #[cfg(feature = "executorch")]
    let shared_session_cache: SessionCache = {
        use std::sync::OnceLock;
        static CACHE: OnceLock<SessionCache> = OnceLock::new();
        CACHE.get_or_init(SessionCache::new).clone()
    };
    #[cfg(feature = "executorch")]
    {
        // Session-3 ExecuTorch slice: executorch-runtime-native migrated
        // to `#[host_iface(sync)]`; install `ExecutorchRuntimeHost`
        // via the Slice-2A/2B bridge pattern. The handler owns the
        // Tiered-VM wire + v0.3 SessionCache; prior per-store ctx-
        // getter is retired (the handler holds the shared pieces
        // internally).
        let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
            std::sync::Arc::new(ExecutorchRuntimeHost::with_tvm_and_cache(
                shared_tvm_host.clone(),
                shared_session_cache.clone(),
            ));
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            ExecutorchRuntimeHost::INTERFACE_NAME,
            handler,
        )
        .map_err(anyhow::Error::from)
        .context("install host:executorch-runtime via bridge (Session-3 ExecuTorch slice)")?;
    }
    wasmos_image_host::add_to_linker(linker, |s: &mut HostState| &mut s.image)
        .map_err(anyhow::Error::from)
        .context("wasmos_image_host::add_to_linker")?;
    {
        // Session-1 ONNX slice: w48::onnx migrated to `#[host_iface(sync)]`
        // (via re-export of the sibling `wasmos_host_primitives::onnx`);
        // install `HostOrtRuntime` via the Slice-2A/2B bridge pattern.
        let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
            std::sync::Arc::new(wasmos_host_primitives_w48::onnx::HostOrtRuntime::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            wasmos_host_primitives_w48::onnx::INTERFACE_NAME,
            handler,
        )
        .map_err(anyhow::Error::from)
        .context("install host:onnx-runtime via bridge (Session-1 ONNX slice)")?;
    }
    {
        // Session-1 TVM slice: w48::tvm migrated to `#[host_iface(sync)]`;
        // install `TvmRuntimeHost` via the Slice-2A/2B bridge pattern.
        let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
            std::sync::Arc::new(wasmos_host_primitives_w48::tvm::TvmRuntimeHost::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            wasmos_host_primitives_w48::tvm::INTERFACE_NAME,
            handler,
        )
        .map_err(anyhow::Error::from)
        .context("install host:tvm-runtime via bridge (Session-1 TVM slice)")?;
    }
    {
        // Session-2 LiteRT slice: litert-runtime-native migrated to
        // `#[host_iface(sync)]`; install `LitertRuntimeHost` via the
        // Slice-2A/2B bridge pattern (same shape as the ONNX / TVM
        // Session-1 call-sites above).
        let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
            std::sync::Arc::new(litert_runtime_native_w48::LitertRuntimeHost::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            litert_runtime_native_w48::LitertRuntimeHost::INTERFACE_NAME,
            handler,
        )
        .map_err(anyhow::Error::from)
        .context("install host:litert-runtime via bridge (Session-2 LiteRT slice)")?;
    }
    // tegmentum:cognition-model-store@0.1.0 stub — composed embed
    // lanes (wasi-nn-embed-smoke, cognition-{vit,t5}-*) grew this
    // import when their smoke was rebuilt with model:// resolver
    // support. Native lane bench never invokes resolve(); the stub
    // returns not-materialized so instantiate_pre() succeeds while a
    // live call surfaces as a loud WIT-shaped error. See
    // `model_store_stub.rs` for the promotion path when a future
    // embed lane wants real CAS-backed resolution.
    crate::model_store_stub::add_to_linker::<HostState>(engine, linker, component)
        .map_err(anyhow::Error::from)
        .context("model_store_stub::add_to_linker")?;
    // host:openvino-runtime@0.1.0 — Phase 2N slice 2. Wired
    // through the ADR-0029 bridge: `OpenVinoRuntimeHost` is the
    // abstraction handler, installed on this raw-wasmtime Linker
    // via `wasmos_runtime_select::sync_bridge_resource::
    // install_host_call`. Migrated 2026-10-11 as Slice 2B of the
    // cognition ADR-0029 arc; the host crate's raw wasmtime dep
    // retired along with the previous `add_openvino_runtime_to_
    // linker(linker, getter)` call.
    {
        let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
            std::sync::Arc::new(
                cognition_openvino_adapter_host::OpenVinoRuntimeHost::new(),
            );
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            cognition_openvino_adapter_host::INTERFACE_NAME,
            handler,
        )
        .map_err(anyhow::Error::from)
        .context(
            "install_host_call for host:openvino-runtime via sync_bridge_resource",
        )?;
    }
    #[cfg(feature = "executorch")]
    {
        // Session-3 ExecuTorch slice: graph-loader primitive also
        // migrated to `#[host_iface(sync)]`. Install `GraphLoaderHost`
        // against the SAME `SharedTvmHost` the executorch handler
        // above owns — a different clone would decode to a dead
        // region on load-by-handle.
        let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
            std::sync::Arc::new(GraphLoaderHost::new(shared_tvm_host.clone()));
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            GraphLoaderHost::INTERFACE_NAME,
            handler,
        )
        .map_err(anyhow::Error::from)
        .context("install host:graph-loader via bridge (Session-3 ExecuTorch slice)")?;
    }
    Ok(())
}

/// Install the ADR-0029 abstraction-side satisfier for
/// `host:artifact-service/service@0.2.1` onto `linker`. Bridges
/// [`wasmos_artifact_service_host::abstraction::HostArtifactServiceHost`]
/// (which is a `wasmos_runtime_api::SyncHostCall`) onto the raw
/// wasmtime linker via
/// [`wasmos_runtime_select::sync_bridge_resource::install_host_call`].
///
/// The `Component` reference is required — the escape-hatch bridge
/// walks its imports to discover which interface(s) to wire. Call
/// order in the CLI:
///
/// ```ignore
/// let component = Component::from_file(&engine, path)?;
/// let mut linker = Linker::<HostState>::new(&engine);
/// add_to_linker_sync(&mut linker)?;                      // wasi:*
/// add_all_wasi_nn_primitives(&mut linker)?;              // 6 primitives
/// install_artifact_service_abstraction(                  // artifact-service
///     &engine, &mut linker, &component, artifact_root,
/// )?;
/// let pre = linker.instantiate_pre(&component)?;
/// ```
///
/// The handler is stateful (holds a side-table of resolved
/// [`ArtifactResource`](wasmos_artifact_service_host::abstraction::ArtifactResource)
/// reps keyed by u32). One handler is installed per host process and
/// shared across every iteration's Store — safe because the internal
/// state is `Mutex`-guarded and each guest instantiation gets fresh
/// wasmtime `ResourceAny` values that the bridge marshals through
/// its own per-store `BridgeCtx`.
///
/// Backend: [`FsRootBackend`](wasmos_artifact_service_host::FsRootBackend)
/// rooted at `artifact_root`, path-traversal-hardened at lookup time.
/// This mirrors the pre-v0.3 wiring shape (previously
/// `HostArtifactServiceCtx::new(FsRootBackend::new(...))` on the
/// per-store [`HostState`]).
///
/// If the component doesn't import `host:artifact-service`, this call
/// is a no-op — same behaviour as the retired wasmtime bindgen path.
pub fn install_artifact_service_abstraction(
    engine: &Engine,
    linker: &mut Linker<HostState>,
    component: &Component,
    artifact_root: PathBuf,
) -> Result<()> {
    let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> = Arc::new(
        wasmos_artifact_service_host::abstraction::HostArtifactServiceHost::new(
            wasmos_artifact_service_host::FsRootBackend::new(artifact_root),
        ),
    );
    wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
        engine,
        linker,
        component,
        wasmos_artifact_service_host::abstraction::INTERFACE_NAME,
        handler,
    )
    .map(|_| ())
    .map_err(anyhow::Error::from)
    .context(
        "sync_bridge_resource::install_host_call for \
         host:artifact-service/service@0.2.1",
    )
}

impl HostState {
    #[cfg(feature = "executorch")]
    fn new(
        ctx: WasiCtx,
        session_cache: SessionCache,
        tvm_host: SharedTvmHost,
    ) -> Self {
        Self {
            ctx,
            table: ResourceTable::new(),
            session_cache,
            tvm_host,
            image: wasmos_image_host::HostImageCtx::new(),
            http: wasmtime_wasi_http::WasiHttpCtx::new(),
        }
    }

    #[cfg(not(feature = "executorch"))]
    fn new(ctx: WasiCtx) -> Self {
        Self {
            ctx,
            table: ResourceTable::new(),
            image: wasmos_image_host::HostImageCtx::new(),
            http: wasmtime_wasi_http::WasiHttpCtx::new(),
        }
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.ctx,
            table: &mut self.table,
        }
    }
}

impl wasmtime_wasi_http::WasiHttpView for HostState {
    fn http(&mut self) -> wasmtime_wasi_http::WasiHttpCtxView<'_> {
        wasmtime_wasi_http::WasiHttpCtxView {
            hooks: wasmtime_wasi_http::default_hooks(),
            table: &mut self.table,
            ctx: &mut self.http,
        }
    }
}

// ── Entry point ─────────────────────────────────────────────────────

pub fn main() -> Result<()> {
    let mut args = Args::parse();

    // Verify the component file exists up front — Component::from_file
    // gives a less-friendly wasmtime error path for missing files.
    if !args.component.exists() {
        return Err(anyhow!(
            "composed wasm not found: {}",
            args.component.display()
        ));
    }

    // Resolve `model://` refs against the CAS BEFORE we log or drop
    // into the wasmtime engine build — a resolution failure should
    // fail loud upfront rather than after subprocess spin-up.
    resolve_model_ref_arg(&mut args)?;

    eprintln!(
        "executorch-native-host: component={} model={} input={} runs={} delegate={:?}",
        args.component.display(),
        args.model,
        args.input,
        args.runs,
        args.delegate,
    );

    let cache_dir = resolve_cache_dir_spec(args.cache_dir.as_deref());
    let engine = build_engine(cache_dir.as_ref()).context("build wasmtime engine")?;
    let component = Component::from_file(&engine, &args.component)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {}", args.component.display()))?;

    // Build the Linker once — every iteration reuses it against a
    // fresh Store. Register wasi:* + the wasi:nn primitive set via
    // the library-face helpers so embedders wiring their own host
    // binary hit the same shape.
    let mut linker: Linker<HostState> = Linker::new(&engine);
    add_to_linker_sync(&mut linker)
        .map_err(anyhow::Error::from)
        .context("wasmtime-wasi p2 add_to_linker_sync")?;
    // wasi:http types + outgoing-handler — composed cognition-model-
    // component (from xet-wasm) imports these; the wasmtime-wasi-http
    // 48 add_only_http_to_linker_sync provides both without adding the
    // full wasmtime-wasi surface (which we already registered above).
    wasmtime_wasi_http::p2::add_only_http_to_linker_sync(&mut linker)
        .map_err(anyhow::Error::from)
        .context("wasmtime-wasi-http p2 add_only_http_to_linker_sync")?;
    add_all_wasi_nn_primitives(&engine, &component, &mut linker)
        .context("add_all_wasi_nn_primitives")?;

    // ADR-0029 abstraction-side satisfier for host:artifact-service.
    // Installed AFTER Component::from_file (the escape-hatch bridge
    // needs to walk component imports) and BEFORE instantiate_pre
    // (the linker's per-method closures need to be present by then).
    // See install_artifact_service_abstraction's doc for the wiring
    // shape and why this replaces the retired wasmtime bindgen path.
    let artifact_root = PathBuf::from(&args.model)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    install_artifact_service_abstraction(&engine, &mut linker, &component, artifact_root)
        .context("install_artifact_service_abstraction")?;

    // v0.3 session cache — one instance per host-process, cloned
    // (cheaply — Arc-wrapped internals) into each iteration's
    // HostState. Iter 1 populates the cache (paying the full
    // Module::load cost); iter 2..N hit the cache and skip both the
    // tempfile spool write and Module::load. See
    // `executorch_runtime_native_w48::SessionCache` docs.
    //
    // Phase 5.1 tiered wire — one `SharedTvmHost` per host-process,
    // cloned (cheaply — Arc-wrapped internals, same pattern as
    // SessionCache above) into each iteration's HostState. Every
    // graph-loader load-into-tvm[-composed] call in a multi-`--runs`
    // process allocates a new region on the same host, so iter N
    // sees iter N-1's regions still alive (though the tiered smoke
    // does one load per iter, so there's no cross-iter region reuse
    // to exploit — this is here for lifetime correctness, not perf).
    //
    // Both live behind the `executorch` feature: SessionCache is a
    // re-export from executorch-runtime-native, and SharedTvmHost's
    // sole consumers on this linker are the executorch runtime + the
    // graph-loader primitive (also from executorch-runtime-native).
    #[cfg(feature = "executorch")]
    let session_cache = SessionCache::new();
    #[cfg(feature = "executorch")]
    let tvm_host = SharedTvmHost::new();

    // Pre-instantiate — avoids re-running the linker's per-import
    // resolution on every iteration. This is the standard wasmtime
    // Command pattern.
    let pre = linker
        .instantiate_pre(&component)
        .map_err(anyhow::Error::from)
        .context("linker.instantiate_pre(component)")?;
    let command_pre = wasmtime_wasi::p2::bindings::sync::CommandPre::new(pre)
        .map_err(anyhow::Error::from)
        .context("CommandPre::new — is the composed artifact exporting wasi:cli/run@0.2.3?")?;

    let mut any_failure = false;
    for iter in 1..=args.runs {
        #[cfg(feature = "executorch")]
        let result = run_once(
            &engine,
            &command_pre,
            &args,
            iter,
            session_cache.clone(),
            tvm_host.clone(),
        );
        #[cfg(not(feature = "executorch"))]
        let result = run_once(&engine, &command_pre, &args, iter);
        match result {
            Ok(()) => {}
            Err(e) => {
                eprintln!("executorch-native-host: iteration {iter} FAILED: {e:#}");
                any_failure = true;
            }
        }
    }

    if any_failure {
        return Err(anyhow!("one or more iterations failed"));
    }
    Ok(())
}

/// Run one full instantiate + `wasi:cli/run.run()` cycle. Captures
/// the guest's stdout, times the wall-clock, parses the smoke's
/// `INFERENCE_MS=` etc. lines, and emits a single `RUN:` line the
/// bench harness's awk block can consume.
fn run_once(
    engine: &Engine,
    command_pre: &wasmtime_wasi::p2::bindings::sync::CommandPre<HostState>,
    args: &Args,
    iter: u32,
    #[cfg(feature = "executorch")] session_cache: SessionCache,
    #[cfg(feature = "executorch")] tvm_host: SharedTvmHost,
) -> Result<()> {
    // Capture the guest's stdout so we can grep out INFERENCE_MS,
    // SAMPLES, ARGMAX, ARGMAX_VALUE, NOTE. `MemoryOutputPipe` buffers
    // in memory — bounded but generous (128 KiB is >> anything the
    // smoke ever prints).
    let stdout_pipe = MemoryOutputPipe::new(128 * 1024);

    // Build WasiCtx: stdio (guest stderr forwards to host stderr for
    // easy debugging; guest stdout goes to our pipe), envs, args
    // (argv[0] = executable name, argv[1..] = user-visible args), and
    // any --dir preopens.
    let mut wasi_builder = WasiCtxBuilder::new();
    wasi_builder
        .inherit_stderr()
        .stdout(stdout_pipe.clone())
        // WASI env passthrough — the smoke reads
        // `WASI_NN_EXECUTORCH_SMOKE_{MODEL,INPUT,TARGET}_PATH` as
        // fallbacks when argv is missing (see the smoke's
        // wasi:cli/run.run() body).
        .env(
            "WASI_NN_EXECUTORCH_SMOKE_MODEL_PATH",
            &args.model,
        )
        .env(
            "WASI_NN_EXECUTORCH_SMOKE_INPUT_PATH",
            &args.input,
        );
    if let Some(delegate) = args.delegate.as_deref() {
        wasi_builder.env("WASI_NN_EXECUTORCH_SMOKE_TARGET", delegate);
    }
    for kv in &args.envs {
        let (k, v) = kv.split_once('=').ok_or_else(|| {
            anyhow!("--env expects KEY=VALUE, got {kv:?}")
        })?;
        wasi_builder.env(k, v);
    }

    // xet-wasm cognition-model-store cache — preopen the host-side
    // cache root as /cognition-cache and surface COGNITION_CACHE env
    // so a composed cognition-model-component reads and writes there.
    // Path is auto-created (mkdir -p) so first-run doesn't require
    // manual setup — the CAS layout under it is created lazily by the
    // store on first put.
    if let Some(cache_root) = args.cognition_cache.as_ref() {
        std::fs::create_dir_all(cache_root).with_context(|| {
            format!("mkdir -p cognition cache root {}", cache_root.display())
        })?;
        // Sanity: probe cognition_store::LocalStore synchronously so an
        // invalid root fails loudly at boot rather than on first guest
        // resolve. Uses a tokio runtime once — the wasi-nn-native-host
        // is otherwise sync, so we scope this to a local runtime.
        {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .context("tokio runtime for cognition_store probe")?;
            rt.block_on(async {
                cognition_store::LocalStore::open(cache_root.clone())
                    .await
                    .with_context(|| {
                        format!(
                            "cognition_store::LocalStore::open({})",
                            cache_root.display()
                        )
                    })
            })?;
        }
        wasi_builder
            .preopened_dir(cache_root, "/cognition-cache", FsPerms::ReadWrite)
            .map_err(anyhow::Error::from)
            .with_context(|| {
                format!(
                    "cognition-cache preopen host={} guest=/cognition-cache",
                    cache_root.display()
                )
            })?;
        wasi_builder.env("COGNITION_CACHE", "/cognition-cache");
    }

    // argv shape depends on which smoke consumer is being driven:
    //   * default (--input, no --image): argv=[prog, model, input, delegate?]
    //     — matches wasi-nn-executorch-mobilenet-smoke's parse order.
    //   * --image set: argv=[prog, image, model] — matches
    //     wasi-nn-image-classify-smoke's parse order (which takes
    //     classify(image-path, model-path)). --input is ignored.
    let mut argv: Vec<String> = if let Some(image_path) = args.image.as_deref() {
        vec![
            "wasi-nn-image-classify-smoke".to_string(),
            image_path.to_string(),
            args.model.clone(),
        ]
    } else {
        let mut a = vec![
            "wasi-nn-executorch-mobilenet-smoke".to_string(),
            args.model.clone(),
            args.input.clone(),
        ];
        if let Some(delegate) = args.delegate.as_deref() {
            a.push(delegate.to_string());
        }
        a
    };
    // Keep the delegate hint appendable even in image mode for
    // parity — the image-classify smoke doesn't currently read it,
    // but future variants might.
    if args.image.is_some() {
        if let Some(delegate) = args.delegate.as_deref() {
            argv.push(delegate.to_string());
        }
    }
    wasi_builder.args(&argv);

    // Preopens. `--dir HOST[:GUEST]` — most callers do
    // `--dir "$FIXTURE_DIR:/models"`.
    for spec in &args.dirs {
        let (host_str, guest_str) = match spec.split_once(':') {
            Some((h, g)) => (h.to_string(), g.to_string()),
            None => (spec.clone(), spec.clone()),
        };
        let host_path = PathBuf::from(&host_str);
        if !host_path.exists() {
            return Err(anyhow!(
                "--dir host path does not exist: {} (spec {spec:?})",
                host_path.display()
            ));
        }
        wasi_builder
            .preopened_dir(&host_path, &guest_str, FsPerms::ReadOnly)
            .map_err(anyhow::Error::from)
            .with_context(|| {
                format!(
                    "preopened_dir host={} guest={}",
                    host_path.display(),
                    guest_str
                )
            })?;
    }

    let wasi_ctx = wasi_builder.build();
    // artifact-service is no longer on HostState — it's installed on
    // the linker via the abstraction bridge in `main()` and holds its
    // own per-process state. See `install_artifact_service_abstraction`.
    #[cfg(feature = "executorch")]
    let state = HostState::new(wasi_ctx, session_cache, tvm_host);
    #[cfg(not(feature = "executorch"))]
    let state = HostState::new(wasi_ctx);
    let mut store = Store::new(engine, state);
    // Bump wasmtime's per-hostcall data-copy fuel above the 128 MiB
    // default so the .pte / .onnx / .tflite model bytes (up to ~200 MiB
    // for e5-small-v2's .pte) can cross the host↔guest boundary during
    // graph::load without exhausting the 128 MiB default.
    store.set_hostcall_fuel(1024 << 20); // 1 GiB

    // Instantiate + wasi:cli/run.run(). Wall-clock brackets both
    // steps so cold-instantiate + inference land together in the
    // reported number, matching how the Node adopt harness measures
    // the ORT lane.
    let t_wall = Instant::now();

    let command = command_pre
        .instantiate(&mut store)
        .map_err(anyhow::Error::from)
        .context("Command instantiate")?;
    let run_result = command
        .wasi_cli_run()
        .call_run(&mut store)
        .map_err(anyhow::Error::from)
        .context("wasi:cli/run.run() call trapped")?;

    let wall = t_wall.elapsed();

    // Drain the guest stdout capture. `MemoryOutputPipe::try_into_inner`
    // returns `None` if any clone of the pipe is still alive — the
    // clone we handed to `WasiCtxBuilder::stdout` is owned by the
    // Store's WasiCtx, so we must drop the Store first.
    drop(store);
    let stdout_bytes = stdout_pipe.try_into_inner().ok_or_else(|| {
        anyhow!("MemoryOutputPipe still had live clones — invariant broken")
    })?;
    // `MemoryOutputPipe` hands back `bytes::BytesMut`. Since we don't
    // need zero-copy — the smoke output is tiny — a plain UTF-8
    // conversion is the shortest path to a searchable String.
    let stdout_str =
        String::from_utf8_lossy(stdout_bytes.as_ref()).into_owned();
    // Forward the guest's stdout for debugging when the parse fails.
    // Prefix each line so it doesn't collide with our own RUN: line.
    for line in stdout_str.lines() {
        eprintln!("    [guest stdout] {line}");
    }

    // Bubble up guest-side failure. The smoke returns Err(()) when
    // its own smoke_impl errors; the wasi:cli/run contract is
    // result<_, _> — Err() surfaces here as `Err(())`.
    if let Err(()) = run_result {
        return Err(anyhow!(
            "wasi:cli/run.run() returned Err(()) — check the [guest stdout] lines above"
        ));
    }

    // Parse the smoke's KEY=VALUE stdout for the RUN: fields.
    let inference_ms = parse_kv_f64(&stdout_str, "INFERENCE_MS").unwrap_or(f64::NAN);
    let samples = parse_kv_u64(&stdout_str, "SAMPLES").unwrap_or(0);
    let argmax = parse_kv_u64(&stdout_str, "ARGMAX")
        .map(|v| v.to_string())
        .unwrap_or_else(|| "-".to_string());
    let argmax_value = parse_kv_f64(&stdout_str, "ARGMAX_VALUE")
        .map(|v| format!("{v:.4}"))
        .unwrap_or_else(|| "-".to_string());
    let note = parse_kv_string(&stdout_str, "NOTE").unwrap_or_default();

    // Single RUN: line — same key set as the ORT / TVM adopt harness
    // emits, so a downstream aggregator can slot ExecuTorch numbers
    // into the same table.
    //
    // `iter=<N>` is a within-process iteration counter; the bench
    // aggregator's ITER=<N> prefix comes from the shell loop that
    // wraps this binary (see scripts/bench-wasi-nn-executorch-adopt.sh).
    println!(
        "RUN: iter={} inference_ms={:.2} wall_ms={:.2} samples={} argmax={} argmax_value={} note={}",
        iter,
        inference_ms,
        wall_ms(wall),
        samples,
        argmax,
        argmax_value,
        note.replace(' ', "_"),
    );

    Ok(())
}

fn wall_ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

// ── stdout scraping ─────────────────────────────────────────────────

fn parse_kv_string(haystack: &str, key: &str) -> Option<String> {
    for line in haystack.lines() {
        if let Some(rest) = line.strip_prefix(&format!("{key}=")) {
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn parse_kv_u64(haystack: &str, key: &str) -> Option<u64> {
    parse_kv_string(haystack, key).and_then(|s| s.parse().ok())
}

fn parse_kv_f64(haystack: &str, key: &str) -> Option<f64> {
    parse_kv_string(haystack, key).and_then(|s| s.parse().ok())
}

// ── Engine setup ────────────────────────────────────────────────────

/// Interpretation of `--cache-dir` / `EXECUTORCH_NATIVE_HOST_CACHE_DIR`.
///
/// See the CLI docstring on `Args::cache_dir` for the user-visible shape.
/// Kept as an internal enum rather than exposing wasmtime types to the
/// clap layer so a future switch to a different cache backend doesn't
/// change the CLI surface.
enum CacheDirSpec {
    /// Use wasmtime's project-dirs default cache directory.
    Default,
    /// Use the caller-supplied path (`CacheConfig::validate` will
    /// create + canonicalize it).
    Path(PathBuf),
}

/// Merge the CLI flag with the `EXECUTORCH_NATIVE_HOST_CACHE_DIR`
/// env var. Empty strings and unset env are both "cache disabled".
fn resolve_cache_dir_spec(cli: Option<&str>) -> Option<CacheDirSpec> {
    let val: Option<String> = cli
        .map(|s| s.to_string())
        .or_else(|| std::env::var("EXECUTORCH_NATIVE_HOST_CACHE_DIR").ok());
    let val = val?;
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "default" {
        return Some(CacheDirSpec::Default);
    }
    Some(CacheDirSpec::Path(PathBuf::from(trimmed)))
}

fn build_engine(cache_dir: Option<&CacheDirSpec>) -> Result<Engine> {
    // Default Config is fine — component model + cranelift are on by
    // default in wasmtime 47 given the Cargo features. Async_support
    // is a no-op (async is always available in 47 but we don't opt
    // into it, matching executorch-runtime-native's sync trait
    // impls).
    let mut cfg = Config::new();

    // Opt-in wasmtime code cache. On a cache hit, Component::from_file
    // is a `load_code_bytes` + deserialize path (~40 ms on the 15 MB
    // ORT-wasm smoke) instead of the ~613 ms parse+validate+cranelift
    // cold compile documented in `docs/perf-mitigation-plan.md`. The
    // cache key incorporates wasmtime's own compile-env hash so a
    // wasmtime upgrade invalidates stale entries automatically.
    if let Some(spec) = cache_dir {
        let mut cache_cfg = CacheConfig::new();
        if let CacheDirSpec::Path(p) = spec {
            cache_cfg.with_directory(p);
        }
        let cache = Cache::new(cache_cfg)
            .map_err(anyhow::Error::from)
            .context("initialising wasmtime code cache — check --cache-dir path is absolute + writable")?;
        eprintln!(
            "executorch-native-host: code cache enabled at {}",
            cache.directory().display()
        );
        cfg.cache(Some(cache));
    }

    Engine::new(&cfg).map_err(anyhow::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_kv_lines() {
        let text = "\
INFERENCE_MS=4.42
SAMPLES=1000
ARGMAX=904
ARGMAX_VALUE=15.375
NOTE=outputs=[output:dims=[1,1000]:ty=Fp32]
";
        assert_eq!(parse_kv_f64(text, "INFERENCE_MS"), Some(4.42));
        assert_eq!(parse_kv_u64(text, "SAMPLES"), Some(1000));
        assert_eq!(parse_kv_u64(text, "ARGMAX"), Some(904));
        assert_eq!(parse_kv_f64(text, "ARGMAX_VALUE"), Some(15.375));
        assert!(parse_kv_string(text, "NOTE")
            .unwrap()
            .starts_with("outputs=["));
    }

    #[test]
    fn parse_kv_missing_returns_none() {
        assert_eq!(parse_kv_u64("nothing here\n", "ARGMAX"), None);
    }
}
