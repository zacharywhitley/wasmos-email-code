//! Native wasmtime runner for `gliner.composed.wasm` — the
//! wac-plugged composition of `gliner_component.wasm` (retrofit
//! consumer of `tegmentum:tokenizer/tokenizer-source`),
//! `stringcheese-tokenizer-component-hf-source.wasm`, and
//! `inference_provider_ort.wasm`.
//!
//! Sibling of [`cognition_vit_runner`] and [`cognition_t5_runner`]:
//! wires wasi:filesystem + host:onnx-runtime satisfier, instantiates
//! the guest, and drives one `predict_entities()` round-trip.  Same
//! wasmtime 48.0.1 pin so linker types line up.
//!
//! Not backed by wasmos-runtime — gliner has no `-wasmos-linked`
//! sibling because Wall-1
//! (`docs/gliner-wall-1-runtime-block.md`) previously scoped the
//! runtime block to the browser wasm-cm environment (adopt path),
//! not the native wasmtime one.  This runner exists specifically to
//! verify that the wasmtime path is unblocked after the retrofit +
//! wasmos-runtime session-load fix, and to gate the retrofit's
//! `words_mask_bio` heuristic against a real DeBERTa v3 fixture.
//!
//! # What gets wired
//!
//!   * `wasmtime_wasi::p2::add_to_linker_sync` — full wasi p2
//!     surface.  gliner's inference-provider-ort dependency needs
//!     `wasi:filesystem/preopens` to read `model.onnx` +
//!     `tokenizer.json` from the mounted model dir.
//!   * `wasmos_host_primitives_w48::onnx::add_onnx_runtime_to_linker`
//!     — the wasmtime satisfier for `host:onnx-runtime/runtime@0.1.0`.
//!
//! # Model preopen
//!
//! The composed guest's `MODEL_NAME` is `gliner_medium-v2.1`, so
//! inference-provider-ort walks
//! `/models/gliner_medium-v2.1/{model.onnx, tokenizer.json}`.  The
//! runner mounts the caller-supplied model dir at that WASI path.
//!
//! # Wire shape
//!
//! WIT signature:
//! `predict-entities: func(request-json: string, hint: ner-hint,
//!  max-spans: option<u32>) -> result<list<f32>, string>`.
//!
//! Input `request-json` is a JSON blob with fields `text`,
//! `labels-csv` (comma-separated labels), and optional `threshold`.
//!
//! Output `list<f32>` is a flat sequence of 4-tuples
//! `[start, end, label_idx, score]` per detected span.  The runner
//! reshapes them into a native `Vec<Span>` before returning.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use wasmtime::component::{Component, Linker, ResourceTable, Val};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

/// One entity span the runner decodes from a `predict_entities`
/// call.  Character offsets are into the caller-supplied `text`
/// (utf-8 byte offsets, per gliner's own convention).
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    /// Index into the `labels` slice the caller passed to
    /// [`Runner::predict_entities`].  `u32::MAX` when the guest
    /// could not resolve the span's label back to the caller's
    /// list (should never happen for a well-formed call).
    pub label_idx: u32,
    /// The label string the caller passed at `label_idx`, or an
    /// empty string when `label_idx == u32::MAX`.  Convenience
    /// projection — the runner already has the labels list, so it
    /// resolves the string alongside the raw index.
    pub label: String,
    /// Softmax probability the guest emitted for this span.
    pub score: f32,
}

/// Store state the wasmtime linker + resource table hang off.
pub struct HostState {
    pub wasi: WasiCtx,
    pub table: ResourceTable,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Native runner. Compile the component once + drive many
/// `predict_entities` calls against it.
pub struct Runner {
    engine: Engine,
    component: Component,
    /// Host directory to mount at `/models/<model_name>`.
    /// Must contain `model.onnx` + `tokenizer.json`.
    model_dir: Option<PathBuf>,
    /// Model name segment the composed guest's inference-provider-
    /// ort walks (`inf::load(model_name)` → `/models/<name>/model.
    /// onnx`).  Defaults to `gliner_medium-v2.1` — the value
    /// baked into cognition/crates/gliner-component/src/wasm.rs.
    /// Override via `Runner::with_model_name` when a downstream
    /// gliner variant (gliner-multitask-v1.0, gliner-large, …)
    /// bakes a different `MODEL_NAME`.
    model_name: String,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("model_dir", &self.model_dir)
            .field("model_name", &self.model_name)
            .finish_non_exhaustive()
    }
}

