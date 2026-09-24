//! Wasmtime host runner for the portable Wasm feature detector.
//!
//! Two modes:
//!  * default (core module): instantiates `detector.wasm`, supplies the
//!    raw `engine.validate` core-ABI import, invokes `detect`, and
//!    decodes the returned bitmap.
//!  * `--component`: instantiates the component-model variant against
//!    the `detector` world in `wit/engine.wit`, provides
//!    `feature-creature:engine/engine.validate` as a canonical-ABI
//!    import, and calls `detect-core`.
//!
//! Both modes emit the same feature bitmap, decoded against
//! `features.toml`.
//!
//! Runtime routing: this binary consumes the wasmos runtime
//! abstraction (`wasmos_runtime_api::Runtime`) rather than raw
//! wasmtime. The reference adapter is `wasmos-runtime-wasmtime-v48`;
//! bumping wasmos's own wasmtime pin propagates here without any
//! version change in this crate.

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Map, Value as JsonValue};
use std::{env, fs, path::PathBuf, process::ExitCode, sync::Arc};
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, CoreImportContext, CoreImportFn, CoreImports, CoreValue,
    ExecutionContext, HostCall, HostCallContext, HostImports, Runtime, RuntimeConfig,
    RuntimeResult, Value,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[derive(Deserialize)]
struct Registry {
    feature: Vec<Feature>,
}

#[derive(Deserialize, Clone)]
struct Feature {
    name: String,
    bit: u32,
    #[allow(dead_code)]
    probe: String,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(1)
        }
    }
}

async fn run() -> Result<()> {
    let Args {
        detector_path,
        json,
        component,
        self_check,
        emit_component,
        emit_out,
    } = parse_args()?;

    let workspace_root = detect_workspace_root()?;

    // --emit-component runs a build-time-style step (read raw
    // wit-bindgen output, encode via wit-component, write to disk).
    // Registry / runtime construction aren't needed, so short-circuit
    // before doing them.
    if emit_component {
        let input = detector_path.unwrap_or_else(|| default_component_path(&workspace_root));
        let output = emit_out.unwrap_or_else(|| default_encoded_component_path(&workspace_root));
        return emit_component_bytes(&input, &output);
    }

    let registry_src =
        fs::read_to_string(workspace_root.join("features.toml")).context("read features.toml")?;
    let mut registry: Registry = toml::from_str(&registry_src).context("parse features.toml")?;
    registry.feature.sort_by_key(|f| f.bit);

    let runtime = build_runtime()?;

    if self_check {
        let detector_path = detector_path.unwrap_or_else(|| default_detector_path(&workspace_root));
        let ok = detect_and_self_check(&runtime, &detector_path, &registry.feature).await?;
        if ok {
            println!("self-check: PASS");
            return Ok(());
        }
        println!("self-check: FAIL");
        std::process::exit(1);
    }

    let bitmap = if component {
        let detector_path =
            detector_path.unwrap_or_else(|| default_component_path(&workspace_root));
        detect_via_component(&runtime, &detector_path).await?
    } else {
        let detector_path = detector_path.unwrap_or_else(|| default_detector_path(&workspace_root));
        detect_via_core_module(&runtime, &detector_path, registry.feature.len()).await?
    };

    if json {
        emit_json(&runtime, &registry.feature, &bitmap)?;
    } else {
        emit_pretty(&registry.feature, &bitmap);
    }

    Ok(())
}

/// Construct the wasmos runtime this binary uses. The abstraction
/// picks the reference wasmtime adapter (v48); which proposals are
/// enabled is a function of the adapter's defaults plus whatever
/// portable knobs `RuntimeConfig` exposes.
fn build_runtime() -> Result<Arc<WasmtimeV48Runtime>> {
    let config = RuntimeConfig::default()
        .with_wasm_exceptions(true)
        .with_wasm_memory64(true)
        .with_wasm_multi_memory(true);
    let runtime = WasmtimeV48Runtime::new(config)
        .map_err(|e| anyhow!("construct wasmos wasmtime runtime: {e}"))?;
    Ok(Arc::new(runtime))
}

/// Core-module `engine.validate` handler. Reads `(ptr, len)` from
/// guest memory and asks the runtime whether the enclosed bytes
/// compile as a core module.
struct ValidateCoreImport {
    runtime: Arc<WasmtimeV48Runtime>,
}

