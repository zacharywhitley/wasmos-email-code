//! `runtime::Host` + `runtime::HostSession` implementations for
//! [`super::ExecutorchRuntimeCtx`].
//!
//! Same as the ORT / TVM siblings: impls sit on `ResourceTable`
//! directly rather than a wrapper struct, so any consumer HostState
//! that owns a `ResourceTable` can satisfy the primitive with a
//! `fn(&mut HostState) -> &mut ResourceTable` getter.
//!
//! Sections in this file:
//!   - `HostSession::load` — v0.1 spool-to-tempfile path, wired to the
//!     v0.3 `SessionCache` when the ctx supplies one.
//!   - `HostSession::load_by_handle` — Tiered-VM single-region path
//!     (Phase 3.A').
//!   - `HostSession::load_by_handles` — Tiered-VM multi-region
//!     composition (Phase 4.C).
//!   - `HostSession::method_names` / `input_names` / `output_names`
//!     — introspection over the loaded program.
//!   - `HostSession::run` — the execute path.
//!   - `HostSession::drop` — resource-table release + v0.3 cache put-back.

use std::io::Write;
use std::path::PathBuf;

use tempfile::NamedTempFile;
use wasmtime::component::Resource;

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
use super::{runtime, ExecutorchRuntimeCtx, ExecutorchSession};

impl runtime::Host for ExecutorchRuntimeCtx<'_> {}

