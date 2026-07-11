//! Implementation of the `tegmentum:manifest/runner` interface.
//!
//! Parses a `deployment-manifest`, verifies component digests,
//! executes composition steps, consults the admission controller
//! per workload, computes the final cap set, and hands the target
//! to the control-plane for execution.
//!
//! This crate is CLI-agnostic. It exposes a `run(path, opts)`
//! function that returns the target's exit code. Callers include
//! `wasmtime-cli` (the reference front-end) and library users that
//! embed the runner without wanting clap or tokio-main.
//!
//! ## Scope caveat
//!
//! Today the runner still executes the target via ambient wasmtime
//! rather than routing through the declared `control-plane`. The
//! manifest schema is honest about intent; enforcement (CLI hands
//! target to control-plane via `tegmentum:runtime/control`) is a
//! follow-up. See `run_manifest` docs.

pub mod admission;
pub mod control_plane;
pub mod manifest;
pub mod seed;

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};
use wasmtime_wit_impl::{
    BootstrapArtifact, BootstrapCtx, CapsCtx, HostState,
    add_all_to_linker, add_to_linker, caps,
};

pub use manifest::{Capability, ComponentRef, DeploymentManifest, PlugStep, Preopen, WorkloadRef};

/// Capability names the runner accepts on the outer edge. Manifests
/// that name anything outside this set are rejected.
pub const KNOWN_CAPS: &[&str] = &[
    "wasi", "component", "cache", "logging", "compiler", "profiling",
    "debug", "gc", "threads", "wasi-p2", "wasi-p2-pure",
    "module-compile",
    "trap-unknown-imports",
];

/// Options a caller passes alongside the manifest. Mirrors what a
/// CLI would collect from flags, but no clap types leak — a library
/// caller populates the struct directly.
#[derive(Debug, Default, Clone)]
pub struct RunOptions {
    /// Additional caps to intersect against the manifest's
    /// `caps-granted`. Empty means "trust the manifest's cap list
    /// unchanged." Populated means "narrow the manifest's grants."
    pub cap: Vec<String>,

    /// Bypass the intersection and grant every KNOWN_CAPS entry.
    /// Only for trusted operators.
    pub full_trust: bool,

    /// Program-level arguments piped through to the guest.
    pub arg: Vec<String>,

    /// `KEY=VAL` environment strings the wasi env inherit path exposes.
    pub env: Vec<String>,

    /// If true, the guest inherits the host's stdio streams.
    pub inherit_stdio: bool,

    /// If true, the guest inherits the host's process env.
    pub inherit_env: bool,

    /// `HOST=GUEST` preopen mappings ADDED on top of any the
    /// manifest declares.
    pub preopen: Vec<String>,

    /// `NAME=PATH` artifact overrides added to the bootstrap ctx
    /// alongside manifest workloads.
    pub artifact: Vec<String>,

    /// `NAME=ROLE` role tags for `--artifact` entries.
    pub artifact_role: Vec<String>,

    /// Outer-store fuel cap. Requires wasmtime's `consume_fuel`.
    pub fuel: Option<u64>,

    /// Outer-store max linear memory in bytes.
    pub memory_max: Option<usize>,
}

/// Parse the manifest at `path`, run it, and return the target's
/// exit code.
///
/// The runner IS the enforcement point for admission decisions.
/// Every executor obligation the `tegmentum:admission/control.wit`
/// docstring places on "the layer above" is enforced here.
pub async fn run(manifest_path: &Path, opts: &RunOptions) -> Result<i32> {
    let man = DeploymentManifest::from_json_file(manifest_path)
        .with_context(|| format!("loading manifest {}", manifest_path.display()))?;
    run_manifest(&man, opts).await
}

