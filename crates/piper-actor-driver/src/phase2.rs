//! Piper-on-Girder Phase 2 native pipeline.
//!
//! Sibling of [`crate::Driver`] (Phase 1, single Warm-Session
//! actor) + [`crate::Pool`] (Phase 1.5, multi-voice Warm-
//! Session pool). Composes the five actors landed in
//! `crates/{phonemize,id-build,warm-session,stitcher,driver}-
//! actor/` into an end-to-end synthesize path:
//!
//! ```text
//!  client.synthesize(text)
//!     │
//!     ▼
//!  driver-actor.synthesize(text) → plan(sentences)
//!     │
//!     for each sentence i in plan:
//!       phonemize-actor.phonemize(i, text) → (i, phonemes)
//!       id-build-actor.build(i, phonemes)  → (i, ids, lengths, scales)
//!       warm-session[i % pool].synthesize   → PCM
//!       stitcher-actor.chunk(i, pcm)       → ordered stitched chunks
//!     │
//!     ▼
//!  client receives ordered (sentence_id, pcm) pairs.
//! ```
//!
//! # Wire format
//!
//! The four Phase 2 guest actor crates (`crates/phonemize-
//! actor/`, `crates/id-build-actor/`, `crates/stitcher-
//! actor/`, `crates/driver-actor/`) are cargo-component-only
//! standalone workspaces — their Rust source doesn't build on
//! the native host. This module owns THE MIRROR of each
//! actor's encode/decode helpers so the native pipeline can
//! frame requests + parse replies without a path dep on the
//! guest crates. The actor-side + driver-side helpers are
//! kept byte-identical by convention; a mismatch surfaces
//! immediately as a decode error against a known-good
//! fixture.
//!
//! # Serial vs parallel dispatch
//!
//! Phase 2 skeleton does per-sentence fan-out SERIALLY —
//! each sentence goes through the four-stage pipeline before
//! the next starts. The Warm-Session pool exists to enable
//! parallel fan-out (Phase 2.5): concurrently dispatching
//! sentences 0..N to different pool slots so the ORT
//! `session.run` bulk latency overlaps across sentences.
//! Serial-only gives correctness; the parallel wrapper is a
//! natural follow-on that reuses this pipeline's actor state.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use girder_core::{
    ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec,
};
use girder_runtime::Runtime;

/// Wasm bundle paths for the five actor components. Each is
/// a cargo-component-built `.wasm` produced by the matching
/// standalone crate under `crates/`.
#[derive(Debug, Clone)]
pub struct Phase2ActorPaths {
    pub driver_wasm: PathBuf,
    pub phonemize_wasm: PathBuf,
    pub id_build_wasm: PathBuf,
    pub warm_session_wasm: PathBuf,
    pub stitcher_wasm: PathBuf,
}

/// Pipeline configuration handed to [`Phase2Pipeline::spawn`].
#[derive(Debug, Clone)]
pub struct Phase2Config {
    pub voice_name: String,
    pub language: String,
    pub model_dir: PathBuf,
    pub model_path: PathBuf,
    /// How many Warm-Session actors to spawn in the pool. 1 =
    /// strict serial (functionally equivalent to Phase 1);
    /// ≥ 2 gives per-sentence parallelism when the serial
    /// dispatch loop below graduates to parallel fan-out.
    pub warm_session_pool_size: u32,
    pub sample_rate: u32,
    /// Optional phoneme_id_map — when Some, forwarded to the
    /// id-build actor at init so it does a real Piper-style
    /// lookup (`[BOS, PAD, (ids PAD)*, EOS]`) instead of the
    /// byte-cast stub. Typically loaded from the voice's
    /// `config.json`; the [`Self::with_phoneme_id_map_from_config`]
    /// helper parses that file for you.
    pub phoneme_id_map: Option<Vec<(String, Vec<i64>)>>,
}

impl Phase2Config {
    pub fn en_us_lessac_medium(
        model_dir: impl Into<PathBuf>,
        model_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            voice_name: "en_US-lessac-medium".into(),
            language: "en-us".into(),
            model_dir: model_dir.into(),
            model_path: model_path.into(),
            warm_session_pool_size: 1,
            sample_rate: 22050,
            phoneme_id_map: None,
        }
    }

    /// Load + parse a Piper voice's `config.json` from
    /// `<self.model_dir>/config.json` + populate
    /// `phoneme_id_map` from it. Returns `Err` when the file
    /// can't be read or when its `phoneme_id_map` field isn't
    /// the expected shape (`{key: [id, ...]}`).
    pub fn with_phoneme_id_map_from_config(mut self) -> Result<Self> {
        let cfg_path = self.model_dir.join("config.json");
        let bytes = std::fs::read(&cfg_path).with_context(|| {
            format!("reading Piper voice config at {}", cfg_path.display())
        })?;
        let json: serde_json::Value = serde_json::from_slice(&bytes)
            .with_context(|| format!("parsing {} as JSON", cfg_path.display()))?;
        let map = json.get("phoneme_id_map").ok_or_else(|| {
            anyhow::anyhow!(
                "{} has no `phoneme_id_map` field",
                cfg_path.display()
            )
        })?;
        let obj = map.as_object().ok_or_else(|| {
            anyhow::anyhow!("phoneme_id_map is not a JSON object")
        })?;
        let mut entries = Vec::with_capacity(obj.len());
        for (key, val) in obj {
            let ids_json = val.as_array().ok_or_else(|| {
                anyhow::anyhow!("phoneme_id_map[{key:?}] is not a JSON array")
            })?;
            let mut ids = Vec::with_capacity(ids_json.len());
            for id in ids_json {
                let n = id
                    .as_i64()
                    .ok_or_else(|| anyhow::anyhow!("phoneme_id_map[{key:?}] entry not an integer"))?;
                ids.push(n);
            }
            entries.push((key.clone(), ids));
        }
        self.phoneme_id_map = Some(entries);
        Ok(self)
    }
}

