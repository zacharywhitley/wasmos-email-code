//! Plain-Rust implementation of the WIT `[static]`, `[method]`, and
//! `[resource-drop]` session verbs. [`ExecutorchRuntimeHost`]'s
//! `#[host_iface(sync)]` dispatchers are thin wrappers over these
//! `*_impl` methods; the public plain-Rust helpers at the end of
//! `mod.rs` call the same bodies.
//!
//! Pre-migration this file carried `impl runtime::HostSession for
//! ExecutorchRuntimeCtx` against `wasmtime::component::bindgen!`.
//! Post ADR-0029 the dispatch surface is `#[host_iface(sync)]` and
//! the session side-table lives on `ExecutorchRuntimeHost::inner`.

use std::io::Write;
use std::path::PathBuf;

use tempfile::NamedTempFile;

use executorch::evalue::EValue;
use executorch::module::Module;
use executorch::program::ProgramVerification;

use tvm_core::Handle as TvmCoreHandle;
use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;

use crate::session_cache::ContentHash;

use super::backend_options::build_backend_options;
use super::errors::map_et_error;
use super::names::{resolve_input_index, synth_input_names, synth_output_names};
use super::tensor::{evalue_to_wit, tensor_ptr_to_evalue, wit_to_tensor_ptr, TypedTensorPtr};
use super::{
    runtime, Delegate, ExecutorchRuntimeError, ExecutorchRuntimeHost, ExecutorchSession,
    NamedTensor, SessionEntry, TensorSchema,
};

impl ExecutorchRuntimeHost {
    /// Backing implementation of `[static]session.load`.
    pub(super) fn load_bytes_impl(
        &self,
        program_bytes: Vec<u8>,
        delegate: Option<Delegate>,
    ) -> Result<u32, ExecutorchRuntimeError> {
        // v0.3 graph-handle retention: hash + try cache hit, if a
        // SessionCache is wired. Delegate is intentionally NOT part
        // of the cache key — the .pte's own partitioning is baked in
        // at export time and the delegate hint only nudges backend
        // registration at load time.
        let hash_opt: Option<ContentHash> = {
            let g = self.inner.lock().unwrap();
            g.cache
                .as_ref()
                .map(|_| crate::session_cache::SessionCache::hash_bytes(&program_bytes))
        };

        if let Some(key) = hash_opt.as_ref() {
            let maybe = {
                let g = self.inner.lock().unwrap();
                g.cache.as_ref().and_then(|c| c.take(key))
            };
            if let Some((module, entry)) = maybe {
                let session = ExecutorchSession {
                    module: Some(module),
                    _backing_file: None,
                    cached_owner: Some(entry),
                    requested_delegate: delegate,
                };
                return Ok(self.push_session(session));
            }
        }

        // v0.1 spool-to-tempfile path (also cache-miss path).
        let mut tmp = NamedTempFile::new().map_err(|e| {
            ExecutorchRuntimeError::InternalError(format!(
                "tempfile creation for .pte spool: {e}"
            ))
        })?;
        tmp.write_all(&program_bytes).map_err(|e| {
            ExecutorchRuntimeError::InvalidModel(format!(
                "writing .pte bytes to spool file: {e}"
            ))
        })?;
        tmp.as_file_mut().sync_all().map_err(|e| {
            ExecutorchRuntimeError::InternalError(format!("syncing .pte spool file: {e}"))
        })?;
        let path: PathBuf = tmp.path().to_path_buf();

        let backend_opts = build_backend_options(delegate)?;

        let mut module = Module::new(&path);
        module
            .load(
                Some(ProgramVerification::InternalConsistency),
                backend_opts.as_ref(),
            )
            .map_err(|e| map_et_error(e, "Module::load"))?;

        // v0.3 populate on cache-miss.
        let (backing_file_field, cached_owner) = if let Some(key) = hash_opt {
            let entry = {
                let g = self.inner.lock().unwrap();
                g.cache.as_ref().map(|c| c.populate(key, tmp))
            };
            match entry {
                Some(entry) => (None, Some(entry)),
                None => (None, None),
            }
        } else {
            (Some(tmp), None)
        };

        let session = ExecutorchSession {
            module: Some(module),
            _backing_file: backing_file_field,
            cached_owner,
            requested_delegate: delegate,
        };
        Ok(self.push_session(session))
    }

