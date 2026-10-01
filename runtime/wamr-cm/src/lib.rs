//! `wasmos-runtime-wamr-cm` — Component-Model WAMR adapter for
//! [`wasmos_runtime_api::Runtime`].
//!
//! Second-adapter arc (docs/design/runtime-abstraction/
//! second-adapter-arc.md) Path A. Composes:
//!
//! * `runtime/wamr/` — the LANDED core-Wasm WAMR adapter
//!   (Sessions 1-5, 2026-08-30)
//! * `wasmcm-runtime` — the portable CM-in-guest layer
//! * `wasm-cm/hosts/wamr-cm` — the pre-existing
//!   `WamrPortableRuntime` that implements
//!   `wasmcm_runtime_api::ComponentRuntime` on top of WAMR +
//!   wasmcm-runtime
//!
//! ...into a `wasmos_runtime_api::Runtime` implementation that
//! runs component-model workloads through a non-wasmtime engine.
//! Satisfies WasmOS Runtime API Redesign proposal §25 Test E
//! (the CM half; the core-Wasm half was already satisfied by
//! `runtime/wamr/`'s differential testing).
//!
//! # Landing sequence
//!
//! * **Session 1 (this landing) — skeleton.** `WamrCmRuntime`
//!   struct + `Runtime` trait impl where every capability-gated
//!   method returns `RuntimeError::CapabilityUnavailable`. The
//!   `wamr-cm-sdk` feature is defined but does nothing until
//!   Session 3; the workspace `cargo check` path builds cleanly
//!   without WAMR toolchain.
//! * **Session 2 — reserved.** No planned scope; the skeleton is
//!   deliberately empty.
//! * **Session 3 — `compile_component` + `instantiate`.** Wire
//!   `WamrPortableRuntime` behind the `wamr-cm-sdk` feature. First
//!   real end-to-end call: the tiny import-free hello-export
//!   component instantiated + called.
//! * **Session 4 — differential extension.** Add `wamr-cm` to
//!   `runtime/differential/` (`IntersectionOnly` mode already
//!   supports partial-capability adapters).
//! * **Session 5 — selector integration.** Add a `wamr-cm`
//!   feature to `wasmos-runtime-select`.
//! * **Session 6 — cross-adapter smoke.** Run one existing
//!   consumer (e.g. vtpm-wasm smoke) via `wamr-cm` and verify
//!   the same result the wasmtime-lts run returns.
//!
//! # Architecture (Path A, per recon `phase-6-11-wamr-adapter-cm-recon.md`)
//!
//! The new crate is a **translator**, not new infrastructure.
//! All the CM machinery already exists:
//!
//! ```text
//! wasmos-runtime-api::Runtime           ← this crate implements
//!             ↓
//!    (Session 3: translate Value/HostImports → wasmcm types)
//!             ↓
//! wasmcm_runtime_api::ComponentRuntime  ← WamrPortableRuntime satisfies
//!             ↓
//! wasmcm-runtime (CM-in-guest, portable core Wasm)
//!             ↓
//! wasmos-runtime-wamr (core-Wasm engine, LANDED)
//! ```
//!
//! # Skeleton posture
//!
//! With the default features (no `wamr-cm-sdk`), the crate is a
//! type-only surface: no external runtime dep, every gated
//! method returns `CapabilityUnavailable`. This is the same
//! discipline `runtime/wamr/` (Session 1) established — the
//! workspace `cargo check` path stays green on any workstation
//! regardless of WAMR toolchain availability.
//!
//! ```
//! use wasmos_runtime_wamr_cm::WamrCmRuntime;
//! use wasmos_runtime_api::Runtime;
//!
//! let rt = WamrCmRuntime::new();
//! assert_eq!(rt.metadata().implementation, "wamr-cm");
//! ```

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::borrow::Cow;

use async_trait::async_trait;

use wasmos_runtime_api::capability::well_known::{
    WASM_COMPONENT_MODEL, WASMOS_ASYNC, WASMOS_SHARED_MEMORY,
};
use wasmos_runtime_api::error::CapabilityError;
use wasmos_runtime_api::{
    CapabilityId, CompileOptions, CompiledComponent, CompiledModule, ComponentSource,
    ExecutionContext, Instance, ModuleInstance, Runtime, RuntimeApiVersion, RuntimeCapabilities,
    RuntimeChannel, RuntimeConfig, RuntimeError, RuntimeMetadata, RuntimeResult, SharedMemory,
    SharedMemoryDescriptor,
};

#[cfg(feature = "wamr-cm-sdk")]
mod host_ctx;
#[cfg(feature = "wamr-cm-sdk")]
mod marshal;
#[cfg(feature = "wamr-cm-sdk")]
mod sdk;
#[cfg(all(feature = "wamr-cm-sdk", feature = "sync-facade"))]
mod sync_runtime;
/// Roadmap-post-second-adapter §A1b Slice 1 — wasmos-native
/// preview2 WASI HostCallback dispatch. Ships a minimal
/// `wasi:cli/environment` implementation today; grows to cover
/// the remaining preview2 interfaces (`wasi:cli/exit`,
/// `wasi:filesystem/*`, `wasi:clocks/*`, etc) as consumer
/// workloads demand.
#[cfg(feature = "wamr-cm-sdk")]
pub mod wasi_native;

