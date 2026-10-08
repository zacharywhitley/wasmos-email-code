//! Binaryen roundtrip through the WasmOS runtime.
//!
//! Instantiate the Binaryen wasm component (bytes from
//! `wasmos-binaryen-component-embed`) via `wasmos-runtime-select` and
//! invoke its `optimize(core_module_bytes, options) -> optimized`
//! export. Behind the `runtime` feature so default builds don't
//! require a selected adapter.

use component_ir::Program;

#[cfg(feature = "runtime")]
use component_ir::ComponentImplementation;

#[derive(Debug, Clone, Default)]
pub struct BinaryenOptions {
    /// Pass level 0..=4. Higher values enable more aggressive passes.
    pub level: u8,
    /// Shrink size at the cost of code quality. Mirrors wasm-opt -Oz.
    pub shrink: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum BinaryenError {
    #[error("adapter unavailable: {reason}")]
    AdapterUnavailable { reason: &'static str },
    #[error("binaryen wasm component failed: {detail}")]
    Component { detail: String },
    #[error("runtime: {detail}")]
    Runtime { detail: String },
}

/// Entry: walk every binary component in the program; for each core
/// module eligible for optimization, run it through the Binaryen
/// component's `optimize` export and replace the bytes in place.
/// Returns the count of modules actually rewritten (bytes replaced
/// AND non-empty output).
///
/// The function treats `.implementation == Binary(bid)` entries whose
/// bytes carry a core-module wasm magic+version (`\0asm\x01\x00\x00\x00`)
/// as core-module targets. True component binaries
/// (`\0asm\x0D\x00\x01\x00`) are left to a later nested-core extraction
/// slice.
pub fn optimize_core_modules(
    program: &mut Program,
    opts: &BinaryenOptions,
) -> Result<usize, BinaryenError> {
    #[cfg(not(feature = "runtime"))]
    {
        let _ = (program, opts);
        return Ok(0);
    }
    #[cfg(feature = "runtime")]
    {
        optimize_impl(program, opts)
    }
}

#[cfg(feature = "runtime")]
fn optimize_impl(
    program: &mut Program,
    opts: &BinaryenOptions,
) -> Result<usize, BinaryenError> {
    use bytes::Bytes;
    use wasmos_runtime_api::{
        CompileOptions, ComponentSource, ExecutionContext, RuntimeConfig, Value,
    };
    use wasmos_runtime_select::SelectedSyncRuntime;

    // Collect eligible targets first (immutable borrow) before
    // mutating binaries.
    let targets: Vec<_> = program
        .components
        .iter()
        .filter_map(|(_, c)| match &c.implementation {
            ComponentImplementation::Binary(bid) => Some(*bid),
            _ => None,
        })
        .filter(|bid| {
            let bytes = &program.binaries[*bid].bytes;
            is_core_module(bytes)
        })
        .collect();
    if targets.is_empty() {
        return Ok(0);
    }

    // Spin up Binaryen once; reuse across targets. Binaryen is
    // compiled from C++ so it uses wasm exceptions, and `_initialize`
    // reads monotonic clock → wire a minimal WASI env. The vendored
    // artifact is ~8 MB; stay with the default compile optimisation
    // (fast enough) rather than opt-out — Binaryen's optimize call
    // itself does arithmetic-folding work where cranelift speed
    // matters more than CPSAT/Z3.
    let diag = std::env::var_os("WASMOS_BINARYEN_DIAG").is_some();
    let config = RuntimeConfig::default().with_wasm_exceptions(true);
    let runtime = match SelectedSyncRuntime::new(config) {
        Ok(r) => r,
        Err(e) => {
            if diag {
                eprintln!("binaryen: SelectedSyncRuntime::new failed: {e}");
            }
            return Ok(0);
        }
    };
    let embed_bytes = wasmos_binaryen_component_embed::BYTES;
    let component = match runtime.compile_component(
        ComponentSource::Bytes {
            bytes: Bytes::copy_from_slice(embed_bytes),
            name: Some("tegmentum-binaryen".into()),
        },
        CompileOptions::default(),
    ) {
        Ok(c) => c,
        Err(e) => {
            if diag {
                eprintln!("binaryen: compile_component failed: {e}");
            }
            return Ok(0);
        }
    };
    let ctx = ExecutionContext::new().with_wasi(wasmos_runtime_api::wasi::WasiEnvironment::default());
    let mut instance = match runtime.instantiate(&component, ctx) {
        Ok(i) => i,
        Err(e) => {
            if diag {
                eprintln!("binaryen: instantiate failed: {e}");
            }
            return Ok(0);
        }
    };

    let options_value = encode_options(opts);
    let export_name = "tegmentum:binaryen/optimizer@0.1.0#optimize";
    let mut rewritten = 0usize;
    for bid in targets {
        let core_bytes = program.binaries[bid].bytes.clone();
        let input = Value::List(core_bytes.iter().map(|b| Value::U8(*b)).collect());
        let args = [input, options_value.clone()];
        let returned = match instance.call_export(export_name, &args) {
            Ok(r) => r,
            Err(e) => {
                if diag {
                    eprintln!("binaryen: call_export({export_name}) failed: {e}");
                }
                continue;
            }
        };
        let Some(top) = returned.first() else {
            if diag {
                eprintln!("binaryen: call_export returned no values");
            }
            continue;
        };
        if diag {
            eprintln!("binaryen: optimize returned {} value(s), top={}", returned.len(), top.kind());
        }
        let new_bytes = match top {
            Value::Result(Ok(Some(payload))) => extract_byte_list(payload.as_ref()),
            Value::Result(Ok(None)) => None,
            Value::Result(Err(_)) => None,
            Value::List(_) | Value::Bytes(_) => extract_byte_list(top),
            _ => None,
        };
        let Some(bytes_out) = new_bytes else {
            if diag {
                eprintln!("binaryen: could not extract output bytes");
            }
            continue;
        };
        if diag {
            eprintln!(
                "binaryen: optimize: in={} out={}",
                core_bytes.len(),
                bytes_out.len()
            );
        }
        if bytes_out.is_empty() || bytes_out == program.binaries[bid].bytes {
            continue;
        }
        program.binaries[bid].bytes = bytes_out;
        rewritten += 1;
    }

    if rewritten > 0 {
        program.touch_root();
    }
    Ok(rewritten)
}

/// Marshal `BinaryenOptions` into the `tegmentum:binaryen/optimizer#options`
/// record. All feature flags are set — downstream can walk whatever
/// features the input module declared.
#[cfg(feature = "runtime")]
fn encode_options(opts: &BinaryenOptions) -> wasmos_runtime_api::Value {
    use wasmos_runtime_api::Value;
    // All feature-set bits on. The WIT flag type is 28 named cases
    // (atomics, mutable-globals, …, relaxed-atomics) ordered as the
    // feature-set declaration lists them.
    const ALL_FEATURES: &[&str] = &[
        "atomics",
        "mutable-globals",
        "trunc-sat",
        "simd",
        "bulk-memory",
        "sign-ext",
        "exception-handling",
        "tail-call",
        "reference-types",
        "multivalue",
        "gc",
        "memory64",
        "relaxed-simd",
        "extended-const",
        "strings",
        "multi-memory",
        "stack-switching",
        "shared-everything",
        "fp16",
        "bulk-memory-opt",
        "call-indirect-overlong",
        "custom-descriptors",
        "acquire-release-atomics",
        "custom-page-sizes",
        "multibyte",
        "wide-arithmetic",
        "compact-imports",
        "relaxed-atomics",
    ];
    // The vendored binaryen_component.wasm's `options` record has
    // five fields (optimize-level, shrink-level, debug-info, features,
    // passes). Newer builds add `sourcemap-url` as a sixth; omit it
    // here to match the shipped artifact, and re-add alongside a
    // vendor bump when the embed crate's bytes grow it.
    Value::Record(vec![
        ("optimize-level".into(), Value::U8(opts.level.min(3))),
        (
            "shrink-level".into(),
            Value::U8(if opts.shrink { 2 } else { 0 }),
        ),
        ("debug-info".into(), Value::Bool(false)),
        (
            "features".into(),
            Value::Flags(ALL_FEATURES.iter().map(|s| s.to_string()).collect()),
        ),
        ("passes".into(), Value::Option(None)),
    ])
}

#[cfg(feature = "runtime")]
fn extract_byte_list(value: &wasmos_runtime_api::Value) -> Option<Vec<u8>> {
    use wasmos_runtime_api::Value;
    match value {
        Value::Bytes(b) => Some(b.to_vec()),
        Value::List(items) => items
            .iter()
            .map(|v| match v {
                Value::U8(x) => Some(*x),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// True iff `bytes` starts with the wasm core-module magic+version.
#[cfg(feature = "runtime")]
fn is_core_module(bytes: &[u8]) -> bool {
    bytes.len() >= 8
        && &bytes[..4] == b"\0asm"
        && bytes[4..8] == [0x01, 0x00, 0x00, 0x00]
}

#[cfg(test)]
mod tests {
    use super::*;
    use component_ir::program::Program;

    #[test]
    fn default_build_optimizes_nothing() {
        let mut p = Program::new();
        let count = optimize_core_modules(&mut p, &BinaryenOptions::default()).unwrap();
        assert_eq!(count, 0);
    }
}