#[async_trait]
impl CoreImportFn for ValidateCoreImport {
    async fn call(
        &self,
        ctx: &mut CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        // Signature: validate(ptr: i32, len: i32) -> i32
        let ptr = match args.first() {
            Some(CoreValue::I32(v)) => *v as u32,
            _ => return Ok(vec![CoreValue::I32(0)]),
        };
        let len = match args.get(1) {
            Some(CoreValue::I32(v)) => *v as u32,
            _ => return Ok(vec![CoreValue::I32(0)]),
        };
        let mut buf = vec![0u8; len as usize];
        if ctx
            .guest_memory_read("memory", ptr as u64, &mut buf)
            .is_err()
        {
            return Ok(vec![CoreValue::I32(0)]);
        }
        let ok = self
            .runtime
            .compile_module(
                ComponentSource::Bytes {
                    bytes: buf.into(),
                    name: Some("probe".into()),
                },
                CompileOptions::default(),
            )
            .await
            .is_ok();
        Ok(vec![CoreValue::I32(if ok { 1 } else { 0 })])
    }
}

/// Component-model `feature-creature:engine/engine.validate` handler.
/// Same intent as the core-module sibling: given a `list<u8>` of
/// candidate module bytes, ask the runtime whether it compiles.
struct ValidateHost {
    runtime: Arc<WasmtimeV48Runtime>,
}

#[async_trait]
impl HostCall for ValidateHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        if method != "validate" {
            return Ok(vec![Value::Bool(false)]);
        }
        // list<u8> lifts to Value::Bytes per the wasmos value-marshal
        // convention (see runtime/api/src/value.rs docs).
        let bytes = match args.into_iter().next() {
            Some(Value::Bytes(b)) => b,
            _ => return Ok(vec![Value::Bool(false)]),
        };
        let ok = self
            .runtime
            .compile_module(
                ComponentSource::Bytes {
                    bytes,
                    name: Some("probe".into()),
                },
                CompileOptions::default(),
            )
            .await
            .is_ok();
        Ok(vec![Value::Bool(ok)])
    }
}

async fn detect_via_core_module(
    runtime: &Arc<WasmtimeV48Runtime>,
    detector_path: &std::path::Path,
    registry_len: usize,
) -> Result<Vec<u8>> {
    let detector_bytes = fs::read(detector_path)
        .map_err(|e| anyhow!("load {}: {e}", detector_path.display()))?;

    let module = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: detector_bytes.into(),
                name: Some("detector".into()),
            },
            CompileOptions::default(),
        )
        .await
        .map_err(|e| anyhow!("compile detector core module: {e}"))?;

    let imports = CoreImports::new().register(
        "engine",
        "validate",
        Arc::new(ValidateCoreImport {
            runtime: runtime.clone(),
        }),
    );
    let ctx = ExecutionContext::new().with_core_imports(imports);

    let mut instance = runtime
        .instantiate_module(&module, ctx)
        .await
        .map_err(|e| anyhow!("instantiate detector: {e}"))?;

    let feature_count = call_u32(&mut instance, "feature_count").await?;
    let result_buffer = call_u32(&mut instance, "result_buffer").await?;
    let result_capacity = call_u32(&mut instance, "result_capacity").await?;

    let ret = instance
        .call_function(
            "detect",
            &[
                CoreValue::I32(result_buffer as i32),
                CoreValue::I32(result_capacity as i32),
            ],
        )
        .await
        .map_err(|e| anyhow!("call detect: {e}"))?;
    let written = match ret.first() {
        Some(CoreValue::I32(v)) => *v,
        other => return Err(anyhow!("detect returned unexpected shape: {other:?}")),
    };
    if written < 0 {
        return Err(anyhow!("detect returned {written}"));
    }
    let written = written as usize;

    let mut bitmap = vec![0u8; written];
    instance
        .read_memory("memory", result_buffer as u64, &mut bitmap)
        .await
        .map_err(|e| anyhow!("read result bitmap: {e}"))?;

    if feature_count as usize != registry_len {
        eprintln!(
            "warning: detector reports {feature_count} features but features.toml lists {registry_len}"
        );
    }

    Ok(bitmap)
}

