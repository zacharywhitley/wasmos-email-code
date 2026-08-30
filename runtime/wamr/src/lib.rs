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
//! * **Session 2:** wire `wamr-rust-sdk` behind a feature flag for
//!   `compile_module` + `instantiate_module` + core-Wasm export
//!   invocation. Declare `wasm:core-wasm` + `wasm:reference-types`
//!   as they light up.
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
//! * The async surface is satisfied by wrapping WAMR's sync calls in
//!   `tokio::task::spawn_blocking` at the trait boundary — see the
//!   "sync adapter behind async trait" section in `ADAPTER_GUIDE.md`
//!   for the boilerplate + host-import reentrancy warning. Session 1
//!   has no WAMR calls to wrap yet, so no `tokio` dep either.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::borrow::Cow;

use async_trait::async_trait;

use wasmos_runtime_api::capability::well_known::{
    WASMOS_ASYNC, WASMOS_SHARED_MEMORY, WASM_COMPONENT_MODEL,
};
use wasmos_runtime_api::{
    CapabilityId, CompileOptions, CompiledComponent, CompiledModule, ComponentSource,
    ExecutionContext, Instance, ModuleInstance, Runtime, RuntimeApiVersion,
    RuntimeCapabilities, RuntimeChannel, RuntimeError, RuntimeMetadata, RuntimeResult,
    SharedMemory, SharedMemoryDescriptor,
};
use wasmos_runtime_api::error::CapabilityError;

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
}

impl WamrRuntime {
    /// Construct a WAMR adapter instance.
    ///
    /// The Session-1 skeleton takes no configuration — every method
    /// that would touch WAMR returns `CapabilityUnavailable` without
    /// making any WAMR call. Session 2+ will layer a
    /// `WamrRuntime::new_with_config(WamrConfig)` on top for actual
    /// WAMR tuning (interpreter/AOT mode, heap sizes, thread caps).
    pub fn new() -> Self {
        let mut caps = RuntimeCapabilities::new();
        // The intersection the recon called out: WAMR is sync-only,
        // but the adapter satisfies the async surface via
        // spawn_blocking at the trait boundary once WAMR calls exist
        // to wrap. Declaring async up-front lets consumers who
        // require it accept this adapter at construction time.
        caps.insert(WASMOS_ASYNC);
        // Every other capability is deliberately absent for
        // Session 1. Session 2 adds core-Wasm; Session 4 adds
        // shared-memory. Component-model is out of MVP scope
        // (path B — a layered CM interpreter on WAMR core — is a
        // months-scale project deferred until a consumer asks;
        // see the recon).
        Self {
            metadata: RuntimeMetadata {
                api_version: RuntimeApiVersion::new(1),
                implementation: Cow::Borrowed("wamr"),
                // Session-1 skeleton has no SDK dep and no runtime
                // version to report. Session 2 will replace with
                // the wamr-rust-sdk semver once the dep lands.
                implementation_version: Cow::Borrowed("0.0.0-skeleton"),
                channel: RuntimeChannel::Dev,
                capabilities: caps,
                adapter: Cow::Borrowed(concat!(
                    "wasmos-runtime-wamr ",
                    env!("CARGO_PKG_VERSION"),
                )),
            },
        }
    }

    /// Helper: build a `CapabilityUnavailable` error against the
    /// current metadata's capability set. Session-1 methods all
    /// return via this so the diagnostic surface is consistent.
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
        _source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledModule> {
        // Session 2 wires this to `wamr_rust_sdk::Module::from_bytes`
        // + `spawn_blocking`. Until then, the intersection cap set
        // does NOT include core-Wasm and this method returns
        // unavailable naming the same string the future Session 2
        // capability declaration will add.
        Err(self.unavailable(CapabilityId::from("wasm:core-wasm")))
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
        _module: &CompiledModule,
        _context: ExecutionContext,
    ) -> RuntimeResult<ModuleInstance> {
        // Session 2 wires this to `Instance::new(&module, ...)` +
        // spawn_blocking. Session 3 adds CoreImports binding.
        Err(self.unavailable(CapabilityId::from("wasm:core-wasm")))
    }

