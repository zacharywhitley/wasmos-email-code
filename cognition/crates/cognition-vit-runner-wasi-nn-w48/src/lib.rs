//! Native wasmtime runner for the wasi:nn ViT image-
//! classification guest (`cognition-vit-component-wasi-nn`).
//!
//! Sibling of `cognition-vit-runner` (which handles the ORT
//! guest variant through the ADR-0029 abstraction surface).
//! The split happened in 2026-10-12 when the ADR-0029 cognition
//! migration arc moved the Runner off raw wasmtime: the ORT
//! satisfier (`HostOrtRuntime`) ported cleanly to
//! `#[host_iface(sync)]`, but the wasi:nn satisfier
//! (`wasmtime-wasi-nn`) has no abstraction-side counterpart
//! yet. See
//! `docs/design/runtime-abstraction/wasi-nn-abstraction-satisfier-plan.md`
//! for the three alternatives considered.
//!
//! The `-w48` suffix on this crate name per ADR-0029 §25
//! crate-name-immutability sanctions the raw wasmtime deps
//! `wasmtime-wasi-nn` requires.
//!
//! # What gets wired
//!
//! * `wasmtime_wasi::p2::add_to_linker_sync` — the full wasi
//!   p2 surface (needed by the wasi:nn component for its own
//!   non-wasi:nn imports).
//! * `cognition_wasi_nn_native_host_w48::add_wasi_nn_to_linker`
//!   — the wasi:nn satisfier backed by `wasmtime-wasi-nn`'s
//!   OpenVINO / ONNX / PyTorch backend set.
//!
//! # Store lifecycle
//!
//! Fresh `Store` per [`Runner::classify`] call. Future
//! optimisation could reuse the InstancePre + Store across
//! calls; today's cost is the wasm instantiate overhead per
//! invocation.

#![cfg(not(target_family = "wasm"))]

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use cognition_wasi_nn_native_host_w48::{default_ctx, WasiNnCtx, WasiNnView};
use wasmtime::component::{Component, Linker, ResourceTable, Val};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

/// Top-K result one `classify` call produces. Sorted
/// descending by `score` (the guest already sorts; the runner
/// just projects the WIT result-list to this struct).
#[derive(Debug, Clone, PartialEq)]
pub struct ClassScore {
    pub label_id: u32,
    pub score: f32,
}

/// Store state the wasmtime linker + resource table hang off.
pub struct HostState {
    pub wasi: WasiCtx,
    pub table: ResourceTable,
    pub wasi_nn: WasiNnCtx,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

fn wasi_nn_view(state: &mut HostState) -> WasiNnView<'_> {
    WasiNnView::new(&mut state.table, &mut state.wasi_nn)
}

/// Native runner for the wasi:nn guest variant.
pub struct Runner {
    engine: Engine,
    component: Component,
    /// Optional host directory to mount at `/models/vit` for
    /// guests that read `model.onnx` from a wasi preopen
    /// (wasi:nn guests typically load bytes via wasi:nn directly,
    /// so this is often `None`).
    model_dir: Option<PathBuf>,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("model_dir", &self.model_dir)
            .finish_non_exhaustive()
    }
}

