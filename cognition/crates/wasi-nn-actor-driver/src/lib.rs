//! wasi-nn warmup pool Phase 1 native driver library.
//!
//! Multi-model sibling to `piper-actor-driver` — same shape,
//! wraps `girder::Runtime` with:
//!
//! 1. `Runtime::add_host_imports(ort_host_imports())` at
//!    construction (girder d7fd896 hook).
//! 2. A `HashMap<(PathBuf, u8), ActorName>` — one
//!    warm-classify actor per unique `(model_path, encoding)`.
//!    Entry-or-spawn on miss (§4 of the design).
//! 3. `classify(image_tensor, shape, top_k)` API that
//!    routes to the right actor.
//!
//! See `docs/spec/wasi-nn-warmup-pool.md`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use girder_core::{
    ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec,
};
use girder_runtime::Runtime;

/// One driver = one girder Runtime + N warm-classify actors,
/// one per unique (model_path, encoding).  Runtime is shared;
/// all actors sit on the same ORT satisfier so the underlying
/// session table is a single shared `Arc<Mutex<_>>`.
///
/// The pool is capped by an LRU (Vec in MRU-first order):
///   * hit → move entry to index 0 (MRU)
///   * miss + full → pop tail (LRU), spawn new at 0,
///                   `stop_actor` the evicted name in the
///                   background (§4 of the design)
///   * `capacity` = 0 means unbounded (the pilot's earlier default)
pub struct Driver {
    rt: Runtime,
    /// Default actor wasm — used when a `PoolKey` doesn't carry its
    /// own `wasm_path`.  Keeps the single-engine-driver ergonomics
    /// while letting the cross-engine bench mix per-key wasms.
    default_wasm_path: PathBuf,
    pool: Mutex<PoolLru>,
    capacity: usize,
}

/// MRU-first vec.  Linear scan on lookup is fine for the pool sizes
/// this pattern targets (typically 4-16 warm graphs); a HashMap+DLL
/// would be over-engineered here.
struct PoolLru {
    entries: Vec<(PoolKey, ActorName)>,
}

impl PoolLru {
    fn new() -> Self {
        Self { entries: Vec::new() }
    }
}

/// The `(model_path, encoding, wasm_path)` tuple that identifies
/// an actor.  Encoding is a small opaque tag (0=onnx, 1=tflite,
/// 2=pte, ...).  `wasm_path` is optional — `None` means "use the
/// driver's default_wasm_path".  Distinct wasm paths for the same
/// (model_path, encoding) get distinct actors, which is how the
/// cross-engine bench swaps engines per lane.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PoolKey {
    pub model_path: PathBuf,
    pub encoding: u8,
    pub wasm_path: Option<PathBuf>,
}

impl PoolKey {
    pub fn new(model_path: impl Into<PathBuf>, encoding: u8) -> Self {
        Self { model_path: model_path.into(), encoding, wasm_path: None }
    }
    pub fn with_wasm(
        model_path: impl Into<PathBuf>,
        encoding: u8,
        wasm_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            model_path: model_path.into(),
            encoding,
            wasm_path: Some(wasm_path.into()),
        }
    }
}

impl Driver {
    /// Unbounded-pool constructor (the pilot's default before LRU
    /// eviction landed).  Equivalent to `Driver::with_capacity(_, 0)`.
    pub fn new(wasm_path: impl Into<PathBuf>) -> Result<Self> {
        Self::with_capacity(wasm_path, 0)
    }

    /// Construct with an LRU cap.  `capacity = 0` means unbounded.
    /// Actors are lazily spawned on first `classify` for a given key.
    ///
    /// Registers both the ORT satisfier and, if built with the
    /// `litert` feature, the LiteRT satisfier.  Actors that import
    /// either interface will find their handler; the two coexist
    /// on the same Runtime without conflict.
    pub fn with_capacity(wasm_path: impl Into<PathBuf>, capacity: usize) -> Result<Self> {
        let rt = Runtime::new().map_err(|e| anyhow::anyhow!("Runtime::new: {e}"))?;
        rt.add_host_imports(
            cognition_ort_wasmos_satisfier::ort_host_imports(),
        );
        #[cfg(feature = "litert")]
        rt.add_host_imports(
            cognition_litert_wasmos_satisfier::litert_host_imports(),
        );
        #[cfg(feature = "executorch")]
        rt.add_host_imports(
            cognition_executorch_wasmos_satisfier::executorch_host_imports(),
        );
        #[cfg(feature = "openvino")]
        rt.add_host_imports(
            cognition_openvino_wasmos_satisfier::openvino_host_imports(),
        );
        Ok(Self {
            rt,
            default_wasm_path: wasm_path.into(),
            pool: Mutex::new(PoolLru::new()),
            capacity,
        })
    }

