//! W4 adapter-native tuning knobs.
//!
//! Wasmtime-specific `Config` settings that do not have a portable
//! analogue on [`wasmos_runtime_api::RuntimeConfig`] (per the
//! portable-only rule at the top of
//! `runtime/api/src/config.rs`). Adapters that need such knobs
//! expose them via a separate adapter-native API — ADR §17.
//!
//! Consumers pull in this struct alongside the portable
//! `RuntimeConfig` and pass both to
//! [`crate::WasmtimeV48Runtime::new_with_tuning`]:
//!
//! ```no_run
//! use wasmos_runtime_api::RuntimeConfig;
//! use wasmos_runtime_wasmtime_v48::{WasmtimeV48Runtime, WasmtimeV48Tuning};
//!
//! let runtime = WasmtimeV48Runtime::new_with_tuning(
//!     RuntimeConfig::default().with_wasm_memory64(true),
//!     WasmtimeV48Tuning::default()
//!         .with_memory_reservation(4 * 1024 * 1024 * 1024)
//!         .with_memory_guard_size(2 * 1024 * 1024 * 1024)
//!         .with_cranelift_nan_canonicalization(false),
//! ).unwrap();
//! # let _ = runtime;
//! ```
//!
//! Every field is `Option<_>` — `None` inherits wasmtime's default;
//! `Some(v)` applies `v` to the underlying `wasmtime::Config`.

use serde::{Deserialize, Serialize};

/// Wasmtime-specific tuning knobs that do not surface on the
/// portable [`wasmos_runtime_api::RuntimeConfig`].
///
/// # Identity semantics
///
/// The tuning value participates in
/// [`wasmos_runtime_api::Runtime::identity`] alongside the
/// portable config: two runtimes built with the same
/// `RuntimeConfig` but different `WasmtimeV48Tuning` produce
/// distinct `config_hash` values. This keeps HMAC-sealed
/// precompiled artefacts from crossing a tuning change.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WasmtimeV48Tuning {
    /// Bytes to reserve as virtual address space per linear
    /// memory for bounds-check elision. Wasmtime's
    /// `Config::memory_reservation`. Common values: `4 * 1024^3`
    /// on 64-bit hosts (the "static memory guard" pattern). `None`
    /// inherits wasmtime's default.
    #[serde(default)]
    pub memory_reservation: Option<u64>,

    /// Bytes of unmapped guard region after each linear memory.
    /// Wasmtime's `Config::memory_guard_size`. `None` inherits
    /// wasmtime's default. Typically half the
    /// `memory_reservation` value.
    #[serde(default)]
    pub memory_guard_size: Option<u64>,

    /// Whether cranelift should canonicalise NaN payloads.
    /// Wasmtime's `Config::cranelift_nan_canonicalization`.
    /// `None` inherits wasmtime's default (currently `false`).
    /// Consumers that need bit-exact reproducibility across
    /// hosts set `Some(true)`; consumers that want the platform-
    /// native NaN behaviour (e.g. for deterministic testing
    /// against a native reference) set `Some(false)` explicitly.
    #[serde(default)]
    pub cranelift_nan_canonicalization: Option<bool>,
}

impl WasmtimeV48Tuning {
    /// Set the reserved virtual address bytes per linear memory.
    /// Builder-style; returns self.
    pub fn with_memory_reservation(mut self, bytes: u64) -> Self {
        self.memory_reservation = Some(bytes);
        self
    }

    /// Set the guard region size in bytes. Builder-style; returns
    /// self.
    pub fn with_memory_guard_size(mut self, bytes: u64) -> Self {
        self.memory_guard_size = Some(bytes);
        self
    }

    /// Toggle cranelift NaN canonicalisation. Builder-style;
    /// returns self.
    pub fn with_cranelift_nan_canonicalization(mut self, enable: bool) -> Self {
        self.cranelift_nan_canonicalization = Some(enable);
        self
    }
}

/// Apply this tuning to a wasmtime `Config` in-place. Called from
/// `build_engine` after every portable knob has been mapped.
pub(crate) fn apply(cfg: &mut wasmtime::Config, tuning: &WasmtimeV48Tuning) {
    if let Some(bytes) = tuning.memory_reservation {
        cfg.memory_reservation(bytes);
    }
    if let Some(bytes) = tuning.memory_guard_size {
        cfg.memory_guard_size(bytes);
    }
    if let Some(enable) = tuning.cranelift_nan_canonicalization {
        cfg.cranelift_nan_canonicalization(enable);
    }
}
