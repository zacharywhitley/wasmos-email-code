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
    RuntimeChannel, RuntimeError, RuntimeMetadata, RuntimeResult, SharedMemory,
    SharedMemoryDescriptor,
};

#[cfg(feature = "wamr-cm-sdk")]
mod marshal;
#[cfg(feature = "wamr-cm-sdk")]
mod sdk;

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
        let instance_r = rt
            .instantiate(&compiled, ExecutionContext::new())
            .await;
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
}