/// Run an already-parsed deployment manifest. Same execution path as
/// `run` — same admission consult, same CP-routed / ambient-fallback
/// story — but starts from an in-memory record instead of a JSON file
/// on disk. Useful for synthesized manifests (e.g. bare-wasm mode in
/// the CLI) or for library callers that build the record from a
/// database, from wire bytes, or from a programmatic source.
pub async fn run_manifest(man: &DeploymentManifest, opts: &RunOptions) -> Result<i32> {
    println!("manifest: {} ({})", man.label(), man.target.digest);

    verify_digests(man)?;

    let composed_target_path = if !man.composition.is_empty() {
        execute_composition(man)?
    } else {
        man.target.path.clone().ok_or_else(|| {
            anyhow::anyhow!("target has no path and no composition steps to produce one")
        })?
    };

    // Load + probe the control-plane. If the declared control-plane
    // doesn't export tegmentum:runtime or its constructor traps,
    // this surfaces early — before admission consult or target
    // execution.
    let cp_path = man.control_plane.path.as_ref().ok_or_else(|| {
        anyhow::anyhow!("control-plane has no path resolved")
    })?;
    let mut cp = control_plane::load(cp_path).await
        .context("loading control-plane")?;
    control_plane::probe(&mut cp).await
        .context("probing control-plane's tegmentum:runtime/control")?;
    eprintln!(
        "manifest: control-plane {} loaded and probed",
        man.control_plane.name.as_deref().unwrap_or(&man.control_plane.digest),
    );

    // Query and log the backend's identity + features. Manifests
    // that need specific features declare them in metadata under
    // `require-feature`; the runner refuses if the backend doesn't
    // advertise them. Manifests without such declarations run
    // regardless — the operator opts into strictness.
    let info = control_plane::get_info(&mut cp).await
        .context("querying control-plane info")?;
    eprintln!(
        "manifest: backend {} v{} features [{}]",
        info.name,
        info.version,
        info.features.join(", "),
    );
    for (k, v) in &man.metadata {
        if k == "require-feature" {
            if !info.supports(v) {
                bail!(
                    "manifest requires feature {v:?} which backend {}/{} does not advertise",
                    info.name,
                    info.version,
                );
            }
        }
    }

    consult_admission(man).await?;

    let effective_caps = compute_effective_caps(man, opts)?;

    let bytes = std::fs::read(&composed_target_path).with_context(|| {
        format!("reading target component {}", composed_target_path.display())
    })?;

    // Try routing target execution through the loaded control-plane.
    // The adapter's `instance.from-component` calls grant-cap per
    // cap on its inner linker, so caps that map to concrete import
    // registrations (wasi-p2, the host:wasmtime sub-surfaces) are
    // satisfied. Caps that DON'T map — currently anything outside
    // apply_named_cap's set — result in grant-cap errors, at which
    // point we fall back to the ambient wasmtime path below. That
    // fallback is a documented scope note, not a permanent design.
    match control_plane::run_target(&mut cp, bytes.clone(), &effective_caps).await {
        Ok(code) => {
            eprintln!("manifest: target executed through control-plane");
            return Ok(code);
        }
        Err(e) => {
            eprintln!(
                "manifest: control-plane target execution failed ({e}); \
                 falling back to ambient wasmtime"
            );
        }
    }
    drop(cp);

    // Build outer engine.
    let mut config = wasmtime::Config::new();
    if opts.fuel.is_some() {
        config.consume_fuel(true);
    }
    let engine = Engine::new(&config)?;
    let mut linker: Linker<HostState> = Linker::new(&engine);

    if opts.full_trust {
        add_all_to_linker(&mut linker, |s| s)?;
        caps::wasi_p2(&mut linker)?;
    } else {
        add_to_linker(&mut linker, |s| s)?;
        for c in &effective_caps {
            grant_cap(c, &mut linker)?;
        }
    }

    let component = Component::from_binary(&engine, &bytes)
        .map_err(anyhow::Error::from)
        .context("compiling target component")?;

    if effective_caps.iter().any(|c| c == "trap-unknown-imports") {
        stub_non_wasi_imports_as_traps(&mut linker, &component)
            .context("binding unknown non-{wasi,host} imports as traps")?;
    }

    let wasi_ctx = build_wasi_ctx(opts, &man.preopens)?;
    let bootstrap_ctx = build_bootstrap_ctx(opts, man)?;
    let mut caps_ctx = CapsCtx::default();
    for c in &effective_caps {
        caps_ctx.granted.insert(c.clone());
    }
    let host_state = HostState::with_wasi(wasi_ctx)
        .with_bootstrap(bootstrap_ctx)
        .with_caps(caps_ctx);
    let mut store = Store::new(&engine, host_state);
    if let Some(fuel) = opts.fuel {
        store.set_fuel(fuel).map_err(anyhow::Error::from).context("set_fuel")?;
    }
    if let Some(cap) = opts.memory_max {
        store.data_mut().outer_limits = wasmtime::StoreLimitsBuilder::new()
            .memory_size(cap)
            .build();
        store.limiter(|s: &mut HostState| &mut s.outer_limits);
    }

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating target component")?;

    let run = instance
        .get_func(&mut store, "run")
        .ok_or_else(|| anyhow::anyhow!("target component has no `run` export"))?;
    let ty = run.ty(&store);
    let mut results = vec![Val::Bool(false); ty.results().len()];
    if let Err(e) = run.call_async(&mut store, &[], &mut results).await {
        if let Some(exit) = e.downcast_ref::<wasmtime_wasi::I32Exit>() {
            return Ok(exit.0);
        }
        return Err(anyhow::Error::from(e).context("calling target `run`"));
    }
    match &results[..] {
        [] => {
            println!("run() -> ()");
            Ok(0)
        }
        [Val::U32(code)] => {
            println!("run() -> u32 = {code}");
            Ok(*code as i32)
        }
        [Val::S32(code)] => {
            println!("run() -> s32 = {code}");
            Ok(*code)
        }
        other => {
            println!("run() -> {other:?}");
            Ok(0)
        }
    }
}

