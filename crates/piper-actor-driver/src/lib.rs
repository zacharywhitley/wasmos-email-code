//! Piper-on-Girder native driver library.
//!
//! # Phase 1 vs Phase 2
//!
//! * [`Driver`] — Phase 1, single Warm-Session actor.
//! * [`Pool`] — Phase 1.5, multi-voice Warm-Session pool
//!   (one Runtime, N actors keyed on voice).
//! * [`phase2::Phase2Pipeline`] — the full five-actor
//!   pipeline (driver + phonemize + id-build + warm-session
//!   pool + stitcher).
//!
//! # Phase 1 shape
//!
//! Thin wrapper around `girder::Runtime` that:
//!
//! 1. Registers cognition's wasmos-native ORT satisfier via
//!    `Runtime::add_host_imports` (needs the girder patch
//!    landed in `d7fd896`).
//! 2. Spawns the `warm-session-actor` wasm component with the
//!    Piper ONNX model bytes as init args.
//! 3. Exposes `warm()` and `synthesize(input_ids, input_lengths,
//!    scales)` methods that translate to actor mailbox calls.
//!
//! Intended consumers: the `piper-actor-bench` binary (this
//! crate's `src/bin/bench.rs`) and any integration test that
//! wants to exercise the pilot end-to-end.
//!
//! See `docs/spec/piper-on-girder.md` for the full pilot design.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use girder_core::{
    ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec,
};
use girder_runtime::Runtime;

pub mod phase2;

/// One driver = one girder Runtime + one warm-session-actor
/// incarnation.  Multi-voice serving is Phase 2 (multiple
/// spawn_actor calls, each with a distinct ActorName +
/// distinct model bytes).
pub struct Driver {
    rt: Runtime,
    actor: ActorName,
}

impl Driver {
    /// Construct + spawn the actor.  Blocks on the async spawn.
    /// `voice_name` becomes the actor's registry key.  `wasm_path`
    /// points at `warm_session_actor.wasm` (built by
    /// `crates/warm-session-actor` via cargo-component).
    /// `model_path` points at the Piper voice's `model.onnx`.
    pub async fn spawn(
        voice_name: &str,
        wasm_path: &Path,
        model_path: &Path,
    ) -> Result<Self> {
        let rt = Runtime::new().map_err(|e| anyhow::anyhow!("Runtime::new: {e}"))?;

        // The load-bearing new hook (girder d7fd896).  Injects the
        // ORT satisfier into every subsequently-spawned actor's
        // linker.
        rt.add_host_imports(
            cognition_ort_wasmos_satisfier::ort_host_imports(),
        );

        let model_bytes = std::fs::read(model_path)
            .with_context(|| format!("read {}", model_path.display()))?;

        let actor = ActorName::new(voice_name);
        rt.spawn(SpawnSpec {
            module: ModuleRef::Path(
                wasm_path
                    .to_str()
                    .context("wasm_path is not utf-8")?
                    .to_string(),
            ),
            name: actor.clone(),
            flavor: ActorFlavor::Component,
            // TurnWasi so the actor gets the wasi:* imports its
            // libstd needs (the guest's `cargo component build`
            // emits wasi:{cli,io,clocks,filesystem} imports even
            // when the actor's own code doesn't call them).
            exec_mode: ExecMode::TurnWasi,
            init_args: model_bytes,
            budgets: Budgets::default(),
            capability_grants: Vec::new(),
            capability_mode: None,
        })
        .map_err(|e| anyhow::anyhow!("spawn warm-session-actor: {e}"))?;

        Ok(Self { rt, actor })
    }

    /// Send `"warm"`.  Idempotent; a second call is a no-op inside
    /// the actor.  Returns the wall-clock elapsed.
    pub async fn warm(&self) -> Result<std::time::Duration> {
        let t0 = std::time::Instant::now();
        let reply = self
            .rt
            .call(&self.actor, "warm", Vec::new())
            .await
            .map_err(|e| anyhow::anyhow!("actor call warm: {e}"))?;
        if !reply.is_empty() {
            anyhow::bail!("warm reply expected empty, got {} bytes", reply.len());
        }
        Ok(t0.elapsed())
    }