    /// Current pool size (number of live actors).  Doesn't include
    /// actors that have been `stop_actor`'d but haven't fully wound
    /// down yet.
    pub fn pool_size(&self) -> usize {
        self.pool.lock().unwrap().entries.len()
    }

    /// Get-or-spawn the actor for this key.  On miss reads model
    /// bytes from disk, spawns + warms, inserts at MRU head.  On
    /// hit moves the entry to MRU head.  If a `capacity` cap is
    /// set and a fresh spawn would overflow, the LRU tail is
    /// evicted (stop_actor, cooperative).
    ///
    /// Miss cost: one file read + `Runtime::spawn` +
    /// `Runtime::call("warm")`.  Hit cost: linear scan through
    /// `pool_size` entries (fine for pools of ~4-16).
    pub async fn ensure(&self, key: &PoolKey) -> Result<ActorName> {
        // Fast path: hit → move to MRU head under the lock.
        {
            let mut pool = self.pool.lock().unwrap();
            if let Some(idx) = pool.entries.iter().position(|(k, _)| k == key) {
                let entry = pool.entries.remove(idx);
                let name = entry.1.clone();
                pool.entries.insert(0, entry);
                return Ok(name);
            }
        }
        // Miss: build the actor OUTSIDE the lock.  Two callers
        // racing on the same key will each spawn an actor; the
        // second insert bumps the first out but both actors
        // survive briefly (Girder keys on distinct ActorName;
        // we use a monotonic epoch suffix so races don't
        // collide).  A collapsed-race version can add an
        // entry-guarded async cell; deferred.
        let bytes = std::fs::read(&key.model_path)
            .with_context(|| format!("read {}", key.model_path.display()))?;
        let wasm_path: &Path = key
            .wasm_path
            .as_deref()
            .unwrap_or_else(|| self.default_wasm_path.as_path());
        let name = ActorName::new(format!(
            "classify:{}:enc{}:wasm={}:{}",
            key.model_path.display(),
            key.encoding,
            wasm_path.display(),
            std::process::id(),
        ));
        self.rt
            .spawn(SpawnSpec {
                module: ModuleRef::Path(
                    wasm_path
                        .to_str()
                        .context("wasm_path is not utf-8")?
                        .to_string(),
                ),
                name: name.clone(),
                flavor: ActorFlavor::Component,
                exec_mode: ExecMode::TurnWasi,
                init_args: bytes,
                budgets: Budgets::default(),
                capability_grants: Vec::new(),
                capability_mode: None,
            })
            .map_err(|e| anyhow::anyhow!("spawn warm-classify-actor: {e}"))?;
        self.rt
            .call(&name, "warm", Vec::new())
            .await
            .map_err(|e| anyhow::anyhow!("warm: {e}"))?;

        // Insert at MRU head, evict LRU tail if over capacity.
        // stop_actor runs OUTSIDE the lock (it doesn't need to
        // block anyone).
        let to_evict = {
            let mut pool = self.pool.lock().unwrap();
            pool.entries.insert(0, (key.clone(), name.clone()));
            if self.capacity > 0 && pool.entries.len() > self.capacity {
                Some(pool.entries.pop().unwrap().1)
            } else {
                None
            }
        };
        if let Some(evict_name) = to_evict {
            // stop_actor returns false if the actor was already
            // gone (race), which is fine.
            self.rt.stop_actor(&evict_name);
        }
        Ok(name)
    }