/// Load a component-model detector and drive it through the `detector`
/// world defined in `wit/engine.wit`. Accepts either an already-encoded
/// component or a raw core wasm produced by wit-bindgen (in which case
/// it embeds the WIT metadata into a component in-memory via
/// `wit-component`).
async fn detect_via_component(
    runtime: &Arc<WasmtimeV48Runtime>,
    detector_path: &std::path::Path,
) -> Result<Vec<u8>> {
    let raw =
        fs::read(detector_path).map_err(|e| anyhow!("read {}: {e}", detector_path.display()))?;
    let encoded = ensure_component(raw).context("encode core module as component")?;

    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: encoded.into(),
                name: Some("detector".into()),
            },
            CompileOptions::default(),
        )
        .await
        .map_err(|e| anyhow!("compile detector component: {e}"))?;

    let imports = HostImports::new().register(
        // WIT package + interface + version — see `wit/engine.wit`.
        "feature-creature:engine/engine@0.2.0",
        Arc::new(ValidateHost {
            runtime: runtime.clone(),
        }),
    );
    let ctx = ExecutionContext::new().with_host_imports(imports);

    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .map_err(|e| anyhow!("instantiate detector component: {e}"))?;

    let ret = instance
        .call_export("detect-core", &[])
        .await
        .map_err(|e| anyhow!("call detect-core: {e}"))?;
    let bitmap = match ret.into_iter().next() {
        Some(Value::Bytes(b)) => b.to_vec(),
        Some(Value::List(items)) => items
            .into_iter()
            .map(|v| match v {
                Value::U8(b) => Ok(b),
                other => Err(anyhow!(
                    "detect-core returned non-u8 list element: {}",
                    other.kind()
                )),
            })
            .collect::<Result<Vec<u8>>>()?,
        other => return Err(anyhow!("detect-core returned unexpected shape: {other:?}")),
    };

    Ok(bitmap)
}

/// Return `bytes` unchanged if it's already a component-model binary,
/// otherwise wrap it as a component by encoding wit-bindgen's embedded
/// `component-type` metadata via `wit_component::ComponentEncoder`.
fn ensure_component(bytes: Vec<u8>) -> Result<Vec<u8>> {
    // Component-model preamble: `\0asm` followed by little-endian
    // version=0x000d, layer=0x0001. Core modules use version=1, layer=0.
    const COMPONENT_MAGIC: &[u8; 8] = b"\x00asm\x0d\x00\x01\x00";
    if bytes.len() >= 8 && &bytes[0..8] == COMPONENT_MAGIC {
        return Ok(bytes);
    }
    let encoded = wit_component::ComponentEncoder::default()
        .validate(true)
        .module(&bytes)?
        .encode()?;
    Ok(encoded)
}

/// Exercise the detector's `feature_bit_index` / `feature_name` exports and
/// cross-check them against `features.toml`. Prints per-check diagnostics to
/// stderr; returns `true` iff every check passed.
async fn detect_and_self_check(
    runtime: &Arc<WasmtimeV48Runtime>,
    detector_path: &std::path::Path,
    features: &[Feature],
) -> Result<bool> {
    let detector_bytes = fs::read(detector_path)
        .map_err(|e| anyhow!("load {}: {e}", detector_path.display()))?;

    let module = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes: detector_bytes.into(),
                name: Some("detector".into()),
            },
            CompileOptions::default(),
        )
        .await
        .map_err(|e| anyhow!("compile detector core module: {e}"))?;

    let imports = CoreImports::new().register(
        "engine",
        "validate",
        Arc::new(ValidateCoreImport {
            runtime: runtime.clone(),
        }),
    );
    let ctx = ExecutionContext::new().with_core_imports(imports);

    let mut instance = runtime
        .instantiate_module(&module, ctx)
        .await
        .map_err(|e| anyhow!("instantiate detector: {e}"))?;

    let result_buffer = call_u32(&mut instance, "result_buffer").await?;
    let result_capacity = call_u32(&mut instance, "result_capacity").await?;

    Ok(run_self_check(&mut instance, result_buffer, result_capacity, features).await)
}

