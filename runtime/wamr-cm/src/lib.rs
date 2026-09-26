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
}

impl WamrCmRuntime {
    /// Construct a WAMR-CM adapter instance.
    ///
    /// With the default features (no `wamr-cm-sdk`), returns a
    /// skeleton whose every capability-gated method returns
    /// [`RuntimeError::CapabilityUnavailable`].
    ///
    /// Session 3 will add a `try_new()` fallible variant that
    /// initialises the underlying `WamrPortableRuntime` worker.
    pub fn new() -> Self {
        Self::new_skeleton()
    }

    /// Skeleton constructor — the only constructor until Session
    /// 3 wires the SDK path.
    fn new_skeleton() -> Self {
        let mut caps = RuntimeCapabilities::new();
        // Async is satisfied at the trait boundary via the worker-
        // thread pattern `runtime/wamr/` established (Session 2
        // of that arc); the CM-side inherits the same discipline.
        // Declaring it up-front lets consumers who require async
        // accept this adapter at construction time.
        caps.insert(WASMOS_ASYNC);
        // Every other capability is deliberately absent for
        // Session 1. Session 3 lights up
        // WASM_COMPONENT_MODEL and the core-Wasm capabilities WAMR
        // itself supports (as inherited via the wamr-sdk feature
        // passthrough).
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
        _source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        // Session 3 will route to `WamrPortableRuntime::compile`.
        Err(self.unavailable(WASM_COMPONENT_MODEL))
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
        _component: &CompiledComponent,
        _context: ExecutionContext,
    ) -> RuntimeResult<Instance> {
        // Session 3 will route to `WamrPortableRuntime::instantiate`.
        Err(self.unavailable(WASM_COMPONENT_MODEL))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_reports_wamr_cm() {
        let rt = WamrCmRuntime::new();
        let meta = rt.metadata();
        assert_eq!(meta.implementation, "wamr-cm");
        assert_eq!(meta.channel, RuntimeChannel::Dev);
        // Skeleton — the only capability declared is async.
        assert!(meta.capabilities.contains(&WASMOS_ASYNC));
        assert!(!meta.capabilities.contains(&WASM_COMPONENT_MODEL));
    }

    #[tokio::test]
    async fn compile_component_reports_missing_cm() {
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