/// The full five-actor pipeline. Owns one Girder Runtime + the
/// spawned ActorName handles for driver + phonemize + id-build
/// + N warm-session slots + stitcher.
pub struct Phase2Pipeline {
    rt: Runtime,
    driver: ActorName,
    phonemize: ActorName,
    id_build: ActorName,
    warm_session_pool: Vec<ActorName>,
    stitcher_wasm: PathBuf,
    config: Phase2Config,
}

impl Phase2Pipeline {
    /// Spawn the four fixed-lifetime actors (driver, phonemize,
    /// id-build, warm-session pool) + register the ORT
    /// satisfier. The stitcher lives per-synthesize-request +
    /// spawns fresh in [`Self::synthesize`] with an
    /// `expected_sentences` known only once the driver returns
    /// its plan.
    pub async fn spawn(paths: Phase2ActorPaths, config: Phase2Config) -> Result<Self> {
        let rt = Runtime::new().map_err(|e| anyhow::anyhow!("Runtime::new: {e}"))?;
        rt.add_host_imports(cognition_ort_wasmos_satisfier::ort_host_imports());

        let model_bytes = std::fs::read(&config.model_path)
            .with_context(|| format!("read {}", config.model_path.display()))?;

        let driver = ActorName::new(format!("piper-driver:{}", std::process::id()));
        let driver_init = wire::encode_driver_init(
            &config.voice_name,
            config
                .model_dir
                .to_str()
                .context("model_dir not utf-8")?,
            &config.language,
            config.warm_session_pool_size,
        );
        rt.spawn(SpawnSpec {
            module: module_ref(&paths.driver_wasm)?,
            name: driver.clone(),
            flavor: ActorFlavor::Component,
            exec_mode: ExecMode::TurnWasi,
            init_args: driver_init,
            budgets: Budgets::default(),
            capability_grants: Vec::new(),
            capability_mode: None,
        })
        .map_err(|e| anyhow::anyhow!("spawn driver-actor: {e}"))?;

        let phonemize = ActorName::new(format!("piper-phonemize:{}", std::process::id()));
        // Skeleton "identity" backend today; a real espeak-ng-
        // backed swap-in matches this init arg's shape.
        let phonemize_init = wire::encode_phonemize_init(&config.language, "identity");
        rt.spawn(SpawnSpec {
            module: module_ref(&paths.phonemize_wasm)?,
            name: phonemize.clone(),
            flavor: ActorFlavor::Component,
            exec_mode: ExecMode::TurnWasi,
            init_args: phonemize_init,
            budgets: Budgets::default(),
            capability_grants: Vec::new(),
            capability_mode: None,
        })
        .map_err(|e| anyhow::anyhow!("spawn phonemize-actor: {e}"))?;

        let id_build = ActorName::new(format!("piper-id-build:{}", std::process::id()));
        let id_build_init = match &config.phoneme_id_map {
            Some(entries) => {
                wire::encode_id_build_init_with_map(&config.voice_name, entries)
            }
            None => wire::encode_id_build_init(&config.voice_name),
        };
        rt.spawn(SpawnSpec {
            module: module_ref(&paths.id_build_wasm)?,
            name: id_build.clone(),
            flavor: ActorFlavor::Component,
            exec_mode: ExecMode::TurnWasi,
            init_args: id_build_init,
            budgets: Budgets::default(),
            capability_grants: Vec::new(),
            capability_mode: None,
        })
        .map_err(|e| anyhow::anyhow!("spawn id-build-actor: {e}"))?;

        // Spawn N warm-session actors — each gets the same
        // model bytes. Distinct ActorNames so they hold
        // independent ORT session state.
        let mut warm_session_pool = Vec::with_capacity(config.warm_session_pool_size as usize);
        for slot in 0..config.warm_session_pool_size {
            let name = ActorName::new(format!(
                "piper-warm:{}:{slot}",
                std::process::id()
            ));
            rt.spawn(SpawnSpec {
                module: module_ref(&paths.warm_session_wasm)?,
                name: name.clone(),
                flavor: ActorFlavor::Component,
                exec_mode: ExecMode::TurnWasi,
                init_args: model_bytes.clone(),
                budgets: Budgets::default(),
                capability_grants: Vec::new(),
                capability_mode: None,
            })
            .map_err(|e| anyhow::anyhow!("spawn warm-session slot {slot}: {e}"))?;
            warm_session_pool.push(name);
        }

        Ok(Self {
            rt,
            driver,
            phonemize,
            id_build,
            warm_session_pool,
            stitcher_wasm: paths.stitcher_wasm,
            config,
        })
    }

    /// Send `"warm"` to every Warm-Session pool slot so the
    /// first `synthesize` call doesn't pay the ORT load cost
    /// on the critical path. Idempotent — a second call is a
    /// no-op inside each actor.
    pub async fn warm(&self) -> Result<()> {
        for slot in &self.warm_session_pool {
            let reply = self
                .rt
                .call(slot, "warm", Vec::new())
                .await
                .map_err(|e| anyhow::anyhow!("warm {slot:?}: {e}"))?;
            if !reply.is_empty() {
                anyhow::bail!("warm reply expected empty, got {}", reply.len());
            }
        }
        Ok(())
    }