    /// Send `"synthesize"`.  Encodes the three input vectors into
    /// the actor's wire format, sends, decodes the PCM reply.
    /// Returns `(pcm, elapsed)`.
    pub async fn synthesize(
        &self,
        input_ids: &[i64],
        input_lengths: &[i64],
        scales: &[f32],
    ) -> Result<(Vec<f32>, std::time::Duration)> {
        let payload = encode_synthesize_payload(input_ids, input_lengths, scales);
        let t0 = std::time::Instant::now();
        let reply = self
            .rt
            .call(&self.actor, "synthesize", payload)
            .await
            .map_err(|e| anyhow::anyhow!("actor call synthesize: {e}"))?;
        let elapsed = t0.elapsed();
        let pcm = decode_pcm_reply(&reply)?;
        Ok((pcm, elapsed))
    }

    /// Send `"release"`.
    pub async fn release(&self) -> Result<()> {
        let reply = self
            .rt
            .call(&self.actor, "release", Vec::new())
            .await
            .map_err(|e| anyhow::anyhow!("actor call release: {e}"))?;
        if !reply.is_empty() {
            anyhow::bail!("release reply expected empty, got {} bytes", reply.len());
        }
        Ok(())
    }
}

// ── Multi-voice Pool ────────────────────────────────────────────────────
//
// Phase 2 multi-voice serving.  Mirrors the wasi-nn pool pattern
// from `wasi-nn-actor-driver::Driver::ensure` — one Runtime, one
// ORT satisfier, N warm-session actors (one per voice).  Each
// voice gets its own actor holding its own graph handle; sync
// requests to different voices dispatch in parallel because the
// per-session Mutex in cognition-ort-wasmos-satisfier is
// per-graph, not per-satisfier.
//
// Currently proven structurally (single-voice runs green through
// the Pool wrapper too) — a real 2-voice demo requires a second
// Piper voice fixture on disk.  Only en_US-libritts-high is
// available in `/Users/zacharywhitley/git/cognition-models/piper-voice/`;
// fetch a sibling voice (e.g. en_US-lessac-medium) to exercise
// the cross-voice parallelism.

/// One Runtime + a lazily-populated actor pool keyed on voice
/// name.  Same ORT satisfier serves every voice.
pub struct Pool {
    rt: Runtime,
    wasm_path: PathBuf,
    voices: Mutex<HashMap<String, ActorName>>,
}

impl Pool {
    pub fn new(wasm_path: impl Into<PathBuf>) -> Result<Self> {
        let rt = Runtime::new().map_err(|e| anyhow::anyhow!("Runtime::new: {e}"))?;
        rt.add_host_imports(cognition_ort_wasmos_satisfier::ort_host_imports());
        Ok(Self {
            rt,
            wasm_path: wasm_path.into(),
            voices: Mutex::new(HashMap::new()),
        })
    }

    /// Number of warm voices currently in the pool.
    pub fn voice_count(&self) -> usize {
        self.voices.lock().unwrap().len()
    }