async fn run_self_check(
    instance: &mut wasmos_runtime_api::ModuleInstance,
    result_buffer: u32,
    result_capacity: u32,
    features: &[Feature],
) -> bool {
    // 1) feature_bit_index("simd") must match features.toml.
    let expected_simd_bit = match features.iter().find(|f| f.name == "simd") {
        Some(f) => f.bit as i32,
        None => {
            eprintln!("self-check: features.toml has no `simd` entry");
            return false;
        }
    };
    let needle = b"simd";
    if let Err(e) = instance
        .write_memory("memory", result_buffer as u64, needle)
        .await
    {
        eprintln!("self-check: write needle failed: {e}");
        return false;
    }
    let got = match call_i32(
        instance,
        "feature_bit_index",
        &[
            CoreValue::I32(result_buffer as i32),
            CoreValue::I32(needle.len() as i32),
        ],
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("self-check: feature_bit_index call failed: {e}");
            return false;
        }
    };
    if got != expected_simd_bit {
        eprintln!("self-check: feature_bit_index(\"simd\") = {got}, expected {expected_simd_bit}");
        return false;
    }

    // 2) An unknown feature name must return -1.
    let unknown = b"definitely-not-a-real-feature";
    if let Err(e) = instance
        .write_memory("memory", result_buffer as u64, unknown)
        .await
    {
        eprintln!("self-check: write unknown-needle failed: {e}");
        return false;
    }
    let got = match call_i32(
        instance,
        "feature_bit_index",
        &[
            CoreValue::I32(result_buffer as i32),
            CoreValue::I32(unknown.len() as i32),
        ],
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("self-check: feature_bit_index(unknown) failed: {e}");
            return false;
        }
    };
    if got != -1 {
        eprintln!("self-check: feature_bit_index(unknown) = {got}, expected -1");
        return false;
    }

    // 3) feature_name(idx) must round-trip for every entry in features.toml.
    for feature in features {
        let written = match call_i32(
            instance,
            "feature_name",
            &[
                CoreValue::I32(feature.bit as i32),
                CoreValue::I32(result_buffer as i32),
                CoreValue::I32(result_capacity as i32),
            ],
        )
        .await
        {
            Ok(v) => v,
            Err(e) => {
                eprintln!("self-check: feature_name({}) failed: {e}", feature.bit);
                return false;
            }
        };
        if written < 0 {
            eprintln!(
                "self-check: feature_name({}) returned {written}, expected bytes-written",
                feature.bit
            );
            return false;
        }
        let mut buf = vec![0u8; written as usize];
        if let Err(e) = instance
            .read_memory("memory", result_buffer as u64, &mut buf)
            .await
        {
            eprintln!("self-check: read name bytes failed: {e}");
            return false;
        }
        if buf != feature.name.as_bytes() {
            eprintln!(
                "self-check: feature_name({}) returned {:?}, expected {:?}",
                feature.bit,
                String::from_utf8_lossy(&buf),
                feature.name
            );
            return false;
        }
    }

    // 4) feature_name(out-of-range) must return -1.
    let oor = features.len() as u32;
    let got = match call_i32(
        instance,
        "feature_name",
        &[
            CoreValue::I32(oor as i32),
            CoreValue::I32(result_buffer as i32),
            CoreValue::I32(result_capacity as i32),
        ],
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("self-check: feature_name(out-of-range) failed: {e}");
            return false;
        }
    };
    if got != -1 {
        eprintln!("self-check: feature_name({oor}) = {got}, expected -1");
        return false;
    }

    // 5) feature_name with too-small cap must return -2.
    let got = match call_i32(
        instance,
        "feature_name",
        &[
            CoreValue::I32(expected_simd_bit),
            CoreValue::I32(result_buffer as i32),
            CoreValue::I32(0),
        ],
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("self-check: feature_name(cap=0) failed: {e}");
            return false;
        }
    };
    if got != -2 {
        eprintln!("self-check: feature_name(cap=0) = {got}, expected -2");
        return false;
    }

    true
}

async fn call_u32(instance: &mut wasmos_runtime_api::ModuleInstance, name: &str) -> Result<u32> {
    let ret = instance
        .call_function(name, &[])
        .await
        .map_err(|e| anyhow!("call {name}: {e}"))?;
    match ret.first() {
        Some(CoreValue::I32(v)) => Ok(*v as u32),
        other => Err(anyhow!("{name} returned unexpected shape: {other:?}")),
    }
}

async fn call_i32(
    instance: &mut wasmos_runtime_api::ModuleInstance,
    name: &str,
    args: &[CoreValue],
) -> Result<i32> {
    let ret = instance
        .call_function(name, args)
        .await
        .map_err(|e| anyhow!("call {name}: {e}"))?;
    match ret.first() {
        Some(CoreValue::I32(v)) => Ok(*v),
        other => Err(anyhow!("{name} returned unexpected shape: {other:?}")),
    }
}