    async fn create_shared_memory(
        &self,
        _descriptor: SharedMemoryDescriptor,
    ) -> RuntimeResult<SharedMemory> {
        // Session 4 wires this to WAMR's wasm-threads shared-memory
        // API. Until then this returns unavailable through the trait
        // default (which cites WASMOS_SHARED_MEMORY); we override
        // only to point at the same well-known capability id
        // explicitly, so the diagnostic message stays stable when
        // Session 4 adds a real impl.
        Err(self.unavailable(WASMOS_SHARED_MEMORY))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_runtime_api::Bytes;

    #[test]
    fn skeleton_reports_wamr_identity() {
        let rt = WamrRuntime::new();
        let md = rt.metadata();
        assert_eq!(md.implementation, "wamr");
        assert_eq!(md.channel, RuntimeChannel::Dev);
        assert!(md.adapter.starts_with("wasmos-runtime-wamr "));
    }

    #[test]
    fn skeleton_intersection_capability_set_is_only_async() {
        let rt = WamrRuntime::new();
        let caps = rt.metadata().capabilities();
        // The one capability the skeleton claims — satisfied via
        // spawn_blocking wrapping at the trait boundary once
        // Session 2 introduces real WAMR calls to wrap.
        assert!(caps.contains(&WASMOS_ASYNC));
        // Explicitly ABSENT: the four capabilities the recon
        // named as "not until Session N".
        assert!(!caps.contains(&WASM_COMPONENT_MODEL));
        assert!(!caps.contains(&WASMOS_SHARED_MEMORY));
        assert!(!caps.contains(&CapabilityId::from("wasm:core-wasm")));
        assert!(!caps.contains(&CapabilityId::from("wasmos:fuel")));
        // Skeleton claims one capability; anything more is a
        // regression against the Session-1 declaration and a
        // signal to update this assertion when a future session
        // lights up more.
        assert_eq!(caps.len(), 1, "skeleton should claim exactly one cap; got: {caps:?}");
    }

    #[tokio::test]
    async fn skeleton_compile_component_reports_missing_cm() {
        let rt = WamrRuntime::new();
        let err = rt
            .compile_component(
                ComponentSource::Bytes { bytes: bytes_stub(), name: None },
                CompileOptions::default(),
            )
            .await
            .expect_err("skeleton should always fail compile_component");
        match err {
            RuntimeError::CapabilityUnavailable(ce) => {
                assert_eq!(ce.required, WASM_COMPONENT_MODEL);
            }
            other => panic!("expected CapabilityUnavailable; got {other:?}"),
        }
    }

    #[tokio::test]
    async fn skeleton_compile_module_reports_missing_core_wasm() {
        let rt = WamrRuntime::new();
        let err = rt
            .compile_module(
                ComponentSource::Bytes { bytes: bytes_stub(), name: None },
                CompileOptions::default(),
            )
            .await
            .expect_err("skeleton should always fail compile_module");
        match err {
            RuntimeError::CapabilityUnavailable(ce) => {
                assert_eq!(ce.required.as_str(), "wasm:core-wasm");
            }
            other => panic!("expected CapabilityUnavailable; got {other:?}"),
        }
    }

    #[tokio::test]
    async fn skeleton_create_shared_memory_reports_missing_cap() {
        let rt = WamrRuntime::new();
        let err = rt
            .create_shared_memory(SharedMemoryDescriptor::new(1, 1))
            .await
            .expect_err("skeleton should always fail create_shared_memory");
        match err {
            RuntimeError::CapabilityUnavailable(ce) => {
                assert_eq!(ce.required, WASMOS_SHARED_MEMORY);
            }
            other => panic!("expected CapabilityUnavailable; got {other:?}"),
        }
    }

    /// Tiny helper: some `ComponentSource::Bytes` value for
    /// invocation tests. The skeleton never actually looks at the
    /// bytes; any non-empty payload is fine.
    fn bytes_stub() -> Bytes {
        Bytes::from_static(b"\x00asm\x01\x00\x00\x00")
    }
}