    /// Get-or-spawn the actor for `voice`.  On miss reads
    /// `model_path` into init_args, spawns, sends `warm`.
    pub async fn ensure(&self, voice: &str, model_path: &Path) -> Result<ActorName> {
        {
            let map = self.voices.lock().unwrap();
            if let Some(name) = map.get(voice) {
                return Ok(name.clone());
            }
        }
        let model_bytes = std::fs::read(model_path)
            .with_context(|| format!("read {}", model_path.display()))?;
        let name = ActorName::new(format!("piper:{voice}:{}", std::process::id()));
        self.rt
            .spawn(SpawnSpec {
                module: ModuleRef::Path(
                    self.wasm_path
                        .to_str()
                        .context("wasm_path is not utf-8")?
                        .to_string(),
                ),
                name: name.clone(),
                flavor: ActorFlavor::Component,
                exec_mode: ExecMode::TurnWasi,
                init_args: model_bytes,
                budgets: Budgets::default(),
                capability_grants: Vec::new(),
                capability_mode: None,
            })
            .map_err(|e| anyhow::anyhow!("spawn piper actor for {voice}: {e}"))?;
        self.rt
            .call(&name, "warm", Vec::new())
            .await
            .map_err(|e| anyhow::anyhow!("warm {voice}: {e}"))?;
        self.voices.lock().unwrap().insert(voice.to_string(), name.clone());
        Ok(name)
    }

    /// Synthesize on a specific voice.  Encodes inputs, sends,
    /// decodes PCM reply.  Returns `(pcm, elapsed)`.
    pub async fn synthesize(
        &self,
        voice: &str,
        model_path: &Path,
        input_ids: &[i64],
        input_lengths: &[i64],
        scales: &[f32],
    ) -> Result<(Vec<f32>, std::time::Duration)> {
        let name = self.ensure(voice, model_path).await?;
        let payload = encode_synthesize_payload(input_ids, input_lengths, scales);
        let t0 = std::time::Instant::now();
        let reply = self
            .rt
            .call(&name, "synthesize", payload)
            .await
            .map_err(|e| anyhow::anyhow!("synthesize {voice}: {e}"))?;
        let elapsed = t0.elapsed();
        let pcm = decode_pcm_reply(&reply)?;
        Ok((pcm, elapsed))
    }
}

// ── wire format (mirror of warm-session-actor's own framing) ───────────

pub(crate) fn encode_synthesize_payload(ids: &[i64], lengths: &[i64], scales: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + ids.len() * 8 + lengths.len() * 8 + scales.len() * 4);
    out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
    for i in ids {
        out.extend_from_slice(&i.to_le_bytes());
    }
    out.extend_from_slice(&(lengths.len() as u32).to_le_bytes());
    for l in lengths {
        out.extend_from_slice(&l.to_le_bytes());
    }
    out.extend_from_slice(&(scales.len() as u32).to_le_bytes());
    for s in scales {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

pub(crate) fn decode_pcm_reply(payload: &[u8]) -> Result<Vec<f32>> {
    if payload.len() < 4 {
        anyhow::bail!("pcm reply too short: {} bytes", payload.len());
    }
    let n = u32::from_le_bytes(payload[..4].try_into().unwrap()) as usize;
    let end = 4 + n * 4;
    if end != payload.len() {
        anyhow::bail!(
            "pcm reply length mismatch: header says {n} samples ({} bytes), \
             have {} bytes total",
            end,
            payload.len()
        );
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let off = 4 + i * 4;
        out.push(f32::from_le_bytes(payload[off..off + 4].try_into().unwrap()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesize_payload_round_trips() {
        let ids = vec![1i64, 2, 3, 4];
        let lens = vec![4i64];
        let scales = vec![0.667f32, 1.0, 0.8];
        let payload = encode_synthesize_payload(&ids, &lens, &scales);
        // Manual decode to confirm the layout the actor expects.
        // Same shape as the guest's decode_synthesize_payload.
        assert_eq!(u32::from_le_bytes(payload[..4].try_into().unwrap()), 4);
        assert_eq!(payload.len(), 4 + 4 * 8 + 4 + 1 * 8 + 4 + 3 * 4);
    }

    #[test]
    fn pcm_reply_round_trips() {
        let pcm = vec![0.1f32, -0.2, 0.3, -0.4];
        let mut reply = (pcm.len() as u32).to_le_bytes().to_vec();
        for s in &pcm {
            reply.extend_from_slice(&s.to_le_bytes());
        }
        let out = decode_pcm_reply(&reply).unwrap();
        assert_eq!(out, pcm);
    }
}
