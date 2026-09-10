//! `wasmos-runtime-wamr` — WAMR adapter for [`wasmos_runtime_api::Runtime`].
//!
//! Landing arc (per
//! `docs/design/runtime-abstraction/phase-6-11-wamr-adapter-recon.md`):
//!
//! * **Session 1 (this landing):** skeleton — [`WamrRuntime`] struct
//!   + [`Runtime`] trait impl where every capability-gated method
//!   returns [`RuntimeError::CapabilityUnavailable`]. The intersection
//!   capability set is declared honestly — only [`WASMOS_ASYNC`] is
//!   claimed (satisfied via `tokio::task::spawn_blocking` at the
//!   async trait boundary once the SDK is wired). Deliberately does
//!   NOT depend on `wamr-rust-sdk` so the workspace builds cleanly
//!   without a WAMR install path validated.
//! * **Session 2 (this landing, 2026-08-30):** wire `wamrx` — the
//!   safe published Rust bindings for the WAMR fast interpreter,
//!   from wasmi-labs — behind the `wamr-sdk` feature flag for
//!   `compile_module` + `instantiate_module` + core-Wasm export
//!   invocation. Feature-off retains Session-1 identical behaviour;
//!   feature-on declares `wasm:core-wasm` + `wasm:reference-types`
//!   + `wasm:bulk-memory` (the wamrx defaults) alongside
//!   `wasmos:async`. Executes via a dedicated OS worker thread
//!   because `wamrx` types are `!Send` — see `sdk.rs`.
//!
//! **Recon correction:** the Phase 6.11 recon named the WAMR
//! Rust crate as `wamr-rust-sdk` (a Bytecode Alliance GitHub
//! repo, not published to crates.io). The published,
//! crates.io-resolvable crate is `wamrx` from wasmi-labs, which
//! this adapter uses.
//! * **Session 3:** wire `CoreImports` via WAMR's host-import
//!   registration API. Guest calls to imported functions dispatch
//!   back to Rust-side `CoreImportFn::call` handlers via
//!   `spawn_blocking`.
//! * **Session 4:** shared memory via WAMR's wasm-threads
//!   shared-memory API. Declare [`WASMOS_SHARED_MEMORY`] as it lights
//!   up.
//! * **Sessions 5-6:** extend `wasmos-runtime-differential` to include
//!   the WAMR adapter alongside v48 + edge; polish + docs.
//!
//! ## Component Model + async posture
//!
//! WAMR is core-Wasm only + sync-only. This adapter follows ADR-0029
//! §13 capability negotiation:
//!
//! * Component-model methods (`compile_component`, `instantiate`,
//!   `create_shared_memory` when shared memory is not yet wired)
//!   return [`RuntimeError::CapabilityUnavailable`]. Consumers who
//!   need the CM guard on
//!   `runtime.metadata().capabilities().contains(&WASM_COMPONENT_MODEL)`
//!   at construction time.
//! * The async surface is satisfied by owning a dedicated OS worker
//!   thread that carries the wamrx state; async trait methods route
//!   through a `std::sync::mpsc` command channel and receive
//!   responses via `tokio::sync::oneshot`. This differs from the
//!   Phase 6.11 recon's original `spawn_blocking` proposal — the
//!   recon missed that `wamrx::Engine` / `Module` / `Instance` are
//!   `!Send` by design (Rc-enforced), so `spawn_blocking`'s Send
//!   closure bound rejects them. Same net effect (one thread hop
//!   per call) but honours wamrx's threading contract. See
//!   `sdk.rs` for the implementation.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::borrow::Cow;

use async_trait::async_trait;

#[cfg(feature = "wamr-sdk")]
use wasmos_runtime_api::capability::well_known::{
    WASM_BULK_MEMORY, WASM_REFERENCE_TYPES, WASM_THREADS,
};
use wasmos_runtime_api::capability::well_known::{
    WASM_COMPONENT_MODEL, WASMOS_ASYNC, WASMOS_SHARED_MEMORY,
};
use wasmos_runtime_api::error::CapabilityError;
use wasmos_runtime_api::{
    CapabilityId, CompileOptions, CompiledComponent, CompiledModule, ComponentSource,
    ExecutionContext, Instance, ModuleInstance, Runtime, RuntimeApiVersion, RuntimeCapabilities,
    RuntimeChannel, RuntimeError, RuntimeMetadata, RuntimeResult, SharedMemory,
    SharedMemoryDescriptor,
};

#[cfg(feature = "wamr-sdk")]
mod sdk;