    /// Backing implementation of `[static]session.load-by-handle`.
    pub(super) fn load_by_handle_impl(
        &self,
        region_handle: u64,
        len: u64,
        delegate: Option<Delegate>,
    ) -> Result<u32, ExecutorchRuntimeError> {
        let tvm_host = {
            let g = self.inner.lock().unwrap();
            match g.tvm_host.as_ref() {
                Some(h) => h.clone(),
                None => {
                    return Err(ExecutorchRuntimeError::InternalError(
                        "session::load-by-handle: handler was built via \
                         ExecutorchRuntimeHost::new (no Tiered-VM host). \
                         Re-build via ExecutorchRuntimeHost::with_tvm_host \
                         or ::with_tvm_and_cache to enable this path, or \
                         fall back to session::load(bytes, delegate). See \
                         docs/tvm-tiered-vm-integration-plan.md §6.5."
                            .to_string(),
                    ));
                }
            }
        };

        let core_handle = TvmCoreHandle::unpack(region_handle);
        if core_handle.is_null() {
            return Err(ExecutorchRuntimeError::InvalidInput(
                "session::load-by-handle: region_handle unpacks to Handle::NULL \
                 (region_id=0 generation=0 offset=0). Callers must pass a \
                 handle produced by a live tvm-wasm allocation."
                    .to_string(),
            ));
        }
        let wit_handle = TvmWitHandle {
            region_id: core_handle.region_id,
            generation: core_handle.generation,
            offset: core_handle.offset,
        };

        let len_u32: u32 = u32::try_from(len).map_err(|_| {
            ExecutorchRuntimeError::InvalidInput(format!(
                "session::load-by-handle: single-region len {len} exceeds \
                 u32::MAX ({} bytes) — >4 GiB models need Phase 4 multi-region \
                 composition (docs/tvm-tiered-vm-integration-plan.md §Phase 4)",
                u32::MAX
            ))
        })?;

        let program_bytes = {
            let mut host = tvm_host.clone();
            TvmBytesHost::read(&mut host, wit_handle, len_u32).map_err(|e| {
                ExecutorchRuntimeError::InvalidInput(format!(
                    "session::load-by-handle: reading {len_u32} bytes at \
                     {core_handle:?} from tvm-wasm region failed: {e:?}"
                ))
            })?
        };

        let mut tmp = NamedTempFile::new().map_err(|e| {
            ExecutorchRuntimeError::InternalError(format!(
                "session::load-by-handle: tempfile creation for .pte spool: {e}"
            ))
        })?;
        tmp.write_all(&program_bytes).map_err(|e| {
            ExecutorchRuntimeError::InvalidModel(format!(
                "session::load-by-handle: writing .pte bytes to spool file: {e}"
            ))
        })?;
        tmp.as_file_mut().sync_all().map_err(|e| {
            ExecutorchRuntimeError::InternalError(format!(
                "session::load-by-handle: syncing .pte spool file: {e}"
            ))
        })?;
        let path: PathBuf = tmp.path().to_path_buf();

        let backend_opts = build_backend_options(delegate)?;

        let mut module = Module::new(&path);
        module
            .load(
                Some(ProgramVerification::InternalConsistency),
                backend_opts.as_ref(),
            )
            .map_err(|e| map_et_error(e, "Module::load (from tvm-wasm handle)"))?;

        let session = ExecutorchSession {
            module: Some(module),
            _backing_file: Some(tmp),
            cached_owner: None,
            requested_delegate: delegate,
        };
        Ok(self.push_session(session))
    }