impl Runner {
    /// Build a runner from raw wasm bytes. Compiles the
    /// component once with a fresh Engine.
    pub fn from_bytes(wasm_bytes: &[u8]) -> Result<Self> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        let engine = Engine::new(&config).map_err(|e| anyhow!("{e:#}"))?;
        let component = Component::from_binary(&engine, wasm_bytes)
            .map_err(|e| anyhow!("Component::from_binary: {e:#}"))?;
        Ok(Self {
            engine,
            component,
            model_dir: None,
        })
    }

    /// Build from a wasm file on disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let bytes = std::fs::read(path.as_ref())
            .with_context(|| format!("read {}", path.as_ref().display()))?;
        Self::from_bytes(&bytes)
    }

    /// Set the host directory to preopen as `/models/vit`.
    pub fn with_model_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.model_dir = Some(dir.into());
        self
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    fn build_wasi_ctx(&self) -> Result<WasiCtx> {
        let mut builder = WasiCtxBuilder::new();
        if let Some(dir) = &self.model_dir {
            if !dir.is_dir() {
                anyhow::bail!("model_dir {dir:?} does not exist or isn't a directory");
            }
            builder
                .preopened_dir(dir, "/models/vit", FsPerms::ReadOnly)
                .map_err(|e| anyhow!("preopened_dir({dir:?}): {e:#}"))?;
        }
        builder.inherit_stderr().inherit_stdout();
        Ok(builder.build())
    }

    /// Drive one classify round-trip through the wasi:nn guest.
    ///
    /// `pixel_data` MUST be `height * width * 3` floats laid out
    /// NCHW (batch = 1 implicit). `top_k` = None → backend default.
    pub fn classify(
        &self,
        pixel_data: Vec<f32>,
        height: u32,
        width: u32,
        top_k: Option<u32>,
    ) -> Result<Vec<ClassScore>> {
        let expected = (height as usize)
            .checked_mul(width as usize)
            .and_then(|hw| hw.checked_mul(3))
            .ok_or_else(|| anyhow!("dims overflow"))?;
        if pixel_data.len() != expected {
            anyhow::bail!(
                "pixel_data length {} does not match {height}x{width}x3 = {expected}",
                pixel_data.len()
            );
        }

        let wasi = self.build_wasi_ctx()?;
        let state = HostState {
            wasi,
            table: ResourceTable::new(),
            wasi_nn: default_ctx(),
        };
        let mut store = Store::new(&self.engine, state);
        // Bump wasmtime's per-store hostcall-fuel budget from the
        // 128 MiB default. See memory [[wasmtime_hostcall_fuel_default]].
        let _ = store.set_hostcall_fuel(1024 * 1024 * 1024);

        let mut linker = Linker::<HostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| anyhow!("wasmtime_wasi p2 add_to_linker: {e:#}"))?;
        cognition_wasi_nn_native_host_w48::add_wasi_nn_to_linker::<HostState>(
            &mut linker,
            wasi_nn_view,
        )
        .map_err(|e| anyhow!("add_wasi_nn_to_linker: {e:#}"))?;

        let instance = linker
            .instantiate(&mut store, &self.component)
            .map_err(|e| anyhow!("linker.instantiate: {e:#}"))?;

        let iface = "tegmentum:ai/image-classification";
        let func_name = "classify";
        let iface_idx = instance
            .get_export_index(&mut store, None, iface)
            .ok_or_else(|| anyhow!("component missing interface {iface}"))?;
        let fn_idx = instance
            .get_export_index(&mut store, Some(&iface_idx), func_name)
            .ok_or_else(|| anyhow!("interface {iface} missing function {func_name}"))?;
        let func = instance
            .get_func(&mut store, fn_idx)
            .ok_or_else(|| anyhow!("export {iface}.{func_name} is not a function"))?;

        let args = build_classify_args(pixel_data, height, width, top_k);
        let mut results = vec![Val::Bool(false); 1];
        func.call(&mut store, &args, &mut results)
            .map_err(|e| anyhow!("classify Func::call: {e:#}"))?;

        decode_classify_result(&results[0])
    }
}

/// Build the four Val arguments the WIT signature declares:
/// `data: list<f32>`, `height: u32`, `width: u32`,
/// `options: classify-options`.
fn build_classify_args(
    pixel_data: Vec<f32>,
    height: u32,
    width: u32,
    top_k: Option<u32>,
) -> Vec<Val> {
    let data = Val::List(pixel_data.into_iter().map(Val::Float32).collect());
    let top_k_field = match top_k {
        Some(k) => Val::Option(Some(Box::new(Val::U32(k)))),
        None => Val::Option(None),
    };
    let options = Val::Record(vec![("top-k".to_string(), top_k_field)]);
    vec![data, Val::U32(height), Val::U32(width), options]
}

/// Decode the `result<list<class-score>, classify-error>` return
/// into a native Vec<ClassScore>.
fn decode_classify_result(val: &Val) -> Result<Vec<ClassScore>> {
    let Val::Result(inner) = val else {
        anyhow::bail!("classify return was not a result variant");
    };
    match inner {
        Ok(payload) => {
            let payload = payload
                .as_ref()
                .ok_or_else(|| anyhow!("classify ok payload was empty"))?;
            let Val::List(scores) = payload.as_ref() else {
                anyhow::bail!("classify ok payload was not a list");
            };
            scores.iter().map(decode_class_score).collect()
        }
        Err(payload) => {
            let payload = payload
                .as_ref()
                .ok_or_else(|| anyhow!("classify err payload was empty"))?;
            anyhow::bail!("classify error: {}", format_classify_error(payload))
        }
    }
}

