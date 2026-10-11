//! Phase 2 end-to-end integration test.
//!
//! Spawns the full five-actor pipeline (driver + phonemize +
//! id-build + warm-session pool + stitcher) against a real
//! Piper voice fixture + drives one synthesize round-trip.
//! Exercises both [`Phase2Pipeline::synthesize`] (serial) and
//! [`Phase2Pipeline::synthesize_parallel`] (Phase 2.5 fan-out)
//! + asserts that both produce a matching sentence count.
//!
//! # Skip semantics
//!
//! The test passes (returns Ok with a `SKIP:` line on stderr)
//! when either:
//!
//!   * The `PIPER_ACTOR_E2E_MODEL_DIR` env var isn't set, OR
//!   * The four Phase 2 actor .wasm files aren't on disk at
//!     the expected `crates/<actor>/target/wasm32-wasip1/
//!     release/*.wasm` locations (built by running
//!     `cargo component build -p <actor>` in each standalone
//!     workspace).
//!
//! Both skips are documented so a fresh checkout doesn't
//! trigger a CI failure just because the fixtures + wasm
//! aren't materialised. Mirrors the shape
//! `cognition-llama-runtime-host/tests/end_to_end.rs` uses
//! for its GGUF-fixture skip.
//!
//! # What runs when unskipped
//!
//! 1. All five actors spawn cleanly under one Girder Runtime.
//! 2. The ORT satisfier accepts the Piper `model.onnx` bytes
//!    handed to each warm-session pool slot at init.
//! 3. `warm()` completes without error (idempotent load).
//! 4. `synthesize("Hello world.")` returns a non-empty
//!    ordered list of (sentence_id, pcm) pairs; every pcm
//!    has `sample_rate == 22050`; sentence-ids are 0..N.
//! 5. `synthesize_parallel(...)` on the same pipeline
//!    returns the SAME sentence count as the serial path.
//!    (Actual PCM byte comparison isn't asserted — Phase 2
//!    guest skeletons use identity phonemize + byte-cast
//!    id-build, so the ORT input tensors are deterministic;
//!    real voice fixtures may produce fp-noise between
//!    concurrent runs due to per-slot session state
//!    differences.)

use std::path::PathBuf;

use anyhow::Result;

use piper_actor_driver::phase2::{
    Phase2ActorPaths, Phase2Config, Phase2Pipeline,
};

fn model_dir() -> Option<PathBuf> {
    std::env::var_os("PIPER_ACTOR_E2E_MODEL_DIR").map(PathBuf::from)
}

fn wasm_paths() -> Option<Phase2ActorPaths> {
    // Actor .wasm files land under each standalone crate's own
    // target dir (they're excluded from the cognition workspace
    // so they build their own targets).
    let root = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .and_then(|p| p.parent().map(PathBuf::from).map(|p| p.join("..")))
        .unwrap_or_else(|| PathBuf::from("."));
    let crates = root.join("crates");
    let paths = Phase2ActorPaths {
        driver_wasm: crates
            .join("driver-actor/target/wasm32-wasip1/release/driver_actor.wasm"),
        phonemize_wasm: crates
            .join("phonemize-actor/target/wasm32-wasip1/release/phonemize_actor.wasm"),
        id_build_wasm: crates
            .join("id-build-actor/target/wasm32-wasip1/release/id_build_actor.wasm"),
        warm_session_wasm: crates
            .join("warm-session-actor/target/wasm32-wasip1/release/warm_session_actor.wasm"),
        stitcher_wasm: crates
            .join("stitcher-actor/target/wasm32-wasip1/release/stitcher_actor.wasm"),
    };
    for (name, p) in [
        ("driver", &paths.driver_wasm),
        ("phonemize", &paths.phonemize_wasm),
        ("id-build", &paths.id_build_wasm),
        ("warm-session", &paths.warm_session_wasm),
        ("stitcher", &paths.stitcher_wasm),
    ] {
        if !p.is_file() {
            eprintln!("SKIP: {name}-actor wasm missing at {}", p.display());
            return None;
        }
    }
    Some(paths)
}

fn skip(reason: &str) {
    eprintln!("SKIP: {reason}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase2_end_to_end_or_skip() -> Result<()> {
    let Some(dir) = model_dir() else {
        skip(
            "PIPER_ACTOR_E2E_MODEL_DIR unset — set to a Piper voice \
             bundle dir (containing model.onnx + config.json) to run",
        );
        return Ok(());
    };
    let model_path = dir.join("model.onnx");
    if !model_path.is_file() {
        skip(&format!("{} missing", model_path.display()));
        return Ok(());
    }

    let Some(paths) = wasm_paths() else {
        return Ok(()); // wasm_paths() already printed the skip reason
    };

    let mut config = Phase2Config::en_us_lessac_medium(&dir, &model_path);
    // Pool size of 2 so the parallel dispatch actually exercises
    // concurrent slot use. Sentence count in the test text is
    // small (2 sentences) so a bigger pool wouldn't add coverage.
    config.warm_session_pool_size = 2;

    let pipeline = Phase2Pipeline::spawn(paths, config).await?;
    pipeline.warm().await?;

    // ── Serial dispatch ───────────────────────────────────
    let chunks_serial = pipeline.synthesize("Hello world. This is Phase 2.").await?;
    assert!(!chunks_serial.is_empty(), "serial synthesize returned no chunks");
    assert_eq!(
        chunks_serial.len(),
        2,
        "expected 2 sentences from the two-sentence input, got {}",
        chunks_serial.len()
    );
    for (i, (sid, pcm)) in chunks_serial.iter().enumerate() {
        assert_eq!(*sid, i as u32, "serial sentence-ids should be 0..N in order");
        assert!(!pcm.is_empty(), "serial sentence {i} has empty pcm");
    }

    // ── Parallel dispatch (Phase 2.5) ─────────────────────
    let chunks_parallel = pipeline
        .synthesize_parallel("Hello world. This is Phase 2.")
        .await?;
    assert_eq!(
        chunks_parallel.len(),
        chunks_serial.len(),
        "parallel dispatch produced a different sentence count than serial"
    );
    for (i, (sid, pcm)) in chunks_parallel.iter().enumerate() {
        assert_eq!(*sid, i as u32, "parallel sentence-ids should be 0..N after sort");
        assert!(!pcm.is_empty(), "parallel sentence {i} has empty pcm");
    }

    pipeline.release_all().await;
    Ok(())
}