/// Default model-name segment the composed guest's inference-
/// provider-ort walks (per `MODEL_NAME = "gliner_medium-v2.1"` in
/// `crates/gliner-component/src/wasm.rs`).  Override at runtime
/// via [`Runner::with_model_name`].
pub const DEFAULT_MODEL_NAME: &str = "gliner_medium-v2.1";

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
            model_name: DEFAULT_MODEL_NAME.to_string(),
        })
    }

    /// Build from a wasm file on disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let bytes = std::fs::read(path.as_ref())
            .with_context(|| format!("read {}", path.as_ref().display()))?;
        Self::from_bytes(&bytes)
    }

    /// Set the host directory to preopen at `/models/<model_name>`.
    /// Must contain `model.onnx` (or a symlink to a specific ONNX
    /// variant) + `tokenizer.json`.
    pub fn with_model_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.model_dir = Some(dir.into());
        self
    }

    /// Override the model-name segment the composed guest walks.
    /// Must match the `MODEL_NAME` constant baked into whichever
    /// gliner-component variant produced the composed wasm.
    pub fn with_model_name(mut self, name: impl Into<String>) -> Self {
        self.model_name = name.into();
        self
    }

    /// Reference to the underlying wasmtime engine.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    fn build_wasi_ctx(&self) -> Result<WasiCtx> {
        let mut builder = WasiCtxBuilder::new();
        if let Some(dir) = &self.model_dir {
            if !dir.is_dir() {
                anyhow::bail!(
                    "model_dir {dir:?} does not exist or isn't a directory"
                );
            }
            let preopen = format!("/models/{}", self.model_name);
            builder
                .preopened_dir(dir, &preopen, FsPerms::ReadOnly)
                .map_err(|e| anyhow!("preopened_dir({dir:?} → {preopen:?}): {e:#}"))?;
        }
        builder.inherit_stderr().inherit_stdout();
        Ok(builder.build())
    }

    /// Drive one `predict_entities` call.  Returns the detected
    /// spans in the order the guest emitted them (already
    /// threshold-filtered; sorted by score-descending inside the
    /// guest).
    pub fn predict_entities(
        &self,
        text: &str,
        labels: &[&str],
        threshold: Option<f32>,
        max_spans: Option<u32>,
    ) -> Result<Vec<Span>> {
        let wasi = self.build_wasi_ctx()?;
        let state = HostState {
            wasi,
            table: ResourceTable::new(),
        };
        let mut store = Store::new(&self.engine, state);
        // gliner_medium-v2.1's ONNX is ~495 MB (quantized) or larger;
        // T5 already documents the same 1 GiB fuel bump this line
        // applies here.  See [[wasmtime_hostcall_fuel_default]].
        store.set_hostcall_fuel(1 << 30);

        let mut linker = Linker::<HostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| anyhow!("wasmtime_wasi p2 add_to_linker: {e:#}"))?;
        {
            // Session-1 ONNX slice: w48::onnx migrated to `#[host_iface(sync)]`;
            // install `HostOrtRuntime` via the Slice-2A/2B bridge pattern.
            let handler: std::sync::Arc<dyn wasmos_runtime_api::SyncHostCall> =
                std::sync::Arc::new(wasmos_host_primitives_w48::onnx::HostOrtRuntime::new());
            wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
                &self.engine,
                &mut linker,
                &self.component,
                wasmos_host_primitives_w48::onnx::INTERFACE_NAME,
                handler,
            )
            .map_err(|e| anyhow!("install host:onnx-runtime via bridge: {e:#}"))?;
        }

        let instance = linker
            .instantiate(&mut store, &self.component)
            .map_err(|e| anyhow!("linker.instantiate: {e:#}"))?;

        let iface = "tegmentum:ai/ner";
        let func_name = "predict-entities";
        let iface_idx = instance
            .get_export_index(&mut store, None, iface)
            .ok_or_else(|| anyhow!("component missing interface {iface}"))?;
        let fn_idx = instance
            .get_export_index(&mut store, Some(&iface_idx), func_name)
            .ok_or_else(|| anyhow!("interface {iface} missing function {func_name}"))?;
        let func = instance
            .get_func(&mut store, fn_idx)
            .ok_or_else(|| anyhow!("export {iface}.{func_name} is not a function"))?;

        let args = build_predict_args(text, labels, threshold, max_spans)?;
        let mut results = vec![Val::Bool(false); 1];
        func.call(&mut store, &args, &mut results)
            .map_err(|e| anyhow!("predict-entities Func::call: {e:#}"))?;

        decode_predict_result(&results[0], labels)
    }
}

/// Serialise the WIT request-json field the guest parses.
#[derive(Serialize)]
struct RequestBody<'a> {
    text: &'a str,
    #[serde(rename = "labels-csv")]
    labels_csv: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    threshold: Option<f32>,
}