// -----------------------------------------------------------------------------
// Digest verification
// -----------------------------------------------------------------------------

fn verify_digests(man: &DeploymentManifest) -> Result<()> {
    DeploymentManifest::verify_digest(&man.control_plane)
        .context("verifying control-plane digest")?;
    DeploymentManifest::verify_digest(&man.controller)
        .context("verifying controller digest")?;
    DeploymentManifest::verify_digest(&man.target)
        .context("verifying target digest")?;
    for w in &man.workloads {
        let as_component = ComponentRef {
            digest: w.digest.clone(),
            name: Some(w.artifact_name.clone()),
            satisfies: None,
            path: w.path.clone(),
        };
        DeploymentManifest::verify_digest(&as_component)
            .with_context(|| format!("verifying workload {}", w.artifact_name))?;
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Admission consultation
// -----------------------------------------------------------------------------

async fn consult_admission(man: &DeploymentManifest) -> Result<()> {
    let ac_path = man.controller.path.as_ref().ok_or_else(|| {
        anyhow::anyhow!("controller has no path resolved")
    })?;
    for w in &man.workloads {
        let outcome = admission::consult(
            ac_path,
            &w.digest,
            &w.requested_caps,
            &man.metadata,
        )
        .await
        .with_context(|| format!("consulting admission for workload {:?}", w.artifact_name))?;
        match outcome {
            admission::AdmissionOutcome::Allow { caps } => {
                eprintln!(
                    "manifest: admission ALLOW {} — granted caps: {}",
                    w.artifact_name,
                    caps.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(","),
                );
            }
            admission::AdmissionOutcome::Deny { reason } => {
                eprintln!(
                    "manifest: admission DENY {} — reason: {reason}",
                    w.artifact_name,
                );
                bail!(
                    "workload {:?} denied by admission controller",
                    w.artifact_name
                );
            }
        }
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Cap intersection
// -----------------------------------------------------------------------------

fn compute_effective_caps(man: &DeploymentManifest, opts: &RunOptions) -> Result<Vec<String>> {
    let manifest_cap_names: Vec<String> = man.caps_granted.iter().map(|c| c.name.clone()).collect();
    let effective: Vec<String> = if opts.cap.is_empty() {
        manifest_cap_names.clone()
    } else {
        manifest_cap_names
            .into_iter()
            .filter(|c| opts.cap.iter().any(|cc| cc == c))
            .collect()
    };
    for c in &effective {
        if !KNOWN_CAPS.contains(&c.as_str()) {
            bail!("manifest cap {c:?} not in known set: {}", KNOWN_CAPS.join(", "));
        }
    }
    Ok(effective)
}

fn grant_cap(name: &str, linker: &mut Linker<HostState>) -> Result<()> {
    fn id(s: &mut HostState) -> &mut HostState { s }
    match name {
        "wasi"          => caps::wasi(linker, id)?,
        "component"     => caps::component(linker, id)?,
        "cache"         => caps::cache(linker, id)?,
        "logging"       => caps::logging(linker, id)?,
        "compiler"      => caps::compiler(linker, id)?,
        "profiling"     => caps::profiling(linker, id)?,
        "debug"         => caps::debug(linker, id)?,
        "gc"            => caps::gc(linker, id)?,
        "threads"       => caps::threads(linker, id)?,
        "module-compile" => caps::module_compile(linker, id)?,
        "wasi-p2"       => caps::wasi_p2(linker)?,
        "wasi-p2-pure"  => caps::wasi_p2_pure(linker)?,
        "trap-unknown-imports" => { /* handled at instantiation */ }
        _ => bail!("unknown cap {name:?}"),
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// WASI ctx + bootstrap
// -----------------------------------------------------------------------------

fn build_wasi_ctx(opts: &RunOptions, manifest_preopens: &[Preopen]) -> Result<wasmtime_wasi::WasiCtx> {
    let mut b = wasmtime_wasi::WasiCtxBuilder::new();
    if opts.inherit_stdio {
        b.inherit_stdin().inherit_stdout().inherit_stderr();
    }
    if opts.inherit_env {
        b.inherit_env();
    }
    for kv in &opts.env {
        let (k, v) = kv.split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--env expects KEY=VAL, got {kv:?}"))?;
        b.env(k, v);
    }
    for a in &opts.arg {
        b.arg(a);
    }
    for entry in &opts.preopen {
        let (host, guest) = entry.split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--preopen expects HOST=GUEST, got {entry:?}"))?;
        b.preopened_dir(host, guest, wasmtime_wasi::DirPerms::all(), wasmtime_wasi::FilePerms::all())
            .map_err(anyhow::Error::from)
            .with_context(|| format!("preopening {host}"))?;
    }
    for p in manifest_preopens {
        std::fs::create_dir_all(&p.host_path).with_context(|| {
            format!("creating manifest preopen host dir {}", p.host_path.display())
        })?;
        b.preopened_dir(
            &p.host_path,
            &p.guest_path,
            wasmtime_wasi::DirPerms::all(),
            wasmtime_wasi::FilePerms::all(),
        )
        .map_err(anyhow::Error::from)
        .with_context(|| format!("manifest preopen {} -> {}", p.host_path.display(), p.guest_path))?;
    }
    Ok(b.build())
}

fn build_bootstrap_ctx(opts: &RunOptions, man: &DeploymentManifest) -> Result<BootstrapCtx> {
    let mut ctx = BootstrapCtx::default();
    ctx.args = opts.arg.clone();

    // Role tags first — `--artifact-role NAME=ROLE`.
    let mut roles = std::collections::HashMap::<String, String>::new();
    for entry in &opts.artifact_role {
        let (name, role) = entry.split_once('=').ok_or_else(|| {
            anyhow::anyhow!("--artifact-role expects NAME=ROLE, got {entry:?}")
        })?;
        roles.insert(name.into(), role.into());
    }

    // CLI-passed artifacts.
    for entry in &opts.artifact {
        let (name, path) = entry.split_once('=').ok_or_else(|| {
            anyhow::anyhow!("--artifact expects NAME=PATH, got {entry:?}")
        })?;
        let bytes = std::fs::read(path)
            .with_context(|| format!("reading artifact {name} from {path}"))?;
        let digest = manifest::blake3_of(&bytes);
        let role = roles.get(name).cloned().unwrap_or_else(|| "workload".into());
        ctx.artifacts.insert(name.into(), BootstrapArtifact { role, digest, bytes });
    }

    // Manifest workloads.
    for w in &man.workloads {
        let path = w.path.as_ref().ok_or_else(|| {
            anyhow::anyhow!("workload {:?} has no path resolved", w.artifact_name)
        })?;
        let bytes = std::fs::read(path)
            .with_context(|| format!("reading workload {}", path.display()))?;
        ctx.artifacts.insert(
            w.artifact_name.clone(),
            BootstrapArtifact {
                role: "workload".into(),
                digest: w.digest.clone(),
                bytes,
            },
        );
    }
    Ok(ctx)
}

// -----------------------------------------------------------------------------
// Composition step execution
// -----------------------------------------------------------------------------

fn execute_composition(man: &DeploymentManifest) -> Result<PathBuf> {
    use std::collections::HashMap;
    use std::process::Command as SysCommand;

    let mut paths: HashMap<String, PathBuf> = HashMap::new();
    let mut record = |c: &ComponentRef| {
        if let Some(p) = &c.path {
            paths.insert(c.digest.clone(), p.clone());
        }
    };
    record(&man.control_plane);
    record(&man.controller);
    record(&man.target);
    for c in &man.components {
        record(c);
    }
    for w in &man.workloads {
        if let Some(p) = &w.path {
            paths.insert(w.digest.clone(), p.clone());
        }
    }

    let tmp_root = std::env::temp_dir().join(format!(
        "manifest-runner-compose-{}-{}",
        sanitize(man.label()),
        std::process::id()
    ));
    std::fs::create_dir_all(&tmp_root).with_context(|| {
        format!("creating composition scratch dir {}", tmp_root.display())
    })?;

    let mut last_output: Option<PathBuf> = None;
    for (idx, step) in man.composition.iter().enumerate() {
        match step {
            manifest::CompositionStep::Plug(plug) => {
                let plug_path = paths.get(&plug.plug_digest).ok_or_else(|| {
                    anyhow::anyhow!(
                        "composition step {idx}: plug digest {:?} not in components table",
                        plug.plug_digest
                    )
                })?;
                let socket_path = paths.get(&plug.socket_digest).ok_or_else(|| {
                    anyhow::anyhow!(
                        "composition step {idx}: socket digest {:?} not in components table",
                        plug.socket_digest
                    )
                })?;
                let out_path = tmp_root.join(format!("step-{idx}.wasm"));

                eprintln!(
                    "manifest compose {idx}: {} + {} -> {}",
                    plug_path.display(),
                    socket_path.display(),
                    out_path.display()
                );
                let status = SysCommand::new("wac")
                    .arg("plug")
                    .arg("--plug")
                    .arg(plug_path)
                    .arg(socket_path)
                    .arg("-o")
                    .arg(&out_path)
                    .status()
                    .with_context(|| "invoking `wac plug` — is it on $PATH?")?;
                if !status.success() {
                    bail!("wac plug (step {idx}) failed: {status}");
                }

                let out_bytes = std::fs::read(&out_path)
                    .with_context(|| format!("reading composition output {}", out_path.display()))?;
                let observed = manifest::blake3_of(&out_bytes);
                if observed != plug.output_digest {
                    bail!(
                        "composition step {idx} digest mismatch: manifest declares {}, wac plug output hashes to {}",
                        plug.output_digest,
                        observed
                    );
                }
                paths.insert(plug.output_digest.clone(), out_path.clone());
                last_output = Some(out_path);
            }
        }
    }

    if let Some(p) = paths.get(&man.target.digest) {
        Ok(p.clone())
    } else if let Some(p) = last_output {
        Ok(p)
    } else {
        man.target.path.clone().ok_or_else(|| anyhow::anyhow!("no composition output and no target path"))
    }
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

// -----------------------------------------------------------------------------
// Non-wasi/host import trapping
// -----------------------------------------------------------------------------

fn stub_non_wasi_imports_as_traps<T>(
    linker: &mut Linker<T>,
    component: &Component,
) -> Result<()> {
    let engine = component.engine().clone();
    let ty = component.component_type();
    for (name, extern_) in ty.imports(&engine) {
        if name.starts_with("wasi:") || name.starts_with("host:") {
            continue;
        }
        stub_non_wasi_extern(linker, name, &extern_.ty, &engine)?;
    }
    Ok(())
}

fn stub_non_wasi_extern<T>(
    linker: &mut Linker<T>,
    name: &str,
    ty: &wasmtime::component::types::ComponentItem,
    engine: &Engine,
) -> Result<()> {
    use wasmtime::component::types::ComponentItem;

    match ty {
        ComponentItem::ComponentInstance(inst) => {
            let mut inst_linker = linker.instance(name)?;
            let parent = name.to_string();
            for (export_name, export) in inst.exports(engine) {
                stub_instance_export(&mut inst_linker, &parent, export_name, &export.ty)?;
            }
        }
        ComponentItem::ComponentFunc(_) => {
            let n = name.to_string();
            linker.root().func_new(name, move |_, _, _, _| {
                Err(wasmtime::Error::msg(format!(
                    "unknown import: `{n}` has not been defined"
                )))
            })?;
        }
        _ => {}
    }
    Ok(())
}

fn stub_instance_export<T>(
    linker: &mut wasmtime::component::LinkerInstance<T>,
    parent: &str,
    export_name: &str,
    ty: &wasmtime::component::types::ComponentItem,
) -> Result<()> {
    use wasmtime::component::types::ComponentItem;
    match ty {
        ComponentItem::ComponentFunc(_) => {
            let full = format!("{parent}#{export_name}");
            linker.func_new(export_name, move |_, _, _, _| {
                Err(wasmtime::Error::msg(format!(
                    "unknown import: `{full}` has not been defined"
                )))
            })?;
        }
        ComponentItem::Resource(_) => {
            let ty = wasmtime::component::ResourceType::host::<()>();
            linker.resource(export_name, ty, |_, _| Ok(()))?;
        }
        _ => {}
    }
    Ok(())
}