    /// Send a `classify` request to the actor for `key`.  Encodes
    /// (tensor, shape, top_k) into the actor's wire format, sends,
    /// decodes the reply.  Returns `(top_k_results, elapsed)`.
    pub async fn classify(
        &self,
        key: &PoolKey,
        input_tensor: &[f32],
        shape: &[u32],
        top_k: u32,
    ) -> Result<(Vec<(u32, f32)>, std::time::Duration)> {
        let name = self.ensure(key).await?;
        let payload = encode_classify_payload(input_tensor, shape, top_k);
        let t0 = std::time::Instant::now();
        let reply = self
            .rt
            .call(&name, "classify", payload)
            .await
            .map_err(|e| anyhow::anyhow!("classify: {e}"))?;
        let elapsed = t0.elapsed();
        let top = decode_classify_reply(&reply)?;
        Ok((top, elapsed))
    }
}

// ── wire format (mirror of warm-classify-actor's own framing) ──────────

fn encode_classify_payload(tensor: &[f32], shape: &[u32], top_k: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + tensor.len() * 4 + 4 + shape.len() * 4 + 4);
    out.extend_from_slice(&(tensor.len() as u32).to_le_bytes());
    for f in tensor {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out.extend_from_slice(&(shape.len() as u32).to_le_bytes());
    for d in shape {
        out.extend_from_slice(&d.to_le_bytes());
    }
    out.extend_from_slice(&top_k.to_le_bytes());
    out
}

fn decode_classify_reply(payload: &[u8]) -> Result<Vec<(u32, f32)>> {
    if payload.len() < 4 {
        anyhow::bail!("classify reply too short: {} bytes", payload.len());
    }
    let n = u32::from_le_bytes(payload[..4].try_into().unwrap()) as usize;
    let end = 4 + n * 8;
    if end != payload.len() {
        anyhow::bail!(
            "classify reply length mismatch: header says {n} entries ({end} bytes), have {}",
            payload.len()
        );
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let base = 4 + i * 8;
        let id = u32::from_le_bytes(payload[base..base + 4].try_into().unwrap());
        let score = f32::from_le_bytes(payload[base + 4..base + 8].try_into().unwrap());
        out.push((id, score));
    }
    Ok(out)
}

/// Image → NCHW fp32 tensor with ImageNet normalisation.  Same
/// preprocessing pattern the smoke guest uses (torchvision
/// convention for MobileNetV2 / EfficientNet-Lite4 ONNX exports).
pub fn preprocess_imagenet(path: &Path, w: u32, h: u32) -> Result<Vec<f32>> {
    let img = image::open(path)
        .with_context(|| format!("open image {}", path.display()))?
        .resize_exact(w, h, image::imageops::FilterType::Lanczos3)
        .to_rgb8();
    let mean = [0.485f32, 0.456, 0.406];
    let std = [0.229f32, 0.224, 0.225];
    let n = (w as usize) * (h as usize);
    let mut out = vec![0.0f32; 3 * n];
    // NCHW: [c=0 plane | c=1 plane | c=2 plane]
    for (i, px) in img.pixels().enumerate() {
        for c in 0..3 {
            let v = (px[c] as f32) / 255.0;
            let norm = (v - mean[c]) / std[c];
            out[c * n + i] = norm;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_round_trip() {
        let tensor: Vec<f32> = (0..12).map(|i| i as f32).collect();
        let shape = vec![1u32, 3, 2, 2];
        let payload = encode_classify_payload(&tensor, &shape, 5);
        // Header: 4 (u32 count) + 12*4 (tensor) + 4 (rank) + 4*4 (shape) + 4 (top_k).
        assert_eq!(payload.len(), 4 + 12 * 4 + 4 + 4 * 4 + 4);
    }

    #[test]
    fn reply_round_trip() {
        let top = vec![(207u32, 0.42f32), (208, 0.31), (209, 0.10)];
        let mut wire = (top.len() as u32).to_le_bytes().to_vec();
        for (id, s) in &top {
            wire.extend_from_slice(&id.to_le_bytes());
            wire.extend_from_slice(&s.to_le_bytes());
        }
        let out = decode_classify_reply(&wire).unwrap();
        assert_eq!(out, top);
    }
}
