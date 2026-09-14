//! wasmcm:host/component-runtime — high-level CM host implementation.
//!
//! Drives runtime-guest.wasm (from wasmcm-host-rust layer-1) to provide
//! Component Model semantics behind a WIT-shaped host contract that
//! wasm adapters (adapter-wasm-cm) import via wac plug composition.
//!
//! State model: one shared HostedLinker (from wasmcm-host-rust) per
//! `add_component_runtime_to_linker` call. All Component/Instance
//! resources hold `u32` handles into that HostedLinker's cached
//! runtime-guest instance. Runtime-guest lifetime = HostedLinker
//! lifetime = wasmtime::Linker lifetime.

use std::sync::{Arc, Mutex};

use crate::cm_hosted_linker::{CallbackRegistry, CmHostedLinker, ProviderCallback};
use wasmtime::Error;

use crate::bindings::wasmcm::host::core_engine as ce;

/// Return the top-level (outer-component) declared import names of a
/// wasm component's raw bytes, in wire order.
///
/// # Purpose
///
/// Callers of [`RuntimeGuest::instantiate_component_with_imports`]
/// and [`RuntimeGuest::instantiate_component_with_grants_and_imports`]
/// must supply an imports-map whose keys form a SUBSET of the
/// component's declared imports — the wasmcm runtime rejects any
/// caller-supplied name that the component doesn't declare (a
/// deliberate silent-typo guard). This helper lets a caller
/// conditionally wire an optional host provider (e.g. wasmos
/// ADR-0026 §F.6e's `wasmcm:host/grants-introspect@0.1.0`) only
/// when the component actually asks for it.
///
/// # Scope
///
/// Returns only the OUTER component's imports. Nested-component
/// imports (materialised inside `Payload::ComponentSection`) are not
/// enumerated: the wasmcm runtime's silent-typo guard fires against
/// the outer component's declared imports table, so the outer
/// namespace is what callers need to consult.
///
/// # Errors
///
/// Returns a wasmtime error if `bytes` are not a well-formed wasm
/// binary that wasmparser can walk.
pub fn component_top_level_import_names(bytes: &[u8]) -> wasmtime::Result<Vec<String>> {
    use wasmparser::{Parser, Payload};
    let mut out = Vec::new();
    // Track nested-component descent — every `ComponentSection { .. }`
    // opens a nested component whose imports we skip; the matching
    // `End` closes it. Depth 0 is the outer component.
    let mut depth: u32 = 0;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload =
            payload.map_err(|e| msg(format!("component_top_level_import_names: parse: {e}")))?;
        match payload {
            Payload::ComponentSection { .. } | Payload::ModuleSection { .. } => {
                depth = depth.saturating_add(1);
            }
            Payload::End(_) if depth > 0 => {
                depth = depth.saturating_sub(1);
            }
            Payload::ComponentImportSection(reader) if depth == 0 => {
                for imp in reader {
                    let imp = imp.map_err(|e| {
                        msg(format!("component_top_level_import_names: import row: {e}"))
                    })?;
                    out.push(imp.name.name.to_string());
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Runtime-guest-side handle wrapper for a compiled Component.
pub struct ComponentRes {
    /// Runtime-guest's opaque u32 handle for the compiled component.
    pub component_handle: u32,
}

/// Runtime-guest-side handle wrapper for a live Instance.
pub struct InstanceRes {
    /// Component handle the instance was derived from.
    #[allow(dead_code)]
    pub component_handle: u32,
    /// Runtime-guest's opaque u32 handle for the instance.
    pub instance_handle: u32,
}

/// Shared runtime-guest holder. One instance owned by
/// `add_component_runtime_to_linker`'s closure; cloned into every
/// view construction.
#[derive(Clone)]
/// Host-side wrapper around a `wasmcm-runtime-guest` wasm instance.
/// Wraps a [`CmHostedLinker`] (which itself wraps
/// [`HostedLinker`]) — the CmHostedLinker's shadowing bindings for
/// `wasmcm_host_call_v2` are what enable real host-provider
/// dispatch on the Rust lane.
pub struct RuntimeGuest {
    hosted: Arc<Mutex<CmHostedLinker>>,
}

fn msg(m: impl Into<String>) -> Error {
    Error::msg(m.into())
}

/// ADR-0026 (wasmos) §Rollout F.6d — decode the v1 grants frame the
/// runtime-guest's [`crate::component_runtime::RuntimeGuest::read_grants`]
/// pipes back. Wire layout mirrors [`crate::encode_translated_caps_frame`].
fn decode_grants_frame_bytes(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() < 4 {
        return Err("grants frame too short for count header".into());
    }
    let count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let mut out = Vec::with_capacity(count as usize);
    let mut off: usize = 4;
    for _ in 0..count {
        if off + 4 > bytes.len() {
            return Err("grants frame truncated at name length".into());
        }
        let name_len =
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                as usize;
        off += 4;
        if off + name_len > bytes.len() {
            return Err("grants frame truncated at name bytes".into());
        }
        let name = std::str::from_utf8(&bytes[off..off + name_len])
            .map_err(|_| "grants frame name is not valid utf-8".to_string())?
            .to_string();
        off += name_len;
        if off + 4 > bytes.len() {
            return Err("grants frame truncated at body length".into());
        }
        let body_len =
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                as usize;
        off += 4;
        if off + body_len > bytes.len() {
            return Err("grants frame truncated at body bytes".into());
        }
        let body = bytes[off..off + body_len].to_vec();
        off += body_len;
        out.push((name, body));
    }
    Ok(out)
}

impl RuntimeGuest {
    /// Build a fresh runtime-guest instance from bytes.
    ///
    /// # Errors
    /// Returns any wasmtime error surfaced during setup or
    /// instantiation of runtime-guest.
    pub fn new(runtime_guest_bytes: &[u8]) -> wasmtime::Result<Self> {
        let mut hl = CmHostedLinker::new()?;
        hl.instantiate_runtime_guest(runtime_guest_bytes)?;
        Ok(Self {
            hosted: Arc::new(Mutex::new(hl)),
        })
    }

    /// ADR-0026 §F.6e step 2 (2026-08-12) — register a host-side
    /// callback for a `(provider_handle, func_idx)` pair. When the
    /// hosted workload invokes an import routed to
    /// `provider_handle`'s WIT interface at function index
    /// `func_idx`, the runtime-guest's `wasmcm_host_call_v2` extern
    /// dispatches through [`CmHostedLinker`]'s shadowing binding
    /// into the registered closure.
    ///
    /// `callback` takes the args-frame bytes (verbatim from guest
    /// memory) and returns either the result-frame bytes or an
    /// error-diagnostic string. The dispatcher handles all guest-
    /// memory I/O + `wasmcm_alloc` for the result buffer; the
    /// closure sees pure bytes.
    ///
    /// Callers typically register callbacks immediately after
    /// [`Self::register_host_provider`] (F.6e step 1) — the pair
    /// of calls establishes both the runtime-guest-side name/slots
    /// mapping AND the host-side dispatch closure. Registering a
    /// callback for an unknown `(provider_handle, func_idx)` is
    /// legal but useless — the runtime-guest's provider table has
    /// no entry pointing at it, so it will never be invoked.
    ///
    /// # Errors
    /// Returns an error only if the host lock is poisoned
    /// (should not happen under normal use).
    pub fn register_provider_callback(
        &self,
        provider_handle: u32,
        func_idx: u32,
        callback: ProviderCallback,
    ) -> wasmtime::Result<()> {
        let hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        hl.callbacks.register(provider_handle, func_idx, callback);
        Ok(())
    }

    /// ADR-0026 §F.6e step 2 (2026-08-12) — reach through to the
    /// shared [`CallbackRegistry`] on the underlying
    /// [`CmHostedLinker`]. Useful for tests that want to observe
    /// the registration without invoking a workload.
    #[doc(hidden)]
    #[must_use]
    pub fn __callbacks(&self) -> CallbackRegistry {
        self.hosted.lock().expect("hosted lock").callbacks.clone()
    }

    /// Call `wasmcm_parse_v2(bytes) -> component_handle`.
    ///
    /// # Errors
    /// Returns any wasmtime error surfaced during runtime-guest
    /// invocation.
    pub fn parse_component(&self, bytes: &[u8]) -> wasmtime::Result<u32> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let parse =
            inst.get_typed_func::<(u32, u32, u32), u32>(&mut hl.store, "wasmcm_parse_v2")?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        let bytes_len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;
        let bytes_ptr = alloc.call(&mut hl.store, (bytes_len, 1))?;
        memory.write(&mut hl.store, bytes_ptr as usize, bytes)?;
        let handle = parse.call(&mut hl.store, (bytes_ptr, bytes_len, err_ptr))?;
        let _ = free.call(&mut hl.store, (bytes_ptr, bytes_len));
        if handle == 0 {
            let mut tag_buf = [0u8; 4];
            memory.read(&hl.store, err_ptr as usize, &mut tag_buf)?;
            let _ = free.call(&mut hl.store, (err_ptr, 16));
            return Err(msg(format!(
                "wasmcm_parse_v2 failed with err_tag={}",
                u32::from_le_bytes(tag_buf)
            )));
        }
        let _ = free.call(&mut hl.store, (err_ptr, 16));
        Ok(handle)
    }

    /// Call `wasmcm_instantiate_v2(component_handle) -> instance_handle`.
    ///
    /// # Errors
    /// Returns any wasmtime error surfaced during runtime-guest
    /// invocation.
    pub fn instantiate_component(&self, component_handle: u32) -> wasmtime::Result<u32> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let inst_fn =
            inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_instantiate_v2")?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;
        let handle = inst_fn.call(&mut hl.store, (component_handle, err_ptr))?;
        if handle == 0 {
            let mut tag_buf = [0u8; 4];
            memory.read(&hl.store, err_ptr as usize, &mut tag_buf)?;
            let _ = free.call(&mut hl.store, (err_ptr, 16));
            return Err(msg(format!(
                "wasmcm_instantiate_v2 failed with err_tag={}",
                u32::from_le_bytes(tag_buf)
            )));
        }
        let _ = free.call(&mut hl.store, (err_ptr, 16));
        Ok(handle)
    }

    /// Call `wasmcm_instantiate_with_imports_v2(component_handle, imports_ptr, imports_len)`.
    /// Passes the pre-encoded imports frame verbatim; empty frame = zero imports
    /// (permitted by the runtime-guest's `decode_imports_frame`). Unlike v1's
    /// `instantiate_component`, this path exercises the runtime code branch a
    /// component with async-lift / stream / resource opts flows through — the
    /// browser fork's spike calls this variant.
    ///
    /// # Errors
    /// Returns any wasmtime error surfaced during runtime-guest
    /// invocation, or a synthesized error if the runtime-guest sets
    /// a non-zero err_tag.
    pub fn instantiate_component_with_imports(
        &self,
        component_handle: u32,
        imports_frame: &[u8],
    ) -> wasmtime::Result<u32> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let inst_fn = inst.get_typed_func::<(u32, u32, u32, u32), u32>(
            &mut hl.store,
            "wasmcm_instantiate_with_imports_v2",
        )?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        let (imports_ptr, imports_len) = if imports_frame.is_empty() {
            (0u32, 0u32)
        } else {
            let len = u32::try_from(imports_frame.len()).unwrap_or(u32::MAX);
            let ptr = alloc.call(&mut hl.store, (len, 4))?;
            memory.write(&mut hl.store, ptr as usize, imports_frame)?;
            (ptr, len)
        };

        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;
        let handle = inst_fn.call(
            &mut hl.store,
            (component_handle, imports_ptr, imports_len, err_ptr),
        )?;

        if imports_len != 0 {
            let _ = free.call(&mut hl.store, (imports_ptr, imports_len));
        }
        if handle == 0 {
            // Read the full 16-byte err struct so diagnostic uplifts
            // in the runtime-guest are actually visible: tag (u32),
            // payload_len (u32), payload_ptr (u32), trap_subtag (u32).
            let mut err_buf = [0u8; 16];
            memory.read(&hl.store, err_ptr as usize, &mut err_buf)?;
            let tag = u32::from_le_bytes(err_buf[0..4].try_into().unwrap());
            let payload_len = u32::from_le_bytes(err_buf[4..8].try_into().unwrap());
            let payload_ptr = u32::from_le_bytes(err_buf[8..12].try_into().unwrap());
            let trap_subtag = u32::from_le_bytes(err_buf[12..16].try_into().unwrap());
            let payload = if payload_len > 0 && payload_ptr > 0 {
                let mut buf = vec![0u8; payload_len as usize];
                memory.read(&hl.store, payload_ptr as usize, &mut buf).ok();
                let _ = free.call(&mut hl.store, (payload_ptr, payload_len));
                String::from_utf8_lossy(&buf).into_owned()
            } else {
                String::new()
            };
            let _ = free.call(&mut hl.store, (err_ptr, 16));
            return Err(msg(format!(
                "wasmcm_instantiate_with_imports_v2 failed: tag={tag} \
                 trap_subtag={trap_subtag} msg={payload:?}"
            )));
        }
        let _ = free.call(&mut hl.store, (err_ptr, 16));
        Ok(handle)
    }

    /// ADR-0026 (wasmos) §Rollout F.6a — call
    /// `wasmcm_instantiate_with_grants_v1(component_handle, grants_ptr,
    /// grants_len)` on the runtime-guest. Passes the pre-encoded
    /// grants frame verbatim (v1 layout, matching
    /// [`crate::encode_translated_caps_frame`]). Empty frame yields
    /// an instance with an empty grants table (still distinguishable
    /// from a pre-F.6a instantiate whose grants slot lands as
    /// `None`).
    ///
    /// # Errors
    /// Returns any wasmtime error surfaced during runtime-guest
    /// invocation, or a synthesized error if the runtime-guest sets
    /// a non-zero err_tag (invalid handle, malformed grants frame).
    pub fn instantiate_component_with_grants(
        &self,
        component_handle: u32,
        grants_frame: &[u8],
    ) -> wasmtime::Result<u32> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let inst_fn = inst.get_typed_func::<(u32, u32, u32, u32), u32>(
            &mut hl.store,
            "wasmcm_instantiate_with_grants_v1",
        )?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        let (grants_ptr, grants_len) = if grants_frame.is_empty() {
            (0u32, 0u32)
        } else {
            let len = u32::try_from(grants_frame.len()).unwrap_or(u32::MAX);
            let ptr = alloc.call(&mut hl.store, (len, 4))?;
            memory.write(&mut hl.store, ptr as usize, grants_frame)?;
            (ptr, len)
        };

        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;
        let handle = inst_fn.call(
            &mut hl.store,
            (component_handle, grants_ptr, grants_len, err_ptr),
        )?;

        if grants_len != 0 {
            let _ = free.call(&mut hl.store, (grants_ptr, grants_len));
        }
        if handle == 0 {
            let mut err_buf = [0u8; 16];
            memory.read(&hl.store, err_ptr as usize, &mut err_buf)?;
            let tag = u32::from_le_bytes(err_buf[0..4].try_into().unwrap());
            let payload_len = u32::from_le_bytes(err_buf[4..8].try_into().unwrap());
            let payload_ptr = u32::from_le_bytes(err_buf[8..12].try_into().unwrap());
            let trap_subtag = u32::from_le_bytes(err_buf[12..16].try_into().unwrap());
            let payload = if payload_len > 0 && payload_ptr > 0 {
                let mut buf = vec![0u8; payload_len as usize];
                memory.read(&hl.store, payload_ptr as usize, &mut buf).ok();
                let _ = free.call(&mut hl.store, (payload_ptr, payload_len));
                String::from_utf8_lossy(&buf).into_owned()
            } else {
                String::new()
            };
            let _ = free.call(&mut hl.store, (err_ptr, 16));
            return Err(msg(format!(
                "wasmcm_instantiate_with_grants_v1 failed: tag={tag} \
                 trap_subtag={trap_subtag} msg={payload:?}"
            )));
        }
        let _ = free.call(&mut hl.store, (err_ptr, 16));
        Ok(handle)
    }

    /// ADR-0026 (wasmos) §Rollout F.6e — register a host-implemented
    /// WIT interface with the runtime-guest. Returns an opaque
    /// [`HostProviderHandle`] the caller passes to
    /// [`Self::instantiate_component_with_imports`] (or a `_v2`
    /// sibling) inside the imports frame's `provider_handle` slot
    /// to route a workload's WIT-interface import to this provider.
    ///
    /// `interface_name` MUST match the WIT import shape (e.g.
    /// `"wasmos:host/grants-introspect@0.1.0"`). `num_funcs` is the
    /// count of function slots the provider's dispatcher accepts —
    /// each imported function in the interface corresponds to one
    /// slot indexed by wire order.
    ///
    /// Callers that need memory-mode / retptr marshalling (any
    /// `string` / `list<T>` / aggregate in the interface's function
    /// signatures) MUST also call
    /// [`Self::attach_host_provider_memory`] with a
    /// [`wasmcm_host_api::MemoryHandle`] +
    /// [`wasmcm_host_api::FuncHandle`] (the target workload's memory
    /// + `cabi_realloc`) before the workload actually invokes any
    /// such function.
    ///
    /// # Errors
    /// Wasmtime error surfaced during the runtime-guest export call;
    /// `HOST_ERR_INVALID` when the interface name is not valid
    /// UTF-8 (should not happen for a Rust `&str`).
    pub fn register_host_provider(
        &self,
        interface_name: &str,
        num_funcs: u32,
    ) -> wasmtime::Result<u32> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let register = inst.get_typed_func::<(u32, u32, u32, u32), u32>(
            &mut hl.store,
            "wasmcm_register_host_provider",
        )?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        // Copy the name into runtime-guest memory.
        let name_bytes = interface_name.as_bytes();
        let name_len = u32::try_from(name_bytes.len()).unwrap_or(u32::MAX);
        let name_ptr = alloc.call(&mut hl.store, (name_len, 1))?;
        memory.write(&mut hl.store, name_ptr as usize, name_bytes)?;
        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;

        let handle = register.call(&mut hl.store, (name_ptr, name_len, num_funcs, err_ptr))?;

        let _ = free.call(&mut hl.store, (name_ptr, name_len));
        if handle == 0 {
            let mut tag_buf = [0u8; 4];
            memory.read(&hl.store, err_ptr as usize, &mut tag_buf)?;
            let _ = free.call(&mut hl.store, (err_ptr, 16));
            return Err(msg(format!(
                "wasmcm_register_host_provider failed with err_tag={}",
                u32::from_le_bytes(tag_buf)
            )));
        }
        let _ = free.call(&mut hl.store, (err_ptr, 16));
        Ok(handle)
    }

    /// ADR-0026 (wasmos) §Rollout F.6e — attach a memory-mode context
    /// to a previously registered host provider so its dispatcher can
    /// marshal `string` / `list<T>` / aggregate params + results
    /// through the target workload's memory + `cabi_realloc`.
    ///
    /// `memory_handle` and `realloc_handle` are the workload's own
    /// wasmtime handles (as `u64`) — the caller obtains them by
    /// resolving `"memory"` and `"cabi_realloc"` on the target's
    /// linked instance table and encoding via
    /// [`wasmcm_host_api::MemoryHandle::to_raw`] /
    /// [`wasmcm_host_api::FuncHandle::to_raw`]. `string_encoding_tag`
    /// is `0`=utf8, `1`=utf16, `2`=latin1+utf16.
    ///
    /// Additive: providers that only carry scalar-flat funcs don't
    /// need this — leave them without a memory context and the
    /// scalar-only trampoline path applies.
    ///
    /// # Errors
    /// Wasmtime error surfaced during the runtime-guest export call;
    /// synthesized error if `provider_handle` is stale or
    /// `string_encoding_tag` is out of range.
    pub fn attach_host_provider_memory(
        &self,
        provider_handle: u32,
        memory_handle: u64,
        realloc_handle: u64,
        string_encoding_tag: u32,
    ) -> wasmtime::Result<()> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let attach = inst.get_typed_func::<(u32, u64, u64, u32, u32), u32>(
            &mut hl.store,
            "wasmcm_host_provider_attach_memory",
        )?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;
        let ok = attach.call(
            &mut hl.store,
            (
                provider_handle,
                memory_handle,
                realloc_handle,
                string_encoding_tag,
                err_ptr,
            ),
        )?;
        if ok == 0 {
            let mut tag_buf = [0u8; 4];
            memory.read(&hl.store, err_ptr as usize, &mut tag_buf)?;
            let _ = free.call(&mut hl.store, (err_ptr, 16));
            return Err(msg(format!(
                "wasmcm_host_provider_attach_memory failed with err_tag={}",
                u32::from_le_bytes(tag_buf)
            )));
        }
        let _ = free.call(&mut hl.store, (err_ptr, 16));
        Ok(())
    }

    /// ADR-0026 (wasmos) §F.6e step 4a (2026-08-12) — resolve a
    /// core-export memory handle on a runtime-guest-registered
    /// instance by name (typically `"memory"`).
    ///
    /// Wraps the runtime-guest `wasmcm_instance_get_memory_handle`
    /// C-ABI export: walks every core instance of the workload
    /// bound at `instance_handle`, returning the first
    /// [`wasmcm_host_api::MemoryHandle`] (as its raw `u64`) that
    /// matches `name`. The returned `u64` is the same wire shape
    /// [`Self::attach_host_provider_memory`] accepts — pass it
    /// verbatim.
    ///
    /// Enables an embedder to source a real workload memory
    /// handle to feed a memory-mode host provider, closing the gap
    /// between `attach_host_provider_memory` (already landed at
    /// F.6e step 1) and having actual handles to pass it.
    ///
    /// # Errors
    /// Wasmtime error surfaced during runtime-guest invocation;
    /// synthesized error carrying the err-struct diagnostic if
    /// the runtime-guest export returns `0` (unknown instance
    /// handle, name not utf-8, no matching core export, or an
    /// engine round-trip error).
    pub fn get_instance_memory_handle(
        &self,
        instance_handle: u32,
        name: &str,
    ) -> wasmtime::Result<u64> {
        self.get_instance_core_export_raw(
            instance_handle,
            name,
            "wasmcm_instance_get_memory_handle",
        )
    }

    /// ADR-0026 (wasmos) §F.6e step 4a (2026-08-12) — resolve a
    /// core-export func handle on a runtime-guest-registered
    /// instance by name (typically `"cabi_realloc"`).
    ///
    /// Twin of [`Self::get_instance_memory_handle`]; wraps the
    /// runtime-guest `wasmcm_instance_get_export_func_handle`
    /// C-ABI export. Returns the same `u64` wire shape
    /// [`Self::attach_host_provider_memory`] accepts.
    ///
    /// # Errors
    /// See [`Self::get_instance_memory_handle`].
    pub fn get_instance_export_func_handle(
        &self,
        instance_handle: u32,
        name: &str,
    ) -> wasmtime::Result<u64> {
        self.get_instance_core_export_raw(
            instance_handle,
            name,
            "wasmcm_instance_get_export_func_handle",
        )
    }

    /// Shared body for the two `get_instance_*_handle` wrappers —
    /// both externs speak the same 4-arg / u64-return / err-slot
    /// C-ABI shape.
    fn get_instance_core_export_raw(
        &self,
        instance_handle: u32,
        name: &str,
        export_name: &'static str,
    ) -> wasmtime::Result<u64> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let getter =
            inst.get_typed_func::<(u32, u32, u32, u32), u64>(&mut hl.store, export_name)?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        let name_bytes = name.as_bytes();
        let name_len = u32::try_from(name_bytes.len()).unwrap_or(u32::MAX);
        let name_ptr = alloc.call(&mut hl.store, (name_len, 1))?;
        memory.write(&mut hl.store, name_ptr as usize, name_bytes)?;
        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;

        let raw = getter.call(
            &mut hl.store,
            (instance_handle, name_ptr, name_len, err_ptr),
        )?;

        let _ = free.call(&mut hl.store, (name_ptr, name_len));
        if raw == 0 {
            let mut err_buf = [0u8; 16];
            memory.read(&hl.store, err_ptr as usize, &mut err_buf)?;
            let tag = u32::from_le_bytes(err_buf[0..4].try_into().unwrap());
            let payload_len = u32::from_le_bytes(err_buf[4..8].try_into().unwrap());
            let payload_ptr = u32::from_le_bytes(err_buf[8..12].try_into().unwrap());
            let payload = if payload_len > 0 && payload_ptr > 0 {
                let mut buf = vec![0u8; payload_len as usize];
                memory.read(&hl.store, payload_ptr as usize, &mut buf).ok();
                let _ = free.call(&mut hl.store, (payload_ptr, payload_len));
                String::from_utf8_lossy(&buf).into_owned()
            } else {
                String::new()
            };
            let _ = free.call(&mut hl.store, (err_ptr, 16));
            return Err(msg(format!(
                "{export_name} failed: tag={tag} msg={payload:?}"
            )));
        }
        let _ = free.call(&mut hl.store, (err_ptr, 16));
        Ok(raw)
    }

    /// ADR-0026 (wasmos) §F.6e step 4 (2026-08-12) — build a
    /// runtime-guest-decoded imports frame from a list of
    /// `(interface_name, provider_handle)` pairs. Allocates each
    /// name buffer via runtime-guest `wasmcm_alloc` + writes the
    /// UTF-8 bytes, then packs the pointer-based row layout the
    /// runtime-guest's `decode_imports_frame` expects:
    ///
    /// ```text
    ///   [u32 count]
    ///   { [u32 name_ptr | u32 name_len | u32 provider_handle] } × count
    /// ```
    ///
    /// Returns the frame bytes. The caller passes them to
    /// [`Self::instantiate_component_with_grants_and_imports`] or
    /// [`Self::instantiate_component_with_imports`].
    ///
    /// # Lifetime of the name buffers
    ///
    /// Each name buffer sits in runtime-guest memory for the
    /// lifetime of the returned imports frame's row that references
    /// it. The runtime-guest's `decode_imports_frame` reads
    /// name-ptr + name-len at instantiate time only; once
    /// instantiate returns, the runtime-guest has consumed the
    /// names and the buffers are dead. This helper does NOT free
    /// them today — the leaked bytes are per-instantiate and small
    /// (interface names). If a caller instantiates many components
    /// in a loop this may want revisiting. Track as a follow-up
    /// when a real workload surfaces the churn.
    ///
    /// # Errors
    /// Wasmtime error surfaced during the `wasmcm_alloc` or
    /// memory-write path.
    pub fn build_imports_frame(&self, entries: &[(&str, u32)]) -> wasmtime::Result<Vec<u8>> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        // Frame layout: [u32 count] { [u32 ptr | u32 len | u32 handle] } × count
        let mut frame = Vec::with_capacity(4 + entries.len() * 12);
        let count = u32::try_from(entries.len()).unwrap_or(u32::MAX);
        frame.extend_from_slice(&count.to_le_bytes());
        for (name, handle) in entries {
            let name_bytes = name.as_bytes();
            let name_len = u32::try_from(name_bytes.len()).unwrap_or(u32::MAX);
            let name_ptr = alloc.call(&mut hl.store, (name_len, 1))?;
            memory.write(&mut hl.store, name_ptr as usize, name_bytes)?;
            frame.extend_from_slice(&name_ptr.to_le_bytes());
            frame.extend_from_slice(&name_len.to_le_bytes());
            frame.extend_from_slice(&handle.to_le_bytes());
        }
        Ok(frame)
    }

    /// ADR-0026 (wasmos) §F.6e step 4 (2026-08-12) — combined
    /// grants+imports instantiate. Wraps
    /// `wasmcm_instantiate_with_grants_and_imports_v1`. Union of
    /// [`Self::instantiate_component_with_grants`] (F.6a) and
    /// [`Self::instantiate_component_with_imports`] (Wall 2/F.4b).
    /// Enables the F.6e WasmCm-lane path where the workload's
    /// `wasmcm:host/grants-introspect@0.1.0` import routes
    /// through a host-provider (via `imports_frame`) while the
    /// runtime-guest side ALSO gets its `instance_grants` slot
    /// populated for F.6d readback.
    ///
    /// Either frame may be empty. All-empty degrades to
    /// [`Self::instantiate_component`].
    ///
    /// # Errors
    /// Wasmtime error surfaced during the runtime-guest export
    /// call; synthesized error carrying the err-struct diagnostic
    /// on non-zero err_tag (invalid handle, malformed frame,
    /// runtime instantiate failure).
    pub fn instantiate_component_with_grants_and_imports(
        &self,
        component_handle: u32,
        grants_frame: &[u8],
        imports_frame: &[u8],
    ) -> wasmtime::Result<u32> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let inst_fn = inst.get_typed_func::<(u32, u32, u32, u32, u32, u32), u32>(
            &mut hl.store,
            "wasmcm_instantiate_with_grants_and_imports_v1",
        )?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        let (grants_ptr, grants_len) = if grants_frame.is_empty() {
            (0u32, 0u32)
        } else {
            let len = u32::try_from(grants_frame.len()).unwrap_or(u32::MAX);
            let ptr = alloc.call(&mut hl.store, (len, 4))?;
            memory.write(&mut hl.store, ptr as usize, grants_frame)?;
            (ptr, len)
        };
        let (imports_ptr, imports_len) = if imports_frame.is_empty() {
            (0u32, 0u32)
        } else {
            let len = u32::try_from(imports_frame.len()).unwrap_or(u32::MAX);
            let ptr = alloc.call(&mut hl.store, (len, 4))?;
            memory.write(&mut hl.store, ptr as usize, imports_frame)?;
            (ptr, len)
        };

        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;
        let handle = inst_fn.call(
            &mut hl.store,
            (
                component_handle,
                grants_ptr,
                grants_len,
                imports_ptr,
                imports_len,
                err_ptr,
            ),
        )?;

        if grants_len != 0 {
            let _ = free.call(&mut hl.store, (grants_ptr, grants_len));
        }
        if imports_len != 0 {
            let _ = free.call(&mut hl.store, (imports_ptr, imports_len));
        }
        if handle == 0 {
            let mut err_buf = [0u8; 16];
            memory.read(&hl.store, err_ptr as usize, &mut err_buf)?;
            let tag = u32::from_le_bytes(err_buf[0..4].try_into().unwrap());
            let payload_len = u32::from_le_bytes(err_buf[4..8].try_into().unwrap());
            let payload_ptr = u32::from_le_bytes(err_buf[8..12].try_into().unwrap());
            let trap_subtag = u32::from_le_bytes(err_buf[12..16].try_into().unwrap());
            let payload = if payload_len > 0 && payload_ptr > 0 {
                let mut buf = vec![0u8; payload_len as usize];
                memory.read(&hl.store, payload_ptr as usize, &mut buf).ok();
                let _ = free.call(&mut hl.store, (payload_ptr, payload_len));
                String::from_utf8_lossy(&buf).into_owned()
            } else {
                String::new()
            };
            let _ = free.call(&mut hl.store, (err_ptr, 16));
            return Err(msg(format!(
                "wasmcm_instantiate_with_grants_and_imports_v1 failed: tag={tag} \
                 trap_subtag={trap_subtag} msg={payload:?}"
            )));
        }
        let _ = free.call(&mut hl.store, (err_ptr, 16));
        Ok(handle)
    }

    /// ADR-0026 (wasmos) §Rollout F.6d — read back the per-instance
    /// grants table F.6a's
    /// [`Self::instantiate_component_with_grants`] populated. Wire
    /// shape matches [`crate::encode_translated_caps_frame`] verbatim
    /// so the returned pairs can be decoded by any consumer that
    /// speaks the F.6a frame.
    ///
    /// Returns `Vec<(name, body)>` — the guest-facing shape callers
    /// typically want. Returns an empty vector when the instance
    /// was created via `instantiate_component_with_grants` with an
    /// empty grants frame; returns an error when the instance was
    /// created via a pre-F.6a path (`instantiate_component` /
    /// `instantiate_component_v2`) or the handle is stale.
    ///
    /// # Errors
    /// - Wasmtime errors surfacing from the runtime-guest export call.
    /// - `HOST_ERR_INVALID_HANDLE` — instance handle out of range,
    ///   or the instance was created without a grants frame attached.
    pub fn read_grants(&self, instance_handle: u32) -> wasmtime::Result<Vec<(String, Vec<u8>)>> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let read_fn =
            inst.get_typed_func::<(u32, u32, u32), u32>(&mut hl.store, "wasmcm_read_grants_v1")?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        // Allocate the two out-params (16-byte err struct + 4-byte
        // out_len). Free them at the end regardless of outcome.
        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;
        let out_len_ptr = alloc.call(&mut hl.store, (4, 4))?;

        let frame_ptr = read_fn.call(&mut hl.store, (instance_handle, out_len_ptr, err_ptr))?;

        if frame_ptr == 0 {
            // Read the err struct (tag / payload).
            let mut err_buf = [0u8; 16];
            memory.read(&hl.store, err_ptr as usize, &mut err_buf)?;
            let tag = u32::from_le_bytes(err_buf[0..4].try_into().unwrap());
            let payload_len = u32::from_le_bytes(err_buf[4..8].try_into().unwrap());
            let payload_ptr = u32::from_le_bytes(err_buf[8..12].try_into().unwrap());
            let payload = if payload_len > 0 && payload_ptr > 0 {
                let mut buf = vec![0u8; payload_len as usize];
                memory.read(&hl.store, payload_ptr as usize, &mut buf).ok();
                let _ = free.call(&mut hl.store, (payload_ptr, payload_len));
                String::from_utf8_lossy(&buf).into_owned()
            } else {
                String::new()
            };
            let _ = free.call(&mut hl.store, (err_ptr, 16));
            let _ = free.call(&mut hl.store, (out_len_ptr, 4));
            return Err(msg(format!(
                "wasmcm_read_grants_v1 failed: tag={tag} msg={payload:?}"
            )));
        }

        // Read the frame length + the frame bytes.
        let mut len_buf = [0u8; 4];
        memory.read(&hl.store, out_len_ptr as usize, &mut len_buf)?;
        let frame_len = u32::from_le_bytes(len_buf);
        let mut frame = vec![0u8; frame_len as usize];
        memory.read(&hl.store, frame_ptr as usize, &mut frame)?;
        let _ = free.call(&mut hl.store, (frame_ptr, frame_len));
        let _ = free.call(&mut hl.store, (err_ptr, 16));
        let _ = free.call(&mut hl.store, (out_len_ptr, 4));

        // Decode the frame — mirror of the wire layout produced by
        // the runtime-guest side.
        decode_grants_frame_bytes(&frame).map_err(msg)
    }

    /// Call `wasmcm_call_export_v2` with empty args, returning the raw
    /// result-frame bytes (or None if the export returned no results).
    ///
    /// Convenience wrapper around `call_export` that passes no arg-frame.
    ///
    /// # Errors
    /// Returns any wasmtime error surfaced during runtime-guest
    /// invocation, or a synthesized error if the runtime-guest sets
    /// a non-zero err_tag.
    pub fn call_export_empty(
        &self,
        instance_handle: u32,
        export_name: &str,
    ) -> wasmtime::Result<Option<Vec<u8>>> {
        self.call_export(instance_handle, export_name, &[])
    }

    /// General-purpose `wasmcm_call_export_v2` wrapper. Allocates + writes
    /// the pre-encoded `arg_frame` into runtime-guest memory (or passes
    /// `(0, 0)` for empty), invokes the export, reads back the result
    /// frame bytes (or `None` if empty), frees the runtime-guest buffers.
    ///
    /// The caller is responsible for encoding `arg_frame` in
    /// runtime-guest wire format (see `codec::encode_frame`); this
    /// method treats it as opaque bytes and just plumbs the ABI.
    ///
    /// # Errors
    /// Returns any wasmtime error surfaced during runtime-guest
    /// invocation, or a synthesized error if the runtime-guest sets
    /// a non-zero err_tag.
    pub fn call_export(
        &self,
        instance_handle: u32,
        export_name: &str,
        arg_frame: &[u8],
    ) -> wasmtime::Result<Option<Vec<u8>>> {
        let mut hl = self
            .hosted
            .lock()
            .map_err(|e| msg(format!("hosted lock poisoned: {e}")))?;
        let hl = &mut *hl;
        let inst = hl
            .store
            .data()
            .runtime_guest
            .ok_or_else(|| msg("runtime-guest not instantiated"))?;
        let alloc = inst.get_typed_func::<(u32, u32), u32>(&mut hl.store, "wasmcm_alloc")?;
        let call = inst.get_typed_func::<(u32, u32, u32, u32, u32, u32), u32>(
            &mut hl.store,
            "wasmcm_call_export_v2",
        )?;
        let free = inst.get_typed_func::<(u32, u32), ()>(&mut hl.store, "wasmcm_free")?;
        let memory = inst
            .get_memory(&mut hl.store, "memory")
            .ok_or_else(|| msg("runtime-guest exports no 'memory'"))?;

        let name_bytes = export_name.as_bytes();
        let name_len = u32::try_from(name_bytes.len()).unwrap_or(u32::MAX);
        let name_ptr = alloc.call(&mut hl.store, (name_len, 1))?;
        memory.write(&mut hl.store, name_ptr as usize, name_bytes)?;

        let (args_ptr, args_len) = if arg_frame.is_empty() {
            (0u32, 0u32)
        } else {
            let len = u32::try_from(arg_frame.len()).unwrap_or(u32::MAX);
            let ptr = alloc.call(&mut hl.store, (len, 4))?;
            memory.write(&mut hl.store, ptr as usize, arg_frame)?;
            (ptr, len)
        };

        let err_ptr = alloc.call(&mut hl.store, (16, 4))?;

        let result_ptr = call.call(
            &mut hl.store,
            (
                instance_handle,
                name_ptr,
                name_len,
                args_ptr,
                args_len,
                err_ptr,
            ),
        )?;

        let _ = free.call(&mut hl.store, (name_ptr, name_len));
        if args_len != 0 {
            let _ = free.call(&mut hl.store, (args_ptr, args_len));
        }

        // Read the full 16-byte err struct so diagnostic uplifts in
        // the runtime-guest surface here — was previously only reading
        // the 4-byte tag and discarding the message/subtag.
        let mut err_buf = [0u8; 16];
        memory.read(&hl.store, err_ptr as usize, &mut err_buf)?;
        let err_tag = u32::from_le_bytes(err_buf[0..4].try_into().unwrap());
        let payload_len = u32::from_le_bytes(err_buf[4..8].try_into().unwrap());
        let payload_ptr = u32::from_le_bytes(err_buf[8..12].try_into().unwrap());
        let trap_subtag = u32::from_le_bytes(err_buf[12..16].try_into().unwrap());
        let err_msg = if err_tag != 0 && payload_len > 0 && payload_ptr > 0 {
            let mut buf = vec![0u8; payload_len as usize];
            memory.read(&hl.store, payload_ptr as usize, &mut buf).ok();
            let _ = free.call(&mut hl.store, (payload_ptr, payload_len));
            Some(String::from_utf8_lossy(&buf).into_owned())
        } else {
            None
        };
        let _ = free.call(&mut hl.store, (err_ptr, 16));

        if result_ptr == 0 && err_tag != 0 {
            return Err(msg(format!(
                "wasmcm_call_export_v2 failed: tag={err_tag} \
                 trap_subtag={trap_subtag} msg={err_msg:?}"
            )));
        }
        if result_ptr == 0 {
            return Ok(None);
        }

        let mut header = [0u8; 4];
        memory.read(&hl.store, result_ptr as usize, &mut header)?;
        let total = u32::from_le_bytes(header);
        let mut buf = vec![0u8; total as usize];
        memory.read(&hl.store, result_ptr as usize, &mut buf)?;
        let _ = free.call(&mut hl.store, (result_ptr, total));
        Ok(Some(buf))
    }
}

/// Reuse the core-engine error taxonomy since component-runtime.error
/// is `use core-engine.{error}`.
pub fn compile_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Compile(e.to_string())
}

/// Wrap a display-able cause as [`ce::Error::Uninstantiable`].
pub fn uninstantiable_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Uninstantiable(e.to_string())
}

/// Wrap a display-able cause as [`ce::Error::Io`].
pub fn io_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Io(e.to_string())
}

/// Build an [`ce::Error::UnsupportedFeature`] carrying `msg`.
pub fn unsupported(msg: impl Into<String>) -> ce::Error {
    ce::Error::UnsupportedFeature(msg.into())
}