/// The WAMR adapter's `Runtime` implementation.
///
/// **Session-1 skeleton.** Metadata is populated for diagnostics
/// (`implementation: "wamr"`, `channel: Dev`, capability set = the
/// intersection: only `wasmos:async`). Every capability-gated method
/// returns [`RuntimeError::CapabilityUnavailable`] naming the specific
/// capability that would need to light up for that method to succeed.
///
/// Consumers construct via [`WamrRuntime::new`]. Session 2+ will add
/// a `new_with_config` for WAMR-specific tuning (interpreter vs AOT,
/// heap sizes) once the SDK is wired.
#[derive(Debug)]
pub struct WamrRuntime {
    metadata: RuntimeMetadata,
    #[cfg(feature = "wamr-sdk")]
    worker: sdk::WorkerHandle,
}

impl WamrRuntime {
    /// Construct a WAMR adapter instance.
    ///
    /// With the default features (no `wamr-sdk`), returns a
    /// skeleton whose every capability-gated method returns
    /// [`RuntimeError::CapabilityUnavailable`]. With `wamr-sdk`
    /// enabled, spawns a dedicated worker thread that initialises
    /// the `wamrx::Engine`; if engine init fails, `new` panics
    /// (see [`Self::try_new`] for the fallible variant that the
    /// SDK path should prefer in production).
    ///
    /// The Session-2 landing keeps `new()` infallible for
    /// backward-compat with Session 1's tests; `try_new()`
    /// carries the fallible SDK-init path.
    pub fn new() -> Self {
        #[cfg(feature = "wamr-sdk")]
        {
            Self::try_new().expect("wamr engine init")
        }
        #[cfg(not(feature = "wamr-sdk"))]
        {
            Self::new_skeleton()
        }
    }

    /// Fallible construction — returns any WAMR-init error rather
    /// than panicking. Only meaningful when the `wamr-sdk` feature
    /// is on; the skeleton path is infallible.
    pub fn try_new() -> RuntimeResult<Self> {
        #[cfg(feature = "wamr-sdk")]
        {
            let worker = sdk::WorkerHandle::spawn()?;
            Ok(Self {
                metadata: Self::sdk_metadata(),
                worker,
            })
        }
        #[cfg(not(feature = "wamr-sdk"))]
        {
            Ok(Self::new_skeleton())
        }
    }

    /// Skeleton constructor — only compiled when `wamr-sdk` is
    /// off. Feature-on builds route through `try_new()` and never
    /// reach here.
    #[cfg(not(feature = "wamr-sdk"))]
    fn new_skeleton() -> Self {
        let mut caps = RuntimeCapabilities::new();
        // The intersection the recon called out: WAMR is sync-only,
        // but the adapter satisfies the async surface via a
        // worker-thread hop once WAMR calls exist to route.
        // Declaring async up-front lets consumers who require it
        // accept this adapter at construction time.
        caps.insert(WASMOS_ASYNC);
        // Every other capability is deliberately absent for the
        // Session-1 default. Session 2 lights up wasm:core-wasm +
        // wasm:reference-types + wasm:bulk-memory when the
        // `wamr-sdk` feature is on (see `sdk_metadata`).
        Self {
            metadata: RuntimeMetadata {
                api_version: RuntimeApiVersion::new(1),
                implementation: Cow::Borrowed("wamr"),
                implementation_version: Cow::Borrowed("0.0.0-skeleton"),
                channel: RuntimeChannel::Dev,
                capabilities: caps,
                adapter: Cow::Borrowed(concat!("wasmos-runtime-wamr ", env!("CARGO_PKG_VERSION"),)),
            },
        }
    }

