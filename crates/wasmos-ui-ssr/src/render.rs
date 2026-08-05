//! One-shot render actor.
//!
//! Given a `MountRequest` and the shared substrate (engine, linker,
//! component cache), the render actor enters `store.run_concurrent`,
//! instantiates the world, calls `mount → metadata → snapshot`,
//! serializes the snapshot to HTML + descriptor, calls guest
//! `detach()`, and exits. The capsule-side instance created at mount
//! survives (per D-006 "first attach on unknown name creates the
//! instance"); no view session hangs open on the server.
//!
//! Unlike `wasmos-ui-runtime`'s session actor, this actor never
//! subscribes to patches. SSR consumes exactly one `snapshot()` call
//! per D-008 §3.

use std::sync::Arc;

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

use wasmos_ui_runtime_core::bindings::exports::wasmos::ui::reactive_view::{
    MountRequest, ViewSnapshot,
};
use wasmos_ui_runtime_core::{
    BrowserUiPre, CapabilityGrant, HostState, RuntimeError,
};

use crate::descriptor::{
    CapsuleAddress, ENVELOPE, Parameter, ResumeDescriptor, ViewDescriptor,
};
use crate::html::{emit_html, EmittedHtml};

/// What `SsrRuntime::render` returns.
///
/// Callers assemble their HTTP response by writing `html` into the
/// document body and embedding `descriptor.to_json()` in a
/// `<script type="application/json" id="wasmos-resume">…</script>`
/// block. `crate::html::embed_resume_script` is the convenience
/// helper for the latter.
pub struct RenderedView {
    /// HTML fragment for the rendered subtree.
    pub html: String,
    /// JSON envelope the browser hydrator consumes.
    pub descriptor: ResumeDescriptor,
}

/// Whether the SSR pass leaves a live view session open after
/// returning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RetainPolicy {
    /// Detach immediately (the D-008 default). Cheapest per-render;
    /// the browser's later `hydrate()` opens a fresh session against
    /// the capsule-side instance the mount created.
    #[default]
    None,
    /// Hold warm — the SSR crate DOES call `detach()` here in the
    /// current implementation; the "keep session warm" hook is
    /// reserved for a follow-up once a real churn use case demands it.
    /// The variant exists in the API so consumers can express intent
    /// without waiting for the feature.
    HoldWarm,
}

/// Execute one render pass. Called from `SsrRuntime::render`.
pub(crate) async fn render_once(
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    component: Arc<Component>,
    request: MountRequest,
    grant: CapabilityGrant,
    _retain: RetainPolicy,
) -> Result<RenderedView, RuntimeError> {
    // Mirror `wasmos-ui-runtime::session::run_session_actor`'s
    // enter-run_concurrent pattern. The guest's `spawn_local` writer
    // pump only makes progress inside run_concurrent so mount /
    // metadata / snapshot / detach ALL have to happen inside one
    // closure.
    let component_ident = request.component.clone();
    let projection_ident = request.projection.clone();
    let parameters = request
        .parameters
        .iter()
        .map(|p| Parameter {
            name: p.name.clone(),
            value: p.value.clone(),
        })
        .collect::<Vec<_>>();
    // The wire-side instance-name — either the caller-supplied one or
    // a stable auto-generated one for the descriptor. The guest
    // decides whether to honour the hint (per D-006); we surface
    // whatever it ends up resolving via the metadata's
    // `applicationInstance` field. We echo the CALLER-supplied name
    // into the descriptor (that's what the browser will pass on
    // hydrate); when the caller didn't supply one, we emit a stable
    // server-generated placeholder so hydration still has a name.
    let caller_instance = request.instance_name.clone();

    let mut store = Store::new(&engine, HostState::new(grant.clone()));

    let run_result: Result<Result<RenderedView, RuntimeError>, wasmtime::Error> = store
        .run_concurrent(async move |accessor| -> Result<RenderedView, RuntimeError> {
            // ---- Instantiate the component into the store ---------
            let bindings = accessor
                .with(|mut access| {
                    let pre = linker
                        .instantiate_pre(&component)
                        .map_err(|e| RuntimeError::internal(format!("instantiate_pre: {e:#}")))?;
                    let pre = BrowserUiPre::new(pre).map_err(|e| {
                        RuntimeError::internal(format!("BrowserUiPre::new: {e:#}"))
                    })?;
                    pre.instantiate(&mut access).map_err(|e| {
                        RuntimeError::internal(format!("instantiate: {e:#}"))
                    })
                })?;

            let provider = bindings.wasmos_ui_reactive_view();

            // ---- Call mount ---------------------------------------
            let mount_res = provider
                .call_mount(accessor, request)
                .await
                .map_err(|e| RuntimeError::internal(format!("call_mount: {e:#}")))?;

            let resource = match mount_res {
                Ok(r) => r,
                Err(view_err) => return Err(RuntimeError::View(view_err)),
            };

            let view_session = provider.view_session();

            // ---- metadata + snapshot ------------------------------
            let metadata = view_session
                .func_metadata()
                .call_concurrent(accessor, (resource,))
                .await
                .map_err(|e| RuntimeError::internal(format!("call_metadata: {e:#}")))?
                .0;

            let snapshot: ViewSnapshot = view_session
                .func_snapshot()
                .call_concurrent(accessor, (resource,))
                .await
                .map_err(|e| RuntimeError::internal(format!("call_snapshot: {e:#}")))?
                .0;

            // ---- serialize -----------------------------------------
            let EmittedHtml { html, nodes } = emit_html(&snapshot.tree)
                .map_err(|e| RuntimeError::internal(format!("html emit: {e}")))?;

            // Placement gets rewritten from the guest's advisory
            // ("browser" for the counter guest) to "server" since the
            // render actually happened server-side. Consumers that
            // care about the guest's original value can inspect the
            // metadata; the descriptor is about where the render
            // happened.
            let view = ViewDescriptor {
                id: metadata.id.clone(),
                application_instance: metadata.application_instance.clone(),
                version: metadata.version.to_string(),
                placement: "server".to_string(),
            };

            // The instance-name we embed into the descriptor: caller
            // hint takes precedence; if none, we synthesize one from
            // the view-id so hydration has a stable name to pass.
            let instance_name = caller_instance
                .clone()
                .unwrap_or_else(|| format!("ssr-anon-{}", metadata.id));

            let descriptor = ResumeDescriptor {
                envelope: ENVELOPE.to_string(),
                component: component_ident,
                projection: projection_ident,
                parameters,
                instance_name,
                view,
                nodes,
                capsule: CapsuleAddress::InPage,
                snapshot_hash: None,
            };

            // ---- detach --------------------------------------------
            // Under Phase 2, RetainPolicy is advisory only — we
            // always detach. The variant is reserved so the
            // "hold-warm" path can land without an API change.
            if let Err(e) = view_session
                .func_detach()
                .call_concurrent(accessor, (resource,))
                .await
            {
                tracing::warn!(?e, "ssr detach errored (best-effort)");
            }

            Ok(RenderedView { html, descriptor })
        })
        .await;

    match run_result {
        Ok(inner) => inner,
        Err(e) => Err(RuntimeError::internal(format!("run_concurrent: {e:#}"))),
    }
}