    /// End-to-end synthesize. Returns the ordered list of
    /// `(sentence_id, pcm)` pairs the stitcher produced.
    ///
    /// Phase 2 skeleton dispatches sentences SERIALLY — each
    /// sentence goes through the four pipeline stages before
    /// the next starts. Parallel fan-out against the warm-
    /// session pool is a follow-on: dispatch each `synthesize`
    /// to `pool[i % pool_size]` concurrently via
    /// `tokio::join!` + let the stitcher's out-of-order buffer
    /// handle sequence-id reassembly.
    pub async fn synthesize(&self, text: &str) -> Result<Vec<(u32, Vec<f32>)>> {
        // 1. Ask the driver actor to split into sentences.
        let plan_reply = self
            .rt
            .call(
                &self.driver,
                "synthesize",
                wire::encode_driver_synthesize_request(text),
            )
            .await
            .map_err(|e| anyhow::anyhow!("driver synthesize: {e}"))?;
        let sentences = wire::decode_driver_plan_reply(&plan_reply)?;
        if sentences.is_empty() {
            return Ok(Vec::new());
        }

        // 2. Spawn a fresh stitcher per request, seeded with
        //    the sentence count. Released via the release call
        //    below.
        let stitcher = ActorName::new(format!(
            "piper-stitcher:{}:{}",
            std::process::id(),
            uuid_like(text)
        ));
        self.rt
            .spawn(SpawnSpec {
                module: module_ref(&self.stitcher_wasm)?,
                name: stitcher.clone(),
                flavor: ActorFlavor::Component,
                exec_mode: ExecMode::TurnWasi,
                init_args: wire::encode_stitcher_init(sentences.len() as u32),
                budgets: Budgets::default(),
                capability_grants: Vec::new(),
                capability_mode: None,
            })
            .map_err(|e| anyhow::anyhow!("spawn stitcher: {e}"))?;

        // 3. Loop through sentences serially. Each sentence
        //    walks the pipeline; the stitcher accumulates + the
        //    reply variant tells us which chunks are ready.
        let mut collected: Vec<(u32, Vec<f32>)> = Vec::with_capacity(sentences.len());
        for (i, sentence) in sentences.iter().enumerate() {
            let sid = i as u32;

            // 3a. phonemize
            let phon_reply = self
                .rt
                .call(
                    &self.phonemize,
                    "phonemize",
                    wire::encode_phonemize_request(sid, sentence),
                )
                .await
                .map_err(|e| anyhow::anyhow!("phonemize sentence {sid}: {e}"))?;
            let (_pid, phonemes) = wire::decode_phonemize_reply(&phon_reply)?;

            // 3b. id-build
            let build_reply = self
                .rt
                .call(
                    &self.id_build,
                    "build",
                    wire::encode_id_build_request(sid, &phonemes),
                )
                .await
                .map_err(|e| anyhow::anyhow!("id-build sentence {sid}: {e}"))?;
            let (_bid, input_ids, input_lengths, scales) =
                wire::decode_id_build_reply(&build_reply)?;

            // 3c. warm-session — pick pool slot by sentence id.
            let slot = &self.warm_session_pool
                [i % self.warm_session_pool.len()];
            let ws_payload =
                crate::encode_synthesize_payload(&input_ids, &input_lengths, &scales);
            let ws_reply = self
                .rt
                .call(slot, "synthesize", ws_payload)
                .await
                .map_err(|e| anyhow::anyhow!("warm-session sentence {sid}: {e}"))?;
            let pcm = crate::decode_pcm_reply(&ws_reply)?;

            // 3d. stitcher — deliver the chunk, collect any
            // ready-to-drain chunks + completion signal.
            let stitch_reply = self
                .rt
                .call(
                    &stitcher,
                    "chunk",
                    wire::encode_stitcher_chunk_request(
                        sid,
                        &pcm,
                        self.config.sample_rate,
                    ),
                )
                .await
                .map_err(|e| anyhow::anyhow!("stitcher chunk {sid}: {e}"))?;
            // Because the serial dispatch above always sends
            // sids in order, the stitcher's reply is always
            // `stitched(1 chunk)` — no buffering. Trip loudly
            // if a future dispatch loop violates the invariant.
            if stitch_reply.first() == Some(&wire::REPLY_STITCHER_PENDING) {
                anyhow::bail!(
                    "stitcher reported PENDING for sentence {sid} — \
                     serial dispatch invariant violated"
                );
            }
            let (chunks, _completed) =
                wire::decode_stitcher_stitched_reply(&stitch_reply)?;
            for c in chunks {
                collected.push((c.sentence_id, c.pcm));
            }
        }

        // 4. Release the per-request stitcher. Ignore errors
        //    — the actor's about to drop anyway.
        let _ = self.rt.call(&stitcher, "release", Vec::new()).await;

        Ok(collected)
    }

    /// Phase 2.5 parallel dispatch — fan the per-sentence
    /// pipeline (phonemize → id-build → warm-session) out
    /// concurrently against the pool, then serialise chunk
    /// delivery to the stitcher (single-actor mailbox
    /// invariant) as each pipeline completes. The stitcher's
    /// out-of-order buffer handles sentence-id reassembly.
    ///
    /// Returns the ordered `(sentence_id, pcm)` list; each
    /// sentence's PCM matches what the serial [`Self::synthesize`]
    /// produces (deterministic, since the actor logic is
    /// deterministic in the current skeletons + the ORT
    /// session state is per-slot).
    ///
    /// Wall-clock win depends on `warm_session_pool_size` +
    /// per-sentence ORT invoke latency. With one pool slot,
    /// the parallel path is functionally equivalent to
    /// [`Self::synthesize`] (only phonemize + id-build can
    /// overlap, and both are µs-cost). With `pool_size >= N`
    /// (one slot per sentence), the theoretical speedup is
    /// N-way; the effective speedup is capped by the
    /// stitcher's serial chunk-ingest throughput.
    pub async fn synthesize_parallel(&self, text: &str) -> Result<Vec<(u32, Vec<f32>)>> {
        use futures_util::stream::{FuturesUnordered, StreamExt};

        let plan_reply = self
            .rt
            .call(
                &self.driver,
                "synthesize",
                wire::encode_driver_synthesize_request(text),
            )
            .await
            .map_err(|e| anyhow::anyhow!("driver synthesize: {e}"))?;
        let sentences = wire::decode_driver_plan_reply(&plan_reply)?;
        if sentences.is_empty() {
            return Ok(Vec::new());
        }

        let stitcher = ActorName::new(format!(
            "piper-stitcher-par:{}:{}",
            std::process::id(),
            uuid_like(text)
        ));
        self.rt
            .spawn(SpawnSpec {
                module: module_ref(&self.stitcher_wasm)?,
                name: stitcher.clone(),
                flavor: ActorFlavor::Component,
                exec_mode: ExecMode::TurnWasi,
                init_args: wire::encode_stitcher_init(sentences.len() as u32),
                budgets: Budgets::default(),
                capability_grants: Vec::new(),
                capability_mode: None,
            })
            .map_err(|e| anyhow::anyhow!("spawn parallel stitcher: {e}"))?;

        // Fan out phonemize + id-build + warm-session per
        // sentence. FuturesUnordered yields whichever future
        // completes first, not input order.
        let mut inflight: FuturesUnordered<_> = sentences
            .iter()
            .enumerate()
            .map(|(i, sentence)| {
                self.per_sentence_pipeline_pcm(i as u32, sentence, i)
            })
            .collect();

        // Feed each completed PCM to the stitcher serially +
        // collect its drained chunks via ChunkCollector.
        let mut collector = ChunkCollector::new(sentences.len());
        while let Some(result) = inflight.next().await {
            let (sid, pcm) = result?;
            let stitch_reply = self
                .rt
                .call(
                    &stitcher,
                    "chunk",
                    wire::encode_stitcher_chunk_request(
                        sid,
                        &pcm,
                        self.config.sample_rate,
                    ),
                )
                .await
                .map_err(|e| anyhow::anyhow!("stitcher chunk {sid}: {e}"))?;
            collector.ingest(&stitch_reply)?;
        }

        let _ = self.rt.call(&stitcher, "release", Vec::new()).await;

        Ok(collector.into_ordered())
    }