fn decode_class_score(val: &Val) -> Result<ClassScore> {
    let Val::Record(fields) = val else {
        anyhow::bail!("class-score was not a record");
    };
    let mut label_id: Option<u32> = None;
    let mut score: Option<f32> = None;
    for (name, v) in fields {
        match name.as_str() {
            "label-id" => {
                if let Val::U32(id) = v {
                    label_id = Some(*id);
                }
            }
            "score" => {
                if let Val::Float32(s) = v {
                    score = Some(*s);
                }
            }
            _ => {}
        }
    }
    Ok(ClassScore {
        label_id: label_id.ok_or_else(|| anyhow!("class-score missing label-id"))?,
        score: score.ok_or_else(|| anyhow!("class-score missing score"))?,
    })
}

fn format_classify_error(val: &Val) -> String {
    match val {
        Val::Variant(name, payload) => {
            let inner = match payload.as_ref().map(|b| b.as_ref()) {
                Some(Val::String(s)) => s.clone(),
                Some(v) => format!("{v:?}"),
                None => String::new(),
            };
            if inner.is_empty() {
                name.clone()
            } else {
                format!("{name}({inner})")
            }
        }
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_classify_args_has_four_vals() {
        let args = build_classify_args(vec![0.5; 12], 2, 2, Some(3));
        assert_eq!(args.len(), 4);
        match &args[0] {
            Val::List(items) => assert_eq!(items.len(), 12),
            _ => panic!("first arg not a list"),
        }
        assert!(matches!(&args[1], Val::U32(2)));
        assert!(matches!(&args[2], Val::U32(2)));
        match &args[3] {
            Val::Record(fields) => {
                assert_eq!(fields.len(), 1);
                assert_eq!(fields[0].0, "top-k");
                assert!(matches!(&fields[0].1, Val::Option(Some(_))));
            }
            _ => panic!("options not a record"),
        }
    }

    #[test]
    fn build_classify_args_none_top_k() {
        let args = build_classify_args(vec![0.5; 3], 1, 1, None);
        match &args[3] {
            Val::Record(fields) => {
                assert!(matches!(&fields[0].1, Val::Option(None)));
            }
            _ => panic!("options not a record"),
        }
    }

    #[test]
    fn decode_classify_result_ok_extracts_scores() {
        let payload = Val::List(vec![
            Val::Record(vec![
                ("label-id".into(), Val::U32(207)),
                ("score".into(), Val::Float32(0.85)),
            ]),
            Val::Record(vec![
                ("label-id".into(), Val::U32(281)),
                ("score".into(), Val::Float32(0.10)),
            ]),
        ]);
        let val = Val::Result(Ok(Some(Box::new(payload))));
        let scores = decode_classify_result(&val).unwrap();
        assert_eq!(scores.len(), 2);
        assert_eq!(scores[0].label_id, 207);
        assert!((scores[0].score - 0.85).abs() < 1e-6);
        assert_eq!(scores[1].label_id, 281);
    }

    #[test]
    fn decode_classify_result_err_bubbles_error() {
        let err_payload =
            Val::Variant("shape".into(), Some(Box::new(Val::String("wrong dims".into()))));
        let val = Val::Result(Err(Some(Box::new(err_payload))));
        let err = decode_classify_result(&val).unwrap_err();
        let s = format!("{err}");
        assert!(s.contains("shape"));
        assert!(s.contains("wrong dims"));
    }

    #[test]
    fn decode_classify_result_non_result_errors() {
        let val = Val::Bool(true);
        assert!(decode_classify_result(&val).is_err());
    }

    #[test]
    fn decode_class_score_missing_fields_errors() {
        let val = Val::Record(vec![("label-id".into(), Val::U32(1))]);
        assert!(decode_class_score(&val).is_err());
    }

    #[test]
    fn from_bytes_rejects_garbage() {
        let err = Runner::from_bytes(b"not wasm bytes at all").unwrap_err();
        let s = format!("{err:#}");
        assert!(s.contains("Component"), "unexpected: {s}");
    }
}