    /// Metadata reported when the `wamr-sdk` feature is on. Adds
    /// the core-Wasm capability + the two proposals wamrx's
    /// default features enable (`bulk-memory`, `reference-types`).
    #[cfg(feature = "wamr-sdk")]
    fn sdk_metadata() -> RuntimeMetadata {
        let mut caps = RuntimeCapabilities::new();
        caps.insert(WASMOS_ASYNC);
        caps.insert(CapabilityId::from("wasm:core-wasm"));
        caps.insert(WASM_REFERENCE_TYPES);
        caps.insert(WASM_BULK_MEMORY);
        // Session 4: wamrx-sys is built with the `shared-memory`
        // feature via the `wamr-sdk` feature; both `wasm:threads`
        // (the underlying Wasm proposal) and
        // `wasmos:shared-memory` (the wasmos semantic capability)
        // are honestly satisfiable via the bootstrap-module
        // pattern in `sdk.rs`.
        caps.insert(WASM_THREADS);
        caps.insert(WASMOS_SHARED_MEMORY);
        RuntimeMetadata {
            api_version: RuntimeApiVersion::new(1),
            implementation: Cow::Borrowed("wamr"),
            // Version reported = the `wamrx` crate semver — that
            // pins both the Rust binding AND the WAMR C library
            // it builds. Change this when wamrx's version pin
            // bumps.
            implementation_version: Cow::Borrowed(concat!("wamrx ", "0.3")),
            channel: RuntimeChannel::Dev,
            capabilities: caps,
            adapter: Cow::Borrowed(concat!(
                "wasmos-runtime-wamr ",
                env!("CARGO_PKG_VERSION"),
                " (wamrx)",
            )),
        }
    }

    /// Helper: build a `CapabilityUnavailable` error against the
    /// current metadata's capability set.
    fn unavailable(&self, required: CapabilityId) -> RuntimeError {
        RuntimeError::CapabilityUnavailable(CapabilityError::new(
            required,
            self.metadata.capabilities.iter().cloned().collect(),
        ))
    }
}

impl Default for WamrRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Runtime for WamrRuntime {
    fn metadata(&self) -> &RuntimeMetadata {
        &self.metadata
    }

    async fn compile_component(
        &self,
        _source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        // Path A of the recon: WAMR-core-only adapter. Component-
        // model methods stay unavailable; consumers who need CM
        // guard on WASM_COMPONENT_MODEL at construction time.
        Err(self.unavailable(WASM_COMPONENT_MODEL))
    }