    /// Run one sentence through the phonemize → id-build →
    /// warm-session pipeline. Returns the sampled PCM ready
    /// for stitcher ingest.
    ///
    /// `slot_index` picks the warm-session pool slot; the
    /// caller usually passes the sentence index so ids
    /// round-robin across slots.
    async fn per_sentence_pipeline_pcm(
        &self,
        sid: u32,
        sentence: &str,
        slot_index: usize,
    ) -> Result<(u32, Vec<f32>)> {
        let phon_reply = self
            .rt
            .call(
                &self.phonemize,
                "phonemize",
                wire::encode_phonemize_request(sid, sentence),
            )
            .await
            .map_err(|e| anyhow::anyhow!("phonemize sentence {sid}: {e}"))?;
        let (_pid, phonemes) = wire::decode_phonemize_reply(&phon_reply)?;

        let build_reply = self
            .rt
            .call(
                &self.id_build,
                "build",
                wire::encode_id_build_request(sid, &phonemes),
            )
            .await
            .map_err(|e| anyhow::anyhow!("id-build sentence {sid}: {e}"))?;
        let (_bid, input_ids, input_lengths, scales) =
            wire::decode_id_build_reply(&build_reply)?;

        let slot = &self.warm_session_pool
            [slot_index % self.warm_session_pool.len()];
        let ws_payload =
            crate::encode_synthesize_payload(&input_ids, &input_lengths, &scales);
        let ws_reply = self
            .rt
            .call(slot, "synthesize", ws_payload)
            .await
            .map_err(|e| anyhow::anyhow!("warm-session sentence {sid}: {e}"))?;
        let pcm = crate::decode_pcm_reply(&ws_reply)?;
        Ok((sid, pcm))
    }

    /// Send `"release"` to every actor. Called on shutdown or
    /// when the pipeline is being replaced (voice swap).
    /// Errors are logged not returned — best-effort cleanup.
    pub async fn release_all(&self) {
        let _ = self.rt.call(&self.driver, "release", Vec::new()).await;
        let _ = self.rt.call(&self.phonemize, "release", Vec::new()).await;
        let _ = self.rt.call(&self.id_build, "release", Vec::new()).await;
        for slot in &self.warm_session_pool {
            let _ = self.rt.call(slot, "release", Vec::new()).await;
        }
    }
}

fn module_ref(path: &Path) -> Result<ModuleRef> {
    Ok(ModuleRef::Path(
        path.to_str()
            .with_context(|| format!("wasm path not utf-8: {}", path.display()))?
            .to_string(),
    ))
}

/// Ingests stitcher replies emitted while the parallel
/// dispatch fans sentences out concurrently. Handles both
/// `PENDING` (chunk buffered inside the stitcher, nothing to
/// forward) and `stitched(chunks, completed?)` (one or more
/// consecutive chunks unlocked, optional end-of-stream
/// signal). Kept as a plain struct so
/// [`Phase2Pipeline::synthesize_parallel`] can be tested
/// natively without any actor plumbing.
pub struct ChunkCollector {
    collected: Vec<(u32, Vec<f32>)>,
    completed: bool,
}

impl ChunkCollector {
    /// Fresh collector sized for `expected` chunks (used only
    /// as a Vec capacity hint; `ingest` accepts more or fewer).
    pub fn new(expected: usize) -> Self {
        Self {
            collected: Vec::with_capacity(expected),
            completed: false,
        }
    }

    /// True once a `completed` tail-byte has been observed.
    pub fn completed(&self) -> bool {
        self.completed
    }

    /// Number of chunks collected so far.
    pub fn len(&self) -> usize {
        self.collected.len()
    }

    pub fn is_empty(&self) -> bool {
        self.collected.is_empty()
    }

    /// Ingest one raw stitcher reply. Returns `Ok(true)` once
    /// the stream is complete (a `completed` tail byte has
    /// been observed), `Ok(false)` otherwise.
    ///
    /// A `PENDING` reply (chunk buffered inside the stitcher
    /// because an earlier sentence-id is still in flight)
    /// contributes nothing to the collection; a `stitched`
    /// reply may unlock one or many chunks.
    pub fn ingest(&mut self, stitcher_reply: &[u8]) -> Result<bool> {
        if stitcher_reply.first() == Some(&wire::REPLY_STITCHER_PENDING) {
            return Ok(self.completed);
        }
        let (chunks, completed) =
            wire::decode_stitcher_stitched_reply(stitcher_reply)?;
        for c in chunks {
            self.collected.push((c.sentence_id, c.pcm));
        }
        if completed {
            self.completed = true;
        }
        Ok(self.completed)
    }

    /// Drain into a sentence-id-sorted vector. The stitcher
    /// emits chunks in sentence-id order today, but sorting
    /// defensively guards against any future stitcher
    /// change that lets a partial drain leak out-of-order.
    pub fn into_ordered(mut self) -> Vec<(u32, Vec<f32>)> {
        self.collected.sort_by_key(|(sid, _)| *sid);
        self.collected
    }
}