struct Args {
    detector_path: Option<PathBuf>,
    json: bool,
    component: bool,
    self_check: bool,
    emit_component: bool,
    emit_out: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut json = false;
    let mut component = false;
    let mut self_check = false;
    let mut emit_component = false;
    let mut emit_out: Option<PathBuf> = None;
    let mut detector_path: Option<PathBuf> = None;
    let mut it = env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--component" => component = true,
            "--self-check" => self_check = true,
            "--emit-component" => emit_component = true,
            "--" => {
                if let Some(p) = it.next() {
                    detector_path = Some(PathBuf::from(p));
                }
                break;
            }
            s if s.starts_with("--emit-component=") => {
                emit_component = true;
                emit_out = Some(PathBuf::from(&s["--emit-component=".len()..]));
            }
            s if s.starts_with("--") => {
                usage_and_exit();
            }
            _ => {
                if detector_path.is_some() {
                    usage_and_exit();
                }
                detector_path = Some(PathBuf::from(arg));
            }
        }
    }
    // At most one mode flag: --json is a detection mode; --self-check,
    // --component, and --emit-component are separate modes with
    // conflicting semantics.
    if json && self_check {
        eprintln!("--json and --self-check are mutually exclusive");
        std::process::exit(2);
    }
    if component && self_check {
        // Self-check needs the raw core-module exports (feature_bit_index,
        // feature_name). The component surface exposes only detect-core.
        eprintln!("--component and --self-check are mutually exclusive");
        std::process::exit(2);
    }
    if emit_component && (json || self_check || component) {
        eprintln!("--emit-component cannot be combined with other mode flags");
        std::process::exit(2);
    }
    Ok(Args {
        detector_path,
        json,
        component,
        self_check,
        emit_component,
        emit_out,
    })
}

fn usage_and_exit() -> ! {
    eprintln!(
        "usage: feature-creature [--json] [--component | --self-check | --emit-component[=<path>]] [detector.wasm]"
    );
    std::process::exit(2);
}

fn bit_is_set(bitmap: &[u8], bit: u32) -> bool {
    let byte = bit as usize / 8;
    let mask = 1u8 << (bit as usize % 8);
    bitmap.get(byte).map(|b| b & mask != 0).unwrap_or(false)
}

fn emit_pretty(features: &[Feature], bitmap: &[u8]) {
    for feature in features {
        let on = bit_is_set(bitmap, feature.bit);
        println!("{:24} {}", feature.name, if on { "yes" } else { "no" });
    }
}

fn emit_json(
    runtime: &Arc<WasmtimeV48Runtime>,
    features: &[Feature],
    bitmap: &[u8],
) -> Result<()> {
    // Preserve insertion order (features arrive sorted by bit) — requires
    // serde_json's `preserve_order` feature.
    let mut feature_map = Map::new();
    for feature in features {
        feature_map.insert(
            feature.name.clone(),
            JsonValue::Bool(bit_is_set(bitmap, feature.bit)),
        );
    }
    let metadata = runtime.metadata();
    let manifest = json!({
        "schema": "feature-creature/capability-manifest/v1",
        "namespace": "wasm.core",
        "host": {
            "engine": metadata.implementation.as_ref(),
            "version": metadata.implementation_version.as_ref(),
            "adapter": metadata.adapter.as_ref(),
        },
        "features": JsonValue::Object(feature_map),
    });
    let out = serde_json::to_string_pretty(&manifest).context("serialize manifest")?;
    println!("{out}");
    Ok(())
}

fn default_detector_path(workspace_root: &std::path::Path) -> PathBuf {
    workspace_root.join("target/wasm32-unknown-unknown/release/feature_creature_detector.wasm")
}

fn default_component_path(workspace_root: &std::path::Path) -> PathBuf {
    workspace_root
        .join("target/wasm32-unknown-unknown/release/feature_creature_detector_component.wasm")
}

fn default_encoded_component_path(workspace_root: &std::path::Path) -> PathBuf {
    workspace_root
        .join("target/wasm32-unknown-unknown/release/feature_creature_detector.component.wasm")
}

/// Read `input` (a raw wit-bindgen-produced core module with an embedded
/// `component-type` custom section), encode it via `wit-component`, and
/// write the resulting proper component to `output`. Prints the byte
/// count. No-op re-encode is silently accepted — `ensure_component`
/// returns already-encoded input unchanged.
fn emit_component_bytes(input: &std::path::Path, output: &std::path::Path) -> Result<()> {
    let raw = fs::read(input).map_err(|e| anyhow!("read {}: {e}", input.display()))?;
    let encoded = ensure_component(raw).context("encode component")?;
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).map_err(|e| anyhow!("create {}: {e}", parent.display()))?;
    }
    fs::write(output, &encoded).map_err(|e| anyhow!("write {}: {e}", output.display()))?;
    eprintln!("wrote {} ({} bytes)", output.display(), encoded.len());
    Ok(())
}

fn detect_workspace_root() -> Result<PathBuf> {
    let mut dir = env::current_dir()?;
    loop {
        if dir.join("features.toml").is_file() && dir.join("Cargo.toml").is_file() {
            return Ok(dir);
        }
        if !dir.pop() {
            return Err(anyhow!("could not locate workspace root (features.toml)"));
        }
    }
}