    /// Backing implementation of `[static]session.load-by-handles`.
    pub(super) fn load_by_handles_impl(
        &self,
        handles: Vec<u64>,
        lens: Vec<u64>,
        delegate: Option<Delegate>,
    ) -> Result<u32, ExecutorchRuntimeError> {
        if handles.len() != lens.len() {
            return Err(ExecutorchRuntimeError::InvalidInput(format!(
                "session::load-by-handles: handles.len()={} != lens.len()={} \
                 — the two lists are index-paired and must have identical length",
                handles.len(),
                lens.len()
            )));
        }
        if handles.is_empty() {
            return Err(ExecutorchRuntimeError::InvalidInput(
                "session::load-by-handles: handles/lens are empty — need at least \
                 one region. Callers with a single region can also use \
                 session::load-by-handle."
                    .to_string(),
            ));
        }

        let tvm_host = {
            let g = self.inner.lock().unwrap();
            match g.tvm_host.as_ref() {
                Some(h) => h.clone(),
                None => {
                    return Err(ExecutorchRuntimeError::InternalError(
                        "session::load-by-handles: handler was built via \
                         ExecutorchRuntimeHost::new (no Tiered-VM host). \
                         Re-build via ExecutorchRuntimeHost::with_tvm_host \
                         or ::with_tvm_and_cache to enable this path, or \
                         fall back to session::load(bytes, delegate). See \
                         docs/tvm-tiered-vm-integration-plan.md §Phase 4."
                            .to_string(),
                    ));
                }
            }
        };

        let mut total_len: u64 = 0;
        for &l in &lens {
            total_len = total_len.checked_add(l).ok_or_else(|| {
                ExecutorchRuntimeError::InvalidInput(
                    "session::load-by-handles: sum of lens overflows u64 \
                     — refusing to compose"
                        .to_string(),
                )
            })?;
        }
        let total_usize: usize = usize::try_from(total_len).map_err(|_| {
            ExecutorchRuntimeError::InternalError(format!(
                "session::load-by-handles: total assembled len {total_len} bytes \
                 exceeds host usize::MAX ({} bytes) — 32-bit host cannot \
                 reassemble this program",
                usize::MAX
            ))
        })?;

        let mut assembled: Vec<u8> = Vec::with_capacity(total_usize);
        for (i, (packed_handle, len)) in handles.iter().zip(lens.iter()).enumerate() {
            let core_handle = TvmCoreHandle::unpack(*packed_handle);
            if core_handle.is_null() {
                return Err(ExecutorchRuntimeError::InvalidInput(format!(
                    "session::load-by-handles: handles[{i}] unpacks to \
                     Handle::NULL (region_id=0 generation=0 offset=0). Every \
                     element must be a handle produced by a live tvm-wasm \
                     allocation."
                )));
            }
            let len_u32: u32 = u32::try_from(*len).map_err(|_| {
                ExecutorchRuntimeError::InvalidInput(format!(
                    "session::load-by-handles: lens[{i}]={len} exceeds u32::MAX \
                     ({}) — each individual region caps at u32 (BytesHost::read \
                     takes u32). Callers must chunk file bytes so no single \
                     region exceeds the ceiling.",
                    u32::MAX
                ))
            })?;
            let wit_handle = TvmWitHandle {
                region_id: core_handle.region_id,
                generation: core_handle.generation,
                offset: core_handle.offset,
            };
            let mut host = tvm_host.clone();
            let chunk = TvmBytesHost::read(&mut host, wit_handle, len_u32).map_err(|e| {
                ExecutorchRuntimeError::InvalidInput(format!(
                    "session::load-by-handles: reading handles[{i}]={core_handle:?} \
                     ({len_u32} bytes) from tvm-wasm region failed: {e:?}"
                ))
            })?;
            if chunk.len() as u64 != *len {
                return Err(ExecutorchRuntimeError::InternalError(format!(
                    "session::load-by-handles: BytesHost::read returned {} bytes \
                     for handles[{i}] but caller declared lens[{i}]={len} — \
                     Tiered VM read contract broken",
                    chunk.len()
                )));
            }
            assembled.extend_from_slice(&chunk);
        }

        debug_assert_eq!(
            assembled.len(),
            total_usize,
            "post-composition assembled len must equal pre-computed total"
        );

        let mut tmp = NamedTempFile::new().map_err(|e| {
            ExecutorchRuntimeError::InternalError(format!(
                "session::load-by-handles: tempfile creation for .pte spool: {e}"
            ))
        })?;
        tmp.write_all(&assembled).map_err(|e| {
            ExecutorchRuntimeError::InvalidModel(format!(
                "session::load-by-handles: writing assembled .pte bytes ({} bytes \
                 from {} regions) to spool file: {e}",
                assembled.len(),
                handles.len()
            ))
        })?;
        tmp.as_file_mut().sync_all().map_err(|e| {
            ExecutorchRuntimeError::InternalError(format!(
                "session::load-by-handles: syncing .pte spool file: {e}"
            ))
        })?;
        let path: PathBuf = tmp.path().to_path_buf();

        let backend_opts = build_backend_options(delegate)?;

        let mut module = Module::new(&path);
        module
            .load(
                Some(ProgramVerification::InternalConsistency),
                backend_opts.as_ref(),
            )
            .map_err(|e| map_et_error(e, "Module::load (from tvm-wasm composed handles)"))?;

        let session = ExecutorchSession {
            module: Some(module),
            _backing_file: Some(tmp),
            cached_owner: None,
            requested_delegate: delegate,
        };
        Ok(self.push_session(session))
    }