/// Tiny deterministic tag derived from text — used to disambiguate
/// per-request stitcher actor names within one process. Not a real
/// UUID; the same text produces the same tag.
fn uuid_like(text: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325; // FNV-1a offset basis
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3); // FNV-1a prime
    }
    h
}

/// Wire-format helpers — kept byte-identical with the four
/// actor guest crates' own encode/decode fns. See each
/// actor's src/lib.rs module-level docs for the framing
/// spec.
///
/// Duplication instead of a shared crate is deliberate: the
/// actor crates are cargo-component-only standalone workspaces
/// and can't be linked into the native driver without breaking
/// their wasm-target-only bindings gates. A future
/// `piper-actor-wire` crate could de-dupe if the wire format
/// grows.
pub mod wire {
    use anyhow::{bail, Result};

    // Discriminators shared with the guest actors — must
    // stay in sync with the `REPLY_*` constants at the top
    // of each actor's src/lib.rs.
    pub const REPLY_STITCHER_STITCHED: u8 = 0x01;
    pub const REPLY_STITCHER_PENDING: u8 = 0x02;
    pub const REPLY_STITCHER_COMPLETED: u8 = 0x03;
    pub const REPLY_DRIVER_PLAN: u8 = 0x01;

    /// One stitched chunk from the stitcher's `stitched`
    /// reply — mirror of `stitcher_actor::Chunk`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StitchedChunk {
        pub sentence_id: u32,
        pub pcm: Vec<f32>,
        pub sample_rate: u32,
    }

    // ── driver-actor ──────────────────────────────────────

    pub fn encode_driver_init(
        voice_name: &str,
        model_dir: &str,
        language: &str,
        warm_session_pool_size: u32,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        write_utf8(&mut out, voice_name);
        write_utf8(&mut out, model_dir);
        write_utf8(&mut out, language);
        out.extend_from_slice(&warm_session_pool_size.to_le_bytes());
        out
    }

    pub fn encode_driver_synthesize_request(text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + text.len());
        write_utf8(&mut out, text);
        out
    }

    pub fn decode_driver_plan_reply(bytes: &[u8]) -> Result<Vec<String>> {
        if bytes.is_empty() {
            bail!("driver plan reply empty");
        }
        if bytes[0] != REPLY_DRIVER_PLAN {
            bail!(
                "driver plan reply: unexpected discriminator {:#x}",
                bytes[0]
            );
        }
        let mut cursor = 1usize;
        let n = read_u32(bytes, &mut cursor)? as usize;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(read_utf8(bytes, &mut cursor)?);
        }
        if cursor != bytes.len() {
            bail!(
                "driver plan reply: {} trailing bytes",
                bytes.len() - cursor
            );
        }
        Ok(out)
    }

    // ── phonemize-actor ───────────────────────────────────

    pub fn encode_phonemize_init(language: &str, backend: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + language.len() + backend.len());
        write_utf8(&mut out, language);
        write_utf8(&mut out, backend);
        out
    }

    pub fn encode_phonemize_request(sentence_id: u32, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + text.len());
        out.extend_from_slice(&sentence_id.to_le_bytes());
        write_utf8(&mut out, text);
        out
    }

    pub fn decode_phonemize_reply(bytes: &[u8]) -> Result<(u32, String)> {
        let mut cursor = 0usize;
        let sentence_id = read_u32(bytes, &mut cursor)?;
        let phonemes = read_utf8(bytes, &mut cursor)?;
        if cursor != bytes.len() {
            bail!(
                "phonemize reply: {} trailing bytes",
                bytes.len() - cursor
            );
        }
        Ok((sentence_id, phonemes))
    }

    // ── id-build-actor ────────────────────────────────────

    /// Legacy short-form init: voice-name only, no
    /// phoneme_id_map. The actor falls back to its byte-cast
    /// stub — kept for callers that haven't wired a voice
    /// config.
    pub fn encode_id_build_init(voice_name: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + voice_name.len());
        write_utf8(&mut out, voice_name);
        out
    }

    /// Full init with a flattened phoneme_id_map. Entries are
    /// `(key, ids)` pairs. Empty `entries` is a valid
    /// zero-entry map + still triggers stub mode inside the
    /// actor; use [`encode_id_build_init`] for the short-form
    /// when you don't have a map at all.
    pub fn encode_id_build_init_with_map(
        voice_name: &str,
        entries: &[(String, Vec<i64>)],
    ) -> Vec<u8> {
        let approx = 8
            + voice_name.len()
            + entries
                .iter()
                .map(|(k, v)| 4 + k.len() + 4 + v.len() * 8)
                .sum::<usize>();
        let mut out = Vec::with_capacity(approx);
        write_utf8(&mut out, voice_name);
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (key, ids) in entries {
            write_utf8(&mut out, key);
            out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
            for id in ids {
                out.extend_from_slice(&id.to_le_bytes());
            }
        }
        out
    }

    pub fn encode_id_build_request(sentence_id: u32, phonemes: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + phonemes.len());
        out.extend_from_slice(&sentence_id.to_le_bytes());
        write_utf8(&mut out, phonemes);
        out
    }

    pub fn decode_id_build_reply(
        bytes: &[u8],
    ) -> Result<(u32, Vec<i64>, Vec<i64>, Vec<f32>)> {
        let mut cursor = 0usize;
        let sentence_id = read_u32(bytes, &mut cursor)?;
        let input_ids = read_i64_vec(bytes, &mut cursor)?;
        let input_lengths = read_i64_vec(bytes, &mut cursor)?;
        let scales = read_f32_vec(bytes, &mut cursor)?;
        if cursor != bytes.len() {
            bail!(
                "id-build reply: {} trailing bytes",
                bytes.len() - cursor
            );
        }
        Ok((sentence_id, input_ids, input_lengths, scales))
    }

    // ── stitcher-actor ────────────────────────────────────

    pub fn encode_stitcher_init(expected_sentences: u32) -> Vec<u8> {
        expected_sentences.to_le_bytes().to_vec()
    }

    pub fn encode_stitcher_chunk_request(
        sentence_id: u32,
        pcm: &[f32],
        sample_rate: u32,
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + pcm.len() * 4);
        out.extend_from_slice(&sentence_id.to_le_bytes());
        out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        for s in pcm {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out
    }

    /// Decode the stitcher's `stitched` reply. Returns
    /// `(chunks, completed)` where `completed` = true when the
    /// stitcher signalled end-of-stream via the tail-byte
    /// marker.
    pub fn decode_stitcher_stitched_reply(
        bytes: &[u8],
    ) -> Result<(Vec<StitchedChunk>, bool)> {
        if bytes.is_empty() {
            bail!("stitched reply empty");
        }
        if bytes[0] != REPLY_STITCHER_STITCHED {
            bail!(
                "stitched reply: unexpected discriminator {:#x}",
                bytes[0]
            );
        }
        let mut cursor = 1usize;
        let n = read_u32(bytes, &mut cursor)? as usize;
        let mut chunks = Vec::with_capacity(n);
        for _ in 0..n {
            let sentence_id = read_u32(bytes, &mut cursor)?;
            let pcm = read_f32_vec(bytes, &mut cursor)?;
            let sample_rate = read_u32(bytes, &mut cursor)?;
            chunks.push(StitchedChunk {
                sentence_id,
                pcm,
                sample_rate,
            });
        }
        let completed = if cursor < bytes.len() {
            if bytes[cursor] != REPLY_STITCHER_COMPLETED {
                bail!(
                    "stitched reply tail: unexpected byte {:#x}",
                    bytes[cursor]
                );
            }
            cursor += 1;
            true
        } else {
            false
        };
        if cursor != bytes.len() {
            bail!(
                "stitched reply: {} trailing bytes",
                bytes.len() - cursor
            );
        }
        Ok((chunks, completed))
    }

    // ── primitives ────────────────────────────────────────

    fn write_utf8(out: &mut Vec<u8>, s: &str) {
        let b = s.as_bytes();
        out.extend_from_slice(&(b.len() as u32).to_le_bytes());
        out.extend_from_slice(b);
    }

    pub fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32> {
        let end = *cursor + 4;
        if end > bytes.len() {
            bail!("payload truncated");
        }
        let v = u32::from_le_bytes(bytes[*cursor..end].try_into().unwrap());
        *cursor = end;
        Ok(v)
    }

    pub fn read_utf8(bytes: &[u8], cursor: &mut usize) -> Result<String> {
        let n = read_u32(bytes, cursor)? as usize;
        let end = *cursor + n;
        if end > bytes.len() {
            bail!("utf8 payload truncated");
        }
        let s = std::str::from_utf8(&bytes[*cursor..end])
            .map_err(|e| anyhow::anyhow!("bad utf8: {e}"))?
            .to_string();
        *cursor = end;
        Ok(s)
    }

    pub fn read_i64_vec(bytes: &[u8], cursor: &mut usize) -> Result<Vec<i64>> {
        let n = read_u32(bytes, cursor)? as usize;
        let end = *cursor + n * 8;
        if end > bytes.len() {
            bail!("i64 vec truncated");
        }
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let off = *cursor + i * 8;
            out.push(i64::from_le_bytes(bytes[off..off + 8].try_into().unwrap()));
        }
        *cursor = end;
        Ok(out)
    }

    pub fn read_f32_vec(bytes: &[u8], cursor: &mut usize) -> Result<Vec<f32>> {
        let n = read_u32(bytes, cursor)? as usize;
        let end = *cursor + n * 4;
        if end > bytes.len() {
            bail!("f32 vec truncated");
        }
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let off = *cursor + i * 4;
            out.push(f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()));
        }
        *cursor = end;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_like_is_deterministic() {
        assert_eq!(uuid_like("hello"), uuid_like("hello"));
        assert_ne!(uuid_like("hello"), uuid_like("world"));
    }

    #[test]
    fn config_defaults_are_sensible() {
        let c = Phase2Config::en_us_lessac_medium("/models/piper", "/models/piper/model.onnx");
        assert_eq!(c.voice_name, "en_US-lessac-medium");
        assert_eq!(c.language, "en-us");
        assert_eq!(c.warm_session_pool_size, 1);
        assert_eq!(c.sample_rate, 22050);
    }

    #[test]
    fn config_pool_size_override() {
        let mut c = Phase2Config::en_us_lessac_medium("/x", "/x/y");
        c.warm_session_pool_size = 4;
        assert_eq!(c.warm_session_pool_size, 4);
    }

    #[test]
    fn config_default_has_no_phoneme_map() {
        let c = Phase2Config::en_us_lessac_medium("/x", "/x/y");
        assert!(c.phoneme_id_map.is_none());
    }

    #[test]
    fn config_with_phoneme_id_map_from_config_populates_field() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.json");
        let mut f = std::fs::File::create(&cfg).unwrap();
        writeln!(
            f,
            "{}",
            r#"{
              "audio": {"sample_rate": 22050},
              "phoneme_id_map": {
                "^": [1], "_": [0], "$": [2],
                "a": [23], "æ": [26]
              }
            }"#
        )
        .unwrap();
        drop(f);
        let cfg_parent = dir.path().to_path_buf();
        let c = Phase2Config::en_us_lessac_medium(&cfg_parent, cfg_parent.join("model.onnx"))
            .with_phoneme_id_map_from_config()
            .unwrap();
        let map = c.phoneme_id_map.unwrap();
        assert_eq!(map.len(), 5);
        // Order isn't guaranteed by serde_json's Map iter —
        // check by key.
        let bos = map.iter().find(|(k, _)| k == "^").unwrap();
        assert_eq!(bos.1, vec![1]);
    }

    #[test]
    fn config_with_phoneme_id_map_missing_config_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nonexistent");
        let err = Phase2Config::en_us_lessac_medium(&path, path.join("model.onnx"))
            .with_phoneme_id_map_from_config()
            .unwrap_err();
        let s = format!("{err}");
        assert!(s.contains("config.json"), "unexpected err: {s}");
    }

    #[test]
    fn config_with_phoneme_id_map_missing_field_errors() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.json");
        let mut f = std::fs::File::create(&cfg).unwrap();
        writeln!(f, "{}", r#"{"audio": {"sample_rate": 22050}}"#).unwrap();
        drop(f);
        let cfg_parent = dir.path().to_path_buf();
        let err = Phase2Config::en_us_lessac_medium(&cfg_parent, cfg_parent.join("model.onnx"))
            .with_phoneme_id_map_from_config()
            .unwrap_err();
        assert!(format!("{err}").contains("phoneme_id_map"));
    }

    #[test]
    fn id_build_init_with_map_encoded_shape() {
        let entries = vec![
            ("^".to_string(), vec![1i64]),
            ("a".to_string(), vec![23]),
        ];
        let bytes = wire::encode_id_build_init_with_map("v", &entries);
        // voice-name (1-byte "v")
        assert_eq!(&bytes[..4], &1u32.to_le_bytes());
        assert_eq!(bytes[4], b'v');
        // entry count = 2
        assert_eq!(&bytes[5..9], &2u32.to_le_bytes());
        // First entry: key "^" (1 byte) + 1 id
        assert_eq!(&bytes[9..13], &1u32.to_le_bytes());
        assert_eq!(bytes[13], b'^');
        assert_eq!(&bytes[14..18], &1u32.to_le_bytes());
        assert_eq!(&bytes[18..26], &1i64.to_le_bytes());
    }

    #[test]
    fn id_build_legacy_init_still_encodes_without_entry_count() {
        let bytes = wire::encode_id_build_init("v");
        // Just voice-name — no entry-count byte.
        assert_eq!(bytes.len(), 4 + 1);
    }

    // ── wire framing round-trips (against known-good bytes) ──
    //
    // The wire module MUST stay byte-identical with the four
    // guest actor crates. These tests build tiny fixtures + hand-
    // decode them to catch drift.

    #[test]
    fn driver_synthesize_request_round_trip() {
        let bytes = wire::encode_driver_synthesize_request("Hello.");
        // len prefix + payload
        assert_eq!(&bytes[..4], &6u32.to_le_bytes());
        assert_eq!(&bytes[4..], b"Hello.");
    }

    #[test]
    fn driver_plan_reply_round_trip() {
        // Discriminator=0x01, count=2, then two utf8 sentences.
        let mut fixture = vec![wire::REPLY_DRIVER_PLAN];
        fixture.extend_from_slice(&2u32.to_le_bytes());
        fixture.extend_from_slice(&3u32.to_le_bytes());
        fixture.extend_from_slice(b"One");
        fixture.extend_from_slice(&3u32.to_le_bytes());
        fixture.extend_from_slice(b"Two");
        let sentences = wire::decode_driver_plan_reply(&fixture).unwrap();
        assert_eq!(sentences, vec!["One".to_string(), "Two".to_string()]);
    }

    #[test]
    fn driver_plan_reply_bad_discriminator_errors() {
        let bytes = vec![0xEEu8, 0, 0, 0, 0];
        assert!(wire::decode_driver_plan_reply(&bytes).is_err());
    }

    #[test]
    fn phonemize_request_round_trip() {
        let bytes = wire::encode_phonemize_request(42, "hi");
        assert_eq!(&bytes[..4], &42u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &2u32.to_le_bytes());
        assert_eq!(&bytes[8..], b"hi");
    }

    #[test]
    fn phonemize_reply_round_trip() {
        // Build the reply as the guest would emit it + decode.
        let mut fixture = Vec::new();
        fixture.extend_from_slice(&7u32.to_le_bytes());
        fixture.extend_from_slice(&5u32.to_le_bytes());
        fixture.extend_from_slice(b"phone");
        let (id, phon) = wire::decode_phonemize_reply(&fixture).unwrap();
        assert_eq!(id, 7);
        assert_eq!(phon, "phone");
    }

    #[test]
    fn id_build_reply_round_trip() {
        // sentence_id=3, ids=[10,20,30], lengths=[3], scales=[0.5,1.0,1.5]
        let mut fixture = Vec::new();
        fixture.extend_from_slice(&3u32.to_le_bytes());
        fixture.extend_from_slice(&3u32.to_le_bytes());
        for v in [10i64, 20, 30] {
            fixture.extend_from_slice(&v.to_le_bytes());
        }
        fixture.extend_from_slice(&1u32.to_le_bytes());
        fixture.extend_from_slice(&3i64.to_le_bytes());
        fixture.extend_from_slice(&3u32.to_le_bytes());
        for v in [0.5f32, 1.0, 1.5] {
            fixture.extend_from_slice(&v.to_le_bytes());
        }
        let (id, ids, lengths, scales) =
            wire::decode_id_build_reply(&fixture).unwrap();
        assert_eq!(id, 3);
        assert_eq!(ids, vec![10, 20, 30]);
        assert_eq!(lengths, vec![3]);
        assert_eq!(scales, vec![0.5, 1.0, 1.5]);
    }

    #[test]
    fn stitcher_chunk_request_layout() {
        let bytes = wire::encode_stitcher_chunk_request(9, &[0.1, 0.2], 22050);
        assert_eq!(&bytes[..4], &9u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &2u32.to_le_bytes());
        // pcm bytes
        assert_eq!(&bytes[8..12], &0.1f32.to_le_bytes());
        assert_eq!(&bytes[12..16], &0.2f32.to_le_bytes());
        assert_eq!(&bytes[16..], &22050u32.to_le_bytes());
    }

    #[test]
    fn stitcher_stitched_reply_round_trip_no_completion() {
        // discriminator=0x01, 1 chunk, sid=0, pcm=[0.5], sr=16000.
        let mut fixture = vec![wire::REPLY_STITCHER_STITCHED];
        fixture.extend_from_slice(&1u32.to_le_bytes());
        fixture.extend_from_slice(&0u32.to_le_bytes());
        fixture.extend_from_slice(&1u32.to_le_bytes());
        fixture.extend_from_slice(&0.5f32.to_le_bytes());
        fixture.extend_from_slice(&16000u32.to_le_bytes());
        let (chunks, completed) =
            wire::decode_stitcher_stitched_reply(&fixture).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].sentence_id, 0);
        assert_eq!(chunks[0].pcm, vec![0.5]);
        assert_eq!(chunks[0].sample_rate, 16000);
        assert!(!completed);
    }

    #[test]
    fn stitcher_stitched_reply_with_completion_tail_byte() {
        let mut fixture = vec![wire::REPLY_STITCHER_STITCHED];
        fixture.extend_from_slice(&1u32.to_le_bytes());
        fixture.extend_from_slice(&0u32.to_le_bytes());
        fixture.extend_from_slice(&0u32.to_le_bytes());
        fixture.extend_from_slice(&22050u32.to_le_bytes());
        fixture.push(wire::REPLY_STITCHER_COMPLETED);
        let (chunks, completed) =
            wire::decode_stitcher_stitched_reply(&fixture).unwrap();
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].pcm.is_empty());
        assert!(completed);
    }

    #[test]
    fn stitcher_stitched_reply_bad_discriminator_errors() {
        let bytes = vec![0xFFu8, 0, 0, 0, 0];
        assert!(wire::decode_stitcher_stitched_reply(&bytes).is_err());
    }

    // ── ChunkCollector state machine ─────────────────────

    fn stitched_one(sid: u32, pcm: &[f32], completed: bool) -> Vec<u8> {
        let mut fixture = vec![wire::REPLY_STITCHER_STITCHED];
        fixture.extend_from_slice(&1u32.to_le_bytes());
        fixture.extend_from_slice(&sid.to_le_bytes());
        fixture.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        for s in pcm {
            fixture.extend_from_slice(&s.to_le_bytes());
        }
        fixture.extend_from_slice(&22050u32.to_le_bytes());
        if completed {
            fixture.push(wire::REPLY_STITCHER_COMPLETED);
        }
        fixture
    }

    #[test]
    fn chunk_collector_starts_empty() {
        let c = ChunkCollector::new(4);
        assert!(c.is_empty());
        assert!(!c.completed());
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn chunk_collector_ingests_single_stitched_reply() {
        let mut c = ChunkCollector::new(1);
        let done = c.ingest(&stitched_one(0, &[0.5], true)).unwrap();
        assert!(done);
        assert_eq!(c.len(), 1);
        assert!(c.completed());
    }

    #[test]
    fn chunk_collector_pending_reply_is_no_op() {
        let mut c = ChunkCollector::new(2);
        let done = c.ingest(&[wire::REPLY_STITCHER_PENDING]).unwrap();
        assert!(!done);
        assert_eq!(c.len(), 0);
        assert!(!c.completed());
    }

    #[test]
    fn chunk_collector_multi_stitched_drain() {
        // Simulate a drain unlocking chunks 0 + 1 + 2 in one reply.
        let mut fixture = vec![wire::REPLY_STITCHER_STITCHED];
        fixture.extend_from_slice(&3u32.to_le_bytes());
        for sid in 0..3u32 {
            fixture.extend_from_slice(&sid.to_le_bytes());
            fixture.extend_from_slice(&1u32.to_le_bytes());
            fixture.extend_from_slice(&(sid as f32).to_le_bytes());
            fixture.extend_from_slice(&22050u32.to_le_bytes());
        }
        fixture.push(wire::REPLY_STITCHER_COMPLETED);

        let mut c = ChunkCollector::new(3);
        let done = c.ingest(&fixture).unwrap();
        assert!(done);
        assert_eq!(c.len(), 3);
        let ordered = c.into_ordered();
        assert_eq!(ordered[0].0, 0);
        assert_eq!(ordered[1].0, 1);
        assert_eq!(ordered[2].0, 2);
    }

    #[test]
    fn chunk_collector_sorts_out_of_order_ingests() {
        // Feed sentence-id 2 first, then 0, then 1 (as would
        // happen if the parallel dispatch delivered them in
        // reverse completion order + the stitcher happened to
        // drain each in isolation).
        let mut c = ChunkCollector::new(3);
        c.ingest(&stitched_one(2, &[0.2], false)).unwrap();
        c.ingest(&stitched_one(0, &[0.0], false)).unwrap();
        c.ingest(&stitched_one(1, &[0.1], true)).unwrap();
        let ordered = c.into_ordered();
        assert_eq!(ordered.iter().map(|(s, _)| *s).collect::<Vec<_>>(), vec![0, 1, 2]);
    }

    #[test]
    fn chunk_collector_multiple_stitched_pending_mix() {
        // Realistic parallel-dispatch trace: sentence 1
        // arrives first (PENDING inside stitcher because 0 is
        // still in flight), then 0 arrives (unlocks 0 + 1),
        // then 2 arrives + completes.
        let mut c = ChunkCollector::new(3);
        c.ingest(&[wire::REPLY_STITCHER_PENDING]).unwrap();
        assert_eq!(c.len(), 0);

        // 0 arrives — a real stitcher would emit BOTH 0 and 1.
        // Simulate that: stitched reply carrying two chunks.
        let mut drain = vec![wire::REPLY_STITCHER_STITCHED];
        drain.extend_from_slice(&2u32.to_le_bytes());
        for (sid, val) in [(0u32, 0.0f32), (1, 0.1)] {
            drain.extend_from_slice(&sid.to_le_bytes());
            drain.extend_from_slice(&1u32.to_le_bytes());
            drain.extend_from_slice(&val.to_le_bytes());
            drain.extend_from_slice(&22050u32.to_le_bytes());
        }
        c.ingest(&drain).unwrap();
        assert_eq!(c.len(), 2);
        assert!(!c.completed());

        // 2 arrives + completes.
        let done = c.ingest(&stitched_one(2, &[0.2], true)).unwrap();
        assert!(done);
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn chunk_collector_bubbles_decode_errors() {
        let mut c = ChunkCollector::new(1);
        assert!(c.ingest(&[0xFFu8, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn actor_paths_debug_carries_fields() {
        let p = Phase2ActorPaths {
            driver_wasm: "/x/driver.wasm".into(),
            phonemize_wasm: "/x/phon.wasm".into(),
            id_build_wasm: "/x/idb.wasm".into(),
            warm_session_wasm: "/x/warm.wasm".into(),
            stitcher_wasm: "/x/stitch.wasm".into(),
        };
        let s = format!("{p:?}");
        assert!(s.contains("driver.wasm"));
        assert!(s.contains("stitch.wasm"));
    }
}