impl runtime::HostSession for ExecutorchRuntimeCtx<'_> {
    fn load(
        &mut self,
        program_bytes: Vec<u8>,
        delegate: Option<runtime::Delegate>,
    ) -> wasmtime::Result<Result<Resource<ExecutorchSession>, runtime::RuntimeError>> {
        // v0.3 graph-handle retention: if a `SessionCache` is
        // wired, hash the bytes and try to reuse an already-
        // hydrated `Module`. Cache hit = skip both the tempfile
        // spool write AND `Module::new` + `module.load`
        // (typically ~30-40 ms combined on a 14 MB `.pte`).
        //
        // Design note: the `delegate` selector is IGNORED by the
        // cache key. The `.pte`'s own partitioning is baked in at
        // export time; the delegate hint only nudges backend
        // registration at load time. A cached module built with
        // `delegate=None` is byte-identical for compute against
        // one built with `delegate=Some(Cpu)` — the partitioning
        // decides. If a future .pte export starts producing
        // load-time-configurable variants, `delegate` should be
        // folded into the cache key; today it is a no-op.
        let hash_opt: Option<ContentHash> = self
            .cache
            .as_ref()
            .map(|_| crate::session_cache::SessionCache::hash_bytes(&program_bytes));

        if let (Some(cache), Some(key)) = (self.cache.as_ref(), hash_opt.as_ref()) {
            if let Some((module, entry)) = cache.take(key) {
                // CACHE HIT — no tempfile write, no Module::load.
                let session = ExecutorchSession {
                    module: Some(module),
                    _backing_file: None,
                    cached_owner: Some(entry),
                    requested_delegate: delegate,
                };
                let res = self.table.push(session)?;
                return Ok(Ok(res));
            }
        }

        // v0.1 spool-to-tempfile path (also the cache-miss / no-cache
        // path in v0.3). See src/lib.rs header notes and design
        // doc §5 for the v0.2 BufferDataLoader upgrade.
        let mut tmp = match NamedTempFile::new() {
            Ok(f) => f,
            Err(e) => {
                return Ok(Err(runtime::RuntimeError::InternalError(format!(
                    "tempfile creation for .pte spool: {e}"
                ))));
            }
        };
        if let Err(e) = tmp.write_all(&program_bytes) {
            return Ok(Err(runtime::RuntimeError::InvalidModel(format!(
                "writing .pte bytes to spool file: {e}"
            ))));
        }
        if let Err(e) = tmp.as_file_mut().sync_all() {
            return Ok(Err(runtime::RuntimeError::InternalError(format!(
                "syncing .pte spool file: {e}"
            ))));
        }
        let path: PathBuf = tmp.path().to_path_buf();

        // Build backend options from the requested delegate. The
        // map must outlive the load() call; we drop it right
        // after because Module::load reads the entries into its
        // own storage.
        let backend_opts = match build_backend_options(delegate) {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };

        let mut module = Module::new(&path);
        let load_result = module.load(
            Some(ProgramVerification::InternalConsistency),
            backend_opts.as_ref(),
        );
        if let Err(e) = load_result {
            return Ok(Err(map_et_error(e, "Module::load")));
        }

        // v0.3 populate on cache-miss. Ownership handoff: the
        // tempfile moves into the cache entry (it must outlive
        // every future borrower's mmap); this session records the
        // Arc so drop returns the module to the entry.
        let (backing_file_field, cached_owner) =
            if let (Some(cache), Some(key)) = (self.cache.as_ref(), hash_opt) {
                let entry = cache.populate(key, tmp);
                (None, Some(entry))
            } else {
                (Some(tmp), None)
            };

        let session = ExecutorchSession {
            module: Some(module),
            _backing_file: backing_file_field,
            cached_owner,
            requested_delegate: delegate,
        };
        let res = self.table.push(session)?;
        Ok(Ok(res))
    }

    // ── Tiered-VM load-by-handle path (Phase 3.A') ─────────────────
    //
    // Reads `.pte` bytes out of a caller-supplied tvm-wasm region,
    // spools to a NamedTempFile (same v0.1 pattern as `load`), and
    // instantiates a Module. Single-region v0.1; the Phase 4
    // `load_by_handles` sibling below composes N regions for the
    // >4 GiB path. The single-region verb is preserved so callers
    // whose models fit in one region don't pay for list boxing
    // (both on the WIT boundary and in the host bindgen glue).
    //
    // Silent-failure surface: if the linker was registered via the
    // legacy `add_executorch_runtime_to_linker` (no tvm host), the
    // wrapper carries `tvm_host: None` and we return a loud
    // internal-error pointing at the tvm-aware helper. A caller
    // that tries the tiered path on a non-tvm-wired linker gets a
    // specific failure, not a mysterious mis-load.
    //
    // The `_delegate` selector is forwarded verbatim; ExecuTorch's
    // delegate resolution is a load-time concern and works
    // identically whether the bytes came from a caller-supplied
    // Vec<u8> or a tvm region.
    fn load_by_handle(
        &mut self,
        region_handle: u64,
        len: u64,
        delegate: Option<runtime::Delegate>,
    ) -> wasmtime::Result<Result<Resource<ExecutorchSession>, runtime::RuntimeError>> {
        let Some(tvm_host) = self.tvm_host else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session::load-by-handle: linker was registered via \
                 add_executorch_runtime_to_linker (no Tiered-VM host). \
                 Re-register via add_executorch_runtime_to_linker_with_tvm \
                 to enable this path, or fall back to session::load(bytes, delegate). \
                 See docs/tvm-tiered-vm-integration-plan.md §6.5."
                    .to_string(),
            )));
        };

        // Unpack the u64 twice: once as tvm-core's Handle for the
        // null check + Debug formatting, then again into the
        // WIT-bindgen record shape BytesHost::read wants. The two
        // types have byte-identical layout (region_id: u16,
        // generation: u16, offset: u32) but rustc treats them as
        // distinct because bindgen! generates its own type from the
        // WIT record — so we convert field-by-field.
        let core_handle = TvmCoreHandle::unpack(region_handle);
        if core_handle.is_null() {
            return Ok(Err(runtime::RuntimeError::InvalidInput(
                "session::load-by-handle: region_handle unpacks to Handle::NULL \
                 (region_id=0 generation=0 offset=0). Callers must pass a \
                 handle produced by a live tvm-wasm allocation."
                    .to_string(),
            )));
        }
        let wit_handle = TvmWitHandle {
            region_id: core_handle.region_id,
            generation: core_handle.generation,
            offset: core_handle.offset,
        };

        // Phase 3.A' is single-region; the WIT verb takes u64 for
        // `len` because Phase 4's `list<u64>` extension will let
        // multi-region .pte's exceed the wasm32 4 GiB ceiling.
        // Today we still bail if any single-region `len` exceeds
        // u32::MAX — that maps onto the wasm32 wrap point below
        // which BytesHost::read is sized for.
        let len_u32: u32 = match u32::try_from(len) {
            Ok(v) => v,
            Err(_) => {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session::load-by-handle: single-region len {len} exceeds \
                     u32::MAX ({} bytes) — >4 GiB models need Phase 4 multi-region \
                     composition (docs/tvm-tiered-vm-integration-plan.md §Phase 4)",
                    u32::MAX
                ))));
            }
        };

        // Take the shared lock ONCE for the entire read. `read`
        // returns Vec<u8> — a copy off the region. For v0.1 this
        // is fine; v0.2 could switch to `read_into` targeting an
        // in-tvm scratch region if the copy shows up on profiles.
        let program_bytes = {
            let mut host = tvm_host.clone();
            match TvmBytesHost::read(&mut host, wit_handle, len_u32) {
                Ok(v) => v,
                Err(e) => {
                    return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                        "session::load-by-handle: reading {len_u32} bytes at \
                         {core_handle:?} from tvm-wasm region failed: {e:?}"
                    ))));
                }
            }
        };

        // From here down is the same shape as `load` above —
        // spool to tempfile, invoke `Module::load`. Kept as its
        // own path (not delegating into `load`) so error messages
        // name the load-by-handle site and future divergence
        // (e.g. v0.2 BufferDataLoader, region-backed mmap) stays
        // local.
        let mut tmp = match NamedTempFile::new() {
            Ok(f) => f,
            Err(e) => {
                return Ok(Err(runtime::RuntimeError::InternalError(format!(
                    "session::load-by-handle: tempfile creation for .pte spool: {e}"
                ))));
            }
        };
        if let Err(e) = tmp.write_all(&program_bytes) {
            return Ok(Err(runtime::RuntimeError::InvalidModel(format!(
                "session::load-by-handle: writing .pte bytes to spool file: {e}"
            ))));
        }
        if let Err(e) = tmp.as_file_mut().sync_all() {
            return Ok(Err(runtime::RuntimeError::InternalError(format!(
                "session::load-by-handle: syncing .pte spool file: {e}"
            ))));
        }
        let path: PathBuf = tmp.path().to_path_buf();

        let backend_opts = match build_backend_options(delegate) {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };

        let mut module = Module::new(&path);
        let load_result = module.load(
            Some(ProgramVerification::InternalConsistency),
            backend_opts.as_ref(),
        );
        if let Err(e) = load_result {
            return Ok(Err(map_et_error(e, "Module::load (from tvm-wasm handle)")));
        }

        // Tiered-VM path does not participate in the v0.3
        // SessionCache — the bytes-hash key would need to be
        // computed either against the read-back `program_bytes`
        // (defeats the purpose of the handle path since we've
        // already paid the read cost) or against the packed
        // handle (which changes across allocations of the same
        // file). Leave the load-by-handle path uncached until a
        // future revision surfaces a fingerprint the tiered
        // layer already carries (e.g. a stable region-content
        // hash the tvm-wasm allocator computes).
        let session = ExecutorchSession {
            module: Some(module),
            _backing_file: Some(tmp),
            cached_owner: None,
            requested_delegate: delegate,
        };
        let res = self.table.push(session)?;
        Ok(Ok(res))
    }

    // ── Tiered-VM load-by-handles path (Phase 4.C) ─────────────────
    //
    // Multi-region composition variant of `load_by_handle`. Reads
    // each `handles[i]` region for `lens[i]` bytes IN ORDER,
    // concatenates into one host-side `Vec<u8>` (the wasm caller
    // never sees the assembled bytes — the whole point of the
    // tiered path is to keep them off the wasm32 4 GiB linear
    // memory), spools to a `NamedTempFile`, and instantiates a
    // Module the same way `load` does.
    //
    // Silent-corruption surface: swap two elements of `handles` or
    // `lens` and the assembled `.pte` is byte-for-byte wrong. The
    // read loop is deliberately index-paired (`handles[i]` +
    // `lens[i]`) rather than iterating in two separate passes, so
    // callers can't accidentally desynchronize the two lists on
    // the WIT boundary.
    //
    // Failure taxonomy matches `load_by_handle` — see docstring on
    // the WIT verb for the arm semantics.
    fn load_by_handles(
        &mut self,
        handles: Vec<u64>,
        lens: Vec<u64>,
        delegate: Option<runtime::Delegate>,
    ) -> wasmtime::Result<Result<Resource<ExecutorchSession>, runtime::RuntimeError>> {
        // Validate list shapes before touching the Tiered VM.
        if handles.len() != lens.len() {
            return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                "session::load-by-handles: handles.len()={} != lens.len()={} \
                 — the two lists are index-paired and must have identical length",
                handles.len(),
                lens.len()
            ))));
        }
        if handles.is_empty() {
            return Ok(Err(runtime::RuntimeError::InvalidInput(
                "session::load-by-handles: handles/lens are empty — need at least \
                 one region. Callers with a single region can also use \
                 session::load-by-handle."
                    .to_string(),
            )));
        }

        let Some(tvm_host) = self.tvm_host else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session::load-by-handles: linker was registered via \
                 add_executorch_runtime_to_linker (no Tiered-VM host). \
                 Re-register with a tvm-aware ExecutorchRuntimeCtx to enable \
                 this path, or fall back to session::load(bytes, delegate). \
                 See docs/tvm-tiered-vm-integration-plan.md §Phase 4."
                    .to_string(),
            )));
        };

        // Pre-compute the total assembled length so `Vec::with_capacity`
        // takes one allocation. Guard against `usize` overflow on 32-bit
        // hosts (theoretical — cognition targets 64-bit — but keep the
        // guard so a `.pte` bigger than `usize::MAX` fails loudly rather
        // than triggering an allocator panic).
        let mut total_len: u64 = 0;
        for &l in &lens {
            total_len = match total_len.checked_add(l) {
                Some(v) => v,
                None => {
                    return Ok(Err(runtime::RuntimeError::InvalidInput(
                        "session::load-by-handles: sum of lens overflows u64 \
                         — refusing to compose"
                            .to_string(),
                    )));
                }
            };
        }
        let total_usize: usize = match usize::try_from(total_len) {
            Ok(v) => v,
            Err(_) => {
                return Ok(Err(runtime::RuntimeError::InternalError(format!(
                    "session::load-by-handles: total assembled len {total_len} bytes \
                     exceeds host usize::MAX ({} bytes) — 32-bit host cannot \
                     reassemble this program",
                    usize::MAX
                ))));
            }
        };

        // Composition loop. Each iteration takes the shared lock for
        // one region-read; three separate lock takes for a 3-region
        // model is fine at this cadence (once per file load).
        //
        // The `write_all` call is against the accumulator Vec, not the
        // tempfile — the tempfile write happens once after the loop.
        // Two reasons: (a) fewer syscalls on the hot path, (b) the
        // accumulator's Vec::extend_from_slice grows without holding
        // the tvm-wasm lock, so the lock contention window is bounded
        // by the read call alone.
        let mut assembled: Vec<u8> = Vec::with_capacity(total_usize);
        for (i, (packed_handle, len)) in handles.iter().zip(lens.iter()).enumerate() {
            let core_handle = TvmCoreHandle::unpack(*packed_handle);
            if core_handle.is_null() {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session::load-by-handles: handles[{i}] unpacks to \
                     Handle::NULL (region_id=0 generation=0 offset=0). Every \
                     element must be a handle produced by a live tvm-wasm \
                     allocation."
                ))));
            }
            let len_u32: u32 = match u32::try_from(*len) {
                Ok(v) => v,
                Err(_) => {
                    return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                        "session::load-by-handles: lens[{i}]={len} exceeds u32::MAX \
                         ({}) — each individual region caps at u32 (BytesHost::read \
                         takes u32). Callers must chunk file bytes so no single \
                         region exceeds the ceiling.",
                        u32::MAX
                    ))));
                }
            };
            let wit_handle = TvmWitHandle {
                region_id: core_handle.region_id,
                generation: core_handle.generation,
                offset: core_handle.offset,
            };
            let mut host = tvm_host.clone();
            let chunk = match TvmBytesHost::read(&mut host, wit_handle, len_u32) {
                Ok(v) => v,
                Err(e) => {
                    return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                        "session::load-by-handles: reading handles[{i}]={core_handle:?} \
                         ({len_u32} bytes) from tvm-wasm region failed: {e:?}"
                    ))));
                }
            };
            if chunk.len() as u64 != *len {
                return Ok(Err(runtime::RuntimeError::InternalError(format!(
                    "session::load-by-handles: BytesHost::read returned {} bytes \
                     for handles[{i}] but caller declared lens[{i}]={len} — \
                     Tiered VM read contract broken",
                    chunk.len()
                ))));
            }
            assembled.extend_from_slice(&chunk);
        }

        debug_assert_eq!(
            assembled.len(),
            total_usize,
            "post-composition assembled len must equal pre-computed total"
        );

        // From here down is the same shape as `load` / `load_by_handle`
        // — spool the assembled bytes to a tempfile and hand the path
        // to `Module::load`.
        let mut tmp = match NamedTempFile::new() {
            Ok(f) => f,
            Err(e) => {
                return Ok(Err(runtime::RuntimeError::InternalError(format!(
                    "session::load-by-handles: tempfile creation for .pte spool: {e}"
                ))));
            }
        };
        if let Err(e) = tmp.write_all(&assembled) {
            return Ok(Err(runtime::RuntimeError::InvalidModel(format!(
                "session::load-by-handles: writing assembled .pte bytes ({} bytes \
                 from {} regions) to spool file: {e}",
                assembled.len(),
                handles.len()
            ))));
        }
        if let Err(e) = tmp.as_file_mut().sync_all() {
            return Ok(Err(runtime::RuntimeError::InternalError(format!(
                "session::load-by-handles: syncing .pte spool file: {e}"
            ))));
        }
        let path: PathBuf = tmp.path().to_path_buf();

        let backend_opts = match build_backend_options(delegate) {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };

        let mut module = Module::new(&path);
        let load_result = module.load(
            Some(ProgramVerification::InternalConsistency),
            backend_opts.as_ref(),
        );
        if let Err(e) = load_result {
            return Ok(Err(map_et_error(
                e,
                "Module::load (from tvm-wasm composed handles)",
            )));
        }

        // Same rationale as `load_by_handle` — Tiered-VM path does
        // not participate in the v0.3 SessionCache. See the note
        // in that verb's body.
        let session = ExecutorchSession {
            module: Some(module),
            _backing_file: Some(tmp),
            cached_owner: None,
            requested_delegate: delegate,
        };
        let res = self.table.push(session)?;
        Ok(Ok(res))
    }

    fn method_names(
        &mut self,
        self_: Resource<ExecutorchSession>,
    ) -> wasmtime::Result<Vec<String>> {
        let entry = self.table.get_mut(&self_)?;
        let Some(m) = entry.module.as_mut() else {
            return Ok(Vec::new());
        };
        match m.method_names() {
            Ok(set) => {
                let mut v: Vec<String> = set.into_iter().collect();
                // `HashSet` iteration is nondeterministic — sort
                // for stable output. Matches the deterministic
                // shape callers get from ORT (`session.outputs` is
                // a Vec) and TVM.
                v.sort();
                Ok(v)
            }
            // If method_names errors on a loaded program, return
            // an empty list rather than trapping — matches
            // "getter fns can't fail on WIT" ergonomics.
            Err(_) => Ok(Vec::new()),
        }
    }

    fn input_names(
        &mut self,
        self_: Resource<ExecutorchSession>,
        method: String,
    ) -> wasmtime::Result<Result<Vec<String>, runtime::RuntimeError>> {
        let entry = self.table.get_mut(&self_)?;
        let Some(m) = entry.module.as_mut() else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session module missing — invariant broken".to_string(),
            )));
        };
        match m.method_meta(&method) {
            Ok(meta) => Ok(Ok(synth_input_names(meta.num_inputs()))),
            Err(e) => Ok(Err(map_et_error(
                e,
                &format!("method_meta({method})"),
            ))),
        }
    }

    fn output_names(
        &mut self,
        self_: Resource<ExecutorchSession>,
        method: String,
    ) -> wasmtime::Result<Result<Vec<String>, runtime::RuntimeError>> {
        let entry = self.table.get_mut(&self_)?;
        let Some(m) = entry.module.as_mut() else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session module missing — invariant broken".to_string(),
            )));
        };
        match m.method_meta(&method) {
            Ok(meta) => Ok(Ok(synth_output_names(meta.num_outputs()))),
            Err(e) => Ok(Err(map_et_error(
                e,
                &format!("method_meta({method})"),
            ))),
        }
    }

    /// `[method]session.input-schemas(method) -> result<list<tensor-schema>, ...>`
    /// — slice-1a stub matching the ORT / OpenVINO / LiteRT
    /// landings.  Validates the method name against
    /// `Module::method_meta` (so an unknown method still surfaces
    /// as `invalid-input`, not a silent empty list) then returns
    /// `Ok([])`.  Slice-1b wires the real extraction via
    /// `MethodMeta::input_tensor_meta(i).sizes()` +
    /// `.scalar_type()`; decoupled so the WIT surface is available
    /// to guest bindgen without waiting on the executorch-C API
    /// walkthrough.
    fn input_schemas(
        &mut self,
        self_: Resource<ExecutorchSession>,
        method: String,
    ) -> wasmtime::Result<Result<Vec<runtime::TensorSchema>, runtime::RuntimeError>> {
        let entry = self.table.get_mut(&self_)?;
        let Some(m) = entry.module.as_mut() else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session module missing — invariant broken".to_string(),
            )));
        };
        match m.method_meta(&method) {
            Ok(_) => Ok(Ok(Vec::new())),
            Err(e) => Ok(Err(map_et_error(
                e,
                &format!("method_meta({method})"),
            ))),
        }
    }

    /// `[method]session.output-schemas(method) -> result<list<tensor-schema>, ...>`
    /// — stub sibling of `input-schemas`.
    fn output_schemas(
        &mut self,
        self_: Resource<ExecutorchSession>,
        method: String,
    ) -> wasmtime::Result<Result<Vec<runtime::TensorSchema>, runtime::RuntimeError>> {
        let entry = self.table.get_mut(&self_)?;
        let Some(m) = entry.module.as_mut() else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session module missing — invariant broken".to_string(),
            )));
        };
        match m.method_meta(&method) {
            Ok(_) => Ok(Ok(Vec::new())),
            Err(e) => Ok(Err(map_et_error(
                e,
                &format!("method_meta({method})"),
            ))),
        }
    }

    fn run(
        &mut self,
        self_: Resource<ExecutorchSession>,
        method: String,
        inputs: Vec<runtime::NamedTensor>,
    ) -> wasmtime::Result<Result<Vec<runtime::NamedTensor>, runtime::RuntimeError>> {
        // Take the Module out mutably; put it back before we
        // return. Same idiom as the ORT / TVM siblings.
        let entry = self.table.get_mut(&self_)?;
        let Some(mut module) = entry.module.take() else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session module missing — invariant broken".to_string(),
            )));
        };

        // Discover the input count so we can size the positional
        // array and validate the caller's names.
        let num_inputs = match module.method_meta(&method) {
            Ok(meta) => meta.num_inputs(),
            Err(e) => {
                self.table.get_mut(&self_)?.module = Some(module);
                return Ok(Err(map_et_error(
                    e,
                    &format!("method_meta({method})"),
                )));
            }
        };

        // Slot table: index → TypedTensorPtr. Kept in a Vec so we
        // can build EValues borrowing from them in a second pass.
        let mut slots: Vec<Option<TypedTensorPtr>> = (0..num_inputs).map(|_| None).collect();

        for nt in inputs {
            let idx = match resolve_input_index(&nt.name, num_inputs) {
                Some(i) => i,
                None => {
                    self.table.get_mut(&self_)?.module = Some(module);
                    return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                        "input name '{}' is not of the expected form \
                         'input_N' (0 ≤ N < {num_inputs}) — see \
                         executorch-runtime-native README for the \
                         name-synthesis convention",
                        nt.name
                    ))));
                }
            };
            if slots[idx].is_some() {
                self.table.get_mut(&self_)?.module = Some(module);
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "input '{}' supplied twice",
                    nt.name
                ))));
            }
            let converted = wit_to_tensor_ptr(idx, nt.value);
            match converted {
                Ok(pair) => slots[idx] = Some(pair),
                Err(e) => {
                    self.table.get_mut(&self_)?.module = Some(module);
                    return Ok(Err(e));
                }
            }
        }

        // Check no gaps.
        for (i, slot) in slots.iter().enumerate() {
            if slot.is_none() {
                self.table.get_mut(&self_)?.module = Some(module);
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "missing input at index {i} (expected name 'input_{i}')"
                ))));
            }
        }

        // Materialise the &[EValue] execute wants — one EValue per
        // TypedTensorPtr, borrowing from it. Both Vecs stay in
        // scope for the execute call; no unsafe lifetime
        // gymnastics required.
        //
        // Nested scope: the block owns `tptrs`, `evalues`, and
        // the `outputs` Vec (which borrows `module`). Converting
        // outputs into owned WIT tensors inside the block means
        // `outputs` / `evalues` / `tptrs` are all dropped at the
        // block's closing brace — freeing `module` for us to
        // move it back into the session below.
        let converted: Result<Vec<runtime::NamedTensor>, runtime::RuntimeError> = {
            let tptrs: Vec<TypedTensorPtr> =
                slots.into_iter().map(|s| s.unwrap()).collect();
            let evalues: Vec<EValue<'_>> =
                tptrs.iter().map(tensor_ptr_to_evalue).collect();

            match module.execute(&method, &evalues) {
                Ok(outputs) => {
                    let names = synth_output_names(outputs.len());
                    let mut result: Vec<runtime::NamedTensor> =
                        Vec::with_capacity(outputs.len());
                    let mut convert_err: Option<runtime::RuntimeError> = None;
                    for (i, (name, ev)) in names.iter().zip(outputs.iter()).enumerate() {
                        match evalue_to_wit(i, ev) {
                            Ok(t) => result.push(runtime::NamedTensor {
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
            // `outputs`, `evalues`, `tptrs` dropped here.
        };

        // Now safe to put the module back.
        self.table.get_mut(&self_)?.module = Some(module);
        Ok(converted)
    }

    fn drop(&mut self, rep: Resource<ExecutorchSession>) -> wasmtime::Result<()> {
        // v0.3 graph-handle retention: if the session's module was
        // borrowed from a `SessionCache` entry, put it back before
        // dropping the session so the next `session::load` for the
        // same content-hash reuses it (skips ~30-40 ms of parse +
        // backend register). Uncached sessions (`cached_owner ==
        // None`) drop the module normally — `Module::drop` frees
        // the C++ Program + Method allocations.
        let mut session = self.table.delete(rep)?;
        if let (Some(module), Some(entry)) =
            (session.module.take(), session.cached_owner.as_ref())
        {
            crate::session_cache::SessionCache::put_back(entry, module);
        }
        // `session` (now with `module: None` on the cached path)
        // drops here — its `_backing_file` (`None` on cached path,
        // `Some(NamedTempFile)` on uncached path) is freed.
        Ok(())
    }
}