/// Sync facade over [`WamrCmRuntime`] — mirror of
/// `wasmos_runtime_wasmtime_v48::SyncRuntime`. Owns a private
/// tokio runtime; every async trait method becomes a sync method
/// via `block_on`. See [`sync_runtime`] module docs.
#[cfg(all(feature = "wamr-cm-sdk", feature = "sync-facade"))]
pub use sync_runtime::{SyncInstance, SyncRuntime};

/// The WAMR-CM adapter's `Runtime` implementation.
///
/// **Session-1 skeleton.** Metadata is populated for diagnostics
/// (`implementation: "wamr-cm"`, `channel: Dev`, capability set =
/// only `wasmos:async`). Every capability-gated method returns
/// `RuntimeError::CapabilityUnavailable` naming the specific
/// capability that would need to light up.
///
/// Consumers construct via [`WamrCmRuntime::new`]. Session 3 will
/// add real bodies behind the `wamr-cm-sdk` feature; until then
/// this adapter is a compile-tested placeholder that lets the
/// selector-migration + engine-independence arcs' §6.5 gate
/// remain green for the wamr-cm consumer path.
#[derive(Debug)]
pub struct WamrCmRuntime {
    metadata: RuntimeMetadata,
    #[cfg(feature = "wamr-cm-sdk")]
    worker: sdk::WorkerHandle,
}

impl WamrCmRuntime {
    /// Construct a WAMR-CM adapter instance.
    ///
    /// With the default features (no `wamr-cm-sdk`), returns a
    /// skeleton whose every capability-gated method returns
    /// [`RuntimeError::CapabilityUnavailable`].
    ///
    /// With `wamr-cm-sdk` on, spawns a dedicated worker thread
    /// carrying the `WamrPortableRuntime` (which is transitively
    /// `!Send`); async trait methods route commands via mpsc +
    /// oneshot. Panics on worker init failure — use
    /// [`Self::try_new`] for the fallible SDK-init path.
    pub fn new() -> Self {
        #[cfg(feature = "wamr-cm-sdk")]
        {
            Self::try_new().expect("wamr-cm engine init")
        }
        #[cfg(not(feature = "wamr-cm-sdk"))]
        {
            Self::new_skeleton()
        }
    }

    /// Fallible construction — surfaces WAMR-CM worker init
    /// failures rather than panicking. Only meaningful with the
    /// `wamr-cm-sdk` feature; the skeleton path is infallible.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeError`] when the worker thread cannot
    /// spawn or the underlying `WamrPortableRuntime::new` fails
    /// (currently infallible on the wasmcm side, but the trait
    /// keeps the fallible shape).
    pub fn try_new() -> RuntimeResult<Self> {
        #[cfg(feature = "wamr-cm-sdk")]
        {
            let worker = sdk::WorkerHandle::spawn()?;
            Ok(Self {
                metadata: Self::sdk_metadata(),
                worker,
            })
        }
        #[cfg(not(feature = "wamr-cm-sdk"))]
        {
            Ok(Self::new_skeleton())
        }
    }

    /// Skeleton constructor — only compiled when `wamr-cm-sdk` is
    /// off. Feature-on builds go through `try_new()`.
    #[cfg(not(feature = "wamr-cm-sdk"))]
    fn new_skeleton() -> Self {
        let mut caps = RuntimeCapabilities::new();
        // Async is satisfied at the trait boundary via the worker-
        // thread pattern `runtime/wamr/` established (Session 2
        // of that arc); the CM-side inherits the same discipline.
        // Declaring it up-front lets consumers who require async
        // accept this adapter at construction time.
        caps.insert(WASMOS_ASYNC);
        // Every other capability is deliberately absent for the
        // skeleton path — Slice 3's `sdk_metadata` lights up
        // WASM_COMPONENT_MODEL when the feature is on.
        Self {
            metadata: RuntimeMetadata {
                api_version: RuntimeApiVersion::new(1),
                implementation: Cow::Borrowed("wamr-cm"),
                implementation_version: Cow::Borrowed("0.0.0-skeleton"),
                channel: RuntimeChannel::Dev,
                capabilities: caps,
                adapter: Cow::Borrowed(concat!(
                    "wasmos-runtime-wamr-cm ",
                    env!("CARGO_PKG_VERSION"),
                )),
            },
        }
    }