    async fn compile_module(
        &self,
        source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledModule> {
        #[cfg(feature = "wamr-sdk")]
        {
            // `_options.cache_hint` is ignored — Session 2 does
            // not model an on-disk cache (WAMR AOT artefacts have
            // their own format; Session 4+ decides how / if to
            // wire it).
            let _ = _options;
            sdk::wamr_compile_module(&self.worker, source).await
        }
        #[cfg(not(feature = "wamr-sdk"))]
        {
            let _ = source;
            let _ = _options;
            Err(self.unavailable(CapabilityId::from("wasm:core-wasm")))
        }
    }

    async fn instantiate(
        &self,
        _component: &CompiledComponent,
        _context: ExecutionContext,
    ) -> RuntimeResult<Instance> {
        // Component-model instantiation: same gap as
        // compile_component. Under Path A the recon recommends,
        // component-model instantiate stays permanently
        // unavailable for the WAMR adapter (a layered-CM adapter
        // built on top of WAMR core would be a separate crate
        // published as its own peer, per the recon).
        Err(self.unavailable(WASM_COMPONENT_MODEL))
    }

    async fn instantiate_module(
        &self,
        module: &CompiledModule,
        context: ExecutionContext,
    ) -> RuntimeResult<ModuleInstance> {
        #[cfg(feature = "wamr-sdk")]
        {
            // Session 3: `context.core_imports` is wired through
            // to the worker, which builds a `wamrx::Linker`
            // populated with each caller-registered import that
            // matches an import the module declares. Signature
            // discovery uses wasmparser to walk the module's
            // imports+types sections. See `sdk.rs`.
            sdk::wamr_instantiate_module(&self.worker, module, context.core_imports).await
        }
        #[cfg(not(feature = "wamr-sdk"))]
        {
            let _ = module;
            let _ = context;
            Err(self.unavailable(CapabilityId::from("wasm:core-wasm")))
        }
    }

    async fn create_shared_memory(
        &self,
        descriptor: SharedMemoryDescriptor,
    ) -> RuntimeResult<SharedMemory> {
        #[cfg(feature = "wamr-sdk")]
        {
            // Session 4: allocate a shared memory by instantiating
            // a tiny bootstrap module that declares one. WAMR has
            // no host-side `create_memory` API — see the recon's
            // Session 4 section for the workaround. `SharedMemory
            // Imports` (passing a host-allocated memory to a guest
            // at instantiate time) is NOT supportable through
            // WAMR's C API today — that limitation is documented
            // on `instantiate_module`'s SDK path in `sdk.rs`.
            sdk::wamr_create_shared_memory(&self.worker, descriptor).await
        }
        #[cfg(not(feature = "wamr-sdk"))]
        {
            let _ = descriptor;
            Err(self.unavailable(WASMOS_SHARED_MEMORY))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_runtime_api::Bytes;

    #[test]
    fn identity_reports_wamr() {
        let rt = WamrRuntime::new();
        let md = rt.metadata();
        assert_eq!(md.implementation, "wamr");
        assert_eq!(md.channel, RuntimeChannel::Dev);
        assert!(md.adapter.starts_with("wasmos-runtime-wamr "));
    }

    /// With `wamr-sdk` OFF: only `wasmos:async` is claimed.
    #[cfg(not(feature = "wamr-sdk"))]
    #[test]
    fn skeleton_intersection_capability_set_is_only_async() {
        let rt = WamrRuntime::new();
        let caps = rt.metadata().capabilities();
        assert!(caps.contains(&WASMOS_ASYNC));
        assert!(!caps.contains(&WASM_COMPONENT_MODEL));
        assert!(!caps.contains(&WASMOS_SHARED_MEMORY));
        assert!(!caps.contains(&CapabilityId::from("wasm:core-wasm")));
        assert!(!caps.contains(&CapabilityId::from("wasmos:fuel")));
        assert_eq!(
            caps.len(),
            1,
            "skeleton should claim exactly one cap; got: {caps:?}"
        );
    }

    /// With `wamr-sdk` ON: claims the four capabilities Session
    /// 2 lit up (`wasm:core-wasm` + `wasm:reference-types` +
    /// `wasm:bulk-memory` + `wasmos:async`) plus the two Session
    /// 4 added (`wasm:threads` + `wasmos:shared-memory`). Still
    /// no component-model — that's Path B of the recon, out of
    /// MVP scope.
    #[cfg(feature = "wamr-sdk")]
    #[test]
    fn sdk_capability_set_declares_core_wasm_and_shared_memory() {
        let rt = WamrRuntime::new();
        let caps = rt.metadata().capabilities();
        assert!(caps.contains(&WASMOS_ASYNC));
        assert!(caps.contains(&CapabilityId::from("wasm:core-wasm")));
        assert!(caps.contains(&WASM_REFERENCE_TYPES));
        assert!(caps.contains(&WASM_BULK_MEMORY));
        assert!(caps.contains(&WASM_THREADS));
        assert!(caps.contains(&WASMOS_SHARED_MEMORY));
        assert!(!caps.contains(&WASM_COMPONENT_MODEL));
    }

    #[tokio::test]
    async fn compile_component_reports_missing_cm() {
        // CM capability is out of MVP scope at BOTH feature states —
        // Path A of the recon keeps component-model unavailable
        // for the WAMR adapter regardless of `wamr-sdk`.
        let rt = WamrRuntime::new();
        let err = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes_stub(),
                    name: None,
                },
                CompileOptions::default(),
            )
            .await
            .expect_err("compile_component should always fail on wamr");
        match err {
            RuntimeError::CapabilityUnavailable(ce) => {
                assert_eq!(ce.required, WASM_COMPONENT_MODEL);
            }
            other => panic!("expected CapabilityUnavailable; got {other:?}"),
        }
    }

    /// With `wamr-sdk` OFF: compile_module still returns
    /// CapabilityUnavailable naming `wasm:core-wasm`.
    #[cfg(not(feature = "wamr-sdk"))]
    #[tokio::test]
    async fn skeleton_compile_module_reports_missing_core_wasm() {
        let rt = WamrRuntime::new();
        let err = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: bytes_stub(),
                    name: None,
                },
                CompileOptions::default(),
            )
            .await
            .expect_err("skeleton compile_module should always fail");
        match err {
            RuntimeError::CapabilityUnavailable(ce) => {
                assert_eq!(ce.required.as_str(), "wasm:core-wasm");
            }
            other => panic!("expected CapabilityUnavailable; got {other:?}"),
        }
    }

    /// With `wamr-sdk` ON: compile_module + instantiate_module +
    /// call_function walk a real WAMR guest end-to-end.
    /// Import-free `add(i32, i32) -> i32` — smallest workload
    /// that exercises the full compile → instantiate → call
    /// path (matches the Phase 6.5 first-slice import-free
    /// scope on the wasmtime side).
    #[cfg(feature = "wamr-sdk")]
    #[tokio::test]
    async fn sdk_add_module_end_to_end() {
        use wasmos_runtime_api::CoreValue;

        let rt = WamrRuntime::new();
        let wat = r#"
            (module
              (func (export "add") (param i32 i32) (result i32)
                local.get 0
                local.get 1
                i32.add))
        "#;
        let wasm_bytes: Vec<u8> = wat::parse_str(wat).expect("wat parse");
        let compiled = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: Bytes::from(wasm_bytes),
                    name: Some("add".to_string()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile_module");
        assert_eq!(compiled.name(), "add");
        let mut instance = rt
            .instantiate_module(&compiled, ExecutionContext::new())
            .await
            .expect("instantiate_module");
        let out = instance
            .call_function("add", &[CoreValue::I32(2), CoreValue::I32(3)])
            .await
            .expect("call add(2,3)");
        assert_eq!(out, vec![CoreValue::I32(5)]);
    }

    /// Session 3: with `wamr-sdk` ON, guest calls to imports
    /// dispatch back to the caller-registered `CoreImportFn`
    /// handler via the worker-thread trampoline + `block_on`.
    /// Requires the multi-threaded tokio runtime (see the
    /// ADAPTER_GUIDE "sync adapter behind async trait" section).
    #[cfg(feature = "wamr-sdk")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sdk_host_import_dispatched() {
        use std::sync::Arc;
        use wasmos_runtime_api::{CoreImportFn, CoreImports, CoreValue};

        struct AddOne;
        #[async_trait::async_trait]
        impl CoreImportFn for AddOne {
            async fn call(
                &self,
                _ctx: &mut wasmos_runtime_api::CoreImportContext<'_>,
                args: Vec<CoreValue>,
            ) -> RuntimeResult<Vec<CoreValue>> {
                let x = match args.as_slice() {
                    [CoreValue::I32(x)] => *x,
                    other => {
                        return Err(RuntimeError::msg(format!(
                            "AddOne: unexpected args: {other:?}"
                        )));
                    }
                };
                Ok(vec![CoreValue::I32(x + 1)])
            }
        }

        let rt = WamrRuntime::new();
        // Guest imports env::add_one and exports square_plus_one(x) = (x*x) + 1
        // using the imported add_one.
        let wat = r#"
            (module
              (import "env" "add_one" (func $add_one (param i32) (result i32)))
              (func (export "square_plus_one") (param i32) (result i32)
                local.get 0
                local.get 0
                i32.mul
                call $add_one))
        "#;
        let wasm: Vec<u8> = wat::parse_str(wat).expect("wat");
        let compiled = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: Bytes::from(wasm),
                    name: Some("square_plus_one".to_string()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        // Register the host import.
        let handler: Arc<dyn CoreImportFn> = Arc::new(AddOne);
        let core_imports = CoreImports::new().register("env", "add_one", handler);
        let mut ctx = ExecutionContext::new();
        ctx.core_imports = core_imports;
        let mut instance = rt
            .instantiate_module(&compiled, ctx)
            .await
            .expect("instantiate");
        let out = instance
            .call_function("square_plus_one", &[CoreValue::I32(7)])
            .await
            .expect("call square_plus_one(7)");
        // 7*7 + 1 = 50
        assert_eq!(out, vec![CoreValue::I32(50)]);
    }

    /// Session 3: registration for an import the module does
    /// NOT declare is silently unused. Matches the wasmtime
    /// adapter's core-imports semantics + wasmos's
    /// `HostImports` behaviour.
    #[cfg(feature = "wamr-sdk")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sdk_unmatched_import_registration_silently_ignored() {
        use std::sync::Arc;
        use wasmos_runtime_api::{CoreImportFn, CoreImports, CoreValue};

        struct NeverCalled;
        #[async_trait::async_trait]
        impl CoreImportFn for NeverCalled {
            async fn call(
                &self,
                _ctx: &mut wasmos_runtime_api::CoreImportContext<'_>,
                _args: Vec<CoreValue>,
            ) -> RuntimeResult<Vec<CoreValue>> {
                panic!("this import was not declared by the module")
            }
        }

        let rt = WamrRuntime::new();
        let wat = r#"(module (func (export "trivial") (result i32) i32.const 42))"#;
        let wasm: Vec<u8> = wat::parse_str(wat).expect("wat");
        let compiled = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: Bytes::from(wasm),
                    name: None,
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        let handler: Arc<dyn CoreImportFn> = Arc::new(NeverCalled);
        let core_imports = CoreImports::new().register("env", "unused_import", handler);
        let mut ctx = ExecutionContext::new();
        ctx.core_imports = core_imports;
        let mut instance = rt
            .instantiate_module(&compiled, ctx)
            .await
            .expect("instantiate — unmatched imports should be silently unused");
        let out = instance
            .call_function("trivial", &[])
            .await
            .expect("call trivial");
        assert_eq!(out, vec![CoreValue::I32(42)]);
    }

    /// With `wamr-sdk` ON: missing export maps to the canonical
    /// wasmos taxonomy — `RuntimeError::MissingImport` (Session 5
    /// taxonomy remap after the differential harness surfaced the
    /// mismatch against `invocation.call_function_missing_name_yields_missing_import`).
    #[cfg(feature = "wamr-sdk")]
    #[tokio::test]
    async fn sdk_missing_export_reports_missing_import() {
        let rt = WamrRuntime::new();
        let wat = r#"(module (func (export "present") (result i32) i32.const 1))"#;
        let bytes: Vec<u8> = wat::parse_str(wat).expect("wat");
        let compiled = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: Bytes::from(bytes),
                    name: None,
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        let mut instance = rt
            .instantiate_module(&compiled, ExecutionContext::new())
            .await
            .expect("instantiate");
        let err = instance
            .call_function("absent", &[])
            .await
            .expect_err("call absent should fail");
        match err {
            RuntimeError::MissingImport(mi) => {
                assert_eq!(mi.interface, "absent");
            }
            other => panic!("expected RuntimeError::MissingImport; got {other:?}"),
        }
    }

    /// With `wamr-sdk` OFF: create_shared_memory unavailable.
    #[cfg(not(feature = "wamr-sdk"))]
    #[tokio::test]
    async fn skeleton_create_shared_memory_reports_missing_cap() {
        let rt = WamrRuntime::new();
        let err = rt
            .create_shared_memory(SharedMemoryDescriptor::new(1, 1))
            .await
            .expect_err("skeleton create_shared_memory should always fail");
        match err {
            RuntimeError::CapabilityUnavailable(ce) => {
                assert_eq!(ce.required, WASMOS_SHARED_MEMORY);
            }
            other => panic!("expected CapabilityUnavailable; got {other:?}"),
        }
    }

    /// Session 4: with `wamr-sdk` ON, create + read + write a
    /// shared memory end-to-end via the bootstrap-module + FFI
    /// path. Real WAMR allocation; host-side bytes round-trip
    /// through the shared region.
    #[cfg(feature = "wamr-sdk")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sdk_shared_memory_round_trip() {
        use wasmos_runtime_api::shared_memory::WASM_PAGE_SIZE;

        let rt = WamrRuntime::new();
        let sm = rt
            .create_shared_memory(SharedMemoryDescriptor::new(1, 2))
            .await
            .expect("create_shared_memory");
        // WAMR allocated min_pages worth of bytes at creation.
        assert_eq!(sm.size_pages(), 1);
        assert_eq!(sm.data_size_bytes(), WASM_PAGE_SIZE);
        // Zero-initialised on creation.
        let head = sm.read(0, 8).expect("read 8 bytes at offset 0");
        assert_eq!(head, vec![0u8; 8]);
        // Round-trip a byte pattern.
        sm.write(0, &[10, 20, 30, 40, 50, 60, 70, 80])
            .expect("write 8 bytes at offset 0");
        let echoed = sm.read(0, 8).expect("read 8 bytes after write");
        assert_eq!(echoed, vec![10, 20, 30, 40, 50, 60, 70, 80]);
        // Bounds check: reading past the end returns an error,
        // not a panic (per SharedMemoryImpl::read contract).
        let out = sm.read(WASM_PAGE_SIZE - 4, 16);
        assert!(out.is_err(), "read past end should error; got {out:?}");
    }

    /// Session 4: shared-memory clone_handle shares the backing
    /// container — writes through one handle are visible through
    /// the other.
    #[cfg(feature = "wamr-sdk")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sdk_shared_memory_clone_handles_share_backing() {
        let rt = WamrRuntime::new();
        let sm = rt
            .create_shared_memory(SharedMemoryDescriptor::new(1, 1))
            .await
            .expect("create");
        let sm2 = sm.clone_handle();
        sm.write(16, &[0xAB, 0xCD]).expect("write via sm");
        let via_sm2 = sm2.read(16, 2).expect("read via sm2");
        assert_eq!(via_sm2, vec![0xAB, 0xCD]);
    }

    /// Tiny helper: some `ComponentSource::Bytes` value for
    /// negative-path tests. Never actually loaded because those
    /// tests fail before touching the payload.
    fn bytes_stub() -> Bytes {
        Bytes::from_static(b"\x00asm\x01\x00\x00\x00")
    }
}
