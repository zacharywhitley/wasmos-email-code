//! Guest-side adapter that implements ZeroFS's `WasmCompressor` trait on top
//! of the WIT-imported `tegmentum:compression-algorithm/compression-provider`.
//!
//! Constructs one `Compressor` + one `Decompressor` resource per instance and
//! reuses them across every seal/open (calling `.reset()` between compressions
//! so state doesn't leak). This is one WIT call per compress/decompress hop.

use std::cell::RefCell;

use zerofs::frame_codec::WasmCompressor;

use crate::bindings::tegmentum::compression_algorithm::compression_provider as imp;

/// Reusable per-instance codec pair. Levels are 0..=9 per the WIT contract;
/// pick a middle-of-road default that mirrors what most codecs treat as
/// balanced.
pub struct WitCompressor {
    // RefCell because `WasmCompressor::compress` takes `&self` and the
    // resource's `.compress()` is a `&self` WIT method on Compressor -- but
    // the generated bindings' Compressor doesn't expose interior mutability,
    // and .reset() takes `&self` regardless. RefCell keeps the resource
    // Send-safe under the guest's single-fiber execution model.
    compressor: RefCell<imp::Compressor>,
    decompressor: RefCell<imp::Decompressor>,
}

impl WitCompressor {
    /// `level` is the compression level to pass to the WIT compressor (0..=9).
    /// Default is 3 (fast codecs treat this as balanced; heavy codecs treat
    /// it as low-CPU).
    pub fn new(level: u8) -> Self {
        Self {
            compressor: RefCell::new(imp::Compressor::new(level)),
            decompressor: RefCell::new(imp::Decompressor::new()),
        }
    }
}

// SAFETY: the wasip2 guest runs single-threaded on one fiber; no thread
// actually shares this struct across boundaries. Send/Sync are declared so
// FrameCodec can hold `Arc<dyn WasmCompressor>` without extra mutexes.
unsafe impl Send for WitCompressor {}
unsafe impl Sync for WitCompressor {}

impl WasmCompressor for WitCompressor {
    fn compress(&self, input: &[u8]) -> Result<Vec<u8>, String> {
        let c = self.compressor.borrow();
        // Reset between calls -- the WIT resource can carry state (e.g.
        // a preset dictionary via `set-option`), and back-to-back full-shot
        // compresses on the same instance would otherwise depend on impl
        // internals. Reset is a cheap no-op for most stateless codecs.
        c.reset();
        c.compress(input).map_err(|e| format!("{e:?}"))
    }

    fn decompress(&self, input: &[u8]) -> Result<Vec<u8>, String> {
        let d = self.decompressor.borrow();
        d.reset();
        d.decompress(input).map_err(|e| format!("{e:?}"))
    }
}