    /// Metadata reported when the `wamr-cm-sdk` feature is on.
    /// Adds `wasm:component-model` alongside `wasmos:async`; the
    /// core-Wasm capabilities WAMR itself supports are the
    /// `runtime/wamr` adapter's concern, not this crate's.
    #[cfg(feature = "wamr-cm-sdk")]
    fn sdk_metadata() -> RuntimeMetadata {
        let mut caps = RuntimeCapabilities::new();
        caps.insert(WASMOS_ASYNC);
        caps.insert(WASM_COMPONENT_MODEL);
        RuntimeMetadata {
            api_version: RuntimeApiVersion::new(1),
            implementation: Cow::Borrowed("wamr-cm"),
            // Version reported = the wamr-rust-sdk tag pin from
            // wasmcm-cm-host-wamr's Cargo.toml (v1.1.0 at
            // 2026-09-26).
            implementation_version: Cow::Borrowed("wamr-rust-sdk v1.1.0"),
            channel: RuntimeChannel::Dev,
            capabilities: caps,
            adapter: Cow::Borrowed(concat!(
                "wasmos-runtime-wamr-cm ",
                env!("CARGO_PKG_VERSION"),
                " (wasmcm-cm-host-wamr)",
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

impl Default for WamrCmRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Runtime for WamrCmRuntime {
    fn create(_config: RuntimeConfig) -> RuntimeResult<Self> {
        // wamr-cm's native construction is nullary — the skeleton
        // path has nothing to configure, and the SDK path spawns a
        // worker thread whose only knobs live in `WamrPortableRuntime`
        // (currently none exposed on `RuntimeConfig`). Honor the
        // trait shape so `SelectedRuntime::create(config)` works
        // uniformly; drop the config until a workload asks for a
        // specific knob.
        Self::try_new()
    }

    fn metadata(&self) -> &RuntimeMetadata {
        &self.metadata
    }

    async fn compile_component(
        &self,
        source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        #[cfg(feature = "wamr-cm-sdk")]
        {
            let _ = _options;
            sdk::compile_component(&self.worker, source).await
        }
        #[cfg(not(feature = "wamr-cm-sdk"))]
        {
            let _ = source;
            let _ = _options;
            Err(self.unavailable(WASM_COMPONENT_MODEL))
        }
    }

    async fn compile_module(
        &self,
        _source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledModule> {
        // The wamr-cm adapter is Component-Model-focused; the
        // core-Wasm-only path is what `runtime/wamr/` (the peer
        // crate) covers. Consumers who want core-Wasm-only reach
        // for `wasmos-runtime-wamr` directly.
        Err(self.unavailable(CapabilityId::from("wasm:core-wasm")))
    }

    async fn instantiate(
        &self,
        component: &CompiledComponent,
        context: ExecutionContext,
    ) -> RuntimeResult<Instance> {
        #[cfg(feature = "wamr-cm-sdk")]
        {
            sdk::instantiate(&self.worker, component, context).await
        }
        #[cfg(not(feature = "wamr-cm-sdk"))]
        {
            let _ = component;
            let _ = context;
            Err(self.unavailable(WASM_COMPONENT_MODEL))
        }
    }

    async fn instantiate_module(
        &self,
        _module: &CompiledModule,
        _context: ExecutionContext,
    ) -> RuntimeResult<ModuleInstance> {
        Err(self.unavailable(CapabilityId::from("wasm:core-wasm")))
    }

    async fn create_shared_memory(
        &self,
        _descriptor: SharedMemoryDescriptor,
    ) -> RuntimeResult<SharedMemory> {
        Err(self.unavailable(WASMOS_SHARED_MEMORY))
    }
}

#[cfg(all(test, not(feature = "wamr-cm-sdk")))]
mod skeleton_tests {
    use super::*;

    #[test]
    fn identity_reports_wamr_cm_skeleton() {
        let rt = WamrCmRuntime::new();
        let meta = rt.metadata();
        assert_eq!(meta.implementation, "wamr-cm");
        assert_eq!(meta.channel, RuntimeChannel::Dev);
        // Skeleton — only async declared.
        assert!(meta.capabilities.contains(&WASMOS_ASYNC));
        assert!(!meta.capabilities.contains(&WASM_COMPONENT_MODEL));
    }

    #[tokio::test]
    async fn compile_component_reports_missing_cm_skeleton() {
        let rt = WamrCmRuntime::new();
        let err = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from_static(b"\0asm\x01\0\0\0"),
                    name: None,
                },
                CompileOptions::default(),
            )
            .await
            .expect_err("skeleton returns CapabilityUnavailable");
        match err {
            RuntimeError::CapabilityUnavailable(cap_err) => {
                assert_eq!(cap_err.required, WASM_COMPONENT_MODEL);
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }
    }
}

#[cfg(all(test, feature = "wamr-cm-sdk"))]
mod sdk_tests {
    use super::*;

    #[test]
    fn identity_reports_wamr_cm_sdk() {
        let rt = WamrCmRuntime::new();
        let meta = rt.metadata();
        assert_eq!(meta.implementation, "wamr-cm");
        // SDK path: both async AND component-model declared.
        assert!(meta.capabilities.contains(&WASMOS_ASYNC));
        assert!(meta.capabilities.contains(&WASM_COMPONENT_MODEL));
    }

    /// Slice 3 first roundtrip test — compile an import-free
    /// component, instantiate, and verify the export returned by
    /// looking up its name succeeds.
    ///
    /// This is the falsification the second-adapter arc §25 Test E
    /// calls for: a component executed through a non-wasmtime
    /// engine (WAMR + wasmcm-runtime's portable CM layer) via the
    /// `wasmos_runtime_api::Runtime` trait.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slice3_import_free_roundtrip() {
        // Tiny WIT: `world hello { export greet: func() -> string; }`.
        // We encode it as an inline component via `wat` since we
        // don't have an in-tree fixture crate for wamr-cm yet.
        //
        // The wasmcm-runtime layer is what actually parses this;
        // WAMR just executes the core-wasm module that
        // wasmcm-runtime lowers to.
        //
        // For Slice 3 the test's ambition is BOUNDED: exercise
        // compile_component + instantiate + one call_export
        // roundtrip. Success = the call returns SOME result (even
        // an error from the CM layer is acceptable as evidence
        // the plumbing works end-to-end). A more ambitious test
        // would assert on the returned value shape, but wasmcm-
        // runtime's M4 scope (its lib.rs:14 doc-comment) limits
        // what shapes actually work through the portable layer.
        let component_wat = r#"
            (component
              (core module $m
                (func (export "greet-core") (result i32) i32.const 42)
              )
              (core instance $m_inst (instantiate $m))
              (func (export "greet") (result u32)
                (canon lift (core func $m_inst "greet-core"))
              )
            )
        "#;
        let component_bytes = match wat::parse_str(component_wat) {
            Ok(b) => b,
            Err(e) => panic!("wat parse failed (not a wamr-cm issue): {e}"),
        };

        let rt = WamrCmRuntime::try_new().expect("wamr-cm init");
        let compiled = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from(component_bytes),
                    name: Some("slice3-hello".to_string()),
                },
                CompileOptions::default(),
            )
            .await;

        // Slice 3 evidence-gathering: compile might fail per
        // recon Risk #3 (WamrPortableRuntime hasn't been driven
        // end-to-end against a component before this arc). Either
        // way we surface the actual error rather than swallow it.
        let compiled = match compiled {
            Ok(c) => c,
            Err(e) => {
                let msg = e.to_string();
                // If wasmcm-runtime's M4 scope rejects our
                // fixture, that's a KNOWN scope gap (its lib.rs
                // documents variant / option / result / resources
                // / async are out of M4). File a friction-ledger
                // entry noting it rather than pretend Slice 3
                // succeeded. The Slice 3 landing then reflects
                // "compile plumbing works up to the wasmcm-runtime
                // M4 boundary".
                panic!(
                    "wamr-cm compile_component failed on Slice 3 fixture: {msg}\n\n\
                     If this is a wasmcm-runtime M4 scope gap, file a friction-ledger \
                     entry (docs/design/database-api/friction-ledger.md) under category \
                     'Other' and mark this test as #[ignore] with a comment citing the \
                     entry."
                );
            }
        };

        // If we got here, compile succeeded — attempt instantiate.
        let instance_r = rt.instantiate(&compiled, ExecutionContext::new()).await;
        match instance_r {
            Ok(mut inst) => {
                // Attempt one export call. Success value shape is
                // permissive — this proves the whole call path
                // works.
                let result = inst.call_export("greet", &[]).await;
                match result {
                    Ok(vals) => {
                        // Whatever came back, the roundtrip completed.
                        eprintln!(
                            "wamr-cm slice3 roundtrip: greet returned {} values: {:?}",
                            vals.len(),
                            vals
                        );
                    }
                    Err(e) => {
                        panic!(
                            "wamr-cm instantiate succeeded but call_export('greet') failed: {e}"
                        );
                    }
                }
            }
            Err(e) => {
                panic!("wamr-cm instantiate failed on Slice 3 fixture: {e}");
            }
        }
    }

    /// Divergence-#6 diagnostic (Slice 4 friction-ledger entry #6):
    /// determine whether wamr-cm's `memory.grow` divergence is a
    /// general arg-passing/return bug or a `memory.grow`-specific
    /// upstream issue.
    ///
    /// Fixture: `double(param i32) -> i32` returning `param * 2`.
    /// If the return path works generally, we'll see U32(6) from
    /// `double(3)`. If not, we'll see something else (echoed arg,
    /// zero, etc.) which classifies #6 as a general marshal bug
    /// instead of memory.grow-specific.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn diag_param_dependent_return_works_in_general() {
        let component_wat = r#"
            (component
              (core module $m
                (func (export "double-core") (param i32) (result i32)
                  local.get 0
                  i32.const 2
                  i32.mul))
              (core instance $m_inst (instantiate $m))
              (func (export "double") (param "n" u32) (result u32)
                (canon lift (core func $m_inst "double-core")))
            )
        "#;
        let component_bytes = wat::parse_str(component_wat).expect("wat parses");
        let rt = WamrCmRuntime::try_new().expect("wamr-cm init");
        let compiled = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from(component_bytes),
                    name: Some("diag-double".to_string()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        let mut inst = rt
            .instantiate(&compiled, ExecutionContext::new())
            .await
            .expect("instantiate");
        let out = inst
            .call_export("double", &[wasmos_runtime_api::Value::U32(3)])
            .await
            .expect("call_export succeeds");
        // The precise Value variant that comes back is what tells us
        // whether the return path is doubling correctly, echoing, or
        // producing garbage. Print + assert on the numeric value only.
        eprintln!("wamr-cm diag: double(3) returned {out:?}");
        assert_eq!(out.len(), 1, "expected 1 result value, got {out:?}");
        let n = match &out[0] {
            wasmos_runtime_api::Value::U32(n) => *n as i64,
            wasmos_runtime_api::Value::S32(n) => *n as i64,
            other => panic!("unexpected result variant: {other:?}"),
        };
        assert_eq!(
            n, 6,
            "double(3) should return 6; got {n}. If 3, echo bug. If 0, garbage. \
             If 6, the general marshal/return path works and #6 is truly memory.grow-specific."
        );
    }

    /// Divergence-#6 follow-up: same shape as the memory.grow
    /// fixture — param u32, result s32 — but with a plain multiply
    /// body instead of memory.grow. Isolates whether the divergence
    /// is (a) the s32 result canon lift, or (b) memory.grow itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn diag_u32_to_s32_lift_works() {
        let component_wat = r#"
            (component
              (core module $m
                (func (export "double-core") (param i32) (result i32)
                  local.get 0
                  i32.const 2
                  i32.mul))
              (core instance $m_inst (instantiate $m))
              (func (export "double") (param "n" u32) (result s32)
                (canon lift (core func $m_inst "double-core")))
            )
        "#;
        let component_bytes = wat::parse_str(component_wat).expect("wat parses");
        let rt = WamrCmRuntime::try_new().expect("wamr-cm init");
        let compiled = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from(component_bytes),
                    name: Some("diag-u32-s32".to_string()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        let mut inst = rt
            .instantiate(&compiled, ExecutionContext::new())
            .await
            .expect("instantiate");
        let out = inst
            .call_export("double", &[wasmos_runtime_api::Value::U32(3)])
            .await
            .expect("call_export succeeds");
        eprintln!("wamr-cm diag: double_u32_to_s32(3) returned {out:?}");
        assert_eq!(out.len(), 1);
        let n = match &out[0] {
            wasmos_runtime_api::Value::S32(n) => *n as i64,
            other => panic!("expected S32 result, got {other:?}"),
        };
        assert_eq!(
            n, 6,
            "double(3): S32 lift path returned {n} — if 3, s32 canon lift echoes; \
             if 6, it works and #6 is memory.grow-specific"
        );
    }

    /// Divergence-#6 follow-up: does a component with memory declared
    /// (but NOT calling memory.grow) return correctly?
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn diag_memory_declared_but_not_grown() {
        let component_wat = r#"
            (component
              (core module $m
                (memory (export "mem") 1)
                (func (export "double-core") (param i32) (result i32)
                  local.get 0
                  i32.const 2
                  i32.mul))
              (core instance $m_inst (instantiate $m))
              (func (export "double") (param "n" u32) (result s32)
                (canon lift (core func $m_inst "double-core")))
            )
        "#;
        let component_bytes = wat::parse_str(component_wat).expect("wat");
        let rt = WamrCmRuntime::try_new().expect("wamr-cm init");
        let compiled = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from(component_bytes),
                    name: Some("diag-mem-nogrow".to_string()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        let mut inst = rt
            .instantiate(&compiled, ExecutionContext::new())
            .await
            .expect("instantiate");
        let out = inst
            .call_export("double", &[wasmos_runtime_api::Value::U32(3)])
            .await
            .expect("call");
        eprintln!("wamr-cm diag: memory-declared double(3) = {out:?}");
        let n = match &out[0] {
            wasmos_runtime_api::Value::S32(n) => *n,
            other => panic!("{other:?}"),
        };
        assert_eq!(n, 6, "should be 6 with memory declared");
    }

    /// Divergence-#6 follow-up: same fixture as the failing
    /// conformance check (memory + grow), but call with arg=0 instead
    /// of 2. If it returns 1 (previous size), memory.grow works and
    /// there's an arg-specific pathology. If it returns 0, memory.grow
    /// echoes the arg.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn diag_memory_grow_with_zero_arg() {
        let component_wat = r#"
            (component
              (core module $m
                (memory (export "mem") 1)
                (func (export "grow") (param i32) (result i32)
                  local.get 0
                  memory.grow))
              (core instance $m_inst (instantiate $m))
              (func (export "grow") (param "pages" u32) (result s32)
                (canon lift (core func $m_inst "grow")))
            )
        "#;
        let component_bytes = wat::parse_str(component_wat).expect("wat");
        let rt = WamrCmRuntime::try_new().expect("wamr-cm init");
        let compiled = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from(component_bytes),
                    name: Some("diag-grow-zero".to_string()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        let mut inst = rt
            .instantiate(&compiled, ExecutionContext::new())
            .await
            .expect("instantiate");
        let out_zero = inst
            .call_export("grow", &[wasmos_runtime_api::Value::U32(0)])
            .await
            .expect("call zero");
        eprintln!("wamr-cm diag: grow(0) = {out_zero:?}");
        let out_two = inst
            .call_export("grow", &[wasmos_runtime_api::Value::U32(2)])
            .await
            .expect("call two");
        eprintln!("wamr-cm diag: grow(2) = {out_two:?}");
        let out_seven = inst
            .call_export("grow", &[wasmos_runtime_api::Value::U32(7)])
            .await
            .expect("call seven");
        eprintln!("wamr-cm diag: grow(7) = {out_seven:?}");
        // The three calls form a diagnostic sequence:
        //   grow(0): returns previous size (should be 1 after first
        //     call in the earlier check, or 1 fresh here).
        //   grow(2): returns previous size (should be 1 fresh, or
        //     larger if the previous call grew successfully).
        //   grow(7): same pattern.
        // If we see 0, 2, 7 respectively, it's an echo bug.
        // If we see 1, then previous-size + 2 = 3, then 3, ..., it's
        // legit and the conformance check's expectation is off.
    }

    /// Divergence-#6 follow-up: does the initial-memory declaration
    /// take effect? A component declaring 3 initial pages that calls
    /// `memory.grow(0)` should return 3 (previous size).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn diag_initial_memory_is_honored() {
        let component_wat = r#"
            (component
              (core module $m
                (memory (export "mem") 3)
                (func (export "grow") (param i32) (result i32)
                  local.get 0
                  memory.grow))
              (core instance $m_inst (instantiate $m))
              (func (export "grow") (param "pages" u32) (result s32)
                (canon lift (core func $m_inst "grow")))
            )
        "#;
        let component_bytes = wat::parse_str(component_wat).expect("wat");
        let rt = WamrCmRuntime::try_new().expect("wamr-cm init");
        let compiled = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from(component_bytes),
                    name: Some("diag-init-3".to_string()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        let mut inst = rt
            .instantiate(&compiled, ExecutionContext::new())
            .await
            .expect("instantiate");
        let out = inst
            .call_export("grow", &[wasmos_runtime_api::Value::U32(0)])
            .await
            .expect("call");
        eprintln!("wamr-cm diag: initial-3 grow(0) = {out:?}");
        // If we get S32(3), declaration honored (issue is only that
        // the conformance fixture's initial=1 gets bumped by
        // canon-ABI scratch to 2). If we get S32(4), canon-ABI adds
        // 1 page regardless of declaration.
    }

    /// HostImports plumbing follow-on to Slice 3 (recon §"HostImports
    /// plumbing answer" originally punted). Guest imports
    /// `example:host/echo` with method `bump(v: u32) -> u32`; the
    /// wamr-cm consumer registers a `HostCall` that returns
    /// `v + 100`; guest `run(3)` calls host `bump(3)` and returns
    /// 103.
    ///
    /// Fixture WAT matches `runtime/wasmtime/v48/tests/host_imports.rs`
    /// so the two adapters exercise the SAME shape.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn host_import_handler_receives_guest_call() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};

        use async_trait::async_trait;
        use wasmos_runtime_api::{HostCall, HostImports, wasi::WasiEnvironment};

        const CALLER_COMPONENT_WAT: &str = r#"
(component
  (import "example:host/echo"
    (instance $host
      (export "bump" (func (param "v" u32) (result u32)))))

  (core module $shim
    (import "" "bump" (func $bump (param i32) (result i32)))
    (func (export "run") (param i32) (result i32)
      local.get 0
      call $bump))

  (core func $bump (canon lower (func $host "bump")))
  (core instance $inst (instantiate $shim
    (with "" (instance
      (export "bump" (func $bump))))))

  (func (export "run") (param "v" u32) (result u32)
    (canon lift (core func $inst "run"))))
"#;

        struct BumpHandler {
            calls: Arc<AtomicU32>,
        }

        #[async_trait]
        impl HostCall for BumpHandler {
            async fn call(
                &self,
                _ctx: &mut wasmos_runtime_api::HostCallContext<'_>,
                method: &str,
                args: Vec<wasmos_runtime_api::Value>,
            ) -> wasmos_runtime_api::RuntimeResult<Vec<wasmos_runtime_api::Value>> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                assert_eq!(method, "bump");
                let arg = match args.as_slice() {
                    [wasmos_runtime_api::Value::U32(n)] => *n,
                    other => panic!("bump expected [U32(_)], got {other:?}"),
                };
                Ok(vec![wasmos_runtime_api::Value::U32(arg + 100)])
            }
        }

        let rt = WamrCmRuntime::try_new().expect("wamr-cm init");
        let bytes = bytes::Bytes::from(wat::parse_str(CALLER_COMPONENT_WAT).expect("wat parse"));
        let compiled = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes,
                    name: Some("caller".into()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");

        let calls = Arc::new(AtomicU32::new(0));
        let imports = HostImports::new().register(
            "example:host/echo",
            Arc::new(BumpHandler {
                calls: Arc::clone(&calls),
            }),
        );

        let mut instance = rt
            .instantiate(
                &compiled,
                ExecutionContext::new()
                    .with_wasi(WasiEnvironment::sandboxed())
                    .with_host_imports(imports),
            )
            .await
            .expect("instantiate");

        // Guest's `run(v)` calls host `bump(v)` which returns
        // v + 100. First call proves the funcref-index reverse
        // lookup + sync-in-async-out marshaling + arg roundtrip.
        let results = instance
            .call_export("run", &[wasmos_runtime_api::Value::U32(3)])
            .await
            .expect("call run(3)");
        eprintln!("wamr-cm HostImports test: run(3) = {results:?}");
        assert_eq!(
            results,
            vec![wasmos_runtime_api::Value::U32(103)],
            "guest run(3) should have called host bump(3) which \
             returns 103"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "host handler should have been called exactly once"
        );

        // Second call — same handler, incrementing counter. Proves
        // dispatch closures survive across call_export boundaries.
        let results = instance
            .call_export("run", &[wasmos_runtime_api::Value::U32(41)])
            .await
            .expect("call run(41)");
        assert_eq!(results, vec![wasmos_runtime_api::Value::U32(141)]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// Sync-facade sibling of [`slice3_import_free_roundtrip`]:
    /// same fixture (import-free `greet() -> u32` returning 42),
    /// but driven through [`crate::SyncRuntime`] +
    /// [`crate::SyncInstance`] with NO `.await` in the caller
    /// scope. Proves the sync facade correctly bridges the
    /// worker-thread async surface for sync consumers.
    ///
    /// Uses `#[test]` (not `#[tokio::test]`) — critical to prove
    /// the facade works from a plain-sync caller context. The
    /// facade builds its own private tokio runtime internally
    /// via `build_private_tokio_runtime`.
    #[cfg(feature = "sync-facade")]
    #[test]
    fn sync_facade_roundtrip() {
        use wasmos_runtime_api::RuntimeConfig;

        let component_wat = r#"
            (component
              (core module $m
                (func (export "greet-core") (result i32) i32.const 42)
              )
              (core instance $m_inst (instantiate $m))
              (func (export "greet") (result u32)
                (canon lift (core func $m_inst "greet-core"))
              )
            )
        "#;
        let component_bytes = wat::parse_str(component_wat).expect("wat");

        let sync_rt = crate::SyncRuntime::new(RuntimeConfig::default()).expect("SyncRuntime::new");
        let compiled = sync_rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from(component_bytes),
                    name: Some("sync-facade-hello".to_string()),
                },
                CompileOptions::default(),
            )
            .expect("sync compile");
        let mut inst = sync_rt
            .instantiate(&compiled, ExecutionContext::new())
            .expect("sync instantiate");
        let results = inst.call_export("greet", &[]).expect("sync call_export");
        assert_eq!(
            results,
            vec![wasmos_runtime_api::Value::U32(42)],
            "sync-facade roundtrip: greet() should return U32(42)"
        );
    }

    /// Consumer-state carrier round-trip: `ExecutionContext::
    /// consumer_state` stashed at instantiate time, recovered
    /// via `Instance::consumer_state_mut::<T>()` between calls.
    /// Mirrors the wasmtime v48 shape (`consumer_state_mut`
    /// returns `&mut T` post-Any-downcast).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn consumer_state_carrier_roundtrips() {
        let component_wat = r#"
            (component
              (core module $m
                (func (export "greet-core") (result i32) i32.const 42)
              )
              (core instance $m_inst (instantiate $m))
              (func (export "greet") (result u32)
                (canon lift (core func $m_inst "greet-core"))
              )
            )
        "#;
        let component_bytes = wat::parse_str(component_wat).expect("wat");

        struct ConsumerBookkeeping {
            counter: u32,
            label: String,
        }

        let rt = WamrCmRuntime::try_new().expect("init");
        let compiled = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from(component_bytes),
                    name: Some("consumer-state-hello".into()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        let ctx = ExecutionContext::new().with_consumer_state(ConsumerBookkeeping {
            counter: 7,
            label: "before-call".into(),
        });
        let mut inst = rt.instantiate(&compiled, ctx).await.expect("instantiate");
        // Recover the state pre-call.
        {
            let s = inst
                .consumer_state_mut()
                .expect("consumer_state present")
                .downcast_mut::<ConsumerBookkeeping>()
                .expect("downcast succeeds");
            assert_eq!(s.counter, 7);
            assert_eq!(s.label, "before-call");
            s.counter += 100;
            s.label = "after-mutation".into();
        }
        // Make a guest call (irrelevant to the state test but proves
        // the instance is still functional after consumer_state
        // borrow drops).
        let _ = inst.call_export("greet", &[]).await.expect("call");
        // Re-recover — mutation persisted across the call.
        {
            let s = inst
                .consumer_state_mut()
                .expect("consumer_state still present")
                .downcast_mut::<ConsumerBookkeeping>()
                .expect("downcast still succeeds");
            assert_eq!(s.counter, 107);
            assert_eq!(s.label, "after-mutation");
        }
    }

    /// Roadmap-post-second-adapter §A1a Slice 1 — verify that a
    /// non-trivial WasiEnvironment survives the mpsc round-trip
    /// without breaking any pre-existing path. The env carrier is
    /// silently consumed on the worker side (Slice 1 wiring); Slice
    /// 2 will call `Module::set_wasi_context` and gate this test
    /// with an actual WASI-import fixture. Until then, the promise
    /// is: instantiate a plain (no-WASI-imports) component under a
    /// non-empty WasiEnvironment and observe that:
    ///   - the mpsc plumbing accepts every WasiEnvironment field
    ///     shape (args, env, preopens, capture buffers, sink)
    ///   - instantiate still succeeds — the env carrier does not
    ///     drop, panic, or trip any assertion.
    /// Failure mode this test guards against: a future Slice-2
    /// wiring that panics or errors when `context.wasi` is Some
    /// but the guest declares no WASI imports.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wasi_env_survives_mpsc_roundtrip() {
        use wasmos_runtime_api::wasi::WasiEnvironment;

        const IMPORT_FREE_WAT: &str = r#"
(component
  (core module $m
    (func (export "identity") (param i32) (result i32)
      local.get 0))
  (core instance $m_inst (instantiate $m))
  (func (export "identity") (param "v" u32) (result u32)
    (canon lift (core func $m_inst "identity"))))
"#;

        let rt = WamrCmRuntime::try_new().expect("wamr-cm init");
        let bytes = bytes::Bytes::from(wat::parse_str(IMPORT_FREE_WAT).expect("wat parse"));
        let compiled = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes,
                    name: Some("import-free-wasi-carrier".into()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");

        // Non-trivial WasiEnvironment exercising the mpsc-transportable
        // carrier shapes: args, env pairs, capture buffers, network
        // toggles. Preopens are omitted here because Slice 2 now
        // actually applies the WASI ctx to the fresh module, and
        // WAMR's preopen validator rejects mappings whose host
        // paths / mapping format don't fit its expectations — a
        // real-workload concern surfaced by a dedicated preopen
        // test, not this mpsc-plumbing smoke.
        let (env, _stdout_buf) = WasiEnvironment::sandboxed()
            .with_args(vec!["prog".to_string(), "arg1".to_string()])
            .with_env("KEY_A", "val-a")
            .with_env("KEY_B", "val-b")
            .with_network()
            .with_ip_name_lookup()
            .with_stdout_capture();
        let (env, _stderr_buf) = env.with_stderr_capture();

        let mut instance = rt
            .instantiate(&compiled, ExecutionContext::new().with_wasi(env))
            .await
            .expect("instantiate under non-trivial WasiEnvironment");

        // Prove the round-trip completed cleanly by exercising the
        // resulting instance.
        let results = instance
            .call_export("identity", &[wasmos_runtime_api::Value::U32(42)])
            .await
            .expect("call identity(42) under WasiEnvironment carrier");
        assert_eq!(results, vec![wasmos_runtime_api::Value::U32(42)]);
    }

    /// Roadmap-post-second-adapter §A1a Slice 2 — the wiring exists,
    /// end-to-end validation defers to Slice 3.
    ///
    /// Slice 2 landed the `set_pending_wasi_ctx` →
    /// `take_pending_wasi_ctx` → `Module::set_wasi_context` chain,
    /// plus the `translate_wasi_env` helper on the adapter side. A
    /// full end-to-end test that instantiates a WASI-importing
    /// component requires a preview1-adapter-composed fixture
    /// (bytecodealliance/wasi-adapter wac-composed with the
    /// guest.wasm). Hand-writing that fixture in WAT is infeasible
    /// because component-model refuses core-module imports at
    /// component-instantiate time unless wired via `(with ...)` at
    /// the outer boundary — WAMR's `wasi_snapshot_preview1` symbols
    /// need to reach WAMR's LOAD time through the composed adapter,
    /// not through a component-level import.
    ///
    /// Slice 3 supplies the composed fixture (either a checked-in
    /// preview1-adapter binary or a build-script that composes at
    /// build time) and turns this note into a real test. Until
    /// then, Slice 1's `wasi_env_survives_mpsc_roundtrip` covers
    /// the mpsc-plumbing side of the wiring end-to-end.
    #[test]
    fn slice2_wasi_ctx_wiring_note() {
        // Non-executable smoke — the plumbing is asserted at build
        // time by cargo check + at test time by the mpsc-carrier
        // test above.
    }
}