fn build_predict_args(
    text: &str,
    labels: &[&str],
    threshold: Option<f32>,
    max_spans: Option<u32>,
) -> Result<Vec<Val>> {
    // gliner's guest splits `labels-csv` on `,` unconditionally, so
    // a label containing a comma would be silently split into two.
    // Reject at the boundary rather than upstream corruption.
    if labels.iter().any(|l| l.contains(',')) {
        anyhow::bail!("gliner labels must not contain `,` (would silently split into two)");
    }
    let body = RequestBody {
        text,
        labels_csv: labels.join(","),
        threshold,
    };
    let request_json =
        serde_json::to_string(&body).context("serialising predict_entities request-json")?;
    let request_json_val = Val::String(request_json);
    // hint: ner-hint is declared as `variant` (not `enum`) in
    // wit/ner.wit even though its single `default` case carries
    // no payload; wasmtime's dynamic Val distinguishes the two,
    // so a `variant`-declared type MUST marshal as
    // `Val::Variant`, not `Val::Enum`.
    let hint = Val::Variant("default".to_string(), None);
    let max_spans_val = match max_spans {
        Some(n) => Val::Option(Some(Box::new(Val::U32(n)))),
        None => Val::Option(None),
    };
    Ok(vec![request_json_val, hint, max_spans_val])
}

fn decode_predict_result(val: &Val, labels: &[&str]) -> Result<Vec<Span>> {
    let Val::Result(inner) = val else {
        anyhow::bail!("predict-entities return was not a result variant");
    };
    match inner {
        Ok(payload) => {
            let payload = payload
                .as_ref()
                .ok_or_else(|| anyhow!("predict-entities ok payload was empty"))?;
            let Val::List(items) = payload.as_ref() else {
                anyhow::bail!("predict-entities ok payload was not a list");
            };
            if items.len() % 4 != 0 {
                anyhow::bail!(
                    "predict-entities returned {} floats, expected a multiple of 4 (start, end, label_idx, score per span)",
                    items.len()
                );
            }
            let mut spans = Vec::with_capacity(items.len() / 4);
            for chunk in items.chunks_exact(4) {
                let start = as_f32(&chunk[0], "start")? as u32;
                let end = as_f32(&chunk[1], "end")? as u32;
                let label_idx_f = as_f32(&chunk[2], "label_idx")?;
                let label_idx = label_idx_f as u32;
                let score = as_f32(&chunk[3], "score")?;
                let label = labels
                    .get(label_idx as usize)
                    .map(|s| (*s).to_string())
                    .unwrap_or_default();
                spans.push(Span {
                    start,
                    end,
                    label_idx,
                    label,
                    score,
                });
            }
            Ok(spans)
        }
        Err(payload) => {
            let payload = payload
                .as_ref()
                .ok_or_else(|| anyhow!("predict-entities err payload was empty"))?;
            let Val::String(msg) = payload.as_ref() else {
                anyhow::bail!("predict-entities err payload was not a string");
            };
            anyhow::bail!("predict-entities error: {msg}")
        }
    }
}

fn as_f32(val: &Val, field: &str) -> Result<f32> {
    match val {
        Val::Float32(f) => Ok(*f),
        other => anyhow::bail!("predict-entities returned {field} as non-f32: {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_predict_args_shape() {
        let args = build_predict_args(
            "hello world",
            &["person", "org"],
            Some(0.5),
            Some(4),
        )
        .expect("build_predict_args");
        assert_eq!(args.len(), 3);
        let Val::String(s) = &args[0] else { panic!("arg0 not string") };
        assert!(s.contains("\"text\":\"hello world\""));
        assert!(s.contains("\"labels-csv\":\"person,org\""));
        assert!(s.contains("\"threshold\":0.5"));
        let Val::Variant(name, payload) = &args[1] else { panic!("arg1 not variant") };
        assert_eq!(name, "default");
        assert!(payload.is_none());
        let Val::Option(Some(inner)) = &args[2] else { panic!("arg2 not option-some") };
        let Val::U32(n) = inner.as_ref() else { panic!("arg2 inner not u32") };
        assert_eq!(*n, 4);
    }

    #[test]
    fn build_predict_args_rejects_comma_in_label() {
        let err = build_predict_args("t", &["a,b"], None, None).unwrap_err();
        assert!(err.to_string().contains("must not contain `,`"));
    }

    #[test]
    fn decode_predict_result_reshapes_flat_floats() {
        let payload = Val::List(vec![
            Val::Float32(0.0),
            Val::Float32(10.0),
            Val::Float32(0.0),
            Val::Float32(0.99),
            Val::Float32(19.0),
            Val::Float32(28.0),
            Val::Float32(1.0),
            Val::Float32(0.97),
        ]);
        let val = Val::Result(Ok(Some(Box::new(payload))));
        let labels = ["person", "organization"];
        let spans = decode_predict_result(&val, &labels).expect("decode");
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].end, 10);
        assert_eq!(spans[0].label, "person");
        assert!((spans[0].score - 0.99).abs() < 1e-5);
        assert_eq!(spans[1].label, "organization");
    }

    #[test]
    fn decode_predict_result_surfaces_error_string() {
        let err_payload = Val::String("inference-failed: boom".into());
        let val = Val::Result(Err(Some(Box::new(err_payload))));
        let err = decode_predict_result(&val, &[]).unwrap_err();
        assert!(err.to_string().contains("inference-failed: boom"));
    }
}
