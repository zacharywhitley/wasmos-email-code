//! Name-keyed session cache. Extracted verbatim in the Milestone 7
//! follow-up from `crates/inference-provider-ort/src/kernel/cache.rs`
//! (M7.2), which itself lifted the logic from
//! `crates/inflect-component-host/src/host/mod.rs::HostState::model_cache`
//! (M5). Now the single source of truth for both embedders (M5 host and
//! M7.5 wasmos host) plus the inference-provider-ort native rlib tests.
//!
//! Cache lifecycle: a loaded name stays in the cache after all handles
//! are dropped. Explicit eviction is not implemented — WasmOS's
//! artifact-service story (Milestone 7 follow-up) is the natural place
//! for it. Callers that want fresh sessions today should drop the
//! `SessionCache` itself.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::onnx::{GenericInferenceError, LoadedModel};

/// Lightweight handle stored in the wasmtime resource table on the
/// wasmtime-driven native host. Mirrors the M5 shape at
/// `crates/inflect-component-host/src/host/mod.rs::ModelHandle`.
#[derive(Debug, Clone)]
pub struct ModelHandle {
    pub name: String,
}

/// Model-name → `LoadedModel` session cache. First `load(name)` populates
/// the entry; subsequent `load(name)` calls with the same name reuse it.
/// Dropping a `ModelHandle` on the WIT side does NOT evict the entry.
pub struct SessionCache {
    /// Directory the host loads ONNX files from. All `load(name)` calls
    /// resolve to this directory + the model's subdirectory; the caller
    /// decides how model names map to subdirectories. Milestone 7's
    /// artifact-fetch swap-in replaces this with content-addressed
    /// resolution — see docs/milestone-7-plan.md §3.4.
    root: PathBuf,
    entries: HashMap<String, LoadedModel>,
}

impl SessionCache {
    /// New empty cache rooted at `model_dir`. Every `load(name)` call
    /// reads `<model_dir>/config.json` + `<model_dir>/encoder.onnx` +
    /// `<model_dir>/decoder.onnx` — the model-name-to-subdirectory
    /// mapping happens on the caller side (matches the M5 host).
    pub fn new(model_dir: PathBuf) -> Self {
        Self {
            root: model_dir,
            entries: HashMap::new(),
        }
    }

    /// The base directory this cache serves models from.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Load a model by name if it isn't cached; return the handle
    /// pointing at whichever entry now serves that name.
    pub fn load(&mut self, name: &str) -> Result<ModelHandle, GenericInferenceError> {
        if !self.entries.contains_key(name) {
            let loaded = LoadedModel::load_from_dir(&self.root).map_err(|e| {
                GenericInferenceError::ModelNotFound(format!(
                    "loading model '{name}' from {}: {e:#}",
                    self.root.display()
                ))
            })?;
            self.entries.insert(name.to_string(), loaded);
        }
        Ok(ModelHandle {
            name: name.to_string(),
        })
    }

    /// Borrow the cached model by name. Returns `None` if the name was
    /// never loaded — callers should treat this as a broken invariant
    /// (a live `ModelHandle` implies a cached entry).
    pub fn get(&self, name: &str) -> Option<&LoadedModel> {
        self.entries.get(name)
    }

    /// Mutable borrow of the cached model by name. Used by `invoke`.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut LoadedModel> {
        self.entries.get_mut(name)
    }

    /// Names currently in the cache. Order is not guaranteed — the
    /// underlying `HashMap` doesn't preserve insertion.
    pub fn loaded_names(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }
}
