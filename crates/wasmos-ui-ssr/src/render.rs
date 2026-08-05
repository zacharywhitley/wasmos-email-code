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
//!
//! ## `RetainPolicy::HoldWarm`
//!
//! When the caller opts into `HoldWarm`, the render function first
//! looks the request up in the runtime's [`WarmPool`]. On a hit the
//! pool's actor already owns a mounted view-session — the render
//! function just asks the actor for a fresh snapshot, serializes it,
//! and returns. On a miss the render function spawns a warm actor,
//! waits for its first snapshot via a oneshot, serializes, and
//! parks the actor's handle in the pool for the next request.
//!
//! [`WarmPool`]: crate::warm_pool::WarmPool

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
    snapshot_hash, CapsuleAddress, ENVELOPE, Parameter, ResumeDescriptor, ViewDescriptor,
};
use crate::html::{emit_html, EmittedHtml};
use crate::warm_pool::{spawn_warm_session, WarmKey, WarmPool, WarmSnapshot};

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
    /// Keep the session parked in the runtime's warm-pool for
    /// [`WARM_POOL_TTL`](crate::warm_pool::WARM_POOL_TTL). A subsequent
    /// render call for the same `(component, instance_name)` reuses
    /// the actor's mounted resource and skips instantiate + mount.
    /// Pool capacity is bounded at
    /// [`WARM_POOL_MAX_ENTRIES`](crate::warm_pool::WARM_POOL_MAX_ENTRIES)
    /// with LRU eviction.
    HoldWarm,
}

/// Execute one render pass. Called from `SsrRuntime::render`.
///
/// When `retain == HoldWarm` and `warm_pool` is `Some`, the render
/// function consults the pool: hits reuse a mounted session, misses
/// spawn a fresh warm actor and park it. When `retain == None` (or
/// `warm_pool` is `None`), the render runs one-shot: instantiate,
/// mount, snapshot, detach, exit.
pub(crate) async fn render_once(
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    component: Arc<Component>,
    request: MountRequest,
    grant: CapabilityGrant,
    retain: RetainPolicy,
    warm_pool: Option<Arc<WarmPool>>,
) -> Result<RenderedView, RuntimeError> {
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
    // `applicationInstance` field.
    let caller_instance = request.instance_name.clone();

    // -----------------------------------------------------------------
    // Warm-pool fast path (HoldWarm + a caller-supplied instance name).
    // -----------------------------------------------------------------
    // The pool is keyed by (component_ident, instance_name); without a
    // caller-supplied instance-name there is no stable key to hit on,
    // so anonymous renders always take the cold path even when the
    // caller asked for HoldWarm. The descriptor still records what the
    // renderer synthesizes; only the pool lookup differs.
    if let (RetainPolicy::HoldWarm, Some(pool), Some(instance)) =
        (retain, warm_pool.as_ref(), caller_instance.as_deref())
    {
        let key = WarmKey {
            component_ident: component_ident.clone(),
            instance_name: instance.to_string(),
        };
        if let Some(handle) = pool.get(&key) {
            let warm = handle.snapshot().await?;
            return finish_render(
                warm,
                component_ident,
                projection_ident,
                parameters,
                caller_instance,
            );
        }
        // Cold miss under HoldWarm: spawn a warm actor and park it.
        let (handle, ready_rx) =
            spawn_warm_session(engine, linker, component, request, grant);
        let warm = match ready_rx.await {
            Ok(r) => r?,
            Err(_) => {
                return Err(RuntimeError::internal(
                    "warm-pool: actor dropped ready channel before initial snapshot",
                ));
            }
        };
        pool.insert(key, handle);
        return finish_render(
            warm,
            component_ident,
            projection_ident,
            parameters,
            caller_instance,
        );
    }

    // -----------------------------------------------------------------
    // Default one-shot path.
    // -----------------------------------------------------------------
    let mut store = Store::new(&engine, HostState::new(grant));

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

            let rendered = finish_render(
                WarmSnapshot { metadata, snapshot },
                component_ident.clone(),
                projection_ident.clone(),
                parameters.clone(),
                caller_instance.clone(),
            )?;

            // ---- detach --------------------------------------------
            // Under `RetainPolicy::None` we always detach; the
            // HoldWarm branch is handled above via the warm-pool.
            if let Err(e) = view_session
                .func_detach()
                .call_concurrent(accessor, (resource,))
                .await
            {
                tracing::warn!(?e, "ssr detach errored (best-effort)");
            }

            Ok(rendered)
        })
        .await;

    match run_result {
        Ok(inner) => inner,
        Err(e) => Err(RuntimeError::internal(format!("run_concurrent: {e:#}"))),
    }
}

/// Serialize a `(metadata, snapshot)` pair into HTML + descriptor.
///
/// Shared between the cold path (fresh mount/snapshot in `render_once`)
/// and the warm path (snapshot pulled off a pooled actor).
fn finish_render(
    warm: WarmSnapshot,
    component_ident: String,
    projection_ident: String,
    parameters: Vec<Parameter>,
    caller_instance: Option<String>,
) -> Result<RenderedView, RuntimeError> {
    let WarmSnapshot { metadata, snapshot } = warm;

    let EmittedHtml { html, nodes } = emit_html(&snapshot.tree)
        .map_err(|e| RuntimeError::internal(format!("html emit: {e}")))?;

    // Placement gets rewritten from the guest's advisory
    // ("browser" for the counter guest) to "server" since the render
    // actually happened server-side. Consumers that care about the
    // guest's original value can inspect the metadata; the
    // descriptor is about where the render happened.
    let view = ViewDescriptor {
        id: metadata.id.clone(),
        application_instance: metadata.application_instance.clone(),
        version: metadata.version.to_string(),
        placement: "server".to_string(),
    };

    // The instance-name we embed into the descriptor: caller hint
    // takes precedence; if none, we synthesize one from the view-id
    // so hydration has a stable name to pass.
    let instance_name = caller_instance
        .unwrap_or_else(|| format!("ssr-anon-{}", metadata.id));

    // Populate snapshot_hash so consumers that opt into
    // dev-mode divergence detection have a reference to compare
    // against. Absent-vs-present used to indicate "not implemented"
    // vs "implemented"; now we always populate and consumers just
    // ignore the field when they don't care. Emitted lowercase-hex
    // SHA-256 (64 chars).
    let snapshot_hash_value = snapshot_hash(&snapshot);

    let descriptor = ResumeDescriptor {
        envelope: ENVELOPE.to_string(),
        component: component_ident,
        projection: projection_ident,
        parameters,
        instance_name,
        view,
        nodes,
        capsule: CapsuleAddress::InPage,
        snapshot_hash: Some(snapshot_hash_value),
    };

    Ok(RenderedView { html, descriptor })
}