    /// Backing implementation of `[method]session.method-names`.
    pub(super) fn method_names_impl(&self, rep: u32) -> Vec<String> {
        let mut g = self.inner.lock().unwrap();
        let Some(entry) = g.sessions.get_mut(&rep) else {
            return Vec::new();
        };
        let Some(m) = entry.session.module.as_mut() else {
            return Vec::new();
        };
        match m.method_names() {
            Ok(set) => {
                let mut v: Vec<String> = set.into_iter().collect();
                v.sort();
                v
            }
            Err(_) => Vec::new(),
        }
    }

    /// Backing implementation of `[method]session.input-names`.
    pub(super) fn input_names_impl(
        &self,
        rep: u32,
        method: &str,
    ) -> Result<Vec<String>, ExecutorchRuntimeError> {
        let mut g = self.inner.lock().unwrap();
        let entry = g.sessions.get_mut(&rep).ok_or_else(|| {
            ExecutorchRuntimeError::InternalError(format!(
                "input-names: unknown session rep {rep}"
            ))
        })?;
        let m = entry.session.module.as_mut().ok_or_else(|| {
            ExecutorchRuntimeError::InternalError(
                "session module missing — invariant broken".to_string(),
            )
        })?;
        match m.method_meta(method) {
            Ok(meta) => Ok(synth_input_names(meta.num_inputs())),
            Err(e) => Err(map_et_error(e, &format!("method_meta({method})"))),
        }
    }

    /// Backing implementation of `[method]session.output-names`.
    pub(super) fn output_names_impl(
        &self,
        rep: u32,
        method: &str,
    ) -> Result<Vec<String>, ExecutorchRuntimeError> {
        let mut g = self.inner.lock().unwrap();
        let entry = g.sessions.get_mut(&rep).ok_or_else(|| {
            ExecutorchRuntimeError::InternalError(format!(
                "output-names: unknown session rep {rep}"
            ))
        })?;
        let m = entry.session.module.as_mut().ok_or_else(|| {
            ExecutorchRuntimeError::InternalError(
                "session module missing — invariant broken".to_string(),
            )
        })?;
        match m.method_meta(method) {
            Ok(meta) => Ok(synth_output_names(meta.num_outputs())),
            Err(e) => Err(map_et_error(e, &format!("method_meta({method})"))),
        }
    }

    /// Backing implementation of `[method]session.input-schemas` —
    /// slice-1a stub: validates the method name then returns `Ok([])`.
    pub(super) fn input_schemas_impl(
        &self,
        rep: u32,
        method: &str,
    ) -> Result<Vec<TensorSchema>, ExecutorchRuntimeError> {
        let mut g = self.inner.lock().unwrap();
        let entry = g.sessions.get_mut(&rep).ok_or_else(|| {
            ExecutorchRuntimeError::InternalError(format!(
                "input-schemas: unknown session rep {rep}"
            ))
        })?;
        let m = entry.session.module.as_mut().ok_or_else(|| {
            ExecutorchRuntimeError::InternalError(
                "session module missing — invariant broken".to_string(),
            )
        })?;
        match m.method_meta(method) {
            Ok(_) => Ok(Vec::new()),
            Err(e) => Err(map_et_error(e, &format!("method_meta({method})"))),
        }
    }

    /// Backing implementation of `[method]session.output-schemas`.
    pub(super) fn output_schemas_impl(
        &self,
        rep: u32,
        method: &str,
    ) -> Result<Vec<TensorSchema>, ExecutorchRuntimeError> {
        let mut g = self.inner.lock().unwrap();
        let entry = g.sessions.get_mut(&rep).ok_or_else(|| {
            ExecutorchRuntimeError::InternalError(format!(
                "output-schemas: unknown session rep {rep}"
            ))
        })?;
        let m = entry.session.module.as_mut().ok_or_else(|| {
            ExecutorchRuntimeError::InternalError(
                "session module missing — invariant broken".to_string(),
            )
        })?;
        match m.method_meta(method) {
            Ok(_) => Ok(Vec::new()),
            Err(e) => Err(map_et_error(e, &format!("method_meta({method})"))),
        }
    }

    /// Backing implementation of `[method]session.run`.
    pub(super) fn run_impl(
        &self,
        rep: u32,
        method: &str,
        inputs: Vec<NamedTensor>,
    ) -> Result<Vec<NamedTensor>, ExecutorchRuntimeError> {
        // Take the Module out mutably under a short lock; put it
        // back before we return.
        let mut module = {
            let mut g = self.inner.lock().unwrap();
            let entry = g.sessions.get_mut(&rep).ok_or_else(|| {
                ExecutorchRuntimeError::InternalError(format!(
                    "run: unknown session rep {rep}"
                ))
            })?;
            entry.session.module.take().ok_or_else(|| {
                ExecutorchRuntimeError::InternalError(
                    "session module missing — invariant broken".to_string(),
                )
            })?
        };

        let put_back = |this: &ExecutorchRuntimeHost, module: Module<'static>| {
            let mut g = this.inner.lock().unwrap();
            if let Some(entry) = g.sessions.get_mut(&rep) {
                entry.session.module = Some(module);
            }
        };

        let num_inputs = match module.method_meta(method) {
            Ok(meta) => meta.num_inputs(),
            Err(e) => {
                put_back(self, module);
                return Err(map_et_error(e, &format!("method_meta({method})")));
            }
        };

        let mut slots: Vec<Option<TypedTensorPtr>> =
            (0..num_inputs).map(|_| None).collect();

        for nt in inputs {
            let idx = match resolve_input_index(&nt.name, num_inputs) {
                Some(i) => i,
                None => {
                    put_back(self, module);
                    return Err(ExecutorchRuntimeError::InvalidInput(format!(
                        "input name '{}' is not of the expected form \
                         'input_N' (0 ≤ N < {num_inputs}) — see \
                         executorch-runtime-native README for the \
                         name-synthesis convention",
                        nt.name
                    )));
                }
            };
            if slots[idx].is_some() {
                put_back(self, module);
                return Err(ExecutorchRuntimeError::InvalidInput(format!(
                    "input '{}' supplied twice",
                    nt.name
                )));
            }
            let converted = wit_to_tensor_ptr(idx, nt.value);
            match converted {
                Ok(pair) => slots[idx] = Some(pair),
                Err(e) => {
                    put_back(self, module);
                    return Err(e);
                }
            }
        }

        for (i, slot) in slots.iter().enumerate() {
            if slot.is_none() {
                put_back(self, module);
                return Err(ExecutorchRuntimeError::InvalidInput(format!(
                    "missing input at index {i} (expected name 'input_{i}')"
                )));
            }
        }

        let converted: Result<Vec<NamedTensor>, ExecutorchRuntimeError> = {
            let tptrs: Vec<TypedTensorPtr> =
                slots.into_iter().map(|s| s.unwrap()).collect();
            let evalues: Vec<EValue<'_>> =
                tptrs.iter().map(tensor_ptr_to_evalue).collect();

            match module.execute(method, &evalues) {
                Ok(outputs) => {
                    let names = synth_output_names(outputs.len());
                    let mut result: Vec<NamedTensor> = Vec::with_capacity(outputs.len());
                    let mut convert_err: Option<ExecutorchRuntimeError> = None;
                    for (i, (name, ev)) in names.iter().zip(outputs.iter()).enumerate() {
                        match evalue_to_wit(i, ev) {
                            Ok(t) => result.push(NamedTensor {
                                name: name.clone(),
                                value: t,
                            }),
                            Err(e) => {
                                convert_err = Some(e);
                                break;
                            }
                        }
                    }
                    match convert_err {
                        Some(e) => Err(e),
                        None => Ok(result),
                    }
                }
                Err(e) => Err(map_et_error(e, &format!("execute {method}"))),
            }
        };

        put_back(self, module);
        converted
    }

    /// Backing implementation of `[resource-drop]session`.
    pub(super) fn drop_session_impl(&self, rep: u32) {
        let maybe_entry: Option<SessionEntry> = {
            let mut g = self.inner.lock().unwrap();
            g.sessions.remove(&rep)
        };
        if let Some(entry) = maybe_entry {
            let mut session = entry.session;
            // v0.3 graph-handle retention: if the session's module
            // was borrowed from a `SessionCache` entry, put it back
            // before dropping. Uncached sessions drop normally.
            if let (Some(module), Some(cache_entry)) =
                (session.module.take(), session.cached_owner.as_ref())
            {
                crate::session_cache::SessionCache::put_back(cache_entry, module);
            }
        }
    }
}

// Keep the legacy `runtime` alias import live so a `cargo check`
// without any session-level call site still mentions it.
#[allow(dead_code)]
fn _retain_runtime_alias() -> runtime::RuntimeError {
    runtime::RuntimeError::InvalidInput("unused".to_string())
}
